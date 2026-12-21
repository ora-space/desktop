//! Process-local compatibility gate for filesystem work, independent of a workspace record.

use gitlancer::git::repository::ListWorktreesRequest;
use gitlancer::git::work_tree_probe::WorkTreeProbe;
use gitlancer::{CliGitRunner, Git, RepoRoot};
use ora_utils::path::{PhysicalDirectory, canonicalize};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Physical root and ancestors are resolved before taking the coordinator mutex. An ordinary
/// checkout operation excludes nested independent checkouts; a directory move/removal does not.
#[derive(Debug, Clone)]
pub(crate) struct WorktreeRegion {
    root: PhysicalDirectory,
    ancestors: Vec<PhysicalDirectory>,
    repository: Option<PhysicalDirectory>,
}

impl WorktreeRegion {
    /// Resolves the actual Git checkout containing a current working directory, or a plain root.
    pub(crate) fn resolve(directory: &Path) -> Result<Self, gitlancer::GitlancerError> {
        let path = canonicalize(directory)?;
        let git = Git::new(CliGitRunner);
        match git.probe_work_tree(&path, Duration::from_secs(5))? {
            WorkTreeProbe::InsideWorkTree => {
                let repository = git.discover_repository(RepoRoot::new(&path))?;
                let ancestry = Self::directory(&path)?;
                // Compare directory objects, not path spellings, even when a Git worktree list
                // reports an alias or is reached through a differently cased Windows path.
                let worktrees = git.list_worktrees(ListWorktreesRequest {
                    repository: &repository,
                })?;
                let mut selected = None;
                for worktree in worktrees.worktrees {
                    let Ok(root) = PhysicalDirectory::open(worktree.worktree_root().as_path())
                    else {
                        continue;
                    };
                    let depth = ancestry.distance_to(&root);
                    if let Some(depth) = depth
                        && selected
                            .as_ref()
                            .is_none_or(|(previous, _)| depth < *previous)
                    {
                        selected = Some((depth, worktree));
                    }
                }
                let (_, checkout) = selected
                    .ok_or_else(|| io::Error::other("Git checkout identity unavailable"))?;
                let mut region = Self::directory(checkout.worktree_root().as_path())?;
                region.repository = Some(PhysicalDirectory::open(repository.root().as_path())?);
                Ok(region)
            }
            WorkTreeProbe::NotInRepository => Ok(Self::directory(&path)?),
            WorkTreeProbe::OutsideWorkTree => {
                Err(io::Error::other("Git metadata is not a worktree").into())
            }
        }
    }

    /// Represents the whole directory subtree, including any nested checkout, for moving/deleting
    /// a root or ancestor directory. It also represents a non-Git working directory.
    pub(crate) fn directory(directory: &Path) -> io::Result<Self> {
        let directory = canonicalize(directory)?;
        let root = PhysicalDirectory::open(&directory)?;
        let ancestors = directory
            .ancestors()
            .skip(1)
            .map(PhysicalDirectory::open)
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Self {
            root,
            ancestors,
            repository: None,
        })
    }

    /// Finds an ancestor's distance using physical file identity, including the root itself.
    fn distance_to(&self, directory: &PhysicalDirectory) -> Option<usize> {
        if &self.root == directory {
            Some(0)
        } else {
            self.ancestors
                .iter()
                .position(|parent| parent == directory)
                .map(|index| index + 1)
        }
    }

    /// Determines whether two regions can touch overlapping checkout content.
    fn overlaps(&self, other: &Self) -> bool {
        if self.root == other.root {
            return true;
        }
        if self.repository.is_some() && self.repository == other.repository {
            // Independently managed checkouts of the same repository may be nested. Git treats
            // the nested checkout as a gitlink; operations on an ancestor directory use `directory`.
            return false;
        }
        self.ancestors.contains(&other.root) || other.ancestors.contains(&self.root)
    }
}

/// Describes an admitted operation so callers can present the conflicting holder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Holder {
    pub(crate) kind: &'static str,
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) status: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorktreeBusy {
    pub(crate) holders: Vec<Holder>,
}

impl From<WorktreeBusy> for crate::error::BackendError {
    fn from(busy: WorktreeBusy) -> Self {
        Self::new(
            crate::error::ErrorClassification::Conflict,
            ora_contracts::PublicError::WorkspaceBusy(ora_contracts::WorkspaceBusyParams {
                holders: busy
                    .holders
                    .into_iter()
                    .map(|holder| ora_contracts::WorktreeHolder {
                        kind: holder.kind.to_owned(),
                        id: holder.id,
                        name: holder.name,
                        status: holder.status.to_owned(),
                    })
                    .collect(),
            }),
            "physical worktree is busy",
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    Shared,
    Exclusive,
}

#[derive(Debug)]
struct Entry {
    region: WorktreeRegion,
    holder: Holder,
    access: Access,
}

#[derive(Debug, Default)]
struct State {
    next_ticket: u64,
    entries: std::collections::BTreeMap<u64, Entry>,
}

/// The mutex only protects the compatibility table; holders never keep it across execution or IO.
#[derive(Debug, Default, Clone)]
pub(crate) struct WorktreeAdmission(Arc<Mutex<State>>);

impl WorktreeAdmission {
    /// Acquires a shared reservation immediately or identifies the conflicting exclusive operation.
    pub(crate) fn try_shared(
        &self,
        region: WorktreeRegion,
        holder: Holder,
    ) -> Result<SharedTicket, WorktreeBusy> {
        self.try_acquire(region, holder, Access::Shared)
            .map(SharedTicket)
    }

    /// Acquires an exclusive reservation immediately, without queuing a writer that blocks readers.
    pub(crate) fn try_exclusive(
        &self,
        region: WorktreeRegion,
        holder: Holder,
    ) -> Result<ExclusiveTicket, WorktreeBusy> {
        self.try_acquire(region, holder, Access::Exclusive)
            .map(ExclusiveTicket)
    }

    /// Atomically checks all overlapping entries and registers a unique lifetime ticket.
    fn try_acquire(
        &self,
        region: WorktreeRegion,
        holder: Holder,
        access: Access,
    ) -> Result<Ticket, WorktreeBusy> {
        let mut state = self.state();
        let holders = state
            .entries
            .values()
            .filter(|entry| {
                (access == Access::Exclusive || entry.access == Access::Exclusive)
                    && region.overlaps(&entry.region)
            })
            .map(|entry| entry.holder.clone())
            .collect::<Vec<_>>();
        if !holders.is_empty() {
            return Err(WorktreeBusy { holders });
        }
        let id = state.next_ticket;
        state.next_ticket = id
            .checked_add(1)
            .expect("worktree admission ticket counter exhausted");
        state.entries.insert(
            id,
            Entry {
                region,
                holder,
                access,
            },
        );
        Ok(Ticket {
            admission: self.clone(),
            id,
        })
    }

    /// Recovers the guard; table operations perform no callbacks or fallible filesystem work.
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug)]
struct Ticket {
    admission: WorktreeAdmission,
    id: u64,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut state = self.admission.state();
        // Release only this generation, even when another ticket has the same run or session ID.
        state.entries.remove(&self.id);
    }
}

/// Owned shared eligibility, transferable to an asynchronous execution or durable obligation.
#[derive(Debug)]
pub(crate) struct SharedTicket(Ticket);

impl SharedTicket {
    /// Checks the newly resolved region against the admitted checkout object before dispatch.
    pub(crate) fn matches_region(&self, region: &WorktreeRegion) -> bool {
        self.0
            .admission
            .state()
            .entries
            .get(&self.0.id)
            .is_some_and(|entry| {
                entry.region.root == region.root && entry.region.repository == region.repository
            })
    }

    /// Updates user-visible status without surrendering eligibility.
    pub(crate) fn set_status(&self, status: &'static str) {
        if let Some(entry) = self.0.admission.state().entries.get_mut(&self.0.id) {
            entry.holder.status = status;
        }
    }
}

/// Exclusive authorization spans confirmation, mutation and settlement.
#[derive(Debug)]
pub(crate) struct ExclusiveTicket(Ticket);

impl ExclusiveTicket {
    /// Transfers exclusive authorization to execution eligibility under the same table lock, so no
    /// competing destructive operation can enter between committing recovery and dispatching it.
    pub(crate) fn downgrade(self, holder: Holder) -> SharedTicket {
        {
            let mut state = self.0.admission.state();
            let entry = state
                .entries
                .get_mut(&self.0.id)
                .expect("exclusive ticket is live");
            entry.holder = holder;
            entry.access = Access::Shared;
        }
        SharedTicket(self.0)
    }
}

#[cfg(test)]
mod tests;
