//! Durable run-local edit receipts. The executor owns stopping, dispatch and per-kind planning.
use crate::{DatabaseError, RepositoryPool};
use ora_application::{WorkflowGraph, WorkflowVariablePool};
use ora_contracts::*;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::Value;
use thiserror::Error;
use uuid::Uuid;

/// The settle transaction handed to `apply_after_stop`'s projection closure; re-exported so
/// coordinators outside this crate can name the parameter without depending on rusqlite directly.
pub use rusqlite::Transaction;

mod attempts;
pub(crate) use attempts::revised_graph_at;
mod configuration;
mod context;
mod foreach_replay;
pub use foreach_replay::ForeachReplay;
pub(crate) use foreach_replay::resume_foreach_replays;
pub(crate) mod fence;
mod normalize;
mod operations;
mod pending;
mod read_set;
mod script_patch;
mod script_scope;
pub use script_scope::EffectiveScriptEntry;
pub(crate) use script_scope::enumerate_live_run_scripts;
mod while_round;
pub use while_round::restore_while_round;
pub(crate) use while_round::resume_while_replays;
mod recovery;
pub(crate) use operations::attempt_fenced;
pub use operations::{DebugApplyOutcome, DebugClaim, DebugClaimDependencies};
pub(crate) use recovery::{REOPENED_CONTAINERS, resume_parked_withdrawals};
#[cfg(test)]
mod tests;

/// Stores the pool seen by the Condition evaluator in the node completion transaction.
pub(crate) fn record_condition_pool(
    db: &Connection,
    run_id: &str,
    node_run_id: &str,
    pool: Value,
) -> Result<(), DatabaseError> {
    db.execute(
        "INSERT INTO workflow_debug_document_input(node_run_id,run_id,kind,body)
         VALUES(?1,?2,'condition',?3)",
        params![
            node_run_id,
            run_id,
            serde_json::json!({"variablePool":pool}).to_string()
        ],
    )?;
    Ok(())
}

/// Domain outcomes that callers can distinguish from storage failures.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum DebugRejection {
    #[error("missing_input_evidence")]
    MissingInputEvidence,
    #[error("stale_preview")]
    StalePreview,
    #[error("request_conflict")]
    RequestConflict,
    #[error("empty requestId")]
    EmptyRequestId,
    #[error("debug_operation_active")]
    OperationActive,
    #[error("missing_input_evidence: {0}")]
    MissingFact(WorkflowDebugReason),
    #[error("{}", WorkflowDebugReason::LoopExitCleanupPending)]
    LoopExitCleanupPending,
    #[error("{}", WorkflowDebugReason::LoopExitRecoveryRequired)]
    LoopExitRecoveryRequired,
    #[error("invalid_target")]
    InvalidTarget,
    #[error("invalid_patch at {path}: {reason}")]
    InvalidPatch {
        path: String,
        reason: DebugPatchReason,
    },
}

/// Validation can also originate from the graph parser, which supplies its own diagnostic.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum DebugPatchReason {
    #[error("{0}")]
    Detail(WorkflowDebugReason),
    #[error("{0}")]
    Validation(String),
}

impl From<WorkflowDebugReason> for DebugPatchReason {
    /// Carries the structured detail through validation to the public error boundary.
    fn from(reason: WorkflowDebugReason) -> Self {
        Self::Detail(reason)
    }
}

/// The immutable attempt inputs and candidate graph supplied to the server's node strategy.
pub struct DebugPlanningInput {
    evidence_source: Option<String>,
    read_nodes: std::collections::BTreeSet<String>,
    pub target: WorkflowDebugTarget,
    pub candidate: WorkflowGraph,
    pub pool: WorkflowVariablePool,
    pub entry: Value,
    pub dispatch: Option<Value>,
    pub current_attempts: Vec<ora_domain::WorkflowNodeRun>,
    pub current_scopes: Vec<ora_domain::WorkflowExecutionScope>,
    pub current_payload: Option<ora_application::WorkflowRunPayload>,
    pub predicted_branch: Option<String>,
    pub member_configurations: std::collections::BTreeMap<String, Value>,
}

/// The SQLite owner for debug history, input evidence and confirmation admission.
#[derive(Clone)]
pub struct WorkflowDebugStore {
    pool: RepositoryPool,
}

impl WorkflowDebugStore {
    /// Resolves the effective configuration before the old rows are retired. The patch and
    /// selection come from the server-issued preview.
    pub fn confirmed_debug_input(
        tx: &Transaction<'_>,
        preview: &WorkflowDebugPreview,
    ) -> Result<(String, DebugPlanningInput), DatabaseError> {
        let (run_id, patch): (String, String) = tx.query_row(
            "SELECT run_id, patch FROM workflow_debug_previews WHERE id=?1",
            [&preview.preview_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let target = &preview.target;
        let selection = match &target.node_run_id {
            Some(id) => WorkflowDebugSelection::NodeRunId(id.clone()),
            None => WorkflowDebugSelection::PendingTarget(PendingWorkflowDebugTarget {
                root_scope_id: target
                    .root_scope_id
                    .clone()
                    .ok_or(DebugRejection::InvalidTarget)?,
                scope_id: target.scope_id.clone(),
                node_id: target.node_id.clone(),
                container_node_run_id: target.container_node_run_id.clone(),
                index: target.index,
            }),
        };
        let input = configuration::prepare(
            tx,
            &PreviewWorkflowDebugRequest {
                run_id: run_id.clone(),
                selection,
                base_revision: preview.base_revision,
                patch: serde_json::from_str(&patch)?,
            },
            preview.input_source_node_run_id.as_deref(),
            configuration::PatchSource::Recorded,
        )?;
        Ok((run_id, input))
    }

    /// Uses the same database pool as workflow scheduling.
    pub fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Creates a receipt only for a target and patch accepted by the server-side planning strategy.
    /// The callback performs pure planning with facts from the same read transaction.
    /// The strategy supplies both the authorized schedule and the transient dispatch fence.
    pub fn preview(
        &self,
        request: &PreviewWorkflowDebugRequest,
        plan: impl FnOnce(
            &DebugPlanningInput,
        ) -> Result<(WorkflowDebugImpact, Vec<String>), DebugRejection>,
    ) -> Result<WorkflowDebugPreview, DatabaseError> {
        self.pool.with_connection_mut(|connection| {
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            crate::repository::ensure_workflow_live(&tx, &request.run_id)?;
            fence::ensure_inactive(&tx, &request.run_id)?;
            let revision = run_version(&tx, &request.run_id)?;
            if revision != request.base_revision {
                return Err(DebugRejection::StalePreview.into());
            }
            let mut input = configuration::prepare(&tx, request, /*confirmed_retry_source*/ None, configuration::PatchSource::Preview)?;
            let (mut impact, fence_nodes) = plan(&input)?;
            foreach_replay::include_parked_schedule(&tx, &request.run_id, &mut impact, &mut input.read_nodes)?;
            while_round::include_parked_schedule(&tx, &request.run_id, &mut impact, &mut input.read_nodes)?;
            // The final schedule includes parked member replays. Expand composite owners
            // separately from the stop fence, which also contains discarded branches.
            let mut potential_dispatch_nodes: std::collections::BTreeSet<String> =
                impact.schedule.iter().cloned().collect();
            for node_id in &impact.schedule {
                let owner = input.candidate.region_owner(node_id).unwrap_or(node_id);
                if let Some(region) = input.candidate.region(owner) {
                    potential_dispatch_nodes.extend(region.member_ids.iter().cloned());
                }
                if let Some((_, body)) = input.candidate.loop_body(node_id) {
                    potential_dispatch_nodes.extend(body.nodes().map(|node| node.id.clone()));
                }
            }
            potential_dispatch_nodes.retain(|id| input.candidate.execution_node(id).is_some());
            input.read_nodes.extend(potential_dispatch_nodes.iter().cloned());
            let root_scope: String = tx.query_row(
                "SELECT scope_id FROM workflow_run_root_scopes WHERE run_id=?1",
                [&request.run_id], |row| row.get(0),
            )?;
            let foreach_item_counts = foreach_replay::proven_item_counts(
                &mut input, &root_scope, &potential_dispatch_nodes, &impact.invalidate,
            );
            let nodes = serde_json::to_string(&input.read_nodes)?;
            let facts = read_set::facts(&tx, &request.run_id, &nodes)?;
            let kind = input.candidate.execution_node(&input.target.node_id).ok_or(DebugRejection::InvalidTarget)?.node_type.as_str();
            let preview = WorkflowDebugPreview {
                preview_id: Uuid::new_v4().to_string(),
                base_revision: revision,
                target: input.target,
                input_source_node_run_id: input.evidence_source,
                member_configurations: (!input.member_configurations.is_empty()).then_some(input.member_configurations),
                impact,
                workspace: WorkflowDebugWorkspace::Keep,
                external_actions_may_repeat: true,
            };
            let mut stored = serde_json::to_value(&preview)?;
            stored["fenceNodes"] = serde_json::to_value(fence_nodes)?;
            stored["potentialDispatchNodes"] = serde_json::to_value(potential_dispatch_nodes)?;
            stored["foreachItemCounts"] = serde_json::to_value(foreach_item_counts)?;
            tx.execute(
                "INSERT INTO workflow_debug_previews(id,run_id,base_revision,patch,plan,snapshot_id,root_scope,node_type,read_nodes,read_facts)
                 SELECT ?1,r.id,?3,?4,?5,r.snapshot_id,root.scope_id,?6,?7,?8 FROM workflow_runs r
                 JOIN workflow_run_root_scopes root ON root.run_id=r.id WHERE r.id=?2",
                params![preview.preview_id,request.run_id,revision,
                    serde_json::to_string(&request.patch)?,serde_json::to_string(&stored)?,kind,nodes,serde_json::to_string(&facts)?],
            )?;
            tx.commit()?;
            Ok(preview)
        })
    }

    /// Saves the exact values passed to template rendering and the handoff assembled by the executor.
    /// A cancelled or duplicate driver cannot replace another dispatch's evidence.
    pub fn record_agent_dispatch(
        &self,
        run_id: &str,
        node_run_id: &str,
        dispatch: &Value,
    ) -> Result<bool, DatabaseError> {
        self.pool.with_connection(|connection| {
            let changed = connection.execute(
                "UPDATE workflow_debug_attempts SET dispatch_input=?3 WHERE node_run_id=?2
                    AND dispatch_input IS NULL AND EXISTS (
                        SELECT 1 FROM workflow_node_runs n WHERE n.id=?2 AND n.run_id=?1
                        AND n.is_deleted=0 AND n.status=1)",
                params![run_id, node_run_id, serde_json::to_string(dispatch)?],
            )?;
            Ok(changed == 1)
        })
    }
}

/// Reads the active configuration revision under the same transaction as the preview or claim.
/// A snapshot switch raises it like an applied edit does, through a baseline revision.
fn run_version(db: &Connection, run: &str) -> Result<u32, DatabaseError> {
    db.query_row(
        "SELECT COALESCE((SELECT MAX(revision) FROM workflow_debug_revisions WHERE run_id=r.id),0) FROM workflow_runs r WHERE r.id=?1 AND r.is_deleted=0 AND r.run_status<>0",
        [run], |row| row.get(0),
    ).optional()?.ok_or(DebugRejection::InvalidTarget.into())
}
