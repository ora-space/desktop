use super::ports::{
    ReadWorkspaceDiffRequest, ReadWorkspaceDiffScope, ReadWorkspaceDiffSelection,
    WorkspaceDiffContent, WorkspaceDiffFile, WorkspaceDiffReader, WorkspaceDiffReaderError,
    WorkspaceDiffSnapshot, WorkspaceDiffStatus, WorkspaceStatusFile, WorkspaceStatusSnapshot,
};
use gitlancer::git::diff::{DiffRequest, DiffScope};
use gitlancer::git::status::StatusEntriesRequest;
use gitlancer::git::worktree::FindWorktreeRequest;
use gitlancer::{CliGitRunner, CommitId, Git, RepoRoot, Repository};
use ora_utils::path::canonicalize_longest_existing_prefix;
use std::path::Path;
use std::path::PathBuf;

/// Reads workspace-scoped unified diffs through the shared Gitlancer runtime.
#[derive(Clone, Debug)]
pub struct GitWorkspaceDiffReader {
    git: Git<CliGitRunner>,
    repository: Repository,
}

impl GitWorkspaceDiffReader {
    /// Builds a Git-backed reader for one configured project repository.
    pub fn new(project_root: PathBuf) -> Self {
        Self {
            git: Git::new(CliGitRunner),
            repository: Repository::new(RepoRoot::new(project_root)),
        }
    }
}

impl WorkspaceDiffReader for GitWorkspaceDiffReader {
    /// Resolves the backend-owned worktree before computing its diff against the given baseline.
    fn read_workspace_diff(
        &self,
        request: ReadWorkspaceDiffRequest,
    ) -> Result<WorkspaceDiffSnapshot, WorkspaceDiffReaderError> {
        let worktree = self
            .git
            .find_worktree(FindWorktreeRequest {
                repository: &self.repository,
                candidate_path: &request.worktree_path,
            })
            .map_err(workspace_diff_operation_error)?;
        let base_commit_id = request.base_commit_id.map(CommitId::new);
        let scope = map_diff_scope(request.scope);
        // Defense in depth: `Git::diff` panics if `Branch`/`Committed` reach it without a
        // baseline. The backend rejects that combination before calling this reader, but any
        // other caller (a future adapter, a direct consumer of this crate) must get an error
        // here instead of a crash.
        if base_commit_id.is_none() && scope_requires_baseline(scope) {
            return Err(WorkspaceDiffReaderError::operation_failed(
                std::io::Error::other(
                    "Branch/Committed diff scope requires a recorded baseline commit",
                ),
            ));
        }

        let diff = DiffRequest {
            worktree: &worktree,
            base_commit_id: base_commit_id.as_ref(),
            scope,
        };
        match request.selection {
            ReadWorkspaceDiffSelection::Patch => match self.git.diff(diff.clone()) {
                Err(gitlancer::GitlancerError::DiffTooLarge { .. }) => self
                    .git
                    .diff_compact(diff)
                    .map(|response| WorkspaceDiffSnapshot {
                        head_commit_id: response.head_commit_id.as_str().to_string(),
                        content: WorkspaceDiffContent::Patch {
                            patch: response.patch,
                            context_limited: true,
                        },
                    }),
                result => result.map(|response| WorkspaceDiffSnapshot {
                    head_commit_id: response.head_commit_id.as_str().to_string(),
                    content: WorkspaceDiffContent::Patch {
                        patch: response.patch,
                        context_limited: false,
                    },
                }),
            },
            ReadWorkspaceDiffSelection::File { path, old_path } => self
                .git
                .diff_file(diff, &path, old_path.as_deref())
                .map(|response| WorkspaceDiffSnapshot {
                    head_commit_id: response.head_commit_id.as_str().to_string(),
                    content: WorkspaceDiffContent::File {
                        patch: response.patch,
                    },
                }),
            ReadWorkspaceDiffSelection::Files => {
                self.git
                    .diff_files(diff)
                    .map(|response| WorkspaceDiffSnapshot {
                        head_commit_id: response.head_commit_id.as_str().to_string(),
                        content: WorkspaceDiffContent::Files {
                            files: response
                                .files
                                .into_iter()
                                .map(|file| WorkspaceDiffFile {
                                    path: file.path,
                                    old_path: file.old_path,
                                    status: map_diff_status(&file.status),
                                })
                                .collect(),
                        },
                    })
            }
        }
        .map_err(|error| match error {
            gitlancer::GitlancerError::Domain(gitlancer::DomainError::PathOutsideWorktree {
                ..
            }) => WorkspaceDiffReaderError::InvalidPreviewPath,
            error => workspace_diff_operation_error(error),
        })
    }

    /// Resolves the backend-owned worktree before reading its structured per-file status.
    fn read_workspace_status(
        &self,
        worktree_path: &Path,
    ) -> Result<WorkspaceStatusSnapshot, WorkspaceDiffReaderError> {
        let worktree = self
            .git
            .find_worktree(FindWorktreeRequest {
                repository: &self.repository,
                candidate_path: worktree_path,
            })
            .map_err(workspace_diff_operation_error)?;

        self.git
            .status_entries(StatusEntriesRequest {
                worktree: &worktree,
            })
            .map(|response| WorkspaceStatusSnapshot {
                workspace_prefix: workspace_prefix(
                    worktree_path,
                    worktree.worktree_root().as_path(),
                ),
                entries: response
                    .entries
                    .into_iter()
                    .map(|entry| WorkspaceStatusFile {
                        path: entry.path,
                        is_staged: entry.is_staged,
                        is_untracked: entry.is_untracked,
                    })
                    .collect(),
            })
            .map_err(workspace_diff_operation_error)
    }
}

/// Git reports paths from the checkout root, while chat addresses the project directory.
fn workspace_prefix(cwd: &Path, root: &Path) -> Option<String> {
    let cwd = canonicalize_longest_existing_prefix(cwd);
    let root = canonicalize_longest_existing_prefix(root);
    let relative = cwd.strip_prefix(root).ok()?;
    if relative.as_os_str().is_empty() {
        return None;
    }
    relative
        .iter()
        .map(|part| part.to_str())
        .collect::<Option<Vec<_>>>()
        .map(|parts| parts.join("/"))
}

/// Reports whether a scope compares against a fixed baseline commit.
fn scope_requires_baseline(scope: DiffScope) -> bool {
    matches!(scope, DiffScope::Branch | DiffScope::Committed)
}

/// Maps the application comparison choice into Gitlancer's command vocabulary.
fn map_diff_scope(scope: ReadWorkspaceDiffScope) -> DiffScope {
    match scope {
        ReadWorkspaceDiffScope::Branch => DiffScope::Branch,
        ReadWorkspaceDiffScope::Unstaged => DiffScope::Unstaged,
        ReadWorkspaceDiffScope::Staged => DiffScope::Staged,
        ReadWorkspaceDiffScope::Committed => DiffScope::Committed,
    }
}

/// Converts Git name-status codes, including scored rename and copy records.
fn map_diff_status(status: &str) -> WorkspaceDiffStatus {
    match status.as_bytes().first() {
        Some(b'A') => WorkspaceDiffStatus::Added,
        Some(b'M') => WorkspaceDiffStatus::Modified,
        Some(b'D') => WorkspaceDiffStatus::Deleted,
        Some(b'R') => WorkspaceDiffStatus::Renamed,
        Some(b'C') => WorkspaceDiffStatus::Copied,
        Some(b'T') => WorkspaceDiffStatus::TypeChanged,
        Some(b'U') => WorkspaceDiffStatus::Unmerged,
        _ => WorkspaceDiffStatus::Unknown,
    }
}

/// Hides Git and filesystem diagnostics behind a stable application-port error.
fn workspace_diff_operation_error(error: gitlancer::GitlancerError) -> WorkspaceDiffReaderError {
    match error {
        gitlancer::GitlancerError::DiffTooLarge {
            byte_count,
            max_byte_count,
        } => WorkspaceDiffReaderError::TooLarge {
            byte_count,
            max_byte_count,
        },
        error => WorkspaceDiffReaderError::operation_failed(error),
    }
}

#[cfg(test)]
mod tests {
    use super::{WorkspaceDiffStatus, map_diff_status, workspace_prefix};
    use pretty_assertions::assert_eq;

    #[test]
    fn reports_only_the_project_directory_inside_the_checkout() {
        let root = std::env::current_dir().unwrap();
        assert_eq!(workspace_prefix(&root, &root), None);
        assert_eq!(
            workspace_prefix(&root.join("packages/app"), &root).as_deref(),
            Some("packages/app")
        );
    }

    /// Verifies that every supported Git status keeps its distinct contract value.
    #[test]
    fn maps_git_diff_status_codes() {
        use WorkspaceDiffStatus::*;
        assert_eq!(
            ["A", "M", "D", "R100", "C75", "T", "U", "X", ""].map(map_diff_status),
            [
                Added,
                Modified,
                Deleted,
                Renamed,
                Copied,
                TypeChanged,
                Unmerged,
                Unknown,
                Unknown
            ],
        );
    }
}
