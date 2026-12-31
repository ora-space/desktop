use super::current_nodes::current_nodes_to_state;
use super::engine_repository_error_from_database;
use super::failure_detail::{persist_failed_node_run, persist_failed_node_run_preserving_evidence};
use crate::repository::RepositoryPool;
use ora_application::{NodeFailure, RepositoryError, RunTransition};
use ora_domain::{
    WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunId, WorkflowRunStatus, WorkflowScopeStatus,
};
use rusqlite::{Transaction, TransactionBehavior, params};

/// Finishes a run as succeeded with the given output.
///
/// Reports `Ended` only when the guarded update moved the run out of `Pending`/`Running`, so a
/// duplicate scheduling wave against an already-finished run reports `Unchanged`.
pub(super) fn finish_run(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
    output: Option<String>,
    now: i64,
) -> Result<RunTransition, RepositoryError> {
    pool.with_connection_mut(|connection| {
        let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
        let state = current_nodes_to_state(&[])?;
        let changed = transaction.execute(
            "UPDATE workflow_runs SET run_status = ?2, output = ?3, finished_at = ?4, updated_at = ?4, state = ?5
             WHERE id = ?1 AND is_deleted = 0 AND run_status IN (0, 1)",
            params![
                run_id.as_ref(),
                WorkflowRunStatus::Succeeded.database_value(),
                output,
                now,
                state,
            ],
        )?;
        transaction.commit()?;
        Ok(RunTransition::from_changed_rows(changed))
    })
    .map_err(engine_repository_error_from_database)
}

/// Fails an active run atomically with a structured run-level failure, writes `error_detail` onto
/// every non-terminal node-run row, and settles active execution scopes so no further scheduling
/// or dispatch occurs.
pub(super) fn fail_run(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
    failure: &NodeFailure,
    now: i64,
) -> Result<RunTransition, RepositoryError> {
    fail_run_with_trigger(pool, run_id, None, failure, now)
}

/// Fails an active run from a specific failed node when local failure propagation cannot be
/// resolved. Attempt-specific evidence lands only on `trigger_node_run_id`, while other
/// unfinished rows record the run-level failure reason and preserve their own output and payload
/// evidence.
pub(super) fn fail_run_from_node(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
    trigger_node_run_id: &WorkflowNodeRunId,
    failure: &NodeFailure,
    now: i64,
) -> Result<RunTransition, RepositoryError> {
    fail_run_with_trigger(pool, run_id, Some(trigger_node_run_id), failure, now)
}

fn fail_run_with_trigger(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
    trigger_node_run_id: Option<&WorkflowNodeRunId>,
    failure: &NodeFailure,
    now: i64,
) -> Result<RunTransition, RepositoryError> {
    pool.with_connection_mut(|connection| {
        let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
        let state = current_nodes_to_state(&[])?;
        let changed = transaction.execute(
            "UPDATE workflow_runs
             SET run_status = ?2, error = ?3, finished_at = ?4, updated_at = ?4, state = ?5
             WHERE id = ?1 AND is_deleted = 0 AND run_status IN (0, 1)",
            params![
                run_id.as_ref(),
                WorkflowRunStatus::Failed.database_value(),
                &failure.message,
                now,
                state,
            ],
        )?;
        if changed > 0 {
            super::blocked_retry::settle_blocked_agents(&transaction, run_id.as_ref(), now)?;
            let non_terminal_nodes = {
                let mut statement = transaction.prepare(
                    "SELECT id, node_id, payload FROM workflow_node_runs
                     WHERE run_id = ?1 AND is_deleted = 0 AND status IN (?2, ?3)",
                )?;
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
                        ))
                    },
                )?;
                rows.collect::<Result<Vec<_>, _>>()?
            };
            for (id, node_id, payload) in non_terminal_nodes {
                if trigger_node_run_id.is_some_and(|trigger| trigger.as_ref() != id.as_str()) {
                    persist_failed_node_run_preserving_evidence(
                        &transaction,
                        &id,
                        run_id.as_ref(),
                        &node_id,
                        failure,
                        payload.as_deref(),
                        now,
                    )?;
                } else {
                    persist_failed_node_run(
                        &transaction,
                        &id,
                        run_id.as_ref(),
                        &node_id,
                        failure,
                        payload.as_deref(),
                        now,
                    )?;
                }
            }
            transaction.execute(
                "UPDATE workflow_execution_scopes SET status = ?2, updated_at = ?3
                 WHERE run_id = ?1 AND parent_loop_node_run_id IS NOT NULL
                   AND status IN (0, 1)",
                params![
                    run_id.as_ref(),
                    WorkflowScopeStatus::Failed.database_value(),
                    now,
                ],
            )?;
        }
        transaction.commit()?;
        Ok(RunTransition::from_changed_rows(changed))
    })
    .map_err(engine_repository_error_from_database)
}
