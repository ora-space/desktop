use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Terminal outcome of an editor-side single-node script dry-run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "workflow-run.ts")]
pub enum ScriptDryRunStatus {
    Succeeded,
    SchemaMismatch,
    Failed,
    TimedOut,
    Cancelled,
}

/// Overall Schema validation outcome for a script dry-run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "workflow-run.ts")]
pub enum ScriptDryRunSchemaStatus {
    NotDeclared,
    Valid,
    Invalid,
}

/// Per-field Schema comparison status between declared outputs and `ORA_OUTPUT_FILE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "workflow-run.ts")]
pub enum ScriptDryRunFieldStatus {
    Matched,
    Missing,
    TypeMismatch,
    Extra,
}

/// One field-level Schema comparison entry returned by a script dry-run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct ScriptDryRunOutputFieldCheck {
    pub name: String,
    pub status: ScriptDryRunFieldStatus,
    pub declared_type: Option<String>,
    pub inferred_type: Option<String>,
    pub syncable: bool,
    pub skip_reason: Option<String>,
}

/// Schema validation summary and per-field comparison list for a script dry-run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct ScriptDryRunSchemaValidation {
    pub status: ScriptDryRunSchemaStatus,
    pub message: Option<String>,
    pub fields: Vec<ScriptDryRunOutputFieldCheck>,
}

/// Executes one unsaved `script` node configuration against mock inputs without persisting a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct DryRunWorkflowScriptRequest {
    pub dry_run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workflow_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workspace_id: Option<String>,
    pub script_config: String,
    pub mock_inputs: String,
}

/// Complete stdout/stderr, raw JSON output, and Schema comparison returned by a script dry-run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct DryRunWorkflowScriptResponse {
    pub dry_run_id: String,
    pub status: ScriptDryRunStatus,
    pub failure_kind: Option<String>,
    pub failure_message: Option<String>,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub exit_code: Option<i32>,
    pub duration_ms: i64,
    pub raw_output: Option<String>,
    pub schema_validation: ScriptDryRunSchemaValidation,
}

/// Cancels an active editor-side script dry-run identified by `dryRunId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct CancelWorkflowScriptDryRunRequest {
    pub dry_run_id: String,
}

/// Reports whether cancellation was requested for an active dry-run or recorded before registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct CancelWorkflowScriptDryRunResponse {
    pub cancelled: bool,
}

/// Exports the dry-run contracts into the shared workflow-run TypeScript file.
pub(super) fn export(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    ScriptDryRunStatus::export(config)?;
    ScriptDryRunSchemaStatus::export(config)?;
    ScriptDryRunFieldStatus::export(config)?;
    ScriptDryRunOutputFieldCheck::export(config)?;
    ScriptDryRunSchemaValidation::export(config)?;
    DryRunWorkflowScriptRequest::export(config)?;
    DryRunWorkflowScriptResponse::export(config)?;
    CancelWorkflowScriptDryRunRequest::export(config)?;
    CancelWorkflowScriptDryRunResponse::export(config)?;
    Ok(())
}
