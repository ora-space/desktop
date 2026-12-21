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

#[cfg(test)]
mod tests {
    use super::prepare_blocked_completion;
    use crate::workflow::run::interactive::completion::CompletionApproval;
    use ora_application::BlockedTaskVerdict;
    use ora_domain::{
        AuditFields, WorkflowNodeRun, WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunId,
    };
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn blocked(handoff: Option<serde_json::Value>) -> WorkflowNodeRun {
        let mut payload = json!({
            "taskVerdict": {"status":"failed","reason":"checks failed"},
            "blockedOutcome": {
                "output":"candidate",
                "outputContractSatisfied":true,
                "stopReason":"end_turn",
                "fileChanges":[]
            }
        });
        if let Some(handoff) = handoff {
            payload["handoff"] = handoff;
        }
        WorkflowNodeRun::new(
            WorkflowNodeRunId::new("nr-1"),
            WorkflowRunId::new("run-1"),
            ora_domain::WorkflowScopeId::new("root:test"),
            "agent",
            "agent",
            None,
            WorkflowNodeStatus::Pending,
            None,
            None,
            None,
            Some(payload.to_string()),
            Some(1),
            None,
            AuditFields::new(1, 1, false),
        )
    }

    /// Force release carries the sealed candidate handoff into the completion patch.
    #[test]
    fn force_release_preserves_a_submitted_candidate_handoff() {
        let record = json!({
            "status":"submitted",
            "agentCli":"claude_code",
            "attempt":1,
            "attemptId":"a1",
            "storage":"inline",
            "chars":10,
            "sections":{"decisions":"d","verified":"v","deadEnds":"无","assumptions":"无"},
            "variableValue":"canonical"
        });
        let run = blocked(Some(record.clone()));
        assert!(matches!(
            BlockedTaskVerdict::from_payload(run.payload.as_deref()),
            Some(BlockedTaskVerdict::Failed)
        ));
        let prepared = prepare_blocked_completion(
            run,
            CompletionApproval {
                force: true,
                ..CompletionApproval::PLAIN
            },
            BlockedTaskVerdict::Failed,
        )
        .unwrap();
        assert_eq!(prepared.payload_patch.unwrap()["handoff"], record);
        assert_eq!(prepared.output.as_deref(), Some("candidate"));
    }

    /// A blocked node without a submission never fabricates a handoff value on force release.
    #[test]
    fn force_release_without_candidate_handoff_adds_nothing() {
        let prepared = prepare_blocked_completion(
            blocked(None),
            CompletionApproval {
                force: true,
                ..CompletionApproval::PLAIN
            },
            BlockedTaskVerdict::Failed,
        )
        .unwrap();
        let patch = prepared.payload_patch.unwrap();
        assert!(patch.get("handoff").is_none());
    }
}
