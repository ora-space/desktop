use super::current_nodes::current_nodes_to_state;
use super::engine_repository_error_from_database;
use crate::repository::RepositoryPool;
use ora_application::RepositoryError;
use ora_domain::{WorkflowNodeStatus, WorkflowRunId, WorkflowRunStatus};
use rusqlite::{Transaction, TransactionBehavior, params};

/// Finishes a run as succeeded with the given output.
pub(super) fn finish_run(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
    output: Option<String>,
    now: i64,
) -> Result<(), RepositoryError> {
    pool.with_connection_mut(|connection| {
        let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
        let state = current_nodes_to_state(&[])?;
        transaction.execute(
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
        Ok(())
    })
    .map_err(engine_repository_error_from_database)
}

/// Fails an active run atomically with an explicit run-level error message and fails any
/// still-running node-run rows so no further scheduling or dispatch occurs.
pub(super) fn fail_run(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
    error: &str,
    now: i64,
) -> Result<bool, RepositoryError> {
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
                error,
                now,
                state,
            ],
        )?;
        if changed > 0 {
            transaction.execute(
                "UPDATE workflow_node_runs
                 SET status = ?2,
                     error = COALESCE(error, ?3),
                     finished_at = COALESCE(finished_at, ?4),
                     updated_at = ?4
                 WHERE run_id = ?1 AND is_deleted = 0 AND status = ?5",
                params![
                    run_id.as_ref(),
                    WorkflowNodeStatus::Failed.database_value(),
                    error,
                    now,
                    WorkflowNodeStatus::Running.database_value(),
                ],
            )?;
        }
        transaction.commit()?;
        Ok(changed > 0)
    })
    .map_err(engine_repository_error_from_database)
}
