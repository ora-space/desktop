use super::ResumeRollbackMode;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Operation being retried after reviewing the effective script configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub enum WorkflowRunScriptConfirmationIntent {
    Start,
    Resume,
    Restart,
}

/// Requests a preview of script nodes that may require confirmation before execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct PreviewWorkflowRunScriptConfirmationRequest {
    pub run_id: String,
    /// Operation blocked by the script gate. Older callers may omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub intent: Option<WorkflowRunScriptConfirmationIntent>,
    /// Optional target published snapshot when previewing a resume with snapshot switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub snapshot_id: Option<String>,
    /// Optional debug preview receipt binding the confirmation materials to a debug candidate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub preview_id: Option<String>,
    /// Present only when previewing failure resume, including the keep mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rollback: Option<ResumeRollbackMode>,
}

/// One named binding and its structured selector shown in the confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct WorkflowScriptInputEntry {
    pub name: String,
    pub selector: Vec<String>,
}

/// The retry policy presented as part of a script confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct WorkflowScriptRetry {
    pub enabled: bool,
    pub max_retries: u32,
    pub initial_delay_seconds: u32,
}

/// Inspection details for one script node shown in the interactive confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct WorkflowScriptConfirmationItem {
    pub node_id: String,
    pub node_title: String,
    pub runtime: String,
    /// `"inline"` | `"workspace_file"`.
    pub source_kind: String,
    pub inline_code: Option<String>,
    pub file_path: Option<String>,
    pub file_content: Option<String>,
    pub file_content_truncated: bool,
    /// Status of the workspace file preview, including encoding and size refusals.
    pub file_status: String,
    pub args: Vec<String>,
    pub inputs: Vec<WorkflowScriptInputEntry>,
    pub retry: WorkflowScriptRetry,
    #[ts(type = "unknown | null")]
    pub execution_profile: Option<serde_json::Value>,
    pub working_dir: Option<String>,
    pub timeout_ms: u32,
    /// Cryptographic digest binding this node's exact script content and execution config.
    /// Absent when the script cannot be fully reviewed.
    pub fingerprint: Option<String>,
    /// Whether this exact `(workflow_id, node_id, fingerprint)` is already confirmed.
    pub confirmed: bool,
    /// Optional position/breakpoint range describing where this effective config applies
    /// (populated when a debug candidate or revised run has scoped overrides).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub applicable_scope: Option<String>,
}

/// Preview of script nodes requiring user confirmation for a workflow run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct PreviewWorkflowRunScriptConfirmationResponse {
    pub run_id: String,
    pub workflow_id: String,
    pub workflow_origin: String,
    pub requires_confirmation: bool,
    pub scripts: Vec<WorkflowScriptConfirmationItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub resume_plan_fingerprint: Option<String>,
}

/// One script node confirmation submitted by the user, pinned to the exact reviewed fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct WorkflowScriptNodeConfirmation {
    pub node_id: String,
    pub fingerprint: String,
}

/// Persists explicit user confirmation for every script node in a workflow run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct ConfirmWorkflowRunScriptsRequest {
    pub run_id: String,
    /// Operation blocked by the script gate. Older callers may omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub intent: Option<WorkflowRunScriptConfirmationIntent>,
    /// Optional target published snapshot when confirming before a resume with snapshot switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub snapshot_id: Option<String>,
    /// Optional debug preview receipt verifying confirmations against the candidate scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub preview_id: Option<String>,
    pub confirmations: Vec<WorkflowScriptNodeConfirmation>,
    /// Must match the rollback mode selected for the resume preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rollback: Option<ResumeRollbackMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub resume_plan_fingerprint: Option<String>,
}

/// Result of persisting script confirmations for a workflow run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct ConfirmWorkflowRunScriptsResponse {
    pub confirmed_count: u32,
}
