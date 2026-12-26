use super::engine_repository_error_from_database;
use crate::repository::RepositoryPool;
use ora_application::{BindWorkflowNodeSessionResult, RepositoryError};
use ora_domain::{SessionId, WorkflowNodeRunId, WorkflowNodeStatus};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

/// Binds a prepared session to an in-flight node run.
///
/// Design rule D2: a run that is already `Failed` still accepts bindings for nodes whose own
/// status is `Running`, so those in-flight siblings persist `Succeeded` or `Failed` on their own
/// merits. Cancellation still rejects here because `cancel_run` marks every non-terminal node
/// `Cancelled` in the same transaction that cancels the run.
pub(super) fn bind_node_run_session(
    pool: &RepositoryPool,
    node_run_id: &WorkflowNodeRunId,
    session_id: &SessionId,
    executor: Option<&ora_application::AgentExecutor>,
    now: i64,
) -> Result<BindWorkflowNodeSessionResult, RepositoryError> {
    pool.with_connection_mut(|connection| {
        let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
        let state = transaction
            .query_row(
                "SELECT nr.status,
                        EXISTS(
                            SELECT 1 FROM sessions s
                            WHERE s.id = ?2
                              AND s.workspace_id = wr.workspace_id
                              AND s.is_deleted = 0
                        )
                 FROM workflow_node_runs nr
                 JOIN workflow_runs wr ON wr.id = nr.run_id
                 WHERE nr.id = ?1 AND nr.is_deleted = 0 AND wr.is_deleted = 0",
                params![node_run_id.as_ref(), session_id.as_ref()],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?;
        let Some((node_status, session_matches_workspace)) = state else {
            return Ok(BindWorkflowNodeSessionResult::NotFound);
        };
        if session_matches_workspace == 0 {
            return Ok(BindWorkflowNodeSessionResult::NotFound);
        }
        if WorkflowNodeStatus::from_database_value(node_status)? != WorkflowNodeStatus::Running {
            return Ok(BindWorkflowNodeSessionResult::NotRunning);
        }
        transaction.execute(
            "UPDATE workflow_node_runs SET session_id = ?2, updated_at = ?3,
             payload = CASE WHEN ?4 IS NULL THEN payload ELSE
               json_set(COALESCE(payload, '{}'), '$.effectiveExecutor', json(?4)) END
             WHERE id = ?1 AND is_deleted = 0",
            params![
                node_run_id.as_ref(),
                session_id.as_ref(),
                now,
                executor.map(|value| serde_json::json!(value).to_string())
            ],
        )?;
        transaction.commit()?;
        Ok(BindWorkflowNodeSessionResult::Bound)
    })
    .map_err(engine_repository_error_from_database)
}

impl super::SqliteWorkflowRunEngineRepository {
    /// Keep selection evidence even when no candidate can be admitted.
    pub fn record_executor_route(
        &self,
        node: &WorkflowNodeRunId,
        route: &serde_json::Value,
    ) -> Result<(), RepositoryError> {
        self.pool.with_connection(|connection| {
            connection.execute(
                "UPDATE workflow_node_runs SET payload = json_set(COALESCE(payload,'{}'), '$.executorRoute', json(?2))
                 WHERE id = ?1 AND is_deleted = 0 AND status = ?3",
                params![node.as_ref(), route.to_string(), WorkflowNodeStatus::Running.database_value()],
            )?;
            Ok(())
        }).map_err(engine_repository_error_from_database)
    }

    /// Store the resolved model in the same guarded transaction that publishes its session.
    pub fn bind_routed_session(
        &self,
        node: &WorkflowNodeRunId,
        session: &SessionId,
        executor: &ora_application::AgentExecutor,
        now: i64,
    ) -> Result<BindWorkflowNodeSessionResult, RepositoryError> {
        bind_node_run_session(&self.pool, node, session, Some(executor), now)
    }
}
