mod plugin;
pub use plugin::{
    MarketplaceArtifactRetrievalFieldInvalidParams, PackMemberParams,
    PluginConfigurationFieldError, PluginConfigurationValidationParams, PluginLogLevelsFileParams,
    PluginPackageInvalidParams,
};
mod recovery;
pub use recovery::{
    RecoveryCheckpointParams, RecoveryGitUnsupportedParams, RollbackBackupFailureReason,
};
mod workflow_debug_reason;
pub use workflow_debug_reason::WorkflowDebugReason;
mod workflow_skill;
pub use workflow_skill::{
    WorkflowLocalSkillReadFailedParams, WorkflowSkillAmbiguousParams, WorkflowSkillNotFoundParams,
};

use serde::{Deserialize, Serialize};
use std::fmt;
use ts_rs::{Config, ExportError, TS};
use uuid::Uuid;

/// Identifies one Ora request across adapters, spans, responses, and completion events.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize, TS)]
#[serde(transparent)]
#[ts(type = "string", export_to = "error.ts")]
pub struct RequestId(Uuid);

impl RequestId {
    /// Generates a random version-four request identifier.
    pub fn new_v4() -> Self {
        Self(Uuid::new_v4())
    }

    /// Wraps a UUID supplied by a deterministic test generator.
    pub const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    /// Returns the UUID representation used by protocol adapters.
    pub const fn as_uuid(&self) -> &Uuid {
        &self.0
    }
}

impl fmt::Display for RequestId {
    /// Formats the canonical hyphenated UUID representation.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// Represents the deliberately empty parameters used by errors with no safe interpolation data.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(type = "{ [key: string]: never }")]
#[ts(export_to = "error.ts")]
pub struct EmptyErrorParams {}

/// A current holder of a conflicting physical worktree reservation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorktreeHolder {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub status: String,
}

/// The operation can be retried after these holders release their reservations.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkspaceBusyParams {
    pub holders: Vec<WorktreeHolder>,
}

/// Lists the finite Desktop targets that can fail to open.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "error.ts")]
pub enum OpenLocationTarget {
    Explorer,
    Terminal,
    Vscode,
}

/// Carries the safe target name for an open-location failure.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct OpenLocationFailedParams {
    pub target: OpenLocationTarget,
}

/// Carries a validated skill name when its destination folder already exists.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct SkillFolderConflictParams {
    pub name: String,
}

/// Identifies a worktree checkpoint created before a concurrent workflow deletion.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowRunWorkflowDeletedParams {
    pub pre_rollback_checkpoint: Option<String>,
}

/// Explains why a published snapshot cannot take over an existing run on resume.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowSnapshotIncompatibleWithResumeParams {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pre_rollback_checkpoint: Option<String>,
}

/// Names the field of a run-local debug patch that the server refused, and why.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowDebugPatchInvalidParams {
    /// Older servers supply only the fallback reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub detail: Option<Box<WorkflowDebugReason>>,
    /// Path relative to the normalized data of the edited node, such as `/agentConfig/prompt`.
    pub path: String,
    pub reason: String,
}

/// Explains why a run-local debug target cannot be previewed, such as which recorded input is
/// missing or which position field the page still has to supply.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowDebugTargetRejectedParams {
    /// Older servers supply only the fallback reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub detail: Option<Box<WorkflowDebugReason>>,
    pub reason: String,
}

/// Names the Start variable whose supplied or missing value a run rejected, with the reason.
///
/// `variable` is the Start variable's declared name — the identifier the run-input payload keys
/// values by. The run-input screen may label the field with a configured display name instead,
/// so clients highlighting the rejected field must match on this name, not the screen label.
/// `reason` is a stable English detail such as "value does not match the declared type number"
/// that the UI may surface verbatim next to the localized title.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowRunInputInvalidParams {
    pub variable: String,
    pub reason: String,
}

/// Display names of nodes without an explicit executor in the scheduled scope.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowExecutorRequiredParams {
    pub nodes: Vec<String>,
}

/// Names the Skill a message picked that can no longer be used, so nothing was sent.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct SelectedSkillUnavailableParams {
    pub skill_name: String,
    /// One-based place among the picked Skills, which tells two namesakes in one message apart.
    pub position: u32,
}

/// Names the workflow node and the MCP plugin its frozen graph declares, for a run that cannot
/// start because the MCP plugin is no longer installed.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowMcpNotFoundParams {
    pub node_id: String,
    /// Node label to show; equal to `node_id` when the node carries no title.
    pub node_title: String,
    pub mcp_id: String,
}

/// Names the workflow script node and missing host runtime when preflight finds no executable
/// interpreter for the node.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowScriptInterpreterNotFoundParams {
    pub node_id: String,
    /// Node label to show; equal to `node_id` when the node carries no title.
    pub node_title: String,
    /// Stable script runtime wire name (`python`, `javascript`, `bash`, `powershell`).
    pub runtime: String,
}

/// Identifies the script node and every unsupported custom environment key.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct ScriptInvalidConfigParams {
    pub node_id: String,
    pub node_title: String,
    pub keys: Vec<String>,
}

/// Identifies one settled turn by the positions of its user message and its `TurnEnded`.
///
/// Carried in the two completion-conflict errors so a client can show which turn it validated
/// against and which turn the session now holds, instead of re-reading the whole node payload.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowNodeTurnKey {
    pub user_seq: u32,
    pub ended_seq: u32,
}

/// Reports that the turn a client tried to complete is no longer the session's last settled turn.
///
/// A `None` side means that turn had no `TurnEnded` at all, which is itself a blocker and never
/// an implicit match: the completion must be re-read and retried.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowNodeTurnChangedParams {
    pub node_id: String,
    pub expected: Option<WorkflowNodeTurnKey>,
    pub actual: Option<WorkflowNodeTurnKey>,
}

/// Reports that the final assistant text changed after the node parked.
///
/// The digests are the same `sha256:` strings the completion snapshot stores, so a client can
/// compare them without reading the session history.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowNodeOutputChangedParams {
    pub node_id: String,
    pub expected: Option<String>,
    pub actual: Option<String>,
}

/// Reports that a confirmation referenced a signal other than the stored current one.
///
/// A stale confirmation must be re-read and retried instead of being applied to a newer signal.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowNodeSignalChangedParams {
    pub node_id: String,
    pub expected: Option<String>,
    pub actual: Option<String>,
}

/// Reports that a checklist confirmation referenced a stale revision or digest.
///
/// The confirmation must be retried against the current revision instead of being applied to a
/// newer declaration.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowNodeChecklistChangedParams {
    pub node_id: String,
    pub expected_revision: u32,
    pub expected_digest: String,
    pub actual_revision: Option<u32>,
    pub actual_digest: Option<String>,
}

/// Enumerates the declared reasons an awaiting interactive turn is not complete.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "error.ts")]
pub enum WorkflowNodeCompletionBlockerKind {
    TurnStopped,
    TurnTruncated,
    TurnRefused,
    TurnUnknown,
    /// The workflow's opening turn settled normally, but the user has not confirmed the step.
    TurnUnconfirmed,
    /// The current turn has no accepted agent completion signal.
    AgentSignalPending,
    /// The current turn has an accepted signal, but no human has confirmed it yet.
    AgentConfirmationPending,
    TaskVerdictFailed,
    TaskVerdictMissing,
    TaskVerdictExpired,
    StructuredInvalid,
    OutputMissing,
    /// No existing workspace file matched a declared `completion.files` entry.
    FileMissing,
    /// A declared `mustChange` file exists but is unchanged from the node's baseline.
    FileUnchanged,
    /// The checklist-enabled node has no valid sealed deliverable checklist revision.
    ChecklistMissing,
    /// A valid checklist revision exists but is not confirmed at its current revision and digest.
    ChecklistConfirmationPending,
    /// No existing workspace file matched a runtime checklist declaration.
    ChecklistItemMissing,
    /// A runtime checklist `mustChange` declaration matched files but none changed.
    ChecklistItemUnchanged,
}

/// Carries the declared input a blocker refers to, so a client can name it without parsing text.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowNodeCompletionBlockerParams {
    /// The original static file or runtime checklist declaration that produced the blocker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path: Option<String>,
}

/// Carries one blocker of a rejected completion with the detail its kind does not encode.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowNodeCompletionBlocker {
    pub kind: WorkflowNodeCompletionBlockerKind,
    /// Human-readable technical detail, e.g. the schema message; never user-authored text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message: Option<String>,
    /// Structured blocker input, such as the declared file path, when the kind has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub params: Option<WorkflowNodeCompletionBlockerParams>,
}

/// Lists every blocker that stops a completion before an explicit force.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowNodeIncompleteParams {
    pub node_id: String,
    pub blockers: Vec<WorkflowNodeCompletionBlocker>,
}

/// Carries the user-selected base branch name when Git cannot resolve it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct TaskBaseBranchNotFoundParams {
    pub branch_name: String,
}

/// Carries a secret-free Session MCP setup or refresh failure.
///
/// `error_code` is the stable diagnostic. Optional Plugin ID, Setting ID, and transport name
/// identify the failing member without carrying Setting values or ACP payloads.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct SessionMcpSetupFailedParams {
    pub error_code: String,
    pub plugin_id: Option<String>,
    pub setting_id: Option<String>,
    pub transport: Option<String>,
}

/// Enumerates every user-visible Ora failure and its exact interpolation parameters.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(tag = "code", content = "params", rename_all = "snake_case")]
#[ts(export_to = "error.ts")]
pub enum PublicError {
    InternalError(Box<RecoveryCheckpointParams>),
    InvalidRequest(EmptyErrorParams),
    SkillNameBlank(EmptyErrorParams),
    SkillNameInvalid(EmptyErrorParams),
    SkillNameTooLong(EmptyErrorParams),
    SkillDescriptionBlank(EmptyErrorParams),
    SkillDescriptionTooLarge(EmptyErrorParams),
    SkillNameConflict(EmptyErrorParams),
    SkillNotFound(EmptyErrorParams),
    SelectedSkillUnavailable(SelectedSkillUnavailableParams),
    AgentNameBlank(EmptyErrorParams),
    AgentNameConflict(EmptyErrorParams),
    AgentNotFound(EmptyErrorParams),
    PluginNotFound(EmptyErrorParams),
    PluginOperationBusy(EmptyErrorParams),
    PluginPackageUnreadable(EmptyErrorParams),
    PluginResolverUnsupported(EmptyErrorParams),
    PluginVersionAlreadyInstalled(EmptyErrorParams),
    PackMemberUnreadable(PackMemberParams),
    PackMemberResolverUnsupported(PackMemberParams),
    PackUninstallPlanChanged(EmptyErrorParams),
    PluginUninstallDirectoryOccupied(EmptyErrorParams),
    PluginLogLevelsReadOnly(PluginLogLevelsFileParams),
    PluginLogLevelsWriteFailed(PluginLogLevelsFileParams),
    PluginHostIncompatible(EmptyErrorParams),
    PluginPackageInvalid(PluginPackageInvalidParams),
    ProxyAuthenticationFailed(EmptyErrorParams),
    PackMemberDuplicate(PackMemberParams),
    PackSelfReference(PackMemberParams),
    PackMemberNotFound(PackMemberParams),
    PackMemberNested(PackMemberParams),
    PackNoApplicableMembers(PackMemberParams),
    MarketplaceS3CredentialsRequired(EmptyErrorParams),
    MarketplaceArtifactRetrievalFieldInvalid(MarketplaceArtifactRetrievalFieldInvalidParams),
    PluginConfigurationDeclarationInvalid(EmptyErrorParams),
    PluginConfigurationNotDeclared(EmptyErrorParams),
    ConfigurationRevisionConflict(EmptyErrorParams),
    PluginConfigurationDeclarationChanged(EmptyErrorParams),
    ConfigurationLoadFailed(EmptyErrorParams),
    PluginConfigurationValidation(PluginConfigurationValidationParams),
    PluginConfigurationRecoveryNotRequired(EmptyErrorParams),
    ProjectNotFound(EmptyErrorParams),
    ProjectWorkspaceNotDirectory(EmptyErrorParams),
    TaskNotFound(EmptyErrorParams),
    ScheduledTaskNotFound(EmptyErrorParams),
    ScheduledTaskConflict(EmptyErrorParams),
    ScheduledRunNotFound(EmptyErrorParams),
    ScheduledRunArtifactNotFound(EmptyErrorParams),
    ResourceInUse(EmptyErrorParams),
    WorktreeRequiresGitRepository(EmptyErrorParams),
    TaskBaseBranchRequired(EmptyErrorParams),
    TaskBaseBranchNotFound(TaskBaseBranchNotFoundParams),
    WorktreeNotFound(EmptyErrorParams),
    WorkspaceDiffBaselineUnavailable(EmptyErrorParams),
    WorkspaceDiffCommitMessageBlank(EmptyErrorParams),
    WorkspaceUnstageConflict(EmptyErrorParams),
    WorkspaceDiffTooLarge(EmptyErrorParams),
    WorkspaceNotGitRepository(EmptyErrorParams),
    WorkspaceLocationUnsupported(EmptyErrorParams),
    WorkspaceBusy(WorkspaceBusyParams),
    SessionNotFound(EmptyErrorParams),
    AgentNotInstalled(EmptyErrorParams),
    AgentRuntimeUnavailable(EmptyErrorParams),
    AgentStartFailed(EmptyErrorParams),
    AgentTimedOut(EmptyErrorParams),
    AgentNotStopped(EmptyErrorParams),
    AgentAuthenticationRequired(EmptyErrorParams),
    AgentModelDiscoveryFailed(EmptyErrorParams),
    SessionBusy(EmptyErrorParams),
    SessionStopped(EmptyErrorParams),
    PromptCancelled(EmptyErrorParams),
    SessionLoadUnsupported(EmptyErrorParams),
    SessionMcpSetupFailed(Box<SessionMcpSetupFailedParams>),
    SessionHistoryDegraded(EmptyErrorParams),
    SessionAgentUnchanged(EmptyErrorParams),
    SessionBranchNotAllowed(EmptyErrorParams),
    SessionBranchMessageUnchanged(EmptyErrorParams),
    SessionBranchTranscriptTooLarge(EmptyErrorParams),
    PermissionRequestNotPending(EmptyErrorParams),
    PermissionOptionInvalid(EmptyErrorParams),
    PromptEmpty(EmptyErrorParams),
    PromptTooLarge(EmptyErrorParams),
    WorkspaceUnavailable(EmptyErrorParams),
    TaskWorktreeUnavailable(EmptyErrorParams),
    FileSystemPathNotFound(EmptyErrorParams),
    FileSystemPathPermissionDenied(EmptyErrorParams),
    FileSystemPathAlreadyExists(EmptyErrorParams),
    FileSystemPathOutsideWorkspace(EmptyErrorParams),
    FileSystemFileTooLarge(EmptyErrorParams),
    FileSystemFileNotText(EmptyErrorParams),
    RemoteConnectionUnavailable(EmptyErrorParams),
    WorktreeRootNotAbsolute(EmptyErrorParams),
    WorktreeRootNotDirectory(EmptyErrorParams),
    OpenLocationFailed(OpenLocationFailedParams),
    DesktopUpdateReleaseReplaced(EmptyErrorParams),
    DesktopUpdateNoPendingUpdate(EmptyErrorParams),
    DiagnosticExportDestinationProtected(EmptyErrorParams),
    DiagnosticExportDestinationBusy(EmptyErrorParams),
    DiagnosticExportInProgress(EmptyErrorParams),
    DiagnosticExportDestinationUnavailable(EmptyErrorParams),
    DiagnosticExportPermissionDenied(EmptyErrorParams),
    DiagnosticExportStorageFull(EmptyErrorParams),
    DiagnosticExportSessionUnavailable(EmptyErrorParams),
    SkillManifestMissing(EmptyErrorParams),
    SkillManifestInvalid(EmptyErrorParams),
    SkillManifestNameBlank(EmptyErrorParams),
    SkillManifestDescriptionBlank(EmptyErrorParams),
    SkillManifestNameInvalid(EmptyErrorParams),
    SkillFolderConflict(SkillFolderConflictParams),
    SkillManifestNotFound(EmptyErrorParams),
    SkillManifestTooLarge(EmptyErrorParams),
    TooManySkills(EmptyErrorParams),
    ArchiveFormatUnsupported(EmptyErrorParams),
    ArchiveFormatMismatch(EmptyErrorParams),
    ArchiveCorrupt(EmptyErrorParams),
    ArchiveEncryptedUnsupported(EmptyErrorParams),
    ArchiveSpecialEntryUnsupported(EmptyErrorParams),
    ArchivePathEncodingInvalid(EmptyErrorParams),
    ArchivePathCaseConflict(EmptyErrorParams),
    PathSegmentTooLong(EmptyErrorParams),
    PathTooLong(EmptyErrorParams),
    PathTooDeep(EmptyErrorParams),
    ArchiveExpansionRatioExceeded(EmptyErrorParams),
    ImportPreparationTimeout(EmptyErrorParams),
    ImportSessionExpired(EmptyErrorParams),
    ImportSessionCancelled(EmptyErrorParams),
    ImportSessionCommitInProgress(EmptyErrorParams),
    ImportSessionAlreadyCommitted(EmptyErrorParams),
    SkillStorageInconsistent(EmptyErrorParams),
    WorkflowNameBlank(EmptyErrorParams),
    WorkflowNameConflict(EmptyErrorParams),
    WorkflowNotFound(EmptyErrorParams),
    WorkflowSnapshotNotFound(EmptyErrorParams),
    WorkflowVersionAlreadyExists(EmptyErrorParams),
    WorkflowVersionInvalid(EmptyErrorParams),
    WorkflowVersionReserved(EmptyErrorParams),
    WorkflowCannotDeleteDraft(EmptyErrorParams),
    WorkflowCannotDeleteActiveVersion(EmptyErrorParams),
    WorkflowActiveRuns(EmptyErrorParams),
    WorkflowCannotRollbackToDraft(EmptyErrorParams),
    WorkflowCannotActivateDraft(EmptyErrorParams),
    WorkflowSnapshotInUse(EmptyErrorParams),
    WorkflowNoPublishedSnapshot(EmptyErrorParams),
    WorkflowRunCannotUseDraftSnapshot(EmptyErrorParams),
    WorkflowRunNotFound(EmptyErrorParams),
    WorkflowRunActive(EmptyErrorParams),
    WorkflowRunWorkflowDeleted(WorkflowRunWorkflowDeletedParams),
    WorkflowRunGraphParse(EmptyErrorParams),
    WorkflowRunValidation(EmptyErrorParams),
    WorkflowRunInputInvalid(WorkflowRunInputInvalidParams),
    WorkflowExecutorRequired(WorkflowExecutorRequiredParams),
    WorkflowSkillNotFound(Box<WorkflowSkillNotFoundParams>),
    WorkflowLocalSkillReadFailed(Box<WorkflowLocalSkillReadFailedParams>),
    WorkflowSkillAmbiguous(Box<WorkflowSkillAmbiguousParams>),
    WorkflowMcpNotFound(Box<WorkflowMcpNotFoundParams>),
    WorkflowScriptInterpreterNotFound(Box<WorkflowScriptInterpreterNotFoundParams>),
    WorkflowRoleNotFound(EmptyErrorParams),
    WorkflowRunStartFailed(EmptyErrorParams),
    WorkflowScriptOriginBlocked(EmptyErrorParams),
    ScriptInvalidConfig(Box<ScriptInvalidConfigParams>),
    WorkflowRunCancelTeardownPending(EmptyErrorParams),
    WorkflowRunCancelTeardownUnconfirmed(EmptyErrorParams),
    WorkflowRunNotRestartable(EmptyErrorParams),
    WorkflowRunNotResumable(Box<RecoveryCheckpointParams>),
    WorkflowRecoveryGitUnsupported(Box<RecoveryGitUnsupportedParams>),
    WorkflowSnapshotIncompatibleWithResume(WorkflowSnapshotIncompatibleWithResumeParams),
    WorkflowRunNotEditable(EmptyErrorParams),
    WorkflowNodeNotFound(EmptyErrorParams),
    WorkflowNodeNotAwaitingInput(EmptyErrorParams),
    WorkflowNodeNotDiagnosable(EmptyErrorParams),
    WorkflowNodeIncomplete(WorkflowNodeIncompleteParams),
    WorkflowNodeTurnChanged(WorkflowNodeTurnChangedParams),
    WorkflowNodeOutputChanged(WorkflowNodeOutputChangedParams),
    WorkflowNodeSignalChanged(Box<WorkflowNodeSignalChangedParams>),
    WorkflowNodeChecklistChanged(Box<WorkflowNodeChecklistChangedParams>),
    /// The run moved on since the preview was taken; the page previews again.
    WorkflowDebugStalePreview(EmptyErrorParams),
    /// A confirmation for this run is stopping or holds an unreleased fence.
    WorkflowDebugOperationActive(Box<RecoveryCheckpointParams>),
    /// The request key already names another preview of the same run.
    WorkflowDebugRequestConflict(EmptyErrorParams),
    WorkflowDebugPatchInvalid(WorkflowDebugPatchInvalidParams),
    WorkflowDebugTargetRejected(WorkflowDebugTargetRejectedParams),
    NativeSessionNotFound(EmptyErrorParams),
    NativeSessionUnsupportedLayout(EmptyErrorParams),
    NativeSessionStoreTooLarge(EmptyErrorParams),
    NativeSessionUnprocessable(EmptyErrorParams),
}

impl PublicError {
    /// Returns the stable code without requiring adapters to repeat a second mapping table.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InternalError(_) => "internal_error",
            Self::InvalidRequest(_) => "invalid_request",
            Self::SkillNameBlank(_) => "skill_name_blank",
            Self::SkillNameInvalid(_) => "skill_name_invalid",
            Self::SkillNameTooLong(_) => "skill_name_too_long",
            Self::SkillDescriptionBlank(_) => "skill_description_blank",
            Self::SkillDescriptionTooLarge(_) => "skill_description_too_large",
            Self::SkillNameConflict(_) => "skill_name_conflict",
            Self::SkillNotFound(_) => "skill_not_found",
            Self::SelectedSkillUnavailable(_) => "selected_skill_unavailable",
            Self::AgentNameBlank(_) => "agent_name_blank",
            Self::AgentNameConflict(_) => "agent_name_conflict",
            Self::AgentNotFound(_) => "agent_not_found",
            Self::PluginNotFound(_) => "plugin_not_found",
            Self::PluginOperationBusy(_) => "plugin_operation_busy",
            Self::PluginPackageUnreadable(_) => "plugin_package_unreadable",
            Self::PluginResolverUnsupported(_) => "plugin_resolver_unsupported",
            Self::PluginVersionAlreadyInstalled(_) => "plugin_version_already_installed",
            Self::PackMemberUnreadable(_) => "pack_member_unreadable",
            Self::PackMemberResolverUnsupported(_) => "pack_member_resolver_unsupported",
            Self::PackUninstallPlanChanged(_) => "pack_uninstall_plan_changed",
            Self::PluginUninstallDirectoryOccupied(_) => "plugin_uninstall_directory_occupied",
            Self::PluginLogLevelsReadOnly(_) => "plugin_log_levels_read_only",
            Self::PluginLogLevelsWriteFailed(_) => "plugin_log_levels_write_failed",
            Self::PluginHostIncompatible(_) => "plugin_host_incompatible",
            Self::PluginPackageInvalid(_) => "plugin_package_invalid",
            Self::ProxyAuthenticationFailed(_) => "proxy_authentication_failed",
            Self::PackMemberDuplicate(_) => "pack_member_duplicate",
            Self::PackSelfReference(_) => "pack_self_reference",
            Self::PackMemberNotFound(_) => "pack_member_not_found",
            Self::PackMemberNested(_) => "pack_member_nested",
            Self::PackNoApplicableMembers(_) => "pack_no_applicable_members",
            Self::MarketplaceS3CredentialsRequired(_) => "marketplace_s3_credentials_required",
            Self::MarketplaceArtifactRetrievalFieldInvalid(_) => {
                "marketplace_artifact_retrieval_field_invalid"
            }
            Self::PluginConfigurationDeclarationInvalid(_) => {
                "plugin_configuration_declaration_invalid"
            }
            Self::PluginConfigurationNotDeclared(_) => "plugin_configuration_not_declared",
            Self::ConfigurationRevisionConflict(_) => "configuration_revision_conflict",
            Self::PluginConfigurationDeclarationChanged(_) => {
                "plugin_configuration_declaration_changed"
            }
            Self::ConfigurationLoadFailed(_) => "configuration_load_failed",
            Self::PluginConfigurationValidation(_) => "plugin_configuration_validation",
            Self::PluginConfigurationRecoveryNotRequired(_) => {
                "plugin_configuration_recovery_not_required"
            }
            Self::ProjectNotFound(_) => "project_not_found",
            Self::ProjectWorkspaceNotDirectory(_) => "project_workspace_not_directory",
            Self::TaskNotFound(_) => "task_not_found",
            Self::ScheduledTaskNotFound(_) => "scheduled_task_not_found",
            Self::ScheduledTaskConflict(_) => "scheduled_task_conflict",
            Self::ScheduledRunNotFound(_) => "scheduled_run_not_found",
            Self::ScheduledRunArtifactNotFound(_) => "scheduled_run_artifact_not_found",
            Self::ResourceInUse(_) => "resource_in_use",
            Self::WorktreeRequiresGitRepository(_) => "worktree_requires_git_repository",
            Self::TaskBaseBranchRequired(_) => "task_base_branch_required",
            Self::TaskBaseBranchNotFound(_) => "task_base_branch_not_found",
            Self::WorktreeNotFound(_) => "worktree_not_found",
            Self::WorkspaceDiffBaselineUnavailable(_) => "workspace_diff_baseline_unavailable",
            Self::WorkspaceDiffCommitMessageBlank(_) => "workspace_diff_commit_message_blank",
            Self::WorkspaceUnstageConflict(_) => "workspace_unstage_conflict",
            Self::WorkspaceDiffTooLarge(_) => "workspace_diff_too_large",
            Self::WorkspaceNotGitRepository(_) => "workspace_not_git_repository",
            Self::WorkspaceLocationUnsupported(_) => "workspace_location_unsupported",
            Self::WorkspaceBusy(_) => "workspace_busy",
            Self::SessionNotFound(_) => "session_not_found",
            Self::AgentNotInstalled(_) => "agent_not_installed",
            Self::AgentRuntimeUnavailable(_) => "agent_runtime_unavailable",
            Self::AgentStartFailed(_) => "agent_start_failed",
            Self::AgentTimedOut(_) => "agent_timed_out",
            Self::AgentNotStopped(_) => "agent_not_stopped",
            Self::AgentAuthenticationRequired(_) => "agent_authentication_required",
            Self::AgentModelDiscoveryFailed(_) => "agent_model_discovery_failed",
            Self::SessionBusy(_) => "session_busy",
            Self::SessionStopped(_) => "session_stopped",
            Self::PromptCancelled(_) => "prompt_cancelled",
            Self::SessionLoadUnsupported(_) => "session_load_unsupported",
            Self::SessionMcpSetupFailed(_) => "session_mcp_setup_failed",
            Self::SessionHistoryDegraded(_) => "session_history_degraded",
            Self::SessionAgentUnchanged(_) => "session_agent_unchanged",
            Self::SessionBranchNotAllowed(_) => "session_branch_not_allowed",
            Self::SessionBranchMessageUnchanged(_) => "session_branch_message_unchanged",
            Self::SessionBranchTranscriptTooLarge(_) => "session_branch_transcript_too_large",
            Self::PermissionRequestNotPending(_) => "permission_request_not_pending",
            Self::PermissionOptionInvalid(_) => "permission_option_invalid",
            Self::PromptEmpty(_) => "prompt_empty",
            Self::PromptTooLarge(_) => "prompt_too_large",
            Self::WorkspaceUnavailable(_) => "workspace_unavailable",
            Self::TaskWorktreeUnavailable(_) => "task_worktree_unavailable",
            Self::FileSystemPathNotFound(_) => "file_system_path_not_found",
            Self::FileSystemPathPermissionDenied(_) => "file_system_path_permission_denied",
            Self::FileSystemPathAlreadyExists(_) => "file_system_path_already_exists",
            Self::FileSystemPathOutsideWorkspace(_) => "file_system_path_outside_workspace",
            Self::FileSystemFileTooLarge(_) => "file_system_file_too_large",
            Self::FileSystemFileNotText(_) => "file_system_file_not_text",
            Self::RemoteConnectionUnavailable(_) => "remote_connection_unavailable",
            Self::WorktreeRootNotAbsolute(_) => "worktree_root_not_absolute",
            Self::WorktreeRootNotDirectory(_) => "worktree_root_not_directory",
            Self::OpenLocationFailed(_) => "open_location_failed",
            Self::DesktopUpdateReleaseReplaced(_) => "desktop_update_release_replaced",
            Self::DesktopUpdateNoPendingUpdate(_) => "desktop_update_no_pending_update",
            Self::DiagnosticExportDestinationProtected(_) => {
                "diagnostic_export_destination_protected"
            }
            Self::DiagnosticExportDestinationBusy(_) => "diagnostic_export_destination_busy",
            Self::DiagnosticExportInProgress(_) => "diagnostic_export_in_progress",
            Self::DiagnosticExportDestinationUnavailable(_) => {
                "diagnostic_export_destination_unavailable"
            }
            Self::DiagnosticExportPermissionDenied(_) => "diagnostic_export_permission_denied",
            Self::DiagnosticExportStorageFull(_) => "diagnostic_export_storage_full",
            Self::DiagnosticExportSessionUnavailable(_) => "diagnostic_export_session_unavailable",
            Self::SkillManifestMissing(_) => "skill_manifest_missing",
            Self::SkillManifestInvalid(_) => "skill_manifest_invalid",
            Self::SkillManifestNameBlank(_) => "skill_manifest_name_blank",
            Self::SkillManifestDescriptionBlank(_) => "skill_manifest_description_blank",
            Self::SkillManifestNameInvalid(_) => "skill_manifest_name_invalid",
            Self::SkillFolderConflict(_) => "skill_folder_conflict",
            Self::SkillManifestNotFound(_) => "skill_manifest_not_found",
            Self::SkillManifestTooLarge(_) => "skill_manifest_too_large",
            Self::TooManySkills(_) => "too_many_skills",
            Self::ArchiveFormatUnsupported(_) => "archive_format_unsupported",
            Self::ArchiveFormatMismatch(_) => "archive_format_mismatch",
            Self::ArchiveCorrupt(_) => "archive_corrupt",
            Self::ArchiveEncryptedUnsupported(_) => "archive_encrypted_unsupported",
            Self::ArchiveSpecialEntryUnsupported(_) => "archive_special_entry_unsupported",
            Self::ArchivePathEncodingInvalid(_) => "archive_path_encoding_invalid",
            Self::ArchivePathCaseConflict(_) => "archive_path_case_conflict",
            Self::PathSegmentTooLong(_) => "path_segment_too_long",
            Self::PathTooLong(_) => "path_too_long",
            Self::PathTooDeep(_) => "path_too_deep",
            Self::ArchiveExpansionRatioExceeded(_) => "archive_expansion_ratio_exceeded",
            Self::ImportPreparationTimeout(_) => "import_preparation_timeout",
            Self::ImportSessionExpired(_) => "import_session_expired",
            Self::ImportSessionCancelled(_) => "import_session_cancelled",
            Self::ImportSessionCommitInProgress(_) => "import_session_commit_in_progress",
            Self::ImportSessionAlreadyCommitted(_) => "import_session_already_committed",
            Self::SkillStorageInconsistent(_) => "skill_storage_inconsistent",
            Self::WorkflowNameBlank(_) => "workflow_name_blank",
            Self::WorkflowNameConflict(_) => "workflow_name_conflict",
            Self::WorkflowNotFound(_) => "workflow_not_found",
            Self::WorkflowSnapshotNotFound(_) => "workflow_snapshot_not_found",
            Self::WorkflowVersionAlreadyExists(_) => "workflow_version_already_exists",
            Self::WorkflowVersionInvalid(_) => "workflow_version_invalid",
            Self::WorkflowVersionReserved(_) => "workflow_version_reserved",
            Self::WorkflowCannotDeleteDraft(_) => "workflow_cannot_delete_draft",
            Self::WorkflowCannotDeleteActiveVersion(_) => "workflow_cannot_delete_active_version",
            Self::WorkflowActiveRuns(_) => "workflow_active_runs",
            Self::WorkflowCannotRollbackToDraft(_) => "workflow_cannot_rollback_to_draft",
            Self::WorkflowCannotActivateDraft(_) => "workflow_cannot_activate_draft",
            Self::WorkflowSnapshotInUse(_) => "workflow_snapshot_in_use",
            Self::WorkflowNoPublishedSnapshot(_) => "workflow_no_published_snapshot",
            Self::WorkflowRunCannotUseDraftSnapshot(_) => "workflow_run_cannot_use_draft_snapshot",
            Self::WorkflowRunNotFound(_) => "workflow_run_not_found",
            Self::WorkflowRunActive(_) => "workflow_run_active",
            Self::WorkflowRunWorkflowDeleted(_) => "workflow_run_workflow_deleted",
            Self::WorkflowRunGraphParse(_) => "workflow_run_graph_parse",
            Self::WorkflowRunValidation(_) => "workflow_run_validation",
            Self::WorkflowRunInputInvalid(_) => "workflow_run_input_invalid",
            Self::WorkflowExecutorRequired(_) => "workflow_executor_required",
            Self::WorkflowSkillNotFound(_) => "workflow_skill_not_found",
            Self::WorkflowLocalSkillReadFailed(_) => "workflow_local_skill_read_failed",
            Self::WorkflowSkillAmbiguous(_) => "workflow_skill_ambiguous",
            Self::WorkflowMcpNotFound(_) => "workflow_mcp_not_found",
            Self::WorkflowScriptInterpreterNotFound(_) => "workflow_script_interpreter_not_found",
            Self::WorkflowRoleNotFound(_) => "workflow_role_not_found",
            Self::WorkflowRunStartFailed(_) => "workflow_run_start_failed",
            Self::WorkflowScriptOriginBlocked(_) => "workflow_script_origin_blocked",
            Self::ScriptInvalidConfig(_) => "script_invalid_config",
            Self::WorkflowRunCancelTeardownPending(_) => "workflow_run_cancel_teardown_pending",
            Self::WorkflowRunCancelTeardownUnconfirmed(_) => {
                "workflow_run_cancel_teardown_unconfirmed"
            }
            Self::WorkflowRunNotRestartable(_) => "workflow_run_not_restartable",
            Self::WorkflowRunNotResumable(_) => "workflow_run_not_resumable",
            Self::WorkflowRecoveryGitUnsupported(_) => "workflow_recovery_git_unsupported",
            Self::WorkflowSnapshotIncompatibleWithResume(_) => {
                "workflow_snapshot_incompatible_with_resume"
            }
            Self::WorkflowRunNotEditable(_) => "workflow_run_not_editable",
            Self::WorkflowNodeNotFound(_) => "workflow_node_not_found",
            Self::WorkflowNodeNotAwaitingInput(_) => "workflow_node_not_awaiting_input",
            Self::WorkflowNodeNotDiagnosable(_) => "workflow_node_not_diagnosable",
            Self::WorkflowNodeIncomplete(_) => "workflow_node_incomplete",
            Self::WorkflowNodeTurnChanged(_) => "workflow_node_turn_changed",
            Self::WorkflowNodeOutputChanged(_) => "workflow_node_output_changed",
            Self::WorkflowNodeSignalChanged(_) => "workflow_node_signal_changed",
            Self::WorkflowNodeChecklistChanged(_) => "workflow_node_checklist_changed",
            Self::WorkflowDebugStalePreview(_) => "workflow_debug_stale_preview",
            Self::WorkflowDebugOperationActive(_) => "workflow_debug_operation_active",
            Self::WorkflowDebugRequestConflict(_) => "workflow_debug_request_conflict",
            Self::WorkflowDebugPatchInvalid(_) => "workflow_debug_patch_invalid",
            Self::WorkflowDebugTargetRejected(_) => "workflow_debug_target_rejected",
            Self::NativeSessionNotFound(_) => "native_session_not_found",
            Self::NativeSessionUnsupportedLayout(_) => "native_session_unsupported_layout",
            Self::NativeSessionStoreTooLarge(_) => "native_session_store_too_large",
            Self::NativeSessionUnprocessable(_) => "native_session_unprocessable",
        }
    }
}

/// Carries one validated public error and the request identifier used in runtime logs.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct ContractError {
    #[serde(flatten)]
    #[ts(flatten)]
    pub error: PublicError,
    pub request_id: RequestId,
}

pub(crate) fn export(config: &Config) -> Result<(), ExportError> {
    RequestId::export_all(config)?;
    EmptyErrorParams::export_all(config)?;
    WorkspaceBusyParams::export_all(config)?;
    RecoveryCheckpointParams::export_all(config)?;
    OpenLocationTarget::export_all(config)?;
    OpenLocationFailedParams::export_all(config)?;
    SkillFolderConflictParams::export_all(config)?;
    SelectedSkillUnavailableParams::export_all(config)?;
    PluginLogLevelsFileParams::export_all(config)?;
    WorkflowNodeChecklistChangedParams::export_all(config)?;
    WorkflowRunWorkflowDeletedParams::export_all(config)?;
    WorkflowSnapshotIncompatibleWithResumeParams::export_all(config)?;
    WorkflowDebugPatchInvalidParams::export_all(config)?;
    WorkflowDebugTargetRejectedParams::export_all(config)?;
    WorkflowRunInputInvalidParams::export_all(config)?;
    WorkflowExecutorRequiredParams::export_all(config)?;
    TaskBaseBranchNotFoundParams::export_all(config)?;
    PackMemberParams::export_all(config)?;
    PluginConfigurationFieldError::export_all(config)?;
    PluginConfigurationValidationParams::export_all(config)?;
    PluginPackageInvalidParams::export_all(config)?;
    MarketplaceArtifactRetrievalFieldInvalidParams::export_all(config)?;
    WorkflowLocalSkillReadFailedParams::export_all(config)?;
    WorkflowSkillAmbiguousParams::export_all(config)?;
    PublicError::export_all(config)?;
    ContractError::export_all(config)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        ContractError, EmptyErrorParams, MarketplaceArtifactRetrievalFieldInvalidParams,
        OpenLocationFailedParams, OpenLocationTarget, PackMemberParams,
        PluginConfigurationValidationParams, PluginLogLevelsFileParams, PluginPackageInvalidParams,
        PublicError, RecoveryGitUnsupportedParams, RequestId, SelectedSkillUnavailableParams,
        SessionMcpSetupFailedParams, SkillFolderConflictParams, TaskBaseBranchNotFoundParams,
        WorkflowDebugPatchInvalidParams, WorkflowDebugTargetRejectedParams,
        WorkflowLocalSkillReadFailedParams, WorkflowMcpNotFoundParams,
        WorkflowNodeChecklistChangedParams, WorkflowNodeCompletionBlocker,
        WorkflowNodeCompletionBlockerKind, WorkflowNodeIncompleteParams,
        WorkflowNodeOutputChangedParams, WorkflowNodeSignalChangedParams,
        WorkflowNodeTurnChangedParams, WorkflowNodeTurnKey, WorkflowRunInputInvalidParams,
        WorkflowRunWorkflowDeletedParams, WorkflowScriptInterpreterNotFoundParams,
        WorkflowSkillAmbiguousParams, WorkflowSkillNotFoundParams,
        WorkflowSnapshotIncompatibleWithResumeParams, WorkspaceBusyParams, WorktreeHolder,
    };
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use uuid::uuid;

    #[test]
    fn serializes_a_transport_neutral_error_without_a_message_or_envelope() {
        let error = ContractError {
            error: PublicError::ProjectNotFound(EmptyErrorParams {}),
            request_id: RequestId::from_uuid(uuid!("550e8400-e29b-41d4-a716-446655440000")),
        };

        assert_eq!(
            serde_json::to_value(error).unwrap(),
            json!({
                "code": "project_not_found",
                "params": {},
                "requestId": "550e8400-e29b-41d4-a716-446655440000",
            })
        );
    }

    /// Builds one representative value for every public error variant.
    ///
    /// The trailing match is exhaustive on purpose: adding a `PublicError` variant fails
    /// compilation here until the sample list is updated, so code/serde drift cannot skip a
    /// newly added variant.
    fn public_error_samples() -> Vec<PublicError> {
        let empty = EmptyErrorParams {};
        let samples = vec![
            PublicError::ProxyAuthenticationFailed(empty),
            PublicError::WorkflowRunGraphParse(empty),
            PublicError::WorkflowRunValidation(empty),
            PublicError::WorkflowRoleNotFound(empty),
            PublicError::WorkflowRunStartFailed(empty),
            PublicError::WorkflowRunNotRestartable(empty),
            PublicError::WorkflowRunNotEditable(empty),
            PublicError::InternalError(Box::default()),
            PublicError::InvalidRequest(empty),
            PublicError::SkillNameBlank(empty),
            PublicError::SkillNameInvalid(empty),
            PublicError::SkillNameTooLong(empty),
            PublicError::SkillDescriptionBlank(empty),
            PublicError::SkillDescriptionTooLarge(empty),
            PublicError::SkillNameConflict(empty),
            PublicError::SkillNotFound(empty),
            PublicError::SelectedSkillUnavailable(SelectedSkillUnavailableParams {
                skill_name: "review".to_string(),
                position: 1,
            }),
            PublicError::AgentNameBlank(empty),
            PublicError::AgentNameConflict(empty),
            PublicError::AgentNotFound(empty),
            PublicError::PluginNotFound(empty),
            PublicError::PluginOperationBusy(empty),
            PublicError::PluginPackageUnreadable(empty),
            PublicError::PluginResolverUnsupported(empty),
            PublicError::PluginVersionAlreadyInstalled(empty),
            PublicError::PackMemberUnreadable(PackMemberParams {
                plugin_id: "official/example".to_owned(),
            }),
            PublicError::PackUninstallPlanChanged(EmptyErrorParams {}),
            PublicError::PackMemberResolverUnsupported(PackMemberParams {
                plugin_id: "official/example".to_owned(),
            }),
            PublicError::PluginUninstallDirectoryOccupied(empty),
            PublicError::PluginLogLevelsReadOnly(PluginLogLevelsFileParams {
                path: "plugins/log-levels.json".to_owned(),
            }),
            PublicError::PluginLogLevelsWriteFailed(PluginLogLevelsFileParams {
                path: "plugins/log-levels.json".to_owned(),
            }),
            PublicError::PluginHostIncompatible(empty),
            PublicError::PluginPackageInvalid(PluginPackageInvalidParams {
                field: "description".to_owned(),
                message: "missing field `description`".to_owned(),
            }),
            PublicError::PackMemberDuplicate(PackMemberParams {
                plugin_id: "official/ora-space.python-core".to_string(),
            }),
            PublicError::PackSelfReference(PackMemberParams {
                plugin_id: "official/ora-space.python-extension-pack".to_string(),
            }),
            PublicError::PackMemberNotFound(PackMemberParams {
                plugin_id: "official/ora-space.python-core".to_string(),
            }),
            PublicError::PackMemberNested(PackMemberParams {
                plugin_id: "official/ora-space.nested-pack".to_string(),
            }),
            PublicError::PackNoApplicableMembers(PackMemberParams {
                plugin_id: "official/ora-space.python-extension-pack".to_string(),
            }),
            PublicError::MarketplaceS3CredentialsRequired(empty),
            PublicError::MarketplaceArtifactRetrievalFieldInvalid(
                MarketplaceArtifactRetrievalFieldInvalidParams {
                    field: "endpoint".to_owned(),
                },
            ),
            PublicError::PluginConfigurationDeclarationInvalid(empty),
            PublicError::PluginConfigurationNotDeclared(empty),
            PublicError::ConfigurationRevisionConflict(empty),
            PublicError::PluginConfigurationDeclarationChanged(empty),
            PublicError::ConfigurationLoadFailed(empty),
            PublicError::PluginConfigurationValidation(PluginConfigurationValidationParams {
                field_errors: Vec::new(),
            }),
            PublicError::PluginConfigurationRecoveryNotRequired(empty),
            PublicError::ProjectNotFound(empty),
            PublicError::ProjectWorkspaceNotDirectory(empty),
            PublicError::TaskNotFound(empty),
            PublicError::ScheduledTaskNotFound(empty),
            PublicError::ScheduledTaskConflict(empty),
            PublicError::ScheduledRunNotFound(empty),
            PublicError::ScheduledRunArtifactNotFound(empty),
            PublicError::ResourceInUse(empty),
            PublicError::WorktreeRequiresGitRepository(empty),
            PublicError::TaskBaseBranchRequired(empty),
            PublicError::TaskBaseBranchNotFound(TaskBaseBranchNotFoundParams {
                branch_name: "main".to_string(),
            }),
            PublicError::WorktreeNotFound(empty),
            PublicError::WorkspaceDiffBaselineUnavailable(empty),
            PublicError::WorkspaceDiffCommitMessageBlank(empty),
            PublicError::WorkspaceUnstageConflict(empty),
            PublicError::WorkspaceDiffTooLarge(empty),
            PublicError::WorkspaceNotGitRepository(empty),
            PublicError::WorkspaceLocationUnsupported(empty),
            PublicError::WorkspaceBusy(WorkspaceBusyParams {
                holders: vec![WorktreeHolder {
                    kind: "run".into(),
                    id: "blocking-run".into(),
                    name: "Blocking run".into(),
                    status: "waiting_input".into(),
                }],
            }),
            PublicError::SessionNotFound(empty),
            PublicError::AgentNotInstalled(empty),
            PublicError::AgentRuntimeUnavailable(empty),
            PublicError::AgentStartFailed(empty),
            PublicError::AgentTimedOut(empty),
            PublicError::AgentNotStopped(empty),
            PublicError::AgentAuthenticationRequired(empty),
            PublicError::AgentModelDiscoveryFailed(empty),
            PublicError::SessionBusy(empty),
            PublicError::SessionStopped(empty),
            PublicError::PromptCancelled(empty),
            PublicError::SessionLoadUnsupported(empty),
            PublicError::SessionMcpSetupFailed(Box::new(SessionMcpSetupFailedParams {
                error_code: "mcp_http_capability_missing".to_string(),
                plugin_id: Some("ora-space/tavily-search".to_string()),
                setting_id: None,
                transport: Some("http".to_string()),
            })),
            PublicError::SessionHistoryDegraded(empty),
            PublicError::SessionAgentUnchanged(empty),
            PublicError::SessionBranchNotAllowed(empty),
            PublicError::SessionBranchMessageUnchanged(empty),
            PublicError::SessionBranchTranscriptTooLarge(empty),
            PublicError::PermissionRequestNotPending(empty),
            PublicError::PermissionOptionInvalid(empty),
            PublicError::PromptEmpty(empty),
            PublicError::PromptTooLarge(empty),
            PublicError::WorkspaceUnavailable(empty),
            PublicError::TaskWorktreeUnavailable(empty),
            PublicError::FileSystemPathNotFound(empty),
            PublicError::FileSystemPathPermissionDenied(empty),
            PublicError::FileSystemPathAlreadyExists(empty),
            PublicError::FileSystemPathOutsideWorkspace(empty),
            PublicError::FileSystemFileTooLarge(empty),
            PublicError::FileSystemFileNotText(empty),
            PublicError::RemoteConnectionUnavailable(empty),
            PublicError::WorktreeRootNotAbsolute(empty),
            PublicError::WorktreeRootNotDirectory(empty),
            PublicError::OpenLocationFailed(OpenLocationFailedParams {
                target: OpenLocationTarget::Explorer,
            }),
            PublicError::DesktopUpdateReleaseReplaced(empty),
            PublicError::DesktopUpdateNoPendingUpdate(empty),
            PublicError::DiagnosticExportDestinationProtected(empty),
            PublicError::DiagnosticExportDestinationBusy(empty),
            PublicError::DiagnosticExportInProgress(empty),
            PublicError::DiagnosticExportDestinationUnavailable(empty),
            PublicError::DiagnosticExportPermissionDenied(empty),
            PublicError::DiagnosticExportStorageFull(empty),
            PublicError::DiagnosticExportSessionUnavailable(empty),
            PublicError::SkillManifestMissing(empty),
            PublicError::SkillManifestInvalid(empty),
            PublicError::SkillManifestNameBlank(empty),
            PublicError::SkillManifestDescriptionBlank(empty),
            PublicError::SkillManifestNameInvalid(empty),
            PublicError::SkillFolderConflict(SkillFolderConflictParams {
                name: "review".to_string(),
            }),
            PublicError::SkillManifestNotFound(empty),
            PublicError::SkillManifestTooLarge(empty),
            PublicError::TooManySkills(empty),
            PublicError::ArchiveFormatUnsupported(empty),
            PublicError::ArchiveFormatMismatch(empty),
            PublicError::ArchiveCorrupt(empty),
            PublicError::ArchiveEncryptedUnsupported(empty),
            PublicError::ArchiveSpecialEntryUnsupported(empty),
            PublicError::ArchivePathEncodingInvalid(empty),
            PublicError::ArchivePathCaseConflict(empty),
            PublicError::PathSegmentTooLong(empty),
            PublicError::PathTooLong(empty),
            PublicError::PathTooDeep(empty),
            PublicError::ArchiveExpansionRatioExceeded(empty),
            PublicError::ImportPreparationTimeout(empty),
            PublicError::ImportSessionExpired(empty),
            PublicError::ImportSessionCancelled(empty),
            PublicError::ImportSessionCommitInProgress(empty),
            PublicError::ImportSessionAlreadyCommitted(empty),
            PublicError::SkillStorageInconsistent(empty),
            PublicError::WorkflowNameBlank(empty),
            PublicError::WorkflowNameConflict(empty),
            PublicError::WorkflowNotFound(empty),
            PublicError::WorkflowSnapshotNotFound(empty),
            PublicError::WorkflowVersionAlreadyExists(empty),
            PublicError::WorkflowVersionInvalid(empty),
            PublicError::WorkflowVersionReserved(empty),
            PublicError::WorkflowCannotDeleteDraft(empty),
            PublicError::WorkflowCannotDeleteActiveVersion(empty),
            PublicError::WorkflowActiveRuns(empty),
            PublicError::WorkflowCannotRollbackToDraft(empty),
            PublicError::WorkflowCannotActivateDraft(empty),
            PublicError::WorkflowSnapshotInUse(empty),
            PublicError::WorkflowNoPublishedSnapshot(empty),
            PublicError::WorkflowRunCannotUseDraftSnapshot(empty),
            PublicError::WorkflowRunNotFound(empty),
            PublicError::WorkflowRunActive(empty),
            PublicError::WorkflowRunWorkflowDeleted(WorkflowRunWorkflowDeletedParams {
                pre_rollback_checkpoint: None,
            }),
            PublicError::WorkflowRunNotResumable(Box::default()),
            PublicError::WorkflowRecoveryGitUnsupported(Box::new(RecoveryGitUnsupportedParams {
                git_version: "2.34.1".into(),
                minimum_version: "2.41".into(),
                path: Some(".gitattributes".into()),
            })),
            PublicError::WorkflowSnapshotIncompatibleWithResume(
                WorkflowSnapshotIncompatibleWithResumeParams {
                    reason: "node_missing:b".to_string(),
                    pre_rollback_checkpoint: None,
                },
            ),
            PublicError::WorkflowExecutorRequired(super::WorkflowExecutorRequiredParams {
                nodes: vec!["Review, Publish".to_string(), "Check".to_string()],
            }),
            PublicError::WorkflowRunInputInvalid(WorkflowRunInputInvalidParams {
                variable: "count".to_string(),
                reason: "value does not match the declared type number".to_string(),
            }),
            PublicError::WorkflowSkillNotFound(Box::new(WorkflowSkillNotFoundParams {
                node_id: "review".to_string(),
                node_title: "Review".to_string(),
                skill_id: "code_review".to_string(),
                local_skill_name: None,
            })),
            PublicError::WorkflowLocalSkillReadFailed(Box::new(
                WorkflowLocalSkillReadFailedParams {
                    node_id: "review".to_string(),
                    node_title: "Review".to_string(),
                    local_skill_name: "code_review".to_string(),
                },
            )),
            PublicError::WorkflowSkillAmbiguous(Box::new(WorkflowSkillAmbiguousParams {
                node_id: "review".to_string(),
                node_title: "Review".to_string(),
                skill_ref: "code_review".to_string(),
                candidates: vec![
                    "local-uuid (local)".to_string(),
                    "plugin:local/review-pack:code_review (local/review-pack)".to_string(),
                ],
            })),
            PublicError::WorkflowMcpNotFound(Box::new(WorkflowMcpNotFoundParams {
                node_id: "review".to_string(),
                node_title: "Review".to_string(),
                mcp_id: "ora-space.github".to_string(),
            })),
            PublicError::WorkflowScriptInterpreterNotFound(Box::new(
                WorkflowScriptInterpreterNotFoundParams {
                    node_id: "lint".to_string(),
                    node_title: "Run linter".to_string(),
                    runtime: "python".to_string(),
                },
            )),
            PublicError::WorkflowNodeNotFound(empty),
            PublicError::WorkflowNodeNotAwaitingInput(empty),
            PublicError::WorkflowNodeNotDiagnosable(empty),
            PublicError::WorkflowNodeIncomplete(WorkflowNodeIncompleteParams {
                node_id: "review".to_string(),
                blockers: vec![WorkflowNodeCompletionBlocker {
                    kind: WorkflowNodeCompletionBlockerKind::TurnStopped,
                    message: None,
                    params: None,
                }],
            }),
            PublicError::WorkflowNodeTurnChanged(WorkflowNodeTurnChangedParams {
                node_id: "review".to_string(),
                expected: Some(WorkflowNodeTurnKey {
                    user_seq: 1,
                    ended_seq: 2,
                }),
                actual: None,
            }),
            PublicError::WorkflowNodeOutputChanged(WorkflowNodeOutputChangedParams {
                node_id: "review".to_string(),
                expected: Some("sha256:abc".to_string()),
                actual: Some("sha256:def".to_string()),
            }),
            PublicError::WorkflowNodeSignalChanged(Box::new(WorkflowNodeSignalChangedParams {
                node_id: "review".to_string(),
                expected: Some("signal-1".to_string()),
                actual: Some("signal-2".to_string()),
            })),
            PublicError::WorkflowNodeChecklistChanged(Box::new(
                WorkflowNodeChecklistChangedParams {
                    node_id: "review".to_string(),
                    expected_revision: 1,
                    expected_digest: "sha256:abc".to_string(),
                    actual_revision: Some(2),
                    actual_digest: Some("sha256:def".to_string()),
                },
            )),
            PublicError::WorkflowDebugStalePreview(EmptyErrorParams {}),
            PublicError::WorkflowDebugOperationActive(Box::default()),
            PublicError::WorkflowDebugRequestConflict(EmptyErrorParams {}),
            PublicError::WorkflowDebugPatchInvalid(WorkflowDebugPatchInvalidParams {
                detail: None,
                path: "/agentConfig/prompt".to_string(),
                reason: "field is not editable".to_string(),
            }),
            PublicError::WorkflowDebugTargetRejected(WorkflowDebugTargetRejectedParams {
                detail: None,
                reason: "missing_input_evidence: start.text".to_string(),
            }),
            PublicError::WorkflowScriptOriginBlocked(EmptyErrorParams {}),
            PublicError::ScriptInvalidConfig(Box::new(super::ScriptInvalidConfigParams {
                node_id: "script".to_string(),
                node_title: "Compute".to_string(),
                keys: vec!["MODE".to_string()],
            })),
            PublicError::WorkflowRunCancelTeardownPending(EmptyErrorParams {}),
            PublicError::WorkflowRunCancelTeardownUnconfirmed(EmptyErrorParams {}),
            PublicError::NativeSessionNotFound(EmptyErrorParams {}),
            PublicError::NativeSessionUnsupportedLayout(EmptyErrorParams {}),
            PublicError::NativeSessionStoreTooLarge(EmptyErrorParams {}),
            PublicError::NativeSessionUnprocessable(EmptyErrorParams {}),
        ];

        for error in &samples {
            match error {
                PublicError::InternalError(_)
                | PublicError::InvalidRequest(_)
                | PublicError::SkillNameBlank(_)
                | PublicError::SkillNameInvalid(_)
                | PublicError::SkillNameTooLong(_)
                | PublicError::SkillDescriptionBlank(_)
                | PublicError::SkillDescriptionTooLarge(_)
                | PublicError::SkillNameConflict(_)
                | PublicError::SkillNotFound(_)
                | PublicError::SelectedSkillUnavailable(_)
                | PublicError::AgentNameBlank(_)
                | PublicError::AgentNameConflict(_)
                | PublicError::AgentNotFound(_)
                | PublicError::PluginNotFound(_)
                | PublicError::PluginOperationBusy(_)
                | PublicError::PluginPackageUnreadable(_)
                | PublicError::PluginResolverUnsupported(_)
                | PublicError::PluginVersionAlreadyInstalled(_)
                | PublicError::PackMemberUnreadable(_)
                | PublicError::PackMemberResolverUnsupported(_)
                | PublicError::PackUninstallPlanChanged(_)
                | PublicError::PluginUninstallDirectoryOccupied(_)
                | PublicError::PluginLogLevelsReadOnly(_)
                | PublicError::PluginLogLevelsWriteFailed(_)
                | PublicError::PluginHostIncompatible(_)
                | PublicError::PluginPackageInvalid(_)
                | PublicError::ProxyAuthenticationFailed(_)
                | PublicError::PackMemberDuplicate(_)
                | PublicError::PackSelfReference(_)
                | PublicError::PackMemberNotFound(_)
                | PublicError::PackMemberNested(_)
                | PublicError::PackNoApplicableMembers(_)
                | PublicError::MarketplaceS3CredentialsRequired(_)
                | PublicError::MarketplaceArtifactRetrievalFieldInvalid(_)
                | PublicError::PluginConfigurationDeclarationInvalid(_)
                | PublicError::PluginConfigurationNotDeclared(_)
                | PublicError::ConfigurationRevisionConflict(_)
                | PublicError::PluginConfigurationDeclarationChanged(_)
                | PublicError::ConfigurationLoadFailed(_)
                | PublicError::PluginConfigurationValidation(_)
                | PublicError::PluginConfigurationRecoveryNotRequired(_)
                | PublicError::ProjectNotFound(_)
                | PublicError::ProjectWorkspaceNotDirectory(_)
                | PublicError::TaskNotFound(_)
                | PublicError::ScheduledTaskNotFound(_)
                | PublicError::ScheduledTaskConflict(_)
                | PublicError::ScheduledRunNotFound(_)
                | PublicError::ScheduledRunArtifactNotFound(_)
                | PublicError::ResourceInUse(_)
                | PublicError::WorktreeRequiresGitRepository(_)
                | PublicError::TaskBaseBranchRequired(_)
                | PublicError::TaskBaseBranchNotFound(_)
                | PublicError::WorktreeNotFound(_)
                | PublicError::WorkspaceDiffBaselineUnavailable(_)
                | PublicError::WorkspaceDiffCommitMessageBlank(_)
                | PublicError::WorkspaceUnstageConflict(_)
                | PublicError::WorkspaceDiffTooLarge(_)
                | PublicError::WorkspaceNotGitRepository(_)
                | PublicError::WorkspaceLocationUnsupported(_)
                | PublicError::WorkspaceBusy(_)
                | PublicError::SessionNotFound(_)
                | PublicError::AgentNotInstalled(_)
                | PublicError::AgentRuntimeUnavailable(_)
                | PublicError::AgentStartFailed(_)
                | PublicError::AgentTimedOut(_)
                | PublicError::AgentNotStopped(_)
                | PublicError::AgentAuthenticationRequired(_)
                | PublicError::AgentModelDiscoveryFailed(_)
                | PublicError::SessionBusy(_)
                | PublicError::SessionStopped(_)
                | PublicError::PromptCancelled(_)
                | PublicError::SessionLoadUnsupported(_)
                | PublicError::SessionMcpSetupFailed(_)
                | PublicError::SessionHistoryDegraded(_)
                | PublicError::SessionAgentUnchanged(_)
                | PublicError::SessionBranchNotAllowed(_)
                | PublicError::SessionBranchMessageUnchanged(_)
                | PublicError::SessionBranchTranscriptTooLarge(_)
                | PublicError::PermissionRequestNotPending(_)
                | PublicError::PermissionOptionInvalid(_)
                | PublicError::PromptEmpty(_)
                | PublicError::PromptTooLarge(_)
                | PublicError::WorkspaceUnavailable(_)
                | PublicError::TaskWorktreeUnavailable(_)
                | PublicError::FileSystemPathNotFound(_)
                | PublicError::FileSystemPathPermissionDenied(_)
                | PublicError::FileSystemPathAlreadyExists(_)
                | PublicError::FileSystemPathOutsideWorkspace(_)
                | PublicError::FileSystemFileTooLarge(_)
                | PublicError::FileSystemFileNotText(_)
                | PublicError::RemoteConnectionUnavailable(_)
                | PublicError::WorktreeRootNotAbsolute(_)
                | PublicError::WorktreeRootNotDirectory(_)
                | PublicError::OpenLocationFailed(_)
                | PublicError::DesktopUpdateReleaseReplaced(_)
                | PublicError::DesktopUpdateNoPendingUpdate(_)
                | PublicError::DiagnosticExportDestinationProtected(_)
                | PublicError::DiagnosticExportDestinationBusy(_)
                | PublicError::DiagnosticExportInProgress(_)
                | PublicError::DiagnosticExportDestinationUnavailable(_)
                | PublicError::DiagnosticExportPermissionDenied(_)
                | PublicError::DiagnosticExportStorageFull(_)
                | PublicError::DiagnosticExportSessionUnavailable(_)
                | PublicError::SkillManifestMissing(_)
                | PublicError::SkillManifestInvalid(_)
                | PublicError::SkillManifestNameBlank(_)
                | PublicError::SkillManifestDescriptionBlank(_)
                | PublicError::SkillManifestNameInvalid(_)
                | PublicError::SkillFolderConflict(_)
                | PublicError::SkillManifestNotFound(_)
                | PublicError::SkillManifestTooLarge(_)
                | PublicError::TooManySkills(_)
                | PublicError::ArchiveFormatUnsupported(_)
                | PublicError::ArchiveFormatMismatch(_)
                | PublicError::ArchiveCorrupt(_)
                | PublicError::ArchiveEncryptedUnsupported(_)
                | PublicError::ArchiveSpecialEntryUnsupported(_)
                | PublicError::ArchivePathEncodingInvalid(_)
                | PublicError::ArchivePathCaseConflict(_)
                | PublicError::PathSegmentTooLong(_)
                | PublicError::PathTooLong(_)
                | PublicError::PathTooDeep(_)
                | PublicError::ArchiveExpansionRatioExceeded(_)
                | PublicError::ImportPreparationTimeout(_)
                | PublicError::ImportSessionExpired(_)
                | PublicError::ImportSessionCancelled(_)
                | PublicError::ImportSessionCommitInProgress(_)
                | PublicError::ImportSessionAlreadyCommitted(_)
                | PublicError::SkillStorageInconsistent(_)
                | PublicError::WorkflowNameBlank(_)
                | PublicError::WorkflowNameConflict(_)
                | PublicError::WorkflowNotFound(_)
                | PublicError::WorkflowSnapshotNotFound(_)
                | PublicError::WorkflowVersionAlreadyExists(_)
                | PublicError::WorkflowVersionInvalid(_)
                | PublicError::WorkflowVersionReserved(_)
                | PublicError::WorkflowCannotDeleteDraft(_)
                | PublicError::WorkflowCannotDeleteActiveVersion(_)
                | PublicError::WorkflowActiveRuns(_)
                | PublicError::WorkflowCannotRollbackToDraft(_)
                | PublicError::WorkflowCannotActivateDraft(_)
                | PublicError::WorkflowSnapshotInUse(_)
                | PublicError::WorkflowNoPublishedSnapshot(_)
                | PublicError::WorkflowRunCannotUseDraftSnapshot(_)
                | PublicError::WorkflowRunNotFound(_)
                | PublicError::WorkflowRunActive(_)
                | PublicError::WorkflowRunWorkflowDeleted(_)
                | PublicError::WorkflowRunGraphParse(_)
                | PublicError::WorkflowRunValidation(_)
                | PublicError::WorkflowRunInputInvalid(_)
                | PublicError::WorkflowExecutorRequired(_)
                | PublicError::WorkflowSkillNotFound(_)
                | PublicError::WorkflowLocalSkillReadFailed(_)
                | PublicError::WorkflowSkillAmbiguous(_)
                | PublicError::WorkflowMcpNotFound(_)
                | PublicError::WorkflowScriptInterpreterNotFound(_)
                | PublicError::WorkflowRoleNotFound(_)
                | PublicError::WorkflowRunStartFailed(_)
                | PublicError::WorkflowScriptOriginBlocked(_)
                | PublicError::ScriptInvalidConfig(_)
                | PublicError::WorkflowRunCancelTeardownPending(_)
                | PublicError::WorkflowRunCancelTeardownUnconfirmed(_)
                | PublicError::WorkflowRunNotRestartable(_)
                | PublicError::WorkflowRunNotResumable(_)
                | PublicError::WorkflowRecoveryGitUnsupported(_)
                | PublicError::WorkflowSnapshotIncompatibleWithResume(_)
                | PublicError::WorkflowRunNotEditable(_)
                | PublicError::WorkflowNodeNotFound(_)
                | PublicError::WorkflowNodeNotAwaitingInput(_)
                | PublicError::WorkflowNodeNotDiagnosable(_)
                | PublicError::WorkflowNodeIncomplete(_)
                | PublicError::WorkflowNodeTurnChanged(_)
                | PublicError::WorkflowNodeOutputChanged(_)
                | PublicError::WorkflowNodeSignalChanged(_)
                | PublicError::WorkflowNodeChecklistChanged(_)
                | PublicError::WorkflowDebugStalePreview(_)
                | PublicError::WorkflowDebugOperationActive(_)
                | PublicError::WorkflowDebugRequestConflict(_)
                | PublicError::WorkflowDebugPatchInvalid(_)
                | PublicError::WorkflowDebugTargetRejected(_)
                | PublicError::NativeSessionNotFound(_)
                | PublicError::NativeSessionUnsupportedLayout(_)
                | PublicError::NativeSessionStoreTooLarge(_)
                | PublicError::NativeSessionUnprocessable(_) => {}
            }
        }

        samples
    }

    /// Verifies the manually exposed code cannot drift from Serde's tagged representation.
    #[test]
    fn public_error_codes_match_serde_tags_for_every_variant() {
        let samples = public_error_samples();
        assert_eq!(samples.len(), 184);

        for error in samples {
            let serialized = serde_json::to_value(&error).unwrap();

            assert_eq!(
                serialized.get("code").and_then(serde_json::Value::as_str),
                Some(error.code()),
                "code mismatch for {error:?}"
            );
        }
    }

    /// The missing-interpreter preflight error round-trips the node identity, title, and runtime.
    #[test]
    fn workflow_script_interpreter_not_found_round_trips_node_and_runtime() {
        let error = PublicError::WorkflowScriptInterpreterNotFound(Box::new(
            WorkflowScriptInterpreterNotFoundParams {
                node_id: "lint".to_string(),
                node_title: "Run linter".to_string(),
                runtime: "python".to_string(),
            },
        ));
        let serialized = serde_json::to_value(&error).unwrap();
        assert_eq!(
            serialized,
            json!({
                "code": "workflow_script_interpreter_not_found",
                "params": {
                    "nodeId": "lint",
                    "nodeTitle": "Run linter",
                    "runtime": "python",
                },
            })
        );
        let deserialized: PublicError = serde_json::from_value(serialized).unwrap();
        assert_eq!(deserialized, error);
    }

    /// The resume-switch conflict round-trips the machine-readable incompatibility reason.
    #[test]
    fn workflow_snapshot_incompatible_with_resume_round_trips_its_reason() {
        let error = PublicError::WorkflowSnapshotIncompatibleWithResume(
            WorkflowSnapshotIncompatibleWithResumeParams {
                reason: "node_missing:b".to_string(),
                pre_rollback_checkpoint: None,
            },
        );
        let serialized = serde_json::to_value(&error).unwrap();
        assert_eq!(
            serialized,
            json!({
                "code": "workflow_snapshot_incompatible_with_resume",
                "params": { "reason": "node_missing:b" },
            })
        );
        let deserialized: PublicError = serde_json::from_value(serialized).unwrap();
        assert_eq!(deserialized, error);
    }
}
