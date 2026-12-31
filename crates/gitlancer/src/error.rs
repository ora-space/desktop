use std::path::PathBuf;

use thiserror::Error;

/// Represents all public errors returned by the v2 architecture surface.
#[derive(Debug, Error)]
pub enum GitlancerError {
    /// Wraps repository- and worktree-level invariant violations.
    #[error("domain validation failed: {0}")]
    Domain(#[from] DomainError),

    /// Wraps failures produced while invoking the Git CLI.
    #[error("git execution failed: {0}")]
    Exec(#[from] GitExecError),

    /// Wraps failures produced while decoding machine-readable Git output.
    #[error("git output parsing failed: {0}")]
    Parse(#[from] ParseError),

    /// Wraps filesystem failures encountered while reading untracked worktree files.
    #[error("filesystem operation failed: {0}")]
    Io(#[from] std::io::Error),

    /// Preserves the fact that a commit succeeded when its follow-up metadata read failed.
    #[error("commit succeeded but reading commit metadata failed: {source}")]
    CommitMetadataUnavailable {
        #[source]
        source: Box<GitlancerError>,
    },

    /// Returned when a generated patch exceeds the API's bounded response budget.
    #[error("task diff is too large: {byte_count} bytes exceeds {max_byte_count} bytes")]
    DiffTooLarge {
        byte_count: usize,
        max_byte_count: usize,
    },

    /// The installed Git cannot provide a required recovery proof.
    #[error(
        "Git {version} cannot verify this recovery operation; Git {minimum_version} or newer is required"
    )]
    RecoveryCapabilityUnavailable {
        version: String,
        minimum_version: &'static str,
    },
}

/// Represents invalid repository and worktree states detected before execution.
#[derive(Debug, Error)]
pub enum DomainError {
    /// A literal restore path would also reset an unselected index entry.
    #[error("cannot unstage without changing another staged path: {0:?}")]
    UnstageConflict(PathBuf),

    /// Returned when a path is expected to be a repository root but is not.
    #[error("path is not a repository root: {0:?}")]
    NotARepository(PathBuf),

    /// Returned when a caller names a local branch that does not exist in the supplied repository.
    #[error("branch does not exist in repository {repo:?}: {branch}")]
    BranchNotFound { repo: PathBuf, branch: String },

    /// Returned when a caller attempts to create a local branch that already exists.
    #[error("branch already exists in repository {repo:?}: {branch}")]
    BranchAlreadyExists { repo: PathBuf, branch: String },

    /// Returned when a path is expected to be a worktree root but is not.
    #[error("path is not a worktree root: {0:?}")]
    NotAWorktree(PathBuf),

    /// Returned when a caller tries to delete the repository's main worktree through the linked-worktree lifecycle API.
    #[error("cannot delete the main worktree for repository {0:?}")]
    MainWorktreeDeletionUnsupported(PathBuf),

    /// Returned when a path cannot be safely expressed relative to the worktree root.
    #[error("path {path:?} is outside worktree {worktree:?}")]
    PathOutsideWorktree { path: PathBuf, worktree: PathBuf },

    /// Returned when Git found no repository although a `.git` entry exists at the given path,
    /// meaning the repository there is damaged or unreadable rather than absent.
    #[error("a .git entry exists but Git does not recognize it as a repository: {0:?}")]
    UnrecognizedGitEntry(PathBuf),

    /// Returned when a worktree does not belong to the repository a caller supplied.
    #[error("worktree {worktree:?} does not belong to repository {repo:?}")]
    WorktreeMismatch { worktree: PathBuf, repo: PathBuf },
}

/// Represents process-level failures produced while invoking the Git CLI.
#[derive(Debug, Error)]
pub enum GitExecError {
    /// Returned when the Git executable is not available on the current PATH.
    #[error("Git executable not found")]
    GitNotFound,

    /// Returned when the process cannot even be spawned.
    #[error("failed to spawn git with args {args:?}: {source}")]
    SpawnFailed {
        args: Vec<String>,
        #[source]
        source: std::io::Error,
    },

    /// Returned when Git exits with a non-zero status code.
    #[error("git exited with code {code:?} for args {args:?}: {stderr}")]
    NonZeroExit {
        code: Option<i32>,
        args: Vec<String>,
        stdout: String,
        stderr: String,
    },

    /// Returned when a bounded command stream exceeds its configured byte budget.
    #[error("git {stream} exceeded the {limit}-byte output limit")]
    OutputTooLarge { stream: &'static str, limit: usize },

    /// Returned when a spawned Git process stream cannot be read to completion.
    #[error("failed to read git {stream}: {source}")]
    OutputReadFailed {
        stream: &'static str,
        #[source]
        source: std::io::Error,
    },
}

/// Represents deterministic failures while decoding Git porcelain or plumbing output.
#[derive(Debug, Error)]
pub enum ParseError {
    /// Returned when a command output is unexpectedly empty.
    #[error("expected at least one non-empty output line")]
    MissingLine,

    /// Returned when the worktree listing cannot be decoded into structured records.
    #[error("invalid worktree list output")]
    InvalidWorktreeList,

    /// Returned when the status listing cannot be decoded into structured records.
    #[error("invalid status output")]
    InvalidStatus,

    /// Returned when checkpoint `diff-tree` `-z` output cannot be decoded into path records.
    #[error("invalid checkpoint diff output")]
    InvalidCheckpoint,

    /// Returned when `rev-parse --is-inside-work-tree` prints neither `true` nor `false`.
    #[error("invalid work tree probe output")]
    InvalidWorkTreeProbe,

    /// Returned when a parser slot exists but the typed parser is not implemented yet.
    #[error("parser for feature {feature} is not implemented yet")]
    Unimplemented { feature: &'static str },
}
