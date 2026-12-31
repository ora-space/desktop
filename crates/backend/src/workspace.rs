use crate::error::{BackendError, ErrorClassification};
use crate::settings::Settings;
use crate::task::resolve_workspace_cwd;
use ora_application::{
    CommitWorkspaceChangesHandler, GitWorkspaceDiffReader, GitWorkspaceGitWriter,
    PushWorkspaceBranchHandler, ReadWorkspaceDiffRequest, ReadWorkspaceDiffScope,
    ReadWorkspaceDiffSelection, StageWorkspaceChangesHandler, UnstageWorkspaceChangesHandler,
    WorkspaceDiffContent as ApplicationDiffContent, WorkspaceDiffReader, WorkspaceDiffReaderError,
    WorkspaceDiffStatus as ApplicationDiffStatus, WorktreeRepository,
};
use ora_contracts::{
    CommitWorkspaceChangesRequest, CommitWorkspaceChangesResponse, GetWorkspaceDiffRequest,
    GetWorkspaceDiffResponse, GetWorkspaceStatusRequest, GetWorkspaceStatusResponse,
    PushWorkspaceBranchRequest, PushWorkspaceBranchResponse, StageWorkspaceChangesRequest,
    StageWorkspaceChangesResponse, UnstageWorkspaceChangesRequest, UnstageWorkspaceChangesResponse,
    WorkspaceDiffContent, WorkspaceDiffFile, WorkspaceDiffScope, WorkspaceDiffSelection,
    WorkspaceDiffStatus, WorkspaceStatusEntry,
};
use ora_contracts::{EmptyErrorParams, PublicError};
use ora_contracts::{
    ListWorkspacesRequest, ListWorkspacesResponse, Workspace as ContractWorkspace,
    WorkspaceDirectory, WorkspaceGit, WorkspaceKind, WorkspaceLifecycle,
};
use ora_db::{RepositoryPool, SqliteWorkspaceRepository, SqliteWorktreeRepository};
use ora_domain::{Workspace, WorkspaceId, WorkspaceLocation};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

mod agent_directory;
mod execution;
#[cfg(test)]
pub(crate) mod execution_tests;
mod git_capability;
#[cfg(test)]
mod git_capability_tests;
mod local_directory;

pub(crate) use agent_directory::AgentDirectories;
pub use execution::{
    BrowsedDirectory, ConfirmedDirectory, FoundProjects, RemoteDirectory, RemoteEntry,
    RemoteEntryKind, RemoteExecutionError, RemoteExecutor, RemoteFuture, RemoteSearchMatch,
    RemoteSearchQuery, RemoteSearchResults, RemoteSearchTarget, RemoteTextFile, RemoteWorkspace,
    WorkspaceExecution,
};
pub(crate) use execution::{connection_deleted, location_unsupported};
use git_capability::{probe_workspace_git, require_workspace_git};
pub(crate) use local_directory::{LocalDirectory, probe_local_directory};

/// Filesystem operations pass paths already resolved by the contained filesystem implementation.
pub enum WorkspaceFileMutation<'a> {
    Create {
        destination: &'a Path,
    },
    Copy {
        source: &'a Path,
        destination: &'a Path,
        directory: bool,
    },
    Move {
        source: &'a Path,
        destination: &'a Path,
        directory: bool,
    },
    Delete {
        source: &'a Path,
        directory: bool,
    },
}

/// Holds the complete set of reservations until a contained file mutation finishes.
pub struct WorkspaceFileMutationGuard {
    _ticket: crate::worktree_admission::FileMutationTicket,
}

/// Owns workspace queries, live checkout resolution, root configuration, and Git review.
///
/// Serves both an isolated task worktree and a project's main checkout — both are `Workspace`
/// rows. The two differ only in whether a `Worktree` row is recorded for them; see
/// `ora_application::workspace_diff` for how that shapes verification.
/// Clones share the existing configuration and use leases; they never create new locks or workers.
#[derive(Clone)]
pub struct WorkspaceApi {
    chats_root: PathBuf,
    pool: RepositoryPool,
    git_cleanup: crate::git_cleanup::GitCleanupHandle,
    relative_path_base: PathBuf,
    worktree_root: Arc<RwLock<PathBuf>>,
    settings: Arc<Settings>,
}

impl WorkspaceApi {
    /// Admits a file mutation at the host filesystem boundary using its already-contained paths.
    /// Directory moves/deletions reserve all nested worktree roots, not merely the caller's workspace.
    pub fn admit_file_mutation(
        &self,
        mutation: WorkspaceFileMutation<'_>,
        id: &str,
    ) -> Result<WorkspaceFileMutationGuard, BackendError> {
        use crate::worktree_admission::{Holder, WorktreeRegion};

        let parent_region = |path: &Path| {
            let parent = path.parent().ok_or_else(|| {
                BackendError::new(
                    ErrorClassification::InvalidRequest,
                    PublicError::InvalidRequest(EmptyErrorParams {}),
                    "file mutation has no parent directory",
                )
            })?;
            WorktreeRegion::resolve_shared(parent).map_err(|error| {
                BackendError::internal("cannot verify file operation worktree identity", error)
            })
        };
        let (shared, removed, name) = match mutation {
            WorkspaceFileMutation::Create { destination } => {
                (vec![parent_region(destination)?], None, "create")
            }
            WorkspaceFileMutation::Copy {
                source,
                destination,
                directory,
            } => {
                let source_region = if directory {
                    WorktreeRegion::directory(source).map_err(|error| {
                        BackendError::internal("cannot verify copied directory identity", error)
                    })?
                } else {
                    parent_region(source)?
                };
                (
                    vec![source_region, parent_region(destination)?],
                    None,
                    "copy",
                )
            }
            WorkspaceFileMutation::Move {
                source,
                destination,
                directory,
            } => (
                vec![parent_region(source)?, parent_region(destination)?],
                directory
                    .then(|| WorktreeRegion::subtree(source))
                    .transpose()
                    .map_err(|error| {
                        BackendError::internal("cannot verify moved directory identity", error)
                    })?,
                "move",
            ),
            WorkspaceFileMutation::Delete { source, directory } => (
                vec![parent_region(source)?],
                directory
                    .then(|| WorktreeRegion::subtree(source))
                    .transpose()
                    .map_err(|error| {
                        BackendError::internal("cannot verify deleted directory identity", error)
                    })?,
                "delete",
            ),
        };
        let ticket = self.git_cleanup.admission().try_file_mutation(
            shared,
            removed,
            Holder {
                kind: "file",
                id: id.to_owned(),
                name: name.to_owned(),
                status: "running",
            },
        )?;
        Ok(WorkspaceFileMutationGuard { _ticket: ticket })
    }

    /// Returns the active root used for new task worktrees.
    pub fn worktree_root(&self) -> Result<PathBuf, BackendError> {
        self.worktree_root
            .read()
            .map(|root| root.clone())
            .map_err(|_poisoned| {
                BackendError::new(
                    ErrorClassification::Internal,
                    PublicError::InternalError(Box::default()),
                    "worktree root configuration is unavailable",
                )
            })
    }

    /// Validates and persists the root before publishing it to future task creations.
    pub fn set_worktree_root(&self, worktree_root: PathBuf) -> Result<(), BackendError> {
        if !worktree_root.is_absolute() {
            return Err(BackendError::new(
                ErrorClassification::InvalidRequest,
                PublicError::WorktreeRootNotAbsolute(EmptyErrorParams {}),
                "worktree root must be an absolute path",
            ));
        }
        if !worktree_root.is_dir() {
            return Err(BackendError::new(
                ErrorClassification::InvalidRequest,
                PublicError::WorktreeRootNotDirectory(EmptyErrorParams {}),
                "worktree root must be an existing directory",
            ));
        }
        self.settings.set_worktree_root(&worktree_root)?;
        let mut configured_root = self.worktree_root.write().map_err(|_poisoned| {
            BackendError::new(
                ErrorClassification::Internal,
                PublicError::InternalError(Box::default()),
                "worktree root configuration is unavailable",
            )
        })?;
        *configured_root = worktree_root;
        Ok(())
    }

    /// Resolves the on-disk git worktree directory that backs one task.
    ///
    /// Reuses the same live resolution the agent runtime performs before spawning a
    /// provider, so the path always matches where the session actually runs. Fails
    /// when the task has no active worktree on disk.
    pub fn resolve_task_cwd(&self, task_id: &str) -> Result<PathBuf, BackendError> {
        crate::task::resolve_task_cwd(
            &self.pool,
            &ora_domain::TaskId::new(task_id),
            &self.relative_path_base,
        )
    }

    /// Returns where one Workspace's files live and its commands run.
    pub fn execution(&self, workspace_id: &str) -> Result<WorkspaceExecution, BackendError> {
        crate::task::workspace_execution(&self.pool, &WorkspaceId::new(workspace_id))
    }

    /// Returns where the files of a project's main Workspace live.
    pub(crate) fn project_execution(
        &self,
        project_id: &str,
    ) -> Result<WorkspaceExecution, BackendError> {
        crate::task::project_execution(&self.pool, &ora_domain::ProjectId::new(project_id))
    }

    /// Only a verified managed chat may be used by the managed file viewer.
    pub fn resolve_managed_cwd(&self, workspace_id: &str) -> Result<PathBuf, BackendError> {
        crate::managed_chat::resolve(&self.pool, &self.chats_root, workspace_id)?
            .ok_or_else(crate::task::workspace_unavailable)
    }

    /// Resolves the local directory backing one Workspace for host integrations.
    pub fn resolve_workspace_cwd(&self, workspace_id: &str) -> Result<PathBuf, BackendError> {
        if let Some(path) =
            crate::managed_chat::resolve(&self.pool, &self.chats_root, workspace_id)?
        {
            return Ok(path);
        }
        crate::task::resolve_workspace_cwd(
            &self.pool,
            &ora_domain::WorkspaceId::new(workspace_id),
            &self.relative_path_base,
        )
    }

    /// Resolves the main Workspace directory for an ordinary project chat.
    pub fn resolve_project_cwd(&self, project_id: &str) -> Result<PathBuf, BackendError> {
        crate::task::resolve_project_cwd(
            &self.pool,
            &ora_domain::ProjectId::new(project_id),
            &self.relative_path_base,
        )
    }

    /// Lists visible workspaces directly from their Workspace-owned persistence boundary.
    pub fn list(
        &self,
        _request: ListWorkspacesRequest,
    ) -> Result<ListWorkspacesResponse, BackendError> {
        let workspaces = ora_db::SqliteWorkspaceRepository::new(self.pool.clone())
            .list_all_workspaces()
            .map_err(|error| BackendError::internal("failed to list workspaces", error))?;
        let directories =
            probe_directories(&workspaces, &self.relative_path_base, &self.git_cleanup);
        Ok(ListWorkspacesResponse {
            workspaces: workspaces
                .into_iter()
                .zip(directories)
                .map(|(workspace, directory)| ContractWorkspace {
                    id: workspace.id.to_string(),
                    project_id: workspace.project_id.to_string(),
                    kind: match workspace.kind {
                        ora_domain::WorkspaceKind::Main => WorkspaceKind::Main,
                        ora_domain::WorkspaceKind::Isolated => WorkspaceKind::Isolated,
                    },
                    lifecycle: match workspace.lifecycle {
                        ora_domain::WorkspaceLifecycle::Provisioning => {
                            WorkspaceLifecycle::Provisioning
                        }
                        ora_domain::WorkspaceLifecycle::Active => WorkspaceLifecycle::Active,
                        ora_domain::WorkspaceLifecycle::Unavailable => {
                            WorkspaceLifecycle::Unavailable
                        }
                        ora_domain::WorkspaceLifecycle::Retiring => WorkspaceLifecycle::Retiring,
                        ora_domain::WorkspaceLifecycle::Deleted => WorkspaceLifecycle::Deleted,
                    },
                    directory,
                })
                .collect(),
        })
    }

    /// Wires workspace use cases to existing storage, root settings, and cleanup use leases.
    pub(crate) fn new(
        chats_root: PathBuf,
        pool: RepositoryPool,
        git_cleanup: crate::git_cleanup::GitCleanupHandle,
        relative_path_base: PathBuf,
        worktree_root: Arc<RwLock<PathBuf>>,
        settings: Arc<Settings>,
    ) -> Self {
        Self {
            chats_root,
            pool,
            git_cleanup,
            relative_path_base,
            worktree_root,
            settings,
        }
    }

    /// Computes a diff from the exact directory used as the workspace's checkout.
    pub fn get_diff(
        &self,
        request: GetWorkspaceDiffRequest,
    ) -> Result<GetWorkspaceDiffResponse, BackendError> {
        let workspace_id = WorkspaceId::new(request.workspace_id);
        let workspace = self.load_workspace(&workspace_id)?;
        // Shared use lease: physical cleanup of this Workspace's checkout waits
        // for this read instead of removing the directory underneath it.
        let _worktree_use = self.git_cleanup.shared_worktree_use(workspace_id.as_ref());
        // Before the baseline check, so a plain folder explains itself even for scopes that
        // would otherwise report a missing baseline.
        let (repository_root, cwd) = self.worktree_context(&workspace, &workspace_id)?;

        let base_commit_id = self.recorded_baseline(&workspace_id)?;
        let scope = map_diff_scope(request.scope);
        if base_commit_id.is_none() && scope_requires_baseline(scope) {
            return Err(baseline_unavailable());
        }
        let snapshot = GitWorkspaceDiffReader::new(repository_root)
            .read_workspace_diff(ReadWorkspaceDiffRequest {
                worktree_path: cwd,
                base_commit_id: base_commit_id.clone(),
                scope,
                selection: match request.selection {
                    WorkspaceDiffSelection::Patch => ReadWorkspaceDiffSelection::Patch,
                    WorkspaceDiffSelection::Files => ReadWorkspaceDiffSelection::Files,
                    WorkspaceDiffSelection::File { path, old_path } => {
                        ReadWorkspaceDiffSelection::File { path, old_path }
                    }
                },
            })
            .map_err(map_diff_reader_error)?;

        Ok(GetWorkspaceDiffResponse {
            base_commit_id,
            head_commit_id: snapshot.head_commit_id,
            content: match snapshot.content {
                ApplicationDiffContent::Patch {
                    patch,
                    context_limited,
                } => WorkspaceDiffContent::Patch {
                    patch,
                    context_limited,
                },
                ApplicationDiffContent::File { patch } => WorkspaceDiffContent::File { patch },
                ApplicationDiffContent::Files { files } => WorkspaceDiffContent::Files {
                    files: files
                        .into_iter()
                        .map(|file| WorkspaceDiffFile {
                            path: file.path,
                            old_path: file.old_path,
                            status: match file.status {
                                ApplicationDiffStatus::Added => WorkspaceDiffStatus::Added,
                                ApplicationDiffStatus::Modified => WorkspaceDiffStatus::Modified,
                                ApplicationDiffStatus::Deleted => WorkspaceDiffStatus::Deleted,
                                ApplicationDiffStatus::Renamed => WorkspaceDiffStatus::Renamed,
                                ApplicationDiffStatus::Copied => WorkspaceDiffStatus::Copied,
                                ApplicationDiffStatus::TypeChanged => {
                                    WorkspaceDiffStatus::TypeChanged
                                }
                                ApplicationDiffStatus::Unmerged => WorkspaceDiffStatus::Unmerged,
                                ApplicationDiffStatus::Unknown => WorkspaceDiffStatus::Unknown,
                            },
                        })
                        .collect(),
                },
            },
        })
    }

    /// Commits current changes in a workspace checkout, verified against its recorded branch
    /// when one is persisted (an isolated task worktree), or trusted as-is when none is (a
    /// project's main checkout).
    pub fn commit_changes(
        &self,
        request: CommitWorkspaceChangesRequest,
    ) -> Result<CommitWorkspaceChangesResponse, BackendError> {
        let workspace_id = WorkspaceId::new(request.workspace_id.clone());
        let workspace = self.load_workspace(&workspace_id)?;
        // Shared use lease: see get_diff; commits must not lose the checkout mid-write.
        let _worktree_use = self.git_cleanup.shared_worktree_use(workspace_id.as_ref());
        let (repository_root, worktree_path) = self.worktree_context(&workspace, &workspace_id)?;
        let _admission = self.admit_git_write(&worktree_path, &workspace_id, "commit")?;
        CommitWorkspaceChangesHandler::new(
            SqliteWorktreeRepository::new(self.pool.clone()),
            GitWorkspaceGitWriter::new(repository_root),
            worktree_path,
        )
        .handle(request)
        .map_err(BackendError::from)
    }

    /// Pushes one workspace checkout's branch, verified when its `Worktree` row is recorded.
    pub fn push_branch(
        &self,
        request: PushWorkspaceBranchRequest,
    ) -> Result<PushWorkspaceBranchResponse, BackendError> {
        let workspace_id = WorkspaceId::new(request.workspace_id.clone());
        let workspace = self.load_workspace(&workspace_id)?;
        // Shared use lease: see get_diff; pushes read the checkout's branch state.
        let _worktree_use = self.git_cleanup.shared_worktree_use(workspace_id.as_ref());
        let (repository_root, worktree_path) = self.worktree_context(&workspace, &workspace_id)?;
        PushWorkspaceBranchHandler::new(
            SqliteWorktreeRepository::new(self.pool.clone()),
            GitWorkspaceGitWriter::new(repository_root),
            worktree_path,
        )
        .handle(request)
        .map_err(BackendError::from)
    }

    /// Reads structured per-file staging status for one workspace checkout.
    pub fn get_status(
        &self,
        request: GetWorkspaceStatusRequest,
    ) -> Result<GetWorkspaceStatusResponse, BackendError> {
        let workspace_id = WorkspaceId::new(request.workspace_id);
        let workspace = self.load_workspace(&workspace_id)?;
        // Shared use lease: see get_diff; status reads the checkout's index state.
        let _worktree_use = self.git_cleanup.shared_worktree_use(workspace_id.as_ref());
        let (repository_root, worktree_path) = self.worktree_context(&workspace, &workspace_id)?;
        let snapshot = GitWorkspaceDiffReader::new(repository_root)
            .read_workspace_status(&worktree_path)
            .map_err(map_diff_reader_error)?;

        Ok(GetWorkspaceStatusResponse {
            workspace_prefix: snapshot.workspace_prefix,
            entries: snapshot
                .entries
                .into_iter()
                .map(|entry| WorkspaceStatusEntry {
                    path: entry.path,
                    is_staged: entry.is_staged,
                    is_untracked: entry.is_untracked,
                })
                .collect(),
        })
    }

    /// Stages the requested paths in one workspace checkout, verified against its recorded
    /// branch when one is persisted (an isolated task worktree), or trusted as-is when none is.
    pub fn stage_changes(
        &self,
        request: StageWorkspaceChangesRequest,
    ) -> Result<StageWorkspaceChangesResponse, BackendError> {
        let workspace_id = WorkspaceId::new(request.workspace_id.clone());
        let workspace = self.load_workspace(&workspace_id)?;
        // Shared use lease: see get_diff; staging mutates the checkout's index.
        let _worktree_use = self.git_cleanup.shared_worktree_use(workspace_id.as_ref());
        let (repository_root, worktree_path) = self.worktree_context(&workspace, &workspace_id)?;
        let _admission = self.admit_git_write(&worktree_path, &workspace_id, "stage")?;
        StageWorkspaceChangesHandler::new(
            SqliteWorktreeRepository::new(self.pool.clone()),
            GitWorkspaceGitWriter::new(repository_root),
            worktree_path,
        )
        .handle(request)
        .map_err(BackendError::from)
    }

    /// Unstages the requested paths in one workspace checkout, verified against its recorded
    /// branch when one is persisted (an isolated task worktree), or trusted as-is when none is.
    pub fn unstage_changes(
        &self,
        request: UnstageWorkspaceChangesRequest,
    ) -> Result<UnstageWorkspaceChangesResponse, BackendError> {
        let workspace_id = WorkspaceId::new(request.workspace_id.clone());
        let workspace = self.load_workspace(&workspace_id)?;
        // Shared use lease: see get_diff; unstaging mutates the checkout's index.
        let _worktree_use = self.git_cleanup.shared_worktree_use(workspace_id.as_ref());
        let (repository_root, worktree_path) = self.worktree_context(&workspace, &workspace_id)?;
        let _admission = self.admit_git_write(&worktree_path, &workspace_id, "unstage")?;
        UnstageWorkspaceChangesHandler::new(
            SqliteWorktreeRepository::new(self.pool.clone()),
            GitWorkspaceGitWriter::new(repository_root),
            worktree_path,
        )
        .handle(request)
        .map_err(BackendError::from)
    }

    /// Reserves the physical checkout before any index or commit mutation.
    fn admit_git_write(
        &self,
        path: &Path,
        workspace: &WorkspaceId,
        operation: &str,
    ) -> Result<crate::worktree_admission::SharedTicket, BackendError> {
        use crate::worktree_admission::{Holder, WorktreeRegion};

        let region = WorktreeRegion::resolve_shared(path).map_err(|error| {
            BackendError::internal("cannot verify Git checkout identity", error)
        })?;
        self.git_cleanup
            .admission()
            .try_shared(
                region,
                Holder {
                    kind: "git",
                    id: workspace.to_string(),
                    name: operation.to_owned(),
                    status: "running",
                },
            )
            .map_err(BackendError::from)
    }

    /// Loads one visible workspace while keeping storage diagnostics behind the backend contract.
    fn load_workspace(&self, workspace_id: &WorkspaceId) -> Result<Workspace, BackendError> {
        SqliteWorkspaceRepository::new(self.pool.clone())
            .find_workspace(workspace_id)
            .map_err(workspace_diff_internal)?
            .ok_or_else(crate::task::workspace_unavailable)
    }

    /// Resolves a workspace's repository from its project's main workspace location.
    fn load_repository_root(&self, workspace: &Workspace) -> Result<PathBuf, BackendError> {
        let main_workspace = SqliteWorkspaceRepository::new(self.pool.clone())
            .find_main_workspace(&workspace.project_id)
            .map_err(workspace_diff_internal)?
            .ok_or_else(|| {
                BackendError::new(
                    ErrorClassification::NotFound,
                    PublicError::ProjectNotFound(EmptyErrorParams {}),
                    "project not found",
                )
            })?;
        crate::task::local_project_root(main_workspace.location, &self.relative_path_base)
    }

    /// Resolves the repository and checkout directory every Git review operation needs, refusing
    /// a checkout directory that Git does not manage. The one place that enforces "Git review
    /// needs a work tree".
    fn worktree_context(
        &self,
        workspace: &Workspace,
        workspace_id: &WorkspaceId,
    ) -> Result<(PathBuf, PathBuf), BackendError> {
        let repository_root = self.load_repository_root(workspace)?;
        let cwd = resolve_workspace_cwd(&self.pool, workspace_id, &self.relative_path_base)?;
        require_workspace_git(&cwd)?;
        Ok((repository_root, cwd))
    }

    /// Returns the baseline commit recorded for this workspace's `Worktree` row, when one exists.
    fn recorded_baseline(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<Option<String>, BackendError> {
        Ok(SqliteWorktreeRepository::new(self.pool.clone())
            .find_worktree(workspace_id)
            .map_err(workspace_diff_internal)?
            .and_then(|worktree| worktree.baseline.commit_id().map(str::to_string)))
    }
}

/// Probes every listed Workspace's directory, a bounded number at a time.
///
/// Each probe of a present local directory starts one Git process. A project with many task
/// worktrees would otherwise pay for them one after another on every list, which is noticeable
/// where process start-up is slow (Windows).
fn probe_directories(
    workspaces: &[Workspace],
    relative_path_base: &Path,
    git_cleanup: &crate::git_cleanup::GitCleanupHandle,
) -> Vec<WorkspaceDirectory> {
    const PARALLEL_PROBES: usize = 8;
    workspaces
        .chunks(PARALLEL_PROBES)
        .flat_map(|chunk| {
            // A lone probe needs no fan-out; running it inline also keeps thread-scoped tracing
            // subscribers attached in tests, as `git_cleanup` does for a single repository group.
            if let [workspace] = chunk {
                return vec![probe_directory(workspace, relative_path_base, git_cleanup)];
            }
            std::thread::scope(|scope| {
                // Collecting first starts every probe in the chunk before the first join; a lazy
                // chain would start and join them one at a time.
                #[allow(clippy::needless_collect)]
                let probes: Vec<_> = chunk
                    .iter()
                    .map(|workspace| {
                        scope.spawn(|| probe_directory(workspace, relative_path_base, git_cleanup))
                    })
                    .collect();
                probes
                    .into_iter()
                    .map(|probe| {
                        probe
                            .join()
                            .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect()
}

/// Probes the directory behind one Workspace at list time.
///
/// Shares the probe cwd resolution uses, so a workspace reported `Present` is exactly one that
/// session start and model discovery can resolve, and a `Missing` path is the one they would
/// refuse. A present directory also carries the Git capability the review operations check.
///
/// The Git probe starts a process inside the checkout, which on Windows can keep cleanup from
/// removing the directory, so it holds the shared worktree-use lease like every other checkout
/// reader. It only tries the lease: a list must never wait on a removal, and a checkout being
/// cleaned up has no capability worth reporting, so it is `Unknown` instead.
fn probe_directory(
    workspace: &Workspace,
    relative_path_base: &Path,
    git_cleanup: &crate::git_cleanup::GitCleanupHandle,
) -> WorkspaceDirectory {
    match &workspace.location {
        WorkspaceLocation::LocalFilesystem { path } => {
            match probe_local_directory(PathBuf::from(path), relative_path_base) {
                LocalDirectory::Present(directory) => WorkspaceDirectory::Present {
                    git: match git_cleanup.try_shared_worktree_use(workspace.id.as_ref()) {
                        Some(_worktree_use) => probe_workspace_git(&directory),
                        None => WorkspaceGit::Unknown,
                    },
                },
                LocalDirectory::Missing(resolved) => WorkspaceDirectory::Missing {
                    path: resolved.to_string_lossy().into_owned(),
                },
            }
        }
        WorkspaceLocation::Ssh {
            connection_id,
            path,
        } => WorkspaceDirectory::Ssh {
            connection_id: connection_id.to_string(),
            path: path.to_string(),
        },
        WorkspaceLocation::RemoteTarget { .. } => WorkspaceDirectory::Remote,
    }
}

/// Maps the public Git layer selector into the application diff reader vocabulary.
fn map_diff_scope(scope: WorkspaceDiffScope) -> ReadWorkspaceDiffScope {
    match scope {
        WorkspaceDiffScope::Branch => ReadWorkspaceDiffScope::Branch,
        WorkspaceDiffScope::Unstaged => ReadWorkspaceDiffScope::Unstaged,
        WorkspaceDiffScope::Staged => ReadWorkspaceDiffScope::Staged,
        WorkspaceDiffScope::Committed => ReadWorkspaceDiffScope::Committed,
    }
}

/// Reports whether a scope compares against a fixed baseline commit.
fn scope_requires_baseline(scope: ReadWorkspaceDiffScope) -> bool {
    matches!(
        scope,
        ReadWorkspaceDiffScope::Branch | ReadWorkspaceDiffScope::Committed
    )
}

/// Builds the public error for a `Branch`/`Committed` request with no recorded baseline.
fn baseline_unavailable() -> BackendError {
    BackendError::new(
        ErrorClassification::Conflict,
        PublicError::WorkspaceDiffBaselineUnavailable(EmptyErrorParams {}),
        "workspace diff baseline is unavailable",
    )
}

/// Preserves the public size limit while hiding Git execution diagnostics.
fn map_diff_reader_error(error: WorkspaceDiffReaderError) -> BackendError {
    match error {
        WorkspaceDiffReaderError::InvalidPreviewPath => BackendError::new(
            ErrorClassification::InvalidRequest,
            PublicError::InvalidRequest(EmptyErrorParams {}),
            "workspace diff preview path is invalid",
        ),
        WorkspaceDiffReaderError::TooLarge { .. } => BackendError::new(
            ErrorClassification::PayloadTooLarge,
            PublicError::WorkspaceDiffTooLarge(EmptyErrorParams {}),
            "workspace diff exceeds the response limit",
        ),
        WorkspaceDiffReaderError::OperationFailed(source) => {
            BackendError::internal_boxed("workspace diff operation failed", source)
        }
    }
}

/// Retains repository diagnostics while exposing only the transport-neutral internal error.
fn workspace_diff_internal(source: impl std::error::Error + Send + Sync + 'static) -> BackendError {
    BackendError::internal("workspace diff operation failed", source)
}

#[cfg(test)]
mod tests {
    use crate::{Backend, BackendPaths};
    use ora_contracts::{
        CommitWorkspaceChangesRequest, CreateProjectRequest, CreateTaskRequest, EmptyErrorParams,
        GetWorkspaceDiffRequest, GetWorkspaceStatusRequest, ListWorkspacesRequest, PublicError,
        PushWorkspaceBranchRequest, StageWorkspaceChangesRequest, UnstageWorkspaceChangesRequest,
        Workspace, WorkspaceDiffScope, WorkspaceDirectory, WorkspaceGit, WorkspaceKind,
        WorkspaceLifecycle,
    };
    use ora_test_support::GitTestScaffold;
    use pretty_assertions::assert_eq;
    use std::fs;
    use std::path::Path;
    use tempfile::TempDir;

    /// Verifies isolated task edits are read from the exact cwd resolved for the agent session.
    #[test]
    fn captures_agent_changes_from_worktree_tasks() {
        let temporary = TempDir::new().expect("create temporary backend directory");
        let scaffold = GitTestScaffold::new("backend-workspace-diff-worktree")
            .expect("create Git test scaffold");
        scaffold
            .write_file(scaffold.repo_path(), "README.md", "ora backend test\n")
            .expect("write repository seed file");
        scaffold
            .stage_all_and_commit("initial")
            .expect("create repository seed commit");
        let repository_root = scaffold.repo_path();
        let backend = open_backend(&temporary);
        let project_id = create_project(&backend, &repository_root);
        let task = backend
            .tasks()
            .create(CreateTaskRequest {
                project_id,
                title: "Isolated task".to_string(),
                base_branch: Some("main".to_string()),
            })
            .expect("create worktree task")
            .task;
        let agent_cwd = backend
            .workspaces()
            .resolve_task_cwd(&task.id)
            .expect("resolve agent cwd");

        fs::write(agent_cwd.join("agent-change.txt"), "captured\n")
            .expect("write agent worktree change");

        let response = backend
            .workspaces()
            .get_diff(GetWorkspaceDiffRequest {
                workspace_id: task.workspace_id,
                scope: WorkspaceDiffScope::Branch,
                selection: ora_contracts::WorkspaceDiffSelection::Patch,
            })
            .expect("read worktree workspace diff");

        let ora_contracts::WorkspaceDiffContent::Patch { patch, .. } = response.content else {
            panic!("expected aggregate patch");
        };
        assert!(patch.contains("agent-change.txt"));
        assert!(patch.contains("+captured"));
    }

    /// Verifies a project's main checkout (no task, no `Worktree` row) can be diffed, committed,
    /// and pushed directly by its main workspace id — the surface the review panel's "变更"
    /// button now serves for a plain project as well as a task.
    #[test]
    fn reads_commits_and_pushes_a_project_main_checkout_without_a_task() {
        let temporary = TempDir::new().expect("create temporary backend directory");
        let scaffold = GitTestScaffold::new("backend-workspace-diff-project")
            .expect("create Git test scaffold");
        scaffold
            .write_file(scaffold.repo_path(), "README.md", "ora backend test\n")
            .expect("write repository seed file");
        scaffold
            .stage_all_and_commit("initial")
            .expect("create repository seed commit");
        // A local bare remote lets the push assertion exercise the real `git push` path
        // without any network access.
        let remote_path = scaffold.sandbox_root().join("remote.git");
        fs::create_dir_all(&remote_path).expect("create bare remote directory");
        scaffold
            .run_git_in(&remote_path, ["init", "--bare"])
            .expect("initialize bare remote");
        scaffold
            .run_git(["remote", "add", "origin", &remote_path.to_string_lossy()])
            .expect("register bare remote as origin");

        let backend = open_backend(&temporary);
        let project_id = create_project(&backend, scaffold.repo_path());
        let main_workspace_id = backend
            .workspaces()
            .list(ListWorkspacesRequest {})
            .expect("list workspaces")
            .workspaces
            .into_iter()
            .find(|workspace| workspace.project_id == project_id)
            .expect("project has a main workspace")
            .id;

        fs::write(
            scaffold.repo_path().join("project-change.txt"),
            "captured\n",
        )
        .expect("write main checkout change");

        let diff = backend
            .workspaces()
            .get_diff(GetWorkspaceDiffRequest {
                workspace_id: main_workspace_id.clone(),
                scope: WorkspaceDiffScope::Unstaged,
                selection: ora_contracts::WorkspaceDiffSelection::Patch,
            })
            .expect("read main checkout diff");
        assert_eq!(diff.base_commit_id, None);
        let ora_contracts::WorkspaceDiffContent::Patch {
            patch,
            context_limited: false,
        } = diff.content
        else {
            panic!("expected full aggregate patch");
        };
        assert!(patch.contains("project-change.txt"));

        let list = backend
            .workspaces()
            .get_diff(GetWorkspaceDiffRequest {
                workspace_id: main_workspace_id.clone(),
                scope: WorkspaceDiffScope::Unstaged,
                selection: ora_contracts::WorkspaceDiffSelection::Files,
            })
            .expect("list changed paths in the main checkout");
        assert_eq!(
            list,
            ora_contracts::GetWorkspaceDiffResponse {
                base_commit_id: None,
                head_commit_id: diff.head_commit_id.clone(),
                content: ora_contracts::WorkspaceDiffContent::Files {
                    files: vec![ora_contracts::WorkspaceDiffFile {
                        path: "project-change.txt".into(),
                        old_path: None,
                        status: ora_contracts::WorkspaceDiffStatus::Added,
                    }],
                },
            }
        );
        let file = backend
            .workspaces()
            .get_diff(GetWorkspaceDiffRequest {
                workspace_id: main_workspace_id.clone(),
                scope: WorkspaceDiffScope::Unstaged,
                selection: ora_contracts::WorkspaceDiffSelection::File {
                    path: "project-change.txt".into(),
                    old_path: None,
                },
            })
            .expect("read one changed file in the main checkout");
        assert_eq!(
            file,
            ora_contracts::GetWorkspaceDiffResponse {
                base_commit_id: diff.base_commit_id,
                head_commit_id: diff.head_commit_id,
                content: ora_contracts::WorkspaceDiffContent::File { patch },
            }
        );

        for (path, old_path) in [("", None), ("project-change.txt", Some("/"))] {
            let error = backend
                .workspaces()
                .get_diff(GetWorkspaceDiffRequest {
                    workspace_id: main_workspace_id.clone(),
                    scope: WorkspaceDiffScope::Unstaged,
                    selection: ora_contracts::WorkspaceDiffSelection::File {
                        path: path.into(),
                        old_path: old_path.map(str::to_owned),
                    },
                })
                .unwrap_err();
            assert_eq!(
                error.classification(),
                crate::error::ErrorClassification::InvalidRequest
            );
            assert_eq!(
                error.public_error(),
                &PublicError::InvalidRequest(EmptyErrorParams {})
            );
        }

        backend
            .workspaces()
            .stage_changes(StageWorkspaceChangesRequest {
                workspace_id: main_workspace_id.clone(),
                paths: vec![],
            })
            .expect("stage main checkout change");

        backend
            .workspaces()
            .commit_changes(CommitWorkspaceChangesRequest {
                workspace_id: main_workspace_id.clone(),
                message: "project change".to_string(),
            })
            .expect("commit main checkout change");

        backend
            .workspaces()
            .push_branch(PushWorkspaceBranchRequest {
                workspace_id: main_workspace_id,
            })
            .expect("push main checkout branch");
    }

    /// Verifies the `Branch` scope, which requires a recorded baseline, is rejected for a
    /// workspace with no `Worktree` row instead of silently diffing against nothing.
    #[test]
    fn rejects_branch_scope_for_a_workspace_with_no_recorded_baseline() {
        let temporary = TempDir::new().expect("create temporary backend directory");
        let scaffold = GitTestScaffold::new("backend-workspace-diff-no-baseline")
            .expect("create Git test scaffold");
        scaffold
            .write_file(scaffold.repo_path(), "README.md", "ora backend test\n")
            .expect("write repository seed file");
        scaffold
            .stage_all_and_commit("initial")
            .expect("create repository seed commit");
        let backend = open_backend(&temporary);
        let project_id = create_project(&backend, scaffold.repo_path());
        let main_workspace_id = backend
            .workspaces()
            .list(ListWorkspacesRequest {})
            .expect("list workspaces")
            .workspaces
            .into_iter()
            .find(|workspace| workspace.project_id == project_id)
            .expect("project has a main workspace")
            .id;

        let error = backend
            .workspaces()
            .get_diff(GetWorkspaceDiffRequest {
                workspace_id: main_workspace_id,
                scope: WorkspaceDiffScope::Branch,
                selection: ora_contracts::WorkspaceDiffSelection::Patch,
            })
            .expect_err("branch scope requires a baseline no main checkout has");

        assert_eq!(
            error.public_error().clone(),
            PublicError::WorkspaceDiffBaselineUnavailable(EmptyErrorParams {})
        );
    }

    /// Verifies oversized context is compacted through the normal workspace operation.
    #[test]
    fn keeps_large_context_in_the_workspace_diff_operation() {
        let temporary = TempDir::new().expect("create temporary backend directory");
        let scaffold = GitTestScaffold::new("backend-workspace-compact-diff")
            .expect("create Git test scaffold");
        let root = scaffold.repo_path();
        let context = "unchanged content\n".repeat(650_000);
        scaffold
            .write_file(root, "large.txt", &format!("before\n{context}"))
            .unwrap();
        scaffold
            .write_file(root, "another.txt", &format!("before\n{context}"))
            .unwrap();
        scaffold.stage_all_and_commit("initial").unwrap();
        scaffold
            .write_file(root, "large.txt", &format!("after\n{context}"))
            .unwrap();
        let backend = open_backend(&temporary);
        let project_id = create_project(&backend, root);
        let workspace_id = backend
            .workspaces()
            .list(ListWorkspacesRequest {})
            .unwrap()
            .workspaces
            .into_iter()
            .find(|workspace| workspace.project_id == project_id)
            .unwrap()
            .id;

        let request = GetWorkspaceDiffRequest {
            workspace_id,
            scope: WorkspaceDiffScope::Unstaged,
            selection: ora_contracts::WorkspaceDiffSelection::Patch,
        };
        let full = backend.workspaces().get_diff(request.clone()).unwrap();
        let ora_contracts::WorkspaceDiffContent::Patch {
            patch,
            context_limited: false,
        } = full.content
        else {
            panic!("expected full aggregate patch");
        };
        assert!(patch.len() > 10 * 1024 * 1024);

        scaffold
            .write_file(root, "another.txt", &format!("also changed\n{context}"))
            .unwrap();
        let diff = backend
            .workspaces()
            .get_diff(request)
            .expect("read compact aggregate through the normal operation");
        let ora_contracts::WorkspaceDiffContent::Patch {
            patch,
            context_limited: true,
        } = diff.content
        else {
            panic!("expected compact aggregate patch");
        };
        assert!(patch.contains("+also changed"));
        assert!(patch.len() < 1_024 && patch.contains("+after"));
    }

    /// Verifies status, per-file staging, unstage, and commit-only-staged behavior end to end.
    #[test]
    fn stages_reads_status_and_commits_only_staged_changes() {
        let temporary = TempDir::new().expect("create temporary backend directory");
        let scaffold = GitTestScaffold::new("backend-workspace-diff-staging")
            .expect("create Git test scaffold");
        scaffold
            .write_file(scaffold.repo_path(), "README.md", "seed\n")
            .expect("write repository seed file");
        scaffold
            .stage_all_and_commit("initial")
            .expect("create repository seed commit");
        let backend = open_backend(&temporary);
        let project_id = create_project(&backend, scaffold.repo_path());
        let main_workspace_id = backend
            .workspaces()
            .list(ListWorkspacesRequest {})
            .expect("list workspaces")
            .workspaces
            .into_iter()
            .find(|workspace| workspace.project_id == project_id)
            .expect("project has a main workspace")
            .id;

        fs::write(scaffold.repo_path().join("a.txt"), "a\n").expect("write a");
        fs::write(scaffold.repo_path().join("b.txt"), "b\n").expect("write b");

        let status = backend
            .workspaces()
            .get_status(GetWorkspaceStatusRequest {
                workspace_id: main_workspace_id.clone(),
            })
            .expect("read initial staging status");
        assert!(status.entries.iter().all(|entry| !entry.is_staged));

        backend
            .workspaces()
            .stage_changes(StageWorkspaceChangesRequest {
                workspace_id: main_workspace_id.clone(),
                paths: vec!["a.txt".to_string(), "b.txt".to_string()],
            })
            .expect("stage both files");
        backend
            .workspaces()
            .unstage_changes(UnstageWorkspaceChangesRequest {
                workspace_id: main_workspace_id.clone(),
                paths: vec!["b.txt".to_string()],
            })
            .expect("unstage b.txt only");

        let status = backend
            .workspaces()
            .get_status(GetWorkspaceStatusRequest {
                workspace_id: main_workspace_id.clone(),
            })
            .expect("read staging status");
        let staged: Vec<_> = status
            .entries
            .iter()
            .filter(|entry| entry.is_staged)
            .map(|entry| entry.path.as_str())
            .collect();
        assert_eq!(staged, vec!["a.txt"]);

        backend
            .workspaces()
            .commit_changes(CommitWorkspaceChangesRequest {
                workspace_id: main_workspace_id.clone(),
                message: "commit a".to_string(),
            })
            .expect("commit only the staged a.txt");

        let unstaged = backend
            .workspaces()
            .get_diff(GetWorkspaceDiffRequest {
                workspace_id: main_workspace_id.clone(),
                scope: WorkspaceDiffScope::Unstaged,
                selection: ora_contracts::WorkspaceDiffSelection::Patch,
            })
            .expect("read unstaged diff");
        let ora_contracts::WorkspaceDiffContent::Patch { patch, .. } = unstaged.content else {
            panic!("expected aggregate patch");
        };
        assert!(patch.contains("b.txt"));
        assert!(!patch.contains("a.txt"));
    }

    /// Verifies a project folder deleted behind Ora's back is reported as missing on the next
    /// list, and as present again once it returns, so clients can explain why nothing works.
    #[test]
    fn reports_a_deleted_project_folder_as_missing_until_it_returns() {
        let temporary = TempDir::new().expect("create temporary backend directory");
        let project_root = temporary.path().join("project");
        fs::create_dir_all(&project_root).expect("create project folder");
        let backend = open_backend(&temporary);
        let project_id = create_project(&backend, &project_root);
        let main_workspace = |backend: &Backend| {
            backend
                .workspaces()
                .list(ListWorkspacesRequest {})
                .expect("list workspaces")
                .workspaces
                .into_iter()
                .find(|workspace| workspace.project_id == project_id)
                .expect("project has a main workspace")
        };
        let present = main_workspace(&backend);
        assert_eq!(
            present,
            Workspace {
                id: present.id.clone(),
                project_id: project_id.clone(),
                kind: WorkspaceKind::Main,
                lifecycle: WorkspaceLifecycle::Active,
                directory: WorkspaceDirectory::Present {
                    git: WorkspaceGit::NotRepository,
                },
            }
        );

        fs::remove_dir_all(&project_root).expect("delete project folder");
        assert_eq!(
            main_workspace(&backend),
            Workspace {
                directory: WorkspaceDirectory::Missing {
                    path: project_root.to_string_lossy().into_owned(),
                },
                ..present.clone()
            }
        );

        fs::create_dir_all(&project_root).expect("restore project folder");
        assert_eq!(main_workspace(&backend), present);
    }

    /// Opens one isolated backend whose worktrees stay inside the test fixture.
    fn open_backend(temporary: &TempDir) -> Backend {
        ora_logging::initialize_test_clock();
        Backend::open(BackendPaths {
            app_data_directory: temporary.path().to_path_buf(),
            home_directory: temporary.path().to_path_buf(),
            deno_path: std::path::PathBuf::from("deno"),
            relative_path_base: temporary.path().to_path_buf(),
            timezone: chrono_tz::UTC,
        })
        .expect("open shared backend")
    }

    /// Persists a project pointing at the initialized repository fixture.
    fn create_project(backend: &Backend, repository_root: &Path) -> String {
        backend
            .projects()
            .create(CreateProjectRequest {
                name: "Ora".to_string(),
                main_workspace_path: repository_root.to_string_lossy().into_owned(),
            })
            .expect("create project")
            .project
            .id
    }
}
