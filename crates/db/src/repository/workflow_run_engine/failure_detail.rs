use ora_application::{
    BlockedTaskOutcome, BlockedTaskVerdict, HandoffStatus, NodeFailure, NodeFailureDetail,
    NodeFailureKind,
};
use ora_domain::{
    SessionStatus, WorkflowNodeStatus, WorkflowRunId, WorkflowRunStatus, WorkflowScopeStatus,
};
use rusqlite::{Transaction, params};

use super::payload_json::{file_changes_json, merge_payload_keys};
use super::retry::RETRY_WAIT_PATH;

/// Error written to node runs and runs interrupted by a backend restart.
pub(super) const INTERRUPTED_BY_RESTART: &str = r#"{"reason":"interrupted_by_restart"}"#;

/// Counts prior soft-deleted attempts of this `(node_id, iteration)` pair in the same run.
///
/// Inside a Loop round (`scope_id` is a round scope) only that round's rows count: Loop body rows
/// carry no iteration, and like the retry budget each round numbers its attempts from 1. Rows in
/// the root scope keep counting across the whole run, including earlier executions a restart
/// replaced.
pub(super) fn deleted_attempt_count(
    transaction: &Transaction<'_>,
    run_id: &str,
    node_id: &str,
    iteration: Option<u32>,
    scope_id: &str,
) -> Result<u32, crate::DatabaseError> {
    let count: i64 = transaction.query_row(
        "SELECT COUNT(*) FROM workflow_node_runs
         WHERE run_id = ?1 AND node_id = ?2 AND is_deleted = 1 AND iteration IS ?3
           AND (scope_id = ?4 OR NOT EXISTS (
               SELECT 1 FROM workflow_execution_scopes loop_round
               WHERE loop_round.id = ?4 AND loop_round.parent_loop_node_run_id IS NOT NULL))",
        params![run_id, node_id, iteration, scope_id],
        |row| row.get(0),
    )?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// Marks one node-run `Failed` and writes its diagnostics and evidence in the same transaction.
///
/// Attempt numbering is scoped by `(run_id, node_id, iteration)` (R2), and to the round inside a
/// Loop (see [`deleted_attempt_count`]). The round is read from the live row so this helper stays
/// within the clippy argument limit.
pub(super) fn persist_failed_node_run(
    transaction: &Transaction<'_>,
    node_run_id: &str,
    run_id: &str,
    node_id: &str,
    failure: &NodeFailure,
    current_payload: Option<&str>,
    now: i64,
) -> Result<(), crate::DatabaseError> {
    persist_failed_node_run_with_evidence(
        transaction,
        node_run_id,
        run_id,
        node_id,
        failure,
        current_payload,
        now,
        false,
    )
}

/// Marks one non-trigger node-run `Failed` with the run-level failure detail while preserving
/// its own output, file changes, handoff, and completion evidence.
pub(super) fn persist_failed_node_run_preserving_evidence(
    transaction: &Transaction<'_>,
    node_run_id: &str,
    run_id: &str,
    node_id: &str,
    failure: &NodeFailure,
    current_payload: Option<&str>,
    now: i64,
) -> Result<(), crate::DatabaseError> {
    persist_failed_node_run_with_evidence(
        transaction,
        node_run_id,
        run_id,
        node_id,
        failure,
        current_payload,
        now,
        true,
    )
}

/// Shared failure persistence; `preserve_evidence` keeps each row's own output and evidence
/// fields while recording only the run-level failure detail.
#[allow(clippy::too_many_arguments)]
fn persist_failed_node_run_with_evidence(
    transaction: &Transaction<'_>,
    node_run_id: &str,
    run_id: &str,
    node_id: &str,
    failure: &NodeFailure,
    current_payload: Option<&str>,
    now: i64,
    preserve_evidence: bool,
) -> Result<(), crate::DatabaseError> {
    // `injects_previous_failure` must say what a later attempt will actually be told, and a run
    // created with `injectLastFailure` off tells it nothing. Payloads without the key (older
    // runs) inject, matching `WorkflowRunPayload`'s default.
    let (iteration, scope_id, run_injects_failures, bound_agent): (Option<u32>, String, bool, bool) = transaction
        .query_row(
            "SELECT node.iteration, node.scope_id,
                    json_type(CASE WHEN json_valid(run.payload) THEN run.payload END,
                              '$.injectLastFailure') IS NOT 'false', node.node_type = 'agent' AND node.session_id IS NOT NULL
             FROM workflow_node_runs node
             LEFT JOIN workflow_runs run ON run.id = node.run_id
             WHERE node.id = ?1 AND node.is_deleted = 0",
            params![node_run_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
    let attempt = deleted_attempt_count(transaction, run_id, node_id, iteration, &scope_id)?
        .saturating_add(1);
    let submitted_handoff = !preserve_evidence
        && (failure.handoff.as_ref().is_some_and(|record| {
            record.status == HandoffStatus::Submitted && record.sections.is_some()
        }) || current_payload
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .and_then(|payload| payload.get("handoff").cloned())
            .is_some_and(|handoff| {
                handoff.get("status").and_then(serde_json::Value::as_str) == Some("submitted")
                    && handoff
                        .get("sections")
                        .is_some_and(serde_json::Value::is_object)
            }));
    let detail = NodeFailureDetail {
        kind: failure.kind,
        message: failure.message.clone(),
        source_chain: failure.source_chain.clone(),
        attempt,
        resumable: failure.kind.resumable(),
        injects_previous_failure: run_injects_failures
            && !preserve_evidence
            && (failure.kind.inject_into_prompt() || submitted_handoff),
        auto_retryable: Some(!failure.replay_blocked && !bound_agent && failure.kind.auto_retry()),
        recorded_at: now,
    };
    let mut keys = vec![("error_detail", serde_json::to_value(detail)?)];
    if !preserve_evidence {
        if let Some(outputs) = &failure.script_system_outputs {
            keys.push(("script_system_outputs", serde_json::to_value(outputs)?));
        }
        if !failure.file_changes.is_empty() {
            keys.push(("file_changes", file_changes_json(&failure.file_changes)));
        }
        if let Some(handoff) = &failure.handoff {
            keys.push(("handoff", serde_json::to_value(handoff)?));
        }
        if let Some(status) = &failure.file_changes_status {
            keys.push(("file_changes_status", serde_json::json!(status)));
        }
        if let Some(pool) = &failure.condition_input {
            crate::workflow_debug::record_condition_pool(
                transaction,
                run_id,
                node_run_id,
                serde_json::to_value(pool)?,
            )?;
            // History uses the payload marker for evidence availability. The failed evaluation
            // produced no branch, and the pool lives in the deduplicated evidence document.
            keys.push(("debugCondition", serde_json::json!({})));
        }
    }
    let payload = merge_payload_keys(current_payload, keys)?;
    if preserve_evidence {
        transaction.execute(
            "UPDATE workflow_node_runs SET status = ?2, error = ?3, payload = json_remove(?4, ?6), finished_at = ?5, updated_at = ?5
             WHERE id = ?1 AND is_deleted = 0",
            params![
                node_run_id,
                WorkflowNodeStatus::Failed.database_value(),
                &failure.message,
                payload,
                now,
                RETRY_WAIT_PATH,
            ],
        )?;
    } else {
        // A waiting attempt failed by the boot sweep is no longer waiting.
        transaction.execute(
            "UPDATE workflow_node_runs SET status = ?2, error = ?3, output = ?4, payload = json_remove(?5, ?7), finished_at = ?6, updated_at = ?6
             WHERE id = ?1 AND is_deleted = 0",
            params![
                node_run_id,
                WorkflowNodeStatus::Failed.database_value(),
                &failure.message,
                &failure.output,
                payload,
                now,
                RETRY_WAIT_PATH,
            ],
        )?;
    }
    Ok(())
}

/// Fails non-terminal node runs of one run that still had a generating node at restart.
pub(super) fn fail_orphaned_run(
    transaction: &Transaction<'_>,
    run_id: &WorkflowRunId,
    now: i64,
) -> Result<(), crate::DatabaseError> {
    // An awaiting (`Pending`) node is parked on human input, not computing: a restart must not
    // destroy it. Only a run that has a `Running` (actively generating) node fails, and it takes
    // every non-terminal node with it.
    let has_generating: bool = transaction.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM workflow_node_runs
            WHERE run_id = ?1 AND status = ?2 AND is_deleted = 0
              AND id NOT IN (SELECT id FROM workflow_debug_boot_protected WHERE run_id=?1)
         )",
        params![
            run_id.as_ref(),
            WorkflowNodeStatus::Running.database_value()
        ],
        |row| row.get(0),
    )?;
    if !has_generating {
        return Ok(());
    }
    fail_interrupted_run(transaction, run_id, now)
}

/// Fails a run after recovery identified a malformed or stranded pending attempt.
pub(super) fn fail_invalid_pending_run(
    transaction: &Transaction<'_>,
    run_id: &WorkflowRunId,
    now: i64,
) -> Result<(), crate::DatabaseError> {
    let pending: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM workflow_node_runs WHERE run_id=?1 AND status=?2
         AND is_deleted=0 AND id NOT IN (SELECT id FROM workflow_debug_boot_protected WHERE run_id=?1))",
        params![run_id.as_ref(), WorkflowNodeStatus::Pending.database_value()],
        |row| row.get(0),
    )?;
    if pending {
        fail_interrupted_run(transaction, run_id, now)?;
    }
    Ok(())
}

/// Shares failure convergence and candidate preservation for interrupted and invalid waits.
fn fail_interrupted_run(
    transaction: &Transaction<'_>,
    run_id: &WorkflowRunId,
    now: i64,
) -> Result<(), crate::DatabaseError> {
    let nodes = {
        // A Loop round or foreach item reopened by an applied debug edit has nothing in flight:
        // it waits for its first dispatch, which ordinary recovery performs after the run's
        // interrupted work.
        let mut statement = transaction.prepare(&format!(
            "SELECT id, node_id, payload, node_type, status FROM workflow_node_runs
             WHERE run_id = ?1 AND status IN (?2, ?3) AND is_deleted = 0
               AND id NOT IN (SELECT id FROM workflow_debug_boot_protected WHERE run_id=?1)
               AND id NOT IN ({reopened})",
            reopened = crate::workflow_debug::REOPENED_CONTAINERS
        ))?;
        let rows = statement.query_map(
            params![
                run_id.as_ref(),
                WorkflowNodeStatus::Pending.database_value(),
                WorkflowNodeStatus::Running.database_value(),
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    let failure = NodeFailure::new(
        NodeFailureKind::InterruptedByRestart,
        INTERRUPTED_BY_RESTART,
    );
    for (id, node_id, payload, node_type, status) in nodes {
        let mut failure = failure.clone();
        // A parked task gate has already captured its candidate file diff before the crash.
        // Retain that evidence without changing the restart failure kind or other interrupted rows.
        if node_type == "agent"
            && status == WorkflowNodeStatus::Pending.database_value()
            && BlockedTaskVerdict::from_payload(payload.as_deref()).is_some()
            && let Some(outcome) = BlockedTaskOutcome::from_payload(payload.as_deref())
        {
            failure.file_changes = outcome.file_changes;
        }
        persist_failed_node_run(
            transaction,
            &id,
            run_id.as_ref(),
            &node_id,
            &failure,
            payload.as_deref(),
            now,
        )?;
    }
    transaction.execute(
        "UPDATE workflow_runs SET run_status = ?2, error = ?3, finished_at = ?4, updated_at = ?4
         WHERE id = ?1 AND run_status = ?5 AND is_deleted = 0",
        params![
            run_id.as_ref(),
            WorkflowRunStatus::Failed.database_value(),
            INTERRUPTED_BY_RESTART,
            now,
            WorkflowRunStatus::Running.database_value(),
        ],
    )?;
    transaction.execute(
        &format!(
            "UPDATE workflow_execution_scopes SET status = ?2, updated_at = ?3
             WHERE run_id = ?1 AND parent_loop_node_run_id IS NOT NULL
               AND parent_loop_node_run_id NOT IN (SELECT id FROM workflow_debug_boot_protected WHERE run_id=?1)
               AND parent_loop_node_run_id NOT IN ({reopened})
               AND status IN (0, 1)",
            reopened = crate::workflow_debug::REOPENED_CONTAINERS
        ),
        params![
            run_id.as_ref(),
            WorkflowScopeStatus::Failed.database_value(),
            now,
        ],
    )?;
    transaction.execute(
        "UPDATE sessions SET status = ?2, updated_at = ?3
         WHERE workspace_id = (SELECT workspace_id FROM workflow_runs WHERE id = ?1 AND is_deleted = 0)
           AND id NOT IN (SELECT n.session_id FROM workflow_node_runs n JOIN workflow_debug_boot_protected p ON n.id=p.id WHERE n.session_id IS NOT NULL)
           AND status = ?4 AND is_deleted = 0",
        params![
            run_id.as_ref(),
            SessionStatus::Stopped.database_value(),
            now,
            SessionStatus::Running.database_value(),
        ],
    )?;
    Ok(())
}
