pub mod domain;
pub mod error;
pub mod exec;
pub mod git;
pub mod logging;
pub mod parse;

pub use domain::paths::{GitDir, RepoRelativePath, RepoRoot, WorktreeRoot};
pub use domain::refs::{BranchName, CommitId};
pub use domain::repo::Repository;
pub use domain::worktree::{WorktreeHandle, WorktreeKind};
pub use error::{DomainError, GitExecError, GitlancerError, ParseError};
pub use exec::command::{GitCommand, GitIntent};
pub use exec::env::{GitEnv, clear_repository_overrides};
pub use exec::output::GitOutput;
pub use exec::runner::{CliGitRunner, GitRunner, RecordingGitRunner};
pub use git::Git;
pub use git::checkpoint::{
    ChangeStatus, ChangedPath, ChangedSinceRequest, ChangedSinceResponse, RestoreAllRequest,
    RestoreAllResponse, RestorePathsRequest, RestorePathsResponse, SnapshotWorktreeRequest,
    SnapshotWorktreeResponse,
};
pub use git::config::GlobalIdentity;
pub use logging::GitlancerLogger;
