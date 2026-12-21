use super::{AgentNodeOutcome, NodeExecutionError};
use agent_client_protocol_schema::v1::StopReason;
use ora_application::{NodeFailure, NodeFailureKind, WorkflowRunCallback, WorkflowRunPayload};
use ora_domain::{WorkflowNodeRunId, WorkflowRunId};
use std::sync::Arc;

/// Parses the immutable locale and skill placement receipt captured when the run was created.
pub(super) fn parse_workflow_run_payload(
    payload: Option<&str>,
) -> Result<WorkflowRunPayload, NodeExecutionError> {
    payload
        .and_then(|payload| serde_json::from_str(payload).ok())
        .ok_or(NodeExecutionError::InvalidRunPayload)
}

/// Maps normal ACP settlement reasons to the persisted completion vocabulary.
pub(super) fn completion_stop_reason(stop_reason: StopReason) -> Option<&'static str> {
    match stop_reason {
        StopReason::EndTurn => Some("end_turn"),
        StopReason::MaxTokens => Some("max_tokens"),
        StopReason::MaxTurnRequests => Some("max_turn_requests"),
        _ => None,
    }
}

/// Captures the frozen criteria and the last valid report without retaining the token.
pub(super) fn task_verdict_snapshot(
    criteria: &str,
    verdict: Option<&super::super::interactive::Verdict>,
    evaluated_at: i64,
) -> serde_json::Value {
    match verdict {
        Some(verdict) => serde_json::json!({
            "status": if verdict.passed { "passed" } else { "failed" },
            "criteriaSnapshot": criteria,
            "reason": verdict.reason,
            "unmetCriteria": verdict.unmet_criteria,
            "verdictId": verdict.verdict_id,
            "evaluatedAt": evaluated_at,
        }),
        None => serde_json::json!({
            "status": "missing",
            "reason": "task_verdict_missing",
            "unmetCriteria": [],
            "evaluatedAt": evaluated_at,
            "criteriaSnapshot": criteria,
        }),
    }
}

/// Reports one finished turn to the engine according to the confirmed stop-reason mapping.
pub(super) fn report_outcome(
    callback: &Arc<dyn WorkflowRunCallback>,
    run_id: &WorkflowRunId,
    node_run_id: &WorkflowNodeRunId,
    outcome: AgentNodeOutcome,
) {
    let AgentNodeOutcome::Completed {
        output,
        structured_output,
        stop_reason,
        file_changes,
        payload_patch,
        handoff,
    } = outcome
    else {
        // An interactive node parked at `Pending` reports nothing; the human drives completion.
        return;
    };
    let file_changes_status = payload_patch
        .as_ref()
        .and_then(|patch| patch.get("file_changes_status"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let attach_failure = |failure: NodeFailure| -> NodeFailure {
        let mut failure = failure
            .with_handoff(handoff.clone())
            .with_file_changes(file_changes.clone());
        if let Some(status) = file_changes_status.clone() {
            failure = failure.with_file_changes_status(status);
        }
        failure
    };
    if let Some(reason) = completion_stop_reason(stop_reason) {
        let mut payload_patch = payload_patch;
        if let Some(record) = &handoff {
            let mut patch = payload_patch
                .take()
                .unwrap_or_else(|| serde_json::json!({}));
            if let serde_json::Value::Object(map) = &mut patch {
                map.insert(
                    "handoff".to_string(),
                    serde_json::to_value(record).unwrap_or(serde_json::Value::Null),
                );
            }
            payload_patch = Some(patch);
        }
        callback.complete_node(
            run_id,
            node_run_id,
            output,
            structured_output,
            Some(reason.to_owned()),
            file_changes,
            payload_patch,
        );
        return;
    }
    match stop_reason {
        StopReason::Refusal => callback.fail_node(
            run_id,
            node_run_id,
            attach_failure(
                NodeFailure::new(NodeFailureKind::AgentRefusal, "agent refused the request")
                    .with_output(output),
            ),
        ),
        StopReason::Cancelled => {
            // Non-interactive cancellation belongs to the run cancel flow; interactive turns
            // already returned through the awaiting-input branch above.
        }
        // A newer ACP stop reason has semantics this executor cannot safely map to a
        // successful workflow transition.
        _ => callback.fail_node(
            run_id,
            node_run_id,
            attach_failure(
                NodeFailure::new(
                    NodeFailureKind::UnknownStopReason,
                    "agent stopped for a reason this Ora version does not recognize",
                )
                .with_output(output),
            ),
        ),
    }
}
