//! Process-local compatibility gate for filesystem work, independent of a workspace record.

use gitlancer::git::work_tree_probe::WorkTreeProbe;
use gitlancer::{CliGitRunner, Git, GitCommand, GitExecError, GitOutput, GitRunner, RepoRoot};
use ora_utils::path::{PhysicalDirectory, canonicalize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const GIT_IDENTITY_BUDGET: Duration = Duration::from_secs(5);

/// Shares one deadline across every Git query needed to establish an admission identity.
struct IdentityGitRunner<R> {
    runner: R,
    deadline: Instant,
}

impl<R: GitRunner> GitRunner for IdentityGitRunner<R> {
    /// Never starts a new Git query after the identity budget has expired.
    fn run(&self, command: &GitCommand) -> Result<GitOutput, GitExecError> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(GitExecError::OutputReadFailed {
                stream: "process status",
                source: io::Error::new(io::ErrorKind::TimedOut, "Git identity deadline expired"),
            });
        }
        let limit = command
            .time_limit
            .map_or(remaining, |limit| limit.min(remaining));
        self.runner.run_within(command, limit)
    }
}

/// Physical root and ancestors are resolved before taking the coordinator mutex. An ordinary
/// checkout operation excludes nested independent checkouts; a directory move/removal does not.
#[derive(Debug, Clone)]
pub(crate) struct WorktreeRegion {
    root: PhysicalDirectory,
    ancestors: Vec<PhysicalDirectory>,
    repository: Option<PhysicalDirectory>,
    subtree_removal: bool,
    unverified: bool,
}

impl WorktreeRegion {
    /// Resolves the actual Git checkout containing a current working directory, or a plain root.
    pub(crate) fn resolve(directory: &Path) -> Result<Self, gitlancer::GitlancerError> {
        Self::resolve_with_git(directory, Self::resolve_git)
    }

    /// Shared execution can continue when Git metadata is damaged or unavailable.
    /// Until its identity is known, this holder conflicts with every exclusive operation.
    pub(crate) fn resolve_shared(directory: &Path) -> Result<Self, gitlancer::GitlancerError> {
        match Self::resolve(directory) {
            Ok(region) => Ok(region),
            Err(error) => {
                ora_logging::ora_warn!(error = %error, "shared operation has unverified Git identity");
                let mut region = Self::directory(directory)?;
                region.unverified = true;
                Ok(region)
            }
        }
    }

    fn resolve_with_git(
        directory: &Path,
        resolve_git: impl FnOnce(&Path) -> Result<Self, gitlancer::GitlancerError>,
    ) -> Result<Self, gitlancer::GitlancerError> {
        let path = canonicalize(directory)?;
        // Ordinary folders need no Git executable. Only an on-disk repository marker (including
        // a bare repository) requires actual Git identity verification; ambient GIT_* overrides
        // are ignored because every production Git command is isolated from them.
        let mut has_git_metadata = false;
        for ancestor in path.ancestors() {
            match std::fs::symlink_metadata(ancestor.join(".git")) {
                Ok(_) => {
                    has_git_metadata = true;
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            if ancestor.join("HEAD").is_file()
                && ancestor.join("objects").is_dir()
                && ancestor.join("refs").is_dir()
            {
                has_git_metadata = true;
                break;
            }
        }
        if !has_git_metadata {
            return Ok(Self::directory(&path)?);
        }
        resolve_git(&path)
    }

    fn resolve_git(path: &Path) -> Result<Self, gitlancer::GitlancerError> {
        let git = Git::new(IdentityGitRunner {
            runner: CliGitRunner,
            deadline: Instant::now() + GIT_IDENTITY_BUDGET,
        });
        Self::resolve_git_identity(path, &git)
    }

    /// Probes the checkout, its repository and physical root under the caller's Git budget.
    fn resolve_git_identity(
        path: &Path,
        git: &Git<impl GitRunner>,
    ) -> Result<Self, gitlancer::GitlancerError> {
        match git.probe_work_tree(path, GIT_IDENTITY_BUDGET)? {
            WorkTreeProbe::InsideWorkTree => {
                let repository = git.discover_repository(RepoRoot::new(path))?;
                let ancestry = Self::directory(path)?;
                // Git's worktree list can report the metadata directory for a submodule or
                // separate-git-dir checkout. Resolve the checkout itself via --show-toplevel.
                let mut region = Self::directory(&git.checkout_root(path)?)?;
                if ancestry.distance_to(&region.root).is_none() {
                    return Err(io::Error::other("Git checkout is not an ancestor of cwd").into());
                }
                region.repository = Some(PhysicalDirectory::open(repository.root().as_path())?);
                Ok(region)
            }
            WorkTreeProbe::NotInRepository => Ok(Self::directory(path)?),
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
            subtree_removal: false,
            unverified: false,
        })
    }

    /// Removing an ordinary directory inside a checkout is compatible with that checkout's
    /// shared execution, but every worktree rooted in the removed subtree needs exclusive access.
    pub(crate) fn subtree(directory: &Path) -> Result<Self, gitlancer::GitlancerError> {
        let mut region = Self::directory(directory)?;
        let checkout = Self::resolve(directory)?;
        if checkout.root == region.root {
            region.repository = checkout.repository;
        }
        region.subtree_removal = true;
        Ok(region)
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
        if self.unverified || other.unverified || self.root == other.root {
            return true;
        }
        if self.subtree_removal || other.subtree_removal {
            let contains = |removed: &Self, holder: &Self| {
                removed.subtree_removal
                    && (holder.ancestors.contains(&removed.root)
                        || (removed.repository.is_some()
                            && removed.repository != holder.repository
                            && removed.ancestors.contains(&holder.root)))
            };
            return contains(self, other) || contains(other, self);
        }
        if self.repository.is_some() && self.repository == other.repository {
            // Independently managed checkouts of the same repository may be nested. Git treats
            // the nested checkout as a gitlink; removing a checkout subtree is handled separately.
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
        let message = if busy
            .holders
            .iter()
            .any(|holder| holder.kind == "desktop_update")
        {
            "Ora is installing an update"
        } else {
            "physical worktree is busy"
        };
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
            message,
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
    update_parent: Option<UpdateWorkItem>,
}

#[derive(Debug, Default)]
struct State {
    next_ticket: u64,
    entries: std::collections::BTreeMap<u64, Entry>,
    unknown: std::collections::BTreeMap<u64, Holder>,
    unscoped: std::collections::BTreeMap<u64, Holder>,
    installing: bool,
}

/// The mutex only protects the compatibility table; holders never keep it across execution or IO.
#[derive(Debug, Default, Clone)]
pub(crate) struct WorktreeAdmission {
    state: Arc<Mutex<State>>,
    generation_directory: Option<PathBuf>,
}

impl WorktreeAdmission {
    /// An unresolved persisted execution may belong to any worktree. Preserve that obligation
    /// rather than allowing an unverifiable root to silently bypass destructive admission.
    #[allow(
        clippy::expect_used,
        reason = "Ticket generations must never wrap or overwrite live ownership"
    )]
    pub(crate) fn reserve_unknown(&self, holder: Holder) -> UnknownTicket {
        let mut state = self.state();
        let id = state.next_ticket;
        state.next_ticket = id
            .checked_add(1)
            .expect("worktree admission ticket counter exhausted");
        state.unknown.insert(id, holder);
        UnknownTicket(Ticket {
            admission: self.clone(),
            id,
        })
    }
    /// Uses Desktop's data directory to consult every prior reaper before destructive admission.
    pub(crate) fn with_previous_generations(mut self, data_directory: PathBuf) -> Self {
        self.generation_directory = Some(data_directory);
        self
    }
    /// Acquires a shared reservation immediately or identifies the conflicting exclusive operation.
    pub(crate) fn try_shared(
        &self,
        region: WorktreeRegion,
        holder: Holder,
    ) -> Result<SharedTicket, WorktreeBusy> {
        self.try_acquire(region, holder, Access::Shared)
            .map(SharedTicket)
    }

    /// Registers a prompt under its already admitted parent work, or as an independent turn.
    pub(crate) fn try_shared_with_parent(
        &self,
        region: WorktreeRegion,
        holder: Holder,
        parent: Option<(&str, &str)>,
    ) -> Result<SharedTicket, WorktreeBusy> {
        self.try_acquire_all_with_parent(vec![(region, Access::Shared)], holder, parent, None)
            .map(|mut tickets| SharedTicket(tickets.remove(0)))
    }

    /// Adds another physical region to the exact existing generation, even when its logical ID
    /// is shared with an older or newer generation still owned by another driver.
    pub(crate) fn try_shared_under_ticket(
        &self,
        region: WorktreeRegion,
        parent: &SharedTicket,
    ) -> Result<SharedTicket, WorktreeBusy> {
        if !Arc::ptr_eq(&self.state, &parent.0.admission.state) {
            return Err(WorktreeBusy { holders: vec![] });
        }
        let state = self.state();
        let Some(entry) = state.entries.get(&parent.0.id) else {
            return Err(WorktreeBusy { holders: vec![] });
        };
        let holder = entry.holder.clone();
        let work = entry
            .update_parent
            .clone()
            .unwrap_or_else(|| UpdateWorkItem::from_holder(parent.0.id, &holder));
        drop(state);
        self.try_acquire_all_with_parent(vec![(region, Access::Shared)], holder, None, Some(work))
            .map(|mut tickets| SharedTicket(tickets.remove(0)))
    }

    /// Acquires an exclusive reservation immediately, without queuing a writer that blocks readers.
    pub(crate) fn try_exclusive(
        &self,
        region: WorktreeRegion,
        holder: Holder,
    ) -> Result<ExclusiveTicket, WorktreeBusy> {
        self.ensure_previous_generations_stopped()?;
        self.try_acquire(region, holder, Access::Exclusive)
            .map(ExclusiveTicket)
    }

    /// Atomically takes the shared file-operation regions and the exclusive affected subtree, if
    /// any. Each conflict is checked against outside holders before registering any of the bundle.
    pub(crate) fn try_file_mutation(
        &self,
        shared: Vec<WorktreeRegion>,
        removed: Option<WorktreeRegion>,
        holder: Holder,
    ) -> Result<FileMutationTicket, WorktreeBusy> {
        if removed.is_some() {
            self.ensure_previous_generations_stopped()?;
        }
        let regions = shared
            .into_iter()
            .map(|region| (region, Access::Shared))
            .chain(
                removed
                    .into_iter()
                    .map(|region| (region, Access::Exclusive)),
            )
            .collect();
        self.try_acquire_all(regions, holder)
            .map(|tickets| FileMutationTicket { _tickets: tickets })
    }

    /// Before a destructive operation, every older Desktop generation must be stopped.
    pub(crate) fn ensure_previous_generations_stopped(&self) -> Result<(), WorktreeBusy> {
        if let Some(directory) = &self.generation_directory {
            let generations = ora_process::previous_reaper_generations(directory)
                .unwrap_or_else(|_| vec!["unknown previous process generation".into()]);
            if !generations.is_empty() {
                return Err(WorktreeBusy {
                    holders: generations
                        .into_iter()
                        .map(|generation| Holder {
                            kind: "reaper",
                            id: generation.clone(),
                            name: generation,
                            status: "stop_unconfirmed",
                        })
                        .collect(),
                });
            }
        }
        Ok(())
    }

    /// Atomically checks all overlapping entries and registers a unique lifetime ticket.
    #[allow(
        clippy::expect_used,
        reason = "One requested region produces exactly one ticket on success"
    )]
    fn try_acquire(
        &self,
        region: WorktreeRegion,
        holder: Holder,
        access: Access,
    ) -> Result<Ticket, WorktreeBusy> {
        self.try_acquire_all(vec![(region, access)], holder)
            .map(|mut tickets| tickets.pop().expect("one ticket acquired"))
    }

    #[allow(
        clippy::expect_used,
        reason = "Ticket generations must never wrap or overwrite live ownership"
    )]
    fn try_acquire_all(
        &self,
        regions: Vec<(WorktreeRegion, Access)>,
        holder: Holder,
    ) -> Result<Vec<Ticket>, WorktreeBusy> {
        self.try_acquire_all_with_parent(regions, holder, None, None)
    }

    /// Checks physical compatibility and update admission in the same registration transaction.
    #[allow(
        clippy::expect_used,
        reason = "Ticket generations must not wrap or overwrite live work"
    )]
    fn try_acquire_all_with_parent(
        &self,
        regions: Vec<(WorktreeRegion, Access)>,
        holder: Holder,
        parent: Option<(&str, &str)>,
        parent_work: Option<UpdateWorkItem>,
    ) -> Result<Vec<Ticket>, WorktreeBusy> {
        let mut state = self.state();
        if state.installing && is_update_work(&holder) {
            return Err(update_installation_busy());
        }
        let update_parent = parent_work.or(parent
            .map(|(kind, id)| state.update_parent(kind, id))
            .transpose()?);
        let mut holders: Vec<Holder> = state
            .entries
            .values()
            .filter(|entry| {
                regions.iter().any(|(region, access)| {
                    (*access == Access::Exclusive || entry.access == Access::Exclusive)
                        && region.overlaps(&entry.region)
                })
            })
            .map(|entry| entry.holder.clone())
            .collect::<Vec<_>>();
        if regions
            .iter()
            .any(|(_, access)| *access == Access::Exclusive)
        {
            holders.extend(state.unknown.values().cloned());
        }
        holders.dedup();
        if !holders.is_empty() {
            return Err(WorktreeBusy { holders });
        }
        Ok(regions
            .into_iter()
            .map(|(region, access)| {
                let id = state.next_ticket;
                state.next_ticket = id
                    .checked_add(1)
                    .expect("worktree admission ticket counter exhausted");
                state.entries.insert(
                    id,
                    Entry {
                        region,
                        holder: holder.clone(),
                        access,
                        update_parent: update_parent.clone(),
                    },
                );
                Ticket {
                    admission: self.clone(),
                    id,
                }
            })
            .collect())
    }

    /// Recovers the guard; table operations perform no callbacks or fallible filesystem work.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One file mutation can own several compatible reservations as an indivisible bundle.
#[derive(Debug)]
pub(crate) struct FileMutationTicket {
    _tickets: Vec<Ticket>,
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
        state.unknown.remove(&self.id);
        state.unscoped.remove(&self.id);
    }
}

/// Owns an unresolved physical scope until startup or a new resolution settles the obligation.
pub(crate) struct UnknownTicket(#[allow(dead_code)] Ticket);

/// Owned shared eligibility, transferable to an asynchronous execution or durable obligation.
#[derive(Debug)]
pub(crate) struct SharedTicket(Ticket);

impl ora_agent_runtime::PromptReservation for SharedTicket {
    fn mark_stop_unconfirmed(&self) {
        self.set_status("stop_unconfirmed");
    }

    fn admit_provider_attempt(&self) -> Result<(), ora_agent_runtime::RuntimeError> {
        self.0.admission.check_update_admission().map_err(|error| {
            ora_agent_runtime::RuntimeError::from(crate::BackendError::from(error))
        })
    }

    fn is_provider_attempt_temporarily_blocked(
        &self,
        error: &ora_agent_runtime::RuntimeError,
    ) -> bool {
        update::is_installation_busy(error.public_error())
    }

    fn verify_cwd(&self, cwd: &Path) -> Result<(), ora_agent_runtime::RuntimeError> {
        let region = WorktreeRegion::resolve_shared(cwd).map_err(|error| {
            ora_agent_runtime::RuntimeError::internal(
                "cannot verify provider worktree identity",
                error,
            )
        })?;
        if self.matches_region(&region) {
            Ok(())
        } else {
            Err(ora_agent_runtime::RuntimeError::internal(
                "provider worktree identity changed",
                io::Error::other("reopen the session before sending a new prompt"),
            ))
        }
    }
}

impl SharedTicket {
    /// Checks the newly resolved region against the admitted checkout object before dispatch.
    pub(crate) fn matches_region(&self, region: &WorktreeRegion) -> bool {
        self.0
            .admission
            .state()
            .entries
            .get(&self.0.id)
            .is_some_and(|entry| {
                entry.region.root == region.root
                    && entry.region.repository == region.repository
                    && entry.region.unverified == region.unverified
            })
    }

    /// A durable node transition cannot override an outstanding stop obligation.
    pub(crate) fn refresh_status(&self, status: &'static str) {
        if let Some(entry) = self.0.admission.state().entries.get_mut(&self.0.id)
            && entry.holder.status != "stop_unconfirmed"
        {
            entry.holder.status = status;
        }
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
    /// Revalidates the live workspace root against the physical checkout protected by this ticket.
    pub(crate) fn matches_region(&self, region: &WorktreeRegion) -> bool {
        self.0
            .admission
            .state()
            .entries
            .get(&self.0.id)
            .is_some_and(|entry| {
                entry.region.root == region.root
                    && entry.region.repository == region.repository
                    && entry.region.unverified == region.unverified
            })
    }
    /// Transfers exclusive authorization to execution eligibility under the same table lock, so no
    /// competing destructive operation can enter between committing recovery and dispatching it.
    #[allow(
        clippy::expect_used,
        reason = "The consumed live exclusive ticket keeps its table entry until drop"
    )]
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

mod update;
pub(crate) use update::UnscopedUpdateWork;
pub(crate) use update::describe_update_work;
pub(crate) use update::is_installation_busy;
pub use update::{UpdateImpact, UpdateInstallAdmission, UpdateWorkItem};
use update::{is_update_work, update_installation_busy};

#[cfg(test)]
mod tests;
