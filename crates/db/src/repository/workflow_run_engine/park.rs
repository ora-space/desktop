//! Node parking and late task-verdict settlement in one transaction.

use super::*;

impl SqliteWorkflowRunEngineRepository {
    /// Parks one running interactive node and merges its completion snapshot in one transaction.
    ///
    /// The guarded update and the payload merge commit together so an observer can never see a
    /// `Pending` row without its completion snapshot. The payload patch only replaces keys it
    /// names, preserving failure details, diagnosis and file-change provenance.
    pub fn park_node_run(
        &self,
        node_run_id: &WorkflowNodeRunId,
        completion: &serde_json::Value,
        now: i64,
    ) -> Result<AdvanceWorkflowRunResult, RepositoryError> {
        let completion = completion.to_string();
        self.pool
            .with_connection_mut(|connection| {
                let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
                let updated = transaction.execute(
                    "UPDATE workflow_node_runs
                     SET status = ?3,
                         payload = json_patch(COALESCE(NULLIF(payload, ''), '{}'), ?4),
                         updated_at = ?5
                     WHERE id = ?1 AND status = ?2 AND is_deleted = 0",
                    params![
                        node_run_id.as_ref(),
                        WorkflowNodeStatus::Running.database_value(),
                        WorkflowNodeStatus::Pending.database_value(),
                        completion,
                        now
                    ],
                )?;
                if updated > 0 {
                    // A late verdict must settle as failed if a sibling already ended the run.
                    let failed_run: Option<String> = transaction.query_row(
                        "SELECT r.id FROM workflow_runs r JOIN workflow_node_runs n ON n.run_id = r.id
                         WHERE n.id = ?1 AND r.run_status = ?2",
                        params![node_run_id.as_ref(), WorkflowRunStatus::Failed.database_value()],
                        |row| row.get(0),
                    ).optional()?;
                    if let Some(run) = failed_run {
                        blocked_retry::settle_blocked_agents(&transaction, &run, now)?;
                    }
                    transaction.commit()?;
                    return Ok(AdvanceWorkflowRunResult::Advanced);
                }
                let exists = transaction
                    .query_row(
                        "SELECT 1 FROM workflow_node_runs WHERE id = ?1 AND is_deleted = 0",
                        params![node_run_id.as_ref()],
                        |_| Ok(()),
                    )
                    .optional()?
                    .is_some();
                Ok(if exists {
                    AdvanceWorkflowRunResult::NotRunning
                } else {
                    AdvanceWorkflowRunResult::NotFound
                })
            })
            .map_err(engine_repository_error_from_database)
    }
}
