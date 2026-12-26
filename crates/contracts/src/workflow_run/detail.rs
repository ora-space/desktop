//! Run detail and its live cancellation/attempt projections.

use super::{WorkflowExecutionScope, WorkflowNodeRun, WorkflowRun};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use ts_rs::TS;

/// Identifies the workflow run to retrieve by its stable identifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct GetWorkflowRunRequest {
    pub run_id: String,
}

/// Runtime stop guard projected independently of the persisted run status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub enum WorkflowRunCancelTeardown {
    Stopping,
    StopUnconfirmed,
}

/// Returns the full run detail including its display name and node runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct GetWorkflowRunResponse {
    pub workflow_deleted: bool,
    /// Current ordinary-cancel runtime fence; absent when no fence is held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cancel_teardown: Option<WorkflowRunCancelTeardown>,
    /// Active root execution for selecting an undispatched position; absent on older hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub root_scope_id: Option<String>,
    pub run: WorkflowRun,
    pub name: String,
    pub workspace_id: String,
    pub project_id: String,
    pub nodes: Vec<WorkflowNodeRun>,
    /// Effective input item counts for each live `foreach` container attempt, keyed by node id.
    /// Resolved from the attempt's effective revised graph and the run variable pool rather than
    /// only the frozen snapshot selector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub iteration_total_items: Option<BTreeMap<String, u32>>,
    /// Settled foreach branches keyed by live condition node-run ID, absent on older hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub iteration_condition_decisions: Option<BTreeMap<String, String>>,
    /// Loop round identities; internal variable pools and branch decisions remain private.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scopes: Option<Vec<WorkflowExecutionScope>>,
    /// Typed variable-pool projection; persistence metadata remains internal.
    pub variables: Vec<WorkflowRunVariable>,
    /// Condition decisions keyed by node id for branch-aware rendering.
    pub condition_decisions: BTreeMap<String, String>,
    /// Earlier attempts that failed and were run again (automatic retry, resume) or whose run
    /// was restarted, oldest first. `nodes` holds only the latest attempt of each node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub failed_attempts: Option<Vec<WorkflowNodeFailedAttempt>>,
}

/// One earlier failed attempt of a node, taken from its persisted `payload.error_detail`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct WorkflowNodeFailedAttempt {
    /// Id of the attempt's (soft-deleted) node run.
    pub node_run_id: String,
    pub node_id: String,
    pub scope_id: String,
    /// Composite-region round of the attempt; `null` for outer and Loop rows.
    pub iteration: Option<u32>,
    /// The attempt's session, whose transcript remains readable.
    pub session_id: Option<String>,
    /// Same numbering as `error_detail.attempt`: 1 for the node's first attempt in the run.
    pub attempt: u32,
    /// Failure kind (snake_case, as in `error_detail.kind`).
    pub kind: String,
    /// Top-level failure message; for session failures this is generic, and the agent's own
    /// reason is in `source_chain`.
    pub message: String,
    /// Source chain of the originating error, outermost first (as in
    /// `error_detail.source_chain`); empty when the engine raised the failure itself.
    pub source_chain: Vec<String>,
    /// Unix millis the failure was recorded.
    pub recorded_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

/// One declared run variable and its optional current value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct WorkflowRunVariable {
    pub selector: Vec<String>,
    pub value_type: String,
    pub source_node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "unknown")]
    pub value: Option<serde_json::Value>,
}
