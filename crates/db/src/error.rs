use std::fmt;
use std::path::PathBuf;

use thiserror::Error;

/// Reports whether a migration step was moving schema state forward or backward.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MigrationDirection {
    Up,
    Down,
}

impl fmt::Display for MigrationDirection {
    /// Formats the direction in the same vocabulary used by migration authors and logs.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Up => formatter.write_str("up"),
            Self::Down => formatter.write_str("down"),
        }
    }
}

/// Describes failures that can occur while validating or reconciling database migrations.
#[derive(Debug, Error)]
pub enum DatabaseError {
    #[error("unsupported or inconsistent legacy task database")]
    UnsupportedTaskDatabase,
    #[error("cannot inspect legacy Git repository: {0}")]
    LegacyRepository(#[source] std::io::Error),
    #[error("cannot resolve legacy Git worktrees, retry migration after fixing Git: {0}")]
    LegacyWorktrees(#[source] ora_application::TaskWorktreeProvisionerError),
    #[error("the workflow that owns this run was deleted")]
    WorkflowRunWorkflowDeleted,
    #[error("the SSH connection of this project does not exist")]
    RemoteConnectionMissing,
    #[error("cannot apply the confirmed foreach projection: {0}")]
    ForeachProjection(#[source] Box<DatabaseError>),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("connection pool error: {0}")]
    ConnectionPool(#[from] r2d2::Error),
    #[error("domain model error: {0}")]
    DomainModel(#[from] ora_domain::DomainModelError),
    #[error("database row holds a corrupt plugin id: {0}")]
    CorruptPluginId(#[from] ora_domain::PluginIdError),
    #[error("workflow run state is corrupt: {0}")]
    CorruptWorkflowRunState(#[from] serde_json::Error),
    #[error("workflow variable pool rejected a value its own declaration pre-check allowed: {0}")]
    CorruptWorkflowVariablePool(#[from] ora_application::WorkflowVariablePoolError),
    #[error("session MCP selection is corrupt: {0}")]
    CorruptSessionMcpSelection(serde_json::Error),
    #[error("session lineage metadata is corrupt: {0}")]
    CorruptSessionLineage(String),
    #[error("scheduled task schedule is corrupt: {0}")]
    CorruptScheduledTaskSchedule(serde_json::Error),
    #[error("scheduled task execution location is corrupt: {0}")]
    CorruptScheduledTaskExecutionLocation(String),
    #[error("scheduled task approval is corrupt: {0}")]
    CorruptScheduledTaskApproval(String),
    #[error("scheduled task revision is corrupt: {0}")]
    CorruptScheduledTaskRevision(String),
    #[error("Scheduled Run status is corrupt: {0}")]
    CorruptScheduledRunStatus(String),
    #[error("Scheduled Run failure reason is corrupt: {0}")]
    CorruptScheduledRunFailureReason(String),
    #[error("Scheduled Run verdict is corrupt: {0}")]
    CorruptScheduledRunVerdict(String),
    #[error("Scheduled Run artifact kind is corrupt: {0}")]
    CorruptScheduledArtifactKind(String),
    #[error("Scheduled Run artifact size is out of range: {0}")]
    CorruptScheduledArtifactSize(String),
    #[error("Scheduled Run artifact rejection reason is corrupt: {0}")]
    CorruptScheduledArtifactRejectionReason(String),
    #[error("scheduled occurrence outcome is corrupt: {0}")]
    CorruptScheduledOccurrenceOutcome(String),
    #[error("scheduled occurrence missed reason is corrupt: {0}")]
    CorruptScheduledMissReason(String),
    #[error("workflow document import state is corrupt: {0}")]
    CorruptWorkflowDocumentSourceState(String),
    #[error(transparent)]
    WorkflowDebug(#[from] crate::workflow_debug::DebugRejection),
    #[error("workflow run execution context is incomplete")]
    IncompleteWorkflowRunContext,
    #[error("workflow scope has invalid round index: {0}")]
    CorruptWorkflowScopeRound(i64),
    #[error("migration versions must be unique, found duplicate version `{0}`")]
    DuplicateMigrationVersion(String),
    #[error("migration versions must be strictly increasing, found `{current}` after `{previous}`")]
    UnorderedMigrationVersions { previous: String, current: String },
    #[error(
        "target migration versions must match the catalog prefix at position {position}: expected `{expected}`, found `{found}`"
    )]
    InvalidTargetVersionPrefix {
        position: usize,
        expected: String,
        found: String,
    },
    #[error("database contains applied migration `{version}` that is not defined in the catalog")]
    UnknownAppliedMigrationVersion { version: String },
    #[error(
        "database migration history diverged at position {position}: expected `{expected}`, found `{found}`"
    )]
    DivergedMigrationHistory {
        position: usize,
        expected: String,
        found: String,
    },
    #[error("failed to execute migration `{version}` {direction}")]
    MigrationStepFailed {
        version: String,
        direction: MigrationDirection,
        #[source]
        source: rusqlite::Error,
    },
    #[error("failed to back up database before migration `{version}` at {}: {message}", path.display())]
    PreMigrationBackupFailed {
        version: &'static str,
        path: PathBuf,
        message: String,
    },
}
