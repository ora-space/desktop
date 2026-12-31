use thiserror::Error;

use crate::{RemotePathError, SessionTitleError};

/// Enumerates domain-model conversion failures that adapters must handle explicitly.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum DomainModelError {
    #[error("namespace must not be blank")]
    EmptyNamespace,
    #[error("worktree baseline commit must not be empty")]
    EmptyWorktreeBaseline,
    #[error("invalid workspace kind value: {0}")]
    InvalidWorkspaceKind(String),
    #[error("invalid workspace lifecycle value: {0}")]
    InvalidWorkspaceLifecycle(String),
    #[error("invalid workspace location kind value: {0}")]
    InvalidWorkspaceLocationKind(String),
    #[error("invalid remote login method value: {0}")]
    InvalidRemoteLoginMethod(String),
    #[error("invalid remote credential state value: {0}")]
    InvalidRemoteCredentialState(String),
    #[error("invalid remote operation kind value: {0}")]
    InvalidRemoteOperationKind(String),
    #[error("invalid remote operation phase value: {0}")]
    InvalidRemoteOperationPhase(String),
    #[error("invalid remote stop requester value: {0}")]
    InvalidRemoteStopRequester(String),
    #[error("invalid remote path: {0}")]
    InvalidRemotePath(#[from] RemotePathError),
    #[error("invalid workspace provisioner kind value: {0}")]
    InvalidWorkspaceProvisionerKind(String),
    #[error("invalid workspace provisioning state value: {0}")]
    InvalidWorkspaceProvisioningState(String),
    #[error("invalid workflow run status value: {0}")]
    InvalidWorkflowRunStatus(i64),
    #[error("invalid workflow node status value: {0}")]
    InvalidWorkflowNodeStatus(i64),
    #[error("invalid workflow scope status value: {0}")]
    InvalidWorkflowScopeStatus(i64),
    #[error("invalid worktree activity value: {0}")]
    InvalidWorktreeActivity(i64),
    #[error("invalid git cleanup job state value: {0}")]
    InvalidGitCleanupJobState(String),
    #[error("invalid session status value: {0}")]
    InvalidSessionStatus(i64),
    #[error("invalid session host capabilities value: {0}")]
    InvalidSessionHostCapabilities(String),
    #[error("invalid session fork mode value: {0}")]
    InvalidSessionForkMode(String),
    #[error("invalid session fork kind value: {0}")]
    InvalidSessionForkKind(String),
    #[error("invalid agent reference: {0}")]
    InvalidAgentRef(String),
    #[error("invalid session title: {0}")]
    InvalidSessionTitle(#[from] SessionTitleError),
    #[error("skill name must not be blank")]
    EmptySkillName,
    #[error("invalid skill name: {name}")]
    InvalidSkillName { name: String },
    #[error("skill name exceeds the single path segment limit")]
    SkillNameTooLong,
    #[error("skill description must not be blank")]
    EmptySkillDescription,
    #[error("skill description exceeds 4096 bytes")]
    SkillDescriptionTooLarge,
    #[error("agent definition name must not be blank")]
    EmptyAgentDefinitionName,
    #[error("workflow name must not be blank")]
    EmptyWorkflowName,
    #[error("scheduled task name must not be blank")]
    EmptyScheduledTaskName,
    #[error("scheduled task prompt must not be blank")]
    EmptyScheduledTaskPrompt,
    #[error("scheduled task interval must be at least one hour")]
    ScheduledTaskIntervalTooShort,
    #[error("scheduled task time must be a valid local hour and minute")]
    InvalidScheduledTaskTime,
    #[error("weekly scheduled tasks must select at least one weekday")]
    EmptyScheduledTaskWeekdays,
}
