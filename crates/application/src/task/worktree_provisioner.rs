use super::{
    CreateTaskWorktreeRequest, CreateTaskWorktreeResponse, DeleteTaskWorktreeRequest,
    TaskWorktreeDeletionMode, TaskWorktreeProvisioner, TaskWorktreeProvisionerError,
};
use gitlancer::git::base_branch::ResolveWorktreeBaseCommitRequest;
use gitlancer::git::branch::{ListBranchesRequest, ResolveCurrentBranchRequest};
use gitlancer::git::worktree::{
    CreateWorktreeRequest as GitCreateWorktreeRequest,
    DeleteWorktreeRequest as GitDeleteWorktreeRequest, ResolveWorktreeByBranchRequest,
    WorktreeDeletionMode as GitWorktreeDeletionMode,
};
use gitlancer::{
    BranchName, CliGitRunner, DomainError, Git, GitlancerError, RepoRoot, Repository, WorktreeRoot,
};
use std::fs;
use std::path::{Path, PathBuf};

/// Provisions and removes application-owned task worktrees through the shared Git runtime.
#[derive(Clone, Debug)]
pub struct GitTaskWorktreeProvisioner {
    git: Git<CliGitRunner>,
    repository: Repository,
}

impl GitTaskWorktreeProvisioner {
    /// Builds a Git-backed task worktree provisioner for one configured project repository.
    pub fn new(project_root: PathBuf) -> Self {
        Self {
            git: Git::new(CliGitRunner),
            repository: Repository::new(RepoRoot::new(project_root)),
        }
    }

    /// Reads linked branch checkouts once, excluding the main checkout and detached trees.
    pub fn linked_checkout_paths(
        &self,
    ) -> Result<std::collections::HashMap<String, PathBuf>, TaskWorktreeProvisionerError> {
        self.git
            .list_worktrees(gitlancer::git::repository::ListWorktreesRequest {
                repository: &self.repository,
            })
            .map(|response| {
                response
                    .worktrees
                    .into_iter()
                    .filter(|tree| matches!(tree.kind(), gitlancer::WorktreeKind::Linked { .. }))
                    .filter_map(|tree| {
                        Some((
                            tree.branch_name()?.as_str().to_owned(),
                            tree.worktree_root().as_path().to_owned(),
                        ))
                    })
                    .collect()
            })
            .map_err(|source| {
                TaskWorktreeProvisionerError::operation_failed(
                    "failed to list registered checkouts",
                    source,
                )
            })
    }

    /// Resolves the repository's current HEAD branch, or `None` when HEAD is detached. The result is
    /// a plain branch name so callers that fall back to a runtime probe never have to parse git output.
    pub fn resolve_default_branch(&self) -> Result<Option<String>, TaskWorktreeProvisionerError> {
        self.git
            .resolve_current_branch(ResolveCurrentBranchRequest {
                repository: &self.repository,
            })
            .map(|response| response.branch.map(|branch| branch.as_str().to_string()))
            .map_err(|source| {
                TaskWorktreeProvisionerError::operation_failed(
                    "failed to resolve current branch",
                    source,
                )
            })
    }
}

impl TaskWorktreeProvisioner for GitTaskWorktreeProvisioner {
    /// Rejects ordinary directories before any branch or worktree mutation is attempted.
    fn validate_repository(&self) -> Result<(), TaskWorktreeProvisionerError> {
        self.git
            .discover_repository(self.repository.root().clone())
            .map(|_| ())
            .map_err(|error| match error {
                GitlancerError::Domain(DomainError::NotARepository(_)) => {
                    TaskWorktreeProvisionerError::NotARepository
                }
                source => TaskWorktreeProvisionerError::operation_failed(
                    "failed to validate project repository",
                    source,
                ),
            })
    }

    /// Checks local refs so orphaned task branches also participate in id collision avoidance.
    fn task_branch_exists(&self, branch_name: &str) -> Result<bool, TaskWorktreeProvisionerError> {
        self.git
            .list_branches(ListBranchesRequest {
                repository: &self.repository,
            })
            .map(|response| {
                response
                    .branches
                    .iter()
                    .any(|branch| branch.as_str() == branch_name)
            })
            .map_err(|source| {
                TaskWorktreeProvisionerError::operation_failed(
                    "failed to inspect task branches",
                    source,
                )
            })
    }

    /// Creates one linked worktree while keeping Git-specific diagnostics inside the application.
    fn create_task_worktree(
        &self,
        request: CreateTaskWorktreeRequest,
    ) -> Result<CreateTaskWorktreeResponse, TaskWorktreeProvisionerError> {
        let base_reference_name = BranchName::new(request.base_reference_name);
        let base_commit_id = self
            .git
            .resolve_worktree_base_commit(ResolveWorktreeBaseCommitRequest {
                repository: &self.repository,
                reference_name: &base_reference_name,
            })
            .map_err(|error| match error {
                GitlancerError::Domain(DomainError::BranchNotFound { branch, .. }) => {
                    TaskWorktreeProvisionerError::BaseBranchNotFound {
                        branch_name: branch,
                    }
                }
                source => TaskWorktreeProvisionerError::operation_failed(
                    "failed to resolve task worktree base branch",
                    source,
                ),
            })?
            .commit_id;
        create_parent_directory(&request.worktree_path)?;
        self.git
            .create_worktree(GitCreateWorktreeRequest {
                repository: &self.repository,
                worktree_root: WorktreeRoot::new(&request.worktree_path),
                branch_name: BranchName::new(request.branch_name),
                base_commit_id,
            })
            .map(|response| CreateTaskWorktreeResponse {
                base_commit_id: response.head_commit_id.as_str().to_string(),
            })
            .map_err(|source| {
                TaskWorktreeProvisionerError::operation_failed(
                    "failed to create task worktree",
                    source,
                )
            })
    }

    /// Resolves and deletes one linked worktree through Git's authoritative branch metadata.
    fn delete_task_worktree(
        &self,
        request: DeleteTaskWorktreeRequest,
    ) -> Result<(), TaskWorktreeProvisionerError> {
        let worktree = self
            .git
            .resolve_worktree_by_branch(ResolveWorktreeByBranchRequest {
                repository: &self.repository,
                branch_name: &request.branch_name,
            })
            .map_err(|source| {
                TaskWorktreeProvisionerError::operation_failed(
                    "failed to resolve task worktree",
                    source,
                )
            })?;
        let mode = match request.mode {
            TaskWorktreeDeletionMode::Force => GitWorktreeDeletionMode::Force,
        };

        self.git
            .delete_worktree(GitDeleteWorktreeRequest {
                repository: &self.repository,
                worktree: &worktree,
                mode,
            })
            .map(|_| ())
            .map_err(|source| {
                TaskWorktreeProvisionerError::operation_failed(
                    "failed to delete task worktree",
                    source,
                )
            })
    }
}

/// Creates the parent eagerly because Git expects the worktree path's ancestor to exist.
fn create_parent_directory(worktree_path: &Path) -> Result<(), TaskWorktreeProvisionerError> {
    match worktree_path.parent() {
        Some(parent_directory) => fs::create_dir_all(parent_directory).map_err(|source| {
            TaskWorktreeProvisionerError::operation_failed(
                "failed to create task worktree parent directory",
                source,
            )
        }),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::{GitTaskWorktreeProvisioner, TaskWorktreeProvisioner};
    use crate::TaskWorktreeProvisionerError;
    use std::fs;
    use uuid::Uuid;

    #[test]
    fn rejects_an_existing_directory_that_is_not_a_git_repository() {
        let directory = std::env::temp_dir().join(format!("ora-non-git-{}", Uuid::new_v4()));
        fs::create_dir_all(&directory).expect("create non-Git test directory");
        let provisioner = GitTaskWorktreeProvisioner::new(directory.clone());

        assert!(matches!(
            provisioner.validate_repository(),
            Err(TaskWorktreeProvisionerError::NotARepository)
        ));

        fs::remove_dir_all(directory).expect("remove non-Git test directory");
    }
}
