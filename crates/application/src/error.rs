use crate::skill::SkillStorageError;
use crate::skill_import::SkillImportError;
use crate::workflow_run::{
    EngineError, GraphError, ScriptEnvironmentError, StartPrerequisitesError,
    WorkflowValidationError,
};
use crate::{
    BoxRepositorySource, BranchListingError, RepositoryError, TaskWorktreeProvisionerError,
};
use ora_domain::DomainModelError;
use thiserror::Error;

/// Enumerates application-visible failures that adapters must translate for callers.
#[derive(Debug, Error)]
pub enum ApplicationError {
    #[error("skill name must not be blank")]
    SkillNameBlank,
    #[error("invalid skill name: {name}")]
    SkillNameInvalid { name: String },
    #[error("skill name exceeds the single path segment limit")]
    SkillNameTooLong,
    #[error("skill description must not be blank")]
    SkillDescriptionBlank,
    #[error("skill description exceeds 4096 bytes")]
    SkillDescriptionTooLarge,
    #[error("skill name already exists: {namespace}/{name}")]
    SkillNameConflict { namespace: String, name: String },
    #[error("skill not found: {skill_id}")]
    SkillNotFound { skill_id: String },
    #[error("plugin-provided skills are read-only")]
    SkillReadOnly,
    #[error("skill repository operation failed")]
    SkillRepository {
        #[source]
        source: RepositoryError,
    },
    #[error("skill upload is missing a root SKILL.md manifest")]
    SkillManifestMissing,
    #[error("skill manifest is invalid")]
    SkillManifestInvalid {
        #[source]
        source: BoxRepositorySource,
    },
    #[error("skill manifest name must not be blank")]
    SkillManifestNameBlank,
    #[error("skill manifest description must not be blank")]
    SkillManifestDescriptionBlank,
    #[error("skill manifest name is not a safe directory name")]
    SkillManifestNameInvalid,
    #[error("skill folder already exists: {name}")]
    SkillFolderConflict { name: String },
    #[error("skill storage is inconsistent for: {name}")]
    SkillStorageInconsistent { name: String },
    #[error("skill storage operation failed")]
    SkillStorage {
        #[source]
        source: SkillStorageError,
    },
    #[error("skill import failed")]
    SkillImport(#[source] SkillImportError),
    #[error("agent definition name must not be blank")]
    AgentDefinitionNameBlank,
    #[error("agent definition name already exists: {namespace}/{name}")]
    AgentDefinitionNameConflict { namespace: String, name: String },
    #[error("agent import Markdown is invalid")]
    AgentImportInvalid,
    #[error("agent import conflict decision is missing")]
    AgentImportDecisionMissing,
    #[error("agent definition not found: {agent_id}")]
    AgentDefinitionNotFound { agent_id: String },
    #[error("agent definition repository operation failed")]
    AgentDefinitionRepository {
        #[source]
        source: RepositoryError,
    },
    #[error("project not found: {project_id}")]
    ProjectNotFound { project_id: String },
    #[error("project repository operation failed")]
    ProjectRepository {
        #[source]
        source: RepositoryError,
    },
    #[error("project branch listing operation failed")]
    ProjectBranchListing {
        #[source]
        source: BoxRepositorySource,
    },
    #[error("task not found: {task_id}")]
    TaskNotFound { task_id: String },
    #[error("task repository operation failed")]
    TaskRepository {
        #[source]
        source: RepositoryError,
    },
    /// The project is on a server and the operation only exists for projects on this computer.
    #[error("operation is not supported for this workspace location")]
    WorkspaceLocationUnsupported,
    #[error("worktree mode requires a Git repository")]
    TaskWorktreeRequiresGitRepository,
    #[error("worktree mode requires a base branch")]
    TaskBaseBranchRequired,
    #[error("base branch not found: {branch_name}")]
    TaskBaseBranchNotFound { branch_name: String },
    #[error("failed to generate a unique task workspace id after {attempts} attempts")]
    TaskWorkspaceIdExhausted { attempts: usize },
    #[error("worktree root configuration is unavailable")]
    TaskWorktreeRootUnavailable,
    #[error("{context}")]
    TaskFilesystem {
        context: &'static str,
        #[source]
        source: std::io::Error,
    },
    /// Carries worktree lifecycle failures that have no more specific application meaning.
    ///
    /// Deliberately has no `#[from]`, and one must not be added. `#[from]` collapses *every*
    /// source variant onto this one, but `NotARepository` and `BaseBranchNotFound` each have a
    /// dedicated application error carrying a user-readable message, so a `?` or `.into()` taking
    /// the generated `From` would silently downgrade both into this generic "operation failed"
    /// case — with no compile-time or runtime warning. Convert through
    /// [`ApplicationError::from_task_worktree_provisioner_error`] instead, which fans the source
    /// variants out correctly.
    #[error(transparent)]
    TaskWorktreeProvisioner {
        source: TaskWorktreeProvisionerError,
    },
    /// The Scheduled Run targeted by an ownership commit was no longer `accepted`
    /// for the task's project, or was already bound to another worktree task: the
    /// task creation rolled back so the provisioning lease keeps compensation.
    #[error("scheduled run is no longer admissible for worktree ownership")]
    ScheduledRunNotAdmissible,
    #[error("workspace diff operation failed")]
    WorkspaceDiff {
        #[source]
        source: BoxRepositorySource,
    },
    #[error("workspace repository operation failed")]
    WorkspaceRepository {
        #[source]
        source: RepositoryError,
    },
    #[error("workspace diff commit message must not be blank")]
    WorkspaceDiffCommitMessageBlank,
    #[error("unstaging would reset other staged paths")]
    WorkspaceUnstageConflict,
    #[error("worktree not found for workspace: {workspace_id}")]
    WorktreeNotFound { workspace_id: String },
    #[error("worktree repository operation failed")]
    WorktreeRepository {
        #[source]
        source: RepositoryError,
    },
    #[error("session not found: {session_id}")]
    SessionNotFound { session_id: String },
    #[error("session title must not be blank")]
    SessionTitleBlank,
    #[error("session title exceeds the maximum length")]
    SessionTitleTooLong,
    #[error("session repository operation failed")]
    SessionRepository {
        #[source]
        source: RepositoryError,
    },
    #[error("user configuration repository operation failed")]
    UserConfigRepository {
        #[source]
        source: RepositoryError,
    },
    #[error("scheduled task not found: {task_id}")]
    ScheduledTaskNotFound { task_id: String },
    #[error("scheduled task was modified concurrently: {task_id}")]
    ScheduledTaskConflict { task_id: String },
    #[error("scheduled task name must not be blank")]
    ScheduledTaskNameBlank,
    #[error("scheduled task prompt must not be blank")]
    ScheduledTaskPromptBlank,
    #[error("scheduled task agent reference is invalid")]
    ScheduledTaskAgentRefInvalid,
    #[error("scheduled task interval must be at least one hour")]
    ScheduledTaskIntervalTooShort,
    #[error("scheduled task time is invalid")]
    ScheduledTaskTimeInvalid,
    #[error("weekly scheduled tasks must select at least one weekday")]
    ScheduledTaskWeekdaysEmpty,
    #[error("scheduled tasks require a Git project")]
    ScheduledTaskRequiresGitProject,
    #[error("Cloud scheduled tasks are not available in this Desktop release")]
    ScheduledTaskCloudUnavailable,
    #[error("enabled local scheduled tasks require explicit unattended approval")]
    ScheduledTaskApprovalRequired,
    #[error("scheduled run not found: {run_id}")]
    ScheduledRunNotFound { run_id: String },
    #[error("scheduled run artifact not found: {run_id}/{relative_path}")]
    ScheduledRunArtifactNotFound {
        run_id: String,
        relative_path: String,
    },
    #[error("scheduled run artifact operation failed: {context}")]
    ScheduledRunArtifactStorage { context: &'static str },
    #[error("scheduled task repository operation failed")]
    ScheduledTaskRepository {
        #[source]
        source: RepositoryError,
    },
    #[error("scheduled run artifact repository operation failed")]
    ScheduledRunArtifactRepository {
        #[source]
        source: RepositoryError,
    },
    #[error("workflow name must not be blank")]
    WorkflowNameBlank,
    #[error("workflow name already exists: {namespace}/{name}")]
    WorkflowNameConflict { namespace: String, name: String },
    #[error("workflow not found: {workflow_id}")]
    WorkflowNotFound { workflow_id: String },
    #[error("workflow snapshot not found: {workflow_id}/{version}")]
    WorkflowSnapshotNotFound {
        workflow_id: String,
        version: String,
    },
    #[error("workflow version already exists: {workflow_id}/{version}")]
    WorkflowVersionAlreadyExists {
        workflow_id: String,
        version: String,
    },
    #[error("workflow version is invalid")]
    WorkflowVersionInvalid,
    #[error("workflow version 'draft' is reserved")]
    WorkflowVersionReserved,
    #[error("cannot delete the draft snapshot")]
    WorkflowCannotDeleteDraft,
    #[error("cannot delete the currently active version")]
    WorkflowCannotDeleteActiveVersion,
    #[error("cannot delete a workflow with live runs")]
    WorkflowActiveRuns,
    #[error("cannot rollback to the draft snapshot")]
    WorkflowCannotRollbackToDraft,
    #[error("cannot activate the draft snapshot")]
    WorkflowCannotActivateDraft,
    #[error("cannot delete a snapshot referenced by a workflow run")]
    WorkflowSnapshotInUse,
    #[error("workflow snapshot not found by id: {snapshot_id}")]
    WorkflowSnapshotNotFoundById { snapshot_id: String },
    #[error("workflow has no published snapshot")]
    WorkflowNoPublishedSnapshot,
    #[error("cannot use the draft snapshot for a workflow run")]
    WorkflowRunCannotUseDraftSnapshot,
    #[error("workflow run not found: {run_id}")]
    WorkflowRunNotFound { run_id: String },
    #[error("workflow graph is invalid")]
    WorkflowRunGraphParse(#[from] GraphError),
    #[error("workflow run is not executable")]
    WorkflowRunValidation(#[from] WorkflowValidationError),
    #[error("workflow run input for {variable} was rejected: {reason}")]
    WorkflowRunInputInvalid { variable: String, reason: String },
    #[error("workflow skill for node {node_id} not found: {skill_id}")]
    WorkflowSkillNotFound {
        node_id: String,
        node_title: String,
        skill_id: String,
        local_skill_name: Option<String>,
    },
    #[error(
        "workflow local skill {local_skill_name} could not be read for node {node_id}: {message}"
    )]
    WorkflowLocalSkillReadFailed {
        node_id: String,
        node_title: String,
        local_skill_name: String,
        message: String,
    },
    #[error("workflow skill reference for node {node_id} is ambiguous: {skill_ref}")]
    WorkflowSkillAmbiguous {
        node_id: String,
        node_title: String,
        skill_ref: String,
        candidates: Vec<String>,
    },
    #[error("workflow MCP for node {node_id} is not installed: {mcp_id}")]
    WorkflowMcpNotFound {
        node_id: String,
        node_title: String,
        mcp_id: String,
    },
    #[error("workflow script interpreter for node {node_id} not found: {runtime}")]
    WorkflowScriptInterpreterNotFound {
        node_id: String,
        node_title: String,
        runtime: String,
    },
    #[error("workflow role not found: {role_id}")]
    WorkflowRoleNotFound { role_id: String },
    #[error("workflow run start failed: {message}")]
    WorkflowRunStartFailed { message: String },
    #[error("{message}")]
    WorkflowScriptOriginBlocked { message: String },
    #[error(transparent)]
    ScriptInvalidConfig(#[from] ScriptEnvironmentError),
    #[error(
        "workflow run `{run_id}` is still stopping cancelled attempts; retry after teardown completes"
    )]
    WorkflowRunCancelTeardownPending { run_id: String },
    #[error(
        "workflow run `{run_id}` cannot restart, resume, or debug because cancelled script teardown was not confirmed ({reason}); wait for confirmed exit and retry; if exit cannot be confirmed, check for and end any leftover script processes, then restart Desktop"
    )]
    WorkflowRunCancelTeardownUnconfirmed { run_id: String, reason: String },
    #[error("workflow run cannot be restarted while running")]
    WorkflowRunNotRestartable,
    #[error("workflow run cannot be resumed from failure")]
    WorkflowRunNotResumable,
    #[error("workflow snapshot is incompatible with resume: {reason}")]
    WorkflowSnapshotIncompatibleWithResume { reason: String },
    #[error("workflow run input can only be changed while the run is pending")]
    WorkflowRunNotEditable,
    #[error("workflow node not found: {node_id}")]
    WorkflowNodeNotFound { node_id: String },
    #[error("workflow node is not awaiting input and cannot be completed: {node_id}")]
    WorkflowNodeNotAwaitingInput { node_id: String },
    #[error("workflow node is not diagnosable")]
    WorkflowNodeNotDiagnosable,
    #[error("workflow run is active and cannot be deleted")]
    WorkflowRunActive,
    #[error("workflow repository operation failed")]
    WorkflowRepository {
        #[source]
        source: RepositoryError,
    },
    #[error("workflow run repository operation failed")]
    WorkflowRunRepository {
        #[source]
        source: RepositoryError,
    },
}

impl ApplicationError {
    /// Converts skill-construction validation failures into application errors.
    pub(crate) fn from_skill_domain_error(error: DomainModelError) -> Self {
        match error {
            DomainModelError::EmptySkillName => Self::SkillNameBlank,
            DomainModelError::InvalidSkillName { name } => Self::SkillNameInvalid { name },
            DomainModelError::SkillNameTooLong => Self::SkillNameTooLong,
            DomainModelError::EmptySkillDescription => Self::SkillDescriptionBlank,
            DomainModelError::SkillDescriptionTooLarge => Self::SkillDescriptionTooLarge,
            _ => Self::SkillRepository {
                source: RepositoryError::new(error),
            },
        }
    }

    /// Converts formal-storage failures into the stable application contract.
    pub(crate) fn from_skill_storage_error(error: SkillStorageError) -> Self {
        match error {
            // Destination occupancy is a client-visible conflict whether the handler
            // observed it before staging or only at promotion; missing directories are
            // the inconsistent half of the same package invariant.
            SkillStorageError::FormalDirectoryExists { name } => Self::SkillFolderConflict { name },
            SkillStorageError::FormalDirectoryMissing { name } => {
                Self::SkillStorageInconsistent { name }
            }
            source @ SkillStorageError::OperationFailed { .. } => Self::SkillStorage { source },
        }
    }

    /// Keeps manifest rewrite failures internal while preserving the formal package invariant.
    pub(crate) fn from_manifest_error(error: ora_skill_package::ManifestError) -> Self {
        Self::SkillStorage {
            source: SkillStorageError::OperationFailed {
                message: format!("failed to rewrite the skill manifest: {error}"),
            },
        }
    }

    /// Converts configurable-agent construction validation failures into application errors.
    pub(crate) fn from_agent_definition_domain_error(error: DomainModelError) -> Self {
        match error {
            DomainModelError::EmptyAgentDefinitionName => Self::AgentDefinitionNameBlank,
            _ => Self::AgentDefinitionRepository {
                source: RepositoryError::new(error),
            },
        }
    }

    /// Maps skill repository failures into stable application errors.
    pub(crate) fn from_skill_repository_error(error: RepositoryError) -> Self {
        Self::SkillRepository { source: error }
    }

    /// Maps configurable-agent repository failures into stable application errors.
    pub(crate) fn from_agent_definition_repository_error(error: RepositoryError) -> Self {
        Self::AgentDefinitionRepository { source: error }
    }
    /// Maps infrastructure-facing repository failures into stable application errors.
    pub(crate) fn from_project_repository_error(error: RepositoryError) -> Self {
        Self::ProjectRepository { source: error }
    }

    /// Maps Git-facing branch listing failures into stable application errors.
    pub(crate) fn from_branch_listing_error(error: BranchListingError) -> Self {
        match error {
            BranchListingError::NotARepository => Self::TaskWorktreeRequiresGitRepository,
            BranchListingError::OperationFailed(source) => Self::ProjectBranchListing { source },
        }
    }

    /// Maps task repository failures into stable application errors.
    pub(crate) fn from_task_repository_error(error: RepositoryError) -> Self {
        Self::TaskRepository { source: error }
    }

    /// Maps task worktree lifecycle failures into stable application errors.
    pub(crate) fn from_task_worktree_provisioner_error(
        error: TaskWorktreeProvisionerError,
    ) -> Self {
        match error {
            TaskWorktreeProvisionerError::NotARepository => Self::TaskWorktreeRequiresGitRepository,
            TaskWorktreeProvisionerError::BaseBranchNotFound { branch_name } => {
                Self::TaskBaseBranchNotFound { branch_name }
            }
            source @ TaskWorktreeProvisionerError::OperationFailed { .. } => {
                Self::TaskWorktreeProvisioner { source }
            }
        }
    }

    /// Builds an internal workspace diff failure for an invariant that was violated below the handler.
    pub(crate) fn workspace_diff_failure(
        error: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::WorkspaceDiff {
            source: Box::new(error),
        }
    }

    /// Maps worktree repository failures into stable application errors.
    pub(crate) fn from_worktree_repository_error(error: RepositoryError) -> Self {
        Self::WorktreeRepository { source: error }
    }

    /// Maps session repository failures into stable application errors.
    pub(crate) fn from_session_repository_error(error: RepositoryError) -> Self {
        Self::SessionRepository { source: error }
    }

    /// Maps session-title validation failures into stable application errors.
    pub(crate) fn from_session_title_error(error: ora_domain::SessionTitleError) -> Self {
        match error {
            ora_domain::SessionTitleError::Blank => Self::SessionTitleBlank,
            ora_domain::SessionTitleError::TooLong { .. } => Self::SessionTitleTooLong,
        }
    }

    /// Maps user-configuration persistence failures into stable application errors.
    pub(crate) fn from_user_config_repository_error(error: RepositoryError) -> Self {
        Self::UserConfigRepository { source: error }
    }

    /// Converts scheduled-task validation failures into stable application errors.
    pub(crate) fn from_scheduled_task_domain_error(error: DomainModelError) -> Self {
        match error {
            DomainModelError::EmptyScheduledTaskName => Self::ScheduledTaskNameBlank,
            DomainModelError::EmptyScheduledTaskPrompt => Self::ScheduledTaskPromptBlank,
            DomainModelError::InvalidAgentRef(_) => Self::ScheduledTaskAgentRefInvalid,
            DomainModelError::ScheduledTaskIntervalTooShort => Self::ScheduledTaskIntervalTooShort,
            DomainModelError::InvalidScheduledTaskTime => Self::ScheduledTaskTimeInvalid,
            DomainModelError::EmptyScheduledTaskWeekdays => Self::ScheduledTaskWeekdaysEmpty,
            _ => Self::ScheduledTaskRepository {
                source: RepositoryError::new(error),
            },
        }
    }

    /// Maps scheduled-task persistence failures into the stable application contract.
    pub(crate) fn from_scheduled_task_repository_error(error: RepositoryError) -> Self {
        Self::ScheduledTaskRepository { source: error }
    }

    /// Maps scheduled-run artifact persistence failures into the stable application contract.
    pub(crate) fn from_scheduled_run_artifact_repository_error(error: RepositoryError) -> Self {
        Self::ScheduledRunArtifactRepository { source: error }
    }

    /// Converts workflow-construction validation failures into application errors.
    pub(crate) fn from_workflow_domain_error(error: DomainModelError) -> Self {
        match error {
            DomainModelError::EmptyWorkflowName => Self::WorkflowNameBlank,
            _ => Self::WorkflowRepository {
                source: RepositoryError::new(error),
            },
        }
    }

    /// Maps workflow repository failures into stable application errors.
    pub(crate) fn from_workflow_repository_error(error: RepositoryError) -> Self {
        Self::WorkflowRepository { source: error }
    }

    /// Maps workflow run repository failures into stable application errors.
    pub(crate) fn from_workflow_run_repository_error(error: RepositoryError) -> Self {
        Self::WorkflowRunRepository { source: error }
    }

    /// Maps workspace repository failures into stable application errors.
    pub(crate) fn from_workspace_repository_error(error: RepositoryError) -> Self {
        Self::WorkspaceRepository { source: error }
    }

    /// Maps run-engine failures into stable application errors.
    pub fn from_workflow_engine_error(error: EngineError) -> Self {
        match error {
            EngineError::WorkflowRunNotFound { run_id } => Self::WorkflowRunNotFound { run_id },
            EngineError::GraphParse(error) => Self::WorkflowRunGraphParse(error),
            EngineError::Validation(error) => Self::WorkflowRunValidation(error),
            EngineError::Repository(source) => Self::WorkflowRunRepository { source },
            EngineError::LoopState { message } => Self::WorkflowRunStartFailed { message },
        }
    }

    /// Maps deploy-time worktree-initialization failures into stable application errors.
    pub fn from_start_prerequisites_error(error: StartPrerequisitesError) -> Self {
        match error {
            StartPrerequisitesError::WorkflowSkillNotFound {
                node_id,
                node_title,
                skill_id,
                local_skill_name,
            } => Self::WorkflowSkillNotFound {
                node_id,
                node_title,
                skill_id,
                local_skill_name,
            },
            StartPrerequisitesError::WorkflowLocalSkillReadFailed {
                node_id,
                node_title,
                local_skill_name,
                message,
            } => Self::WorkflowLocalSkillReadFailed {
                node_id,
                node_title,
                local_skill_name,
                message,
            },
            StartPrerequisitesError::WorkflowSkillAmbiguous {
                node_id,
                node_title,
                skill_ref,
                candidates,
            } => Self::WorkflowSkillAmbiguous {
                node_id,
                node_title,
                skill_ref,
                candidates,
            },
            StartPrerequisitesError::WorkflowMcpNotFound {
                node_id,
                node_title,
                mcp_id,
            } => Self::WorkflowMcpNotFound {
                node_id,
                node_title,
                mcp_id,
            },
            StartPrerequisitesError::WorkflowRoleNotFound { role_id } => {
                Self::WorkflowRoleNotFound { role_id }
            }
            StartPrerequisitesError::SkillDependencyError { message } => {
                Self::WorkflowRunStartFailed { message }
            }
            StartPrerequisitesError::Repository(source) => Self::WorkflowRunRepository { source },
        }
    }
}

#[cfg(test)]
impl PartialEq for ApplicationError {
    fn eq(&self, other: &Self) -> bool {
        use ApplicationError::*;

        match (self, other) {
            (SkillNameBlank, SkillNameBlank)
            | (SkillManifestMissing, SkillManifestMissing)
            | (SkillManifestInvalid { .. }, SkillManifestInvalid { .. })
            | (SkillManifestNameBlank, SkillManifestNameBlank)
            | (SkillManifestDescriptionBlank, SkillManifestDescriptionBlank)
            | (SkillManifestNameInvalid, SkillManifestNameInvalid)
            | (SkillStorage { .. }, SkillStorage { .. })
            | (SkillImport(_), SkillImport(_))
            | (AgentDefinitionNameBlank, AgentDefinitionNameBlank)
            | (AgentImportInvalid, AgentImportInvalid)
            | (AgentImportDecisionMissing, AgentImportDecisionMissing)
            | (WorkspaceLocationUnsupported, WorkspaceLocationUnsupported)
            | (TaskWorktreeRequiresGitRepository, TaskWorktreeRequiresGitRepository)
            | (TaskWorktreeRootUnavailable, TaskWorktreeRootUnavailable)
            | (WorkflowNameBlank, WorkflowNameBlank)
            | (WorkflowVersionInvalid, WorkflowVersionInvalid)
            | (WorkflowVersionReserved, WorkflowVersionReserved)
            | (WorkflowCannotDeleteDraft, WorkflowCannotDeleteDraft)
            | (WorkflowCannotDeleteActiveVersion, WorkflowCannotDeleteActiveVersion)
            | (WorkflowActiveRuns, WorkflowActiveRuns)
            | (WorkflowCannotRollbackToDraft, WorkflowCannotRollbackToDraft)
            | (WorkflowCannotActivateDraft, WorkflowCannotActivateDraft)
            | (WorkflowSnapshotInUse, WorkflowSnapshotInUse)
            | (WorkflowNoPublishedSnapshot, WorkflowNoPublishedSnapshot)
            | (WorkflowRunCannotUseDraftSnapshot, WorkflowRunCannotUseDraftSnapshot)
            | (WorkflowRunActive, WorkflowRunActive)
            | (WorkflowRunRepository { .. }, WorkflowRunRepository { .. })
            | (SkillRepository { .. }, SkillRepository { .. })
            | (AgentDefinitionRepository { .. }, AgentDefinitionRepository { .. })
            | (ProjectRepository { .. }, ProjectRepository { .. })
            | (ProjectBranchListing { .. }, ProjectBranchListing { .. })
            | (TaskRepository { .. }, TaskRepository { .. })
            | (TaskWorktreeProvisioner { .. }, TaskWorktreeProvisioner { .. })
            | (ScheduledRunNotAdmissible, ScheduledRunNotAdmissible)
            | (WorkspaceDiffCommitMessageBlank, WorkspaceDiffCommitMessageBlank)
            | (WorkspaceUnstageConflict, WorkspaceUnstageConflict)
            | (WorktreeRepository { .. }, WorktreeRepository { .. })
            | (SessionRepository { .. }, SessionRepository { .. })
            | (UserConfigRepository { .. }, UserConfigRepository { .. })
            | (WorkflowRepository { .. }, WorkflowRepository { .. })
            | (TaskFilesystem { .. }, TaskFilesystem { .. }) => true,
            (SkillNotFound { skill_id: left }, SkillNotFound { skill_id: right }) => left == right,
            (SkillFolderConflict { name: left }, SkillFolderConflict { name: right }) => {
                left == right
            }
            (SkillNameInvalid { name: left }, SkillNameInvalid { name: right }) => left == right,
            (
                SkillNameConflict {
                    namespace: left_namespace,
                    name: left_name,
                },
                SkillNameConflict {
                    namespace: right_namespace,
                    name: right_name,
                },
            ) => left_namespace == right_namespace && left_name == right_name,
            (SkillNameTooLong, SkillNameTooLong)
            | (SkillDescriptionBlank, SkillDescriptionBlank)
            | (SkillDescriptionTooLarge, SkillDescriptionTooLarge) => true,
            (SkillStorageInconsistent { name: left }, SkillStorageInconsistent { name: right }) => {
                left == right
            }
            (
                AgentDefinitionNameConflict {
                    namespace: left_namespace,
                    name: left_name,
                },
                AgentDefinitionNameConflict {
                    namespace: right_namespace,
                    name: right_name,
                },
            ) => left_namespace == right_namespace && left_name == right_name,
            (
                WorkflowNameConflict {
                    namespace: left_namespace,
                    name: left_name,
                },
                WorkflowNameConflict {
                    namespace: right_namespace,
                    name: right_name,
                },
            ) => left_namespace == right_namespace && left_name == right_name,
            (
                AgentDefinitionNotFound { agent_id: left },
                AgentDefinitionNotFound { agent_id: right },
            ) => left == right,
            (ProjectNotFound { project_id: left }, ProjectNotFound { project_id: right }) => {
                left == right
            }
            (TaskNotFound { task_id: left }, TaskNotFound { task_id: right }) => left == right,
            (TaskBaseBranchRequired, TaskBaseBranchRequired) => true,
            (
                TaskBaseBranchNotFound { branch_name: left },
                TaskBaseBranchNotFound { branch_name: right },
            ) => left == right,
            (WorkspaceDiff { .. }, WorkspaceDiff { .. }) => true,
            (WorkspaceRepository { .. }, WorkspaceRepository { .. }) => true,
            (
                TaskWorkspaceIdExhausted { attempts: left },
                TaskWorkspaceIdExhausted { attempts: right },
            ) => left == right,
            (
                WorktreeNotFound { workspace_id: left },
                WorktreeNotFound {
                    workspace_id: right,
                },
            ) => left == right,
            (SessionNotFound { session_id: left }, SessionNotFound { session_id: right }) => {
                left == right
            }
            (SessionTitleBlank, SessionTitleBlank) | (SessionTitleTooLong, SessionTitleTooLong) => {
                true
            }
            (ScheduledTaskNotFound { task_id: left }, ScheduledTaskNotFound { task_id: right }) => {
                left == right
            }
            (ScheduledTaskConflict { task_id: left }, ScheduledTaskConflict { task_id: right }) => {
                left == right
            }
            (ScheduledRunNotFound { run_id: left }, ScheduledRunNotFound { run_id: right }) => {
                left == right
            }
            (
                ScheduledRunArtifactNotFound {
                    run_id: left_run,
                    relative_path: left_path,
                },
                ScheduledRunArtifactNotFound {
                    run_id: right_run,
                    relative_path: right_path,
                },
            ) => left_run == right_run && left_path == right_path,
            (
                ScheduledRunArtifactStorage { context: left },
                ScheduledRunArtifactStorage { context: right },
            ) => left == right,
            (ScheduledRunArtifactRepository { .. }, ScheduledRunArtifactRepository { .. }) => true,
            (ScheduledTaskNameBlank, ScheduledTaskNameBlank)
            | (ScheduledTaskPromptBlank, ScheduledTaskPromptBlank)
            | (ScheduledTaskAgentRefInvalid, ScheduledTaskAgentRefInvalid)
            | (ScheduledTaskIntervalTooShort, ScheduledTaskIntervalTooShort)
            | (ScheduledTaskTimeInvalid, ScheduledTaskTimeInvalid)
            | (ScheduledTaskWeekdaysEmpty, ScheduledTaskWeekdaysEmpty)
            | (ScheduledTaskRequiresGitProject, ScheduledTaskRequiresGitProject)
            | (ScheduledTaskCloudUnavailable, ScheduledTaskCloudUnavailable)
            | (ScheduledTaskApprovalRequired, ScheduledTaskApprovalRequired) => true,
            (WorkflowNotFound { workflow_id: left }, WorkflowNotFound { workflow_id: right }) => {
                left == right
            }
            (
                WorkflowSnapshotNotFound {
                    workflow_id: left_wf,
                    version: left_v,
                },
                WorkflowSnapshotNotFound {
                    workflow_id: right_wf,
                    version: right_v,
                },
            ) => left_wf == right_wf && left_v == right_v,
            (
                WorkflowSnapshotNotFoundById { snapshot_id: left },
                WorkflowSnapshotNotFoundById { snapshot_id: right },
            ) => left == right,
            (WorkflowRunNotFound { run_id: left }, WorkflowRunNotFound { run_id: right }) => {
                left == right
            }
            (WorkflowRunGraphParse(_), WorkflowRunGraphParse(_))
            | (WorkflowRunValidation(_), WorkflowRunValidation(_))
            | (WorkflowRunNotRestartable, WorkflowRunNotRestartable)
            | (WorkflowRunNotResumable, WorkflowRunNotResumable)
            | (WorkflowRunNotEditable, WorkflowRunNotEditable)
            | (WorkflowNodeNotDiagnosable, WorkflowNodeNotDiagnosable) => true,
            (
                WorkflowRunInputInvalid {
                    variable: left_variable,
                    reason: left_reason,
                },
                WorkflowRunInputInvalid {
                    variable: right_variable,
                    reason: right_reason,
                },
            ) => left_variable == right_variable && left_reason == right_reason,
            (
                WorkflowSnapshotIncompatibleWithResume { reason: left },
                WorkflowSnapshotIncompatibleWithResume { reason: right },
            ) => left == right,
            (WorkflowNodeNotFound { node_id: left }, WorkflowNodeNotFound { node_id: right }) => {
                left == right
            }
            (
                WorkflowNodeNotAwaitingInput { node_id: left },
                WorkflowNodeNotAwaitingInput { node_id: right },
            ) => left == right,
            (
                WorkflowSkillNotFound {
                    node_id: left_node,
                    node_title: left_title,
                    skill_id: left_skill,
                    local_skill_name: left_local,
                },
                WorkflowSkillNotFound {
                    node_id: right_node,
                    node_title: right_title,
                    skill_id: right_skill,
                    local_skill_name: right_local,
                },
            ) => {
                left_node == right_node
                    && left_title == right_title
                    && left_skill == right_skill
                    && left_local == right_local
            }
            (
                WorkflowLocalSkillReadFailed {
                    node_id: left_node,
                    node_title: left_title,
                    local_skill_name: left_name,
                    message: left_message,
                },
                WorkflowLocalSkillReadFailed {
                    node_id: right_node,
                    node_title: right_title,
                    local_skill_name: right_name,
                    message: right_message,
                },
            ) => {
                left_node == right_node
                    && left_title == right_title
                    && left_name == right_name
                    && left_message == right_message
            }
            (
                WorkflowSkillAmbiguous {
                    node_id: left_node,
                    node_title: left_title,
                    skill_ref: left_ref,
                    candidates: left_candidates,
                },
                WorkflowSkillAmbiguous {
                    node_id: right_node,
                    node_title: right_title,
                    skill_ref: right_ref,
                    candidates: right_candidates,
                },
            ) => {
                left_node == right_node
                    && left_title == right_title
                    && left_ref == right_ref
                    && left_candidates == right_candidates
            }
            (
                WorkflowMcpNotFound {
                    node_id: left_node,
                    node_title: left_title,
                    mcp_id: left_mcp,
                },
                WorkflowMcpNotFound {
                    node_id: right_node,
                    node_title: right_title,
                    mcp_id: right_mcp,
                },
            ) => left_node == right_node && left_title == right_title && left_mcp == right_mcp,
            (
                WorkflowScriptInterpreterNotFound {
                    node_id: left_node,
                    node_title: left_title,
                    runtime: left_runtime,
                },
                WorkflowScriptInterpreterNotFound {
                    node_id: right_node,
                    node_title: right_title,
                    runtime: right_runtime,
                },
            ) => {
                left_node == right_node
                    && left_title == right_title
                    && left_runtime == right_runtime
            }
            (WorkflowRoleNotFound { role_id: left }, WorkflowRoleNotFound { role_id: right }) => {
                left == right
            }
            (
                WorkflowRunStartFailed { message: left },
                WorkflowRunStartFailed { message: right },
            ) => left == right,
            (
                WorkflowScriptOriginBlocked { message: left },
                WorkflowScriptOriginBlocked { message: right },
            ) => left == right,
            (ScriptInvalidConfig(left), ScriptInvalidConfig(right)) => left == right,
            (
                WorkflowRunCancelTeardownPending { run_id: left },
                WorkflowRunCancelTeardownPending { run_id: right },
            ) => left == right,
            (
                WorkflowRunCancelTeardownUnconfirmed {
                    run_id: left_id,
                    reason: left_reason,
                },
                WorkflowRunCancelTeardownUnconfirmed {
                    run_id: right_id,
                    reason: right_reason,
                },
            ) => left_id == right_id && left_reason == right_reason,
            (
                WorkflowVersionAlreadyExists {
                    workflow_id: left_wf,
                    version: left_v,
                },
                WorkflowVersionAlreadyExists {
                    workflow_id: right_wf,
                    version: right_v,
                },
            ) => left_wf == right_wf && left_v == right_v,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ApplicationError;
    use crate::TaskWorktreeProvisionerError;
    use pretty_assertions::assert_eq;

    /// Pins the fan-out that a `#[from]` on `TaskWorktreeProvisioner` would silently collapse.
    ///
    /// `NotARepository` and `BaseBranchNotFound` each reach the frontend as their own
    /// `InvalidRequest` public error, so only `OperationFailed` may land on the internal
    /// provisioner variant. A derived `From` would route all three to that internal case.
    #[test]
    fn worktree_provisioner_errors_keep_their_dedicated_application_variants() {
        let mapped = [
            TaskWorktreeProvisionerError::NotARepository,
            TaskWorktreeProvisionerError::BaseBranchNotFound {
                branch_name: "main".to_owned(),
            },
            TaskWorktreeProvisionerError::operation_failed(
                "create task worktree",
                std::io::Error::other("worktree add failed"),
            ),
        ]
        .map(ApplicationError::from_task_worktree_provisioner_error);

        assert_eq!(
            mapped,
            [
                ApplicationError::TaskWorktreeRequiresGitRepository,
                ApplicationError::TaskBaseBranchNotFound {
                    branch_name: "main".to_owned(),
                },
                ApplicationError::TaskWorktreeProvisioner {
                    source: TaskWorktreeProvisionerError::operation_failed(
                        "create task worktree",
                        std::io::Error::other("worktree add failed"),
                    ),
                },
            ]
        );
    }
}
