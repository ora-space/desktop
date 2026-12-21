//! Completion of automatic nodes parked on a failed or missing task verdict.

use super::completion::{CompletionApproval, PreparedCompletion, completion_rejected};
use crate::error::BackendError;
use ora_application::{BlockedTaskOutcome, BlockedTaskVerdict};
use ora_contracts::{
    NodeCompletionRequester, PublicError, WorkflowNodeCompletionBlocker,
    WorkflowNodeCompletionBlockerKind, WorkflowNodeIncompleteParams,
};
use ora_db::RepositoryPool;
use ora_domain::WorkflowRunId;

/// A blocked automatic node requires a live, valid candidate and explicit human force.
pub(super) fn prepare_blocked_completion(
    node_run: ora_domain::WorkflowNodeRun,
    approval: CompletionApproval,
    verdict: BlockedTaskVerdict,
) -> Result<PreparedCompletion, BackendError> {
    let kind = match verdict {
        BlockedTaskVerdict::Failed => WorkflowNodeCompletionBlockerKind::TaskVerdictFailed,
        BlockedTaskVerdict::Missing => WorkflowNodeCompletionBlockerKind::TaskVerdictMissing,
    };
    let blocker = WorkflowNodeCompletionBlocker {
        kind,
        message: None,
        params: None,
    };
    let rejected = || {
        completion_rejected(PublicError::WorkflowNodeIncomplete(
            WorkflowNodeIncompleteParams {
                node_id: node_run.node_id.clone(),
                blockers: vec![blocker.clone()],
            },
        ))
    };
    if !approval.force {
        return Err(rejected());
    }
    let handoff = node_run
        .payload
        .as_deref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .and_then(|payload| payload.get("handoff").cloned());
    let outcome = BlockedTaskOutcome::from_payload(node_run.payload.as_deref())
        .filter(|outcome| outcome.output_contract_satisfied)
        .ok_or_else(rejected)?;
    let mut patch = serde_json::json!({
        "completion_forced": { "by": "human", "blockers": [blocker], "output_source": "blocked_outcome" }
    });
    if let Some(handoff) = handoff {
        patch["handoff"] = handoff;
    }
    Ok(PreparedCompletion {
        node_run_id: node_run.id,
        output: outcome.output,
        structured_output: outcome.structured_output,
        stop_reason: Some(outcome.stop_reason),
        session_id: None,
        payload_patch: Some(patch),
        completion: None,
        confirmation: None,
        requester: NodeCompletionRequester::Human,
        parked_file_changes: Some(outcome.file_changes),
    })
}

/// Keeps verdict recovery out of a run with an active debug confirmation.
pub(super) fn ensure_debug_inactive(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
) -> Result<(), BackendError> {
    ora_db::workflow_debug::WorkflowDebugStore::new(pool.clone())
        .ensure_debug_operation_inactive(run_id.as_ref())
        .map_err(super::super::debug::store_error)
}
