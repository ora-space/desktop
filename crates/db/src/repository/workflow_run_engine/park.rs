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
        completion_value: &serde_json::Value,
        now: i64,
    ) -> Result<AdvanceWorkflowRunResult, RepositoryError> {
        let completion = completion_value.to_string();
        let parts = super::payload_json::split_deliverable_checklist(completion_value);
        let is_task_block =
            ora_application::BlockedTaskVerdict::from_payload(Some(&completion)).is_some();
        self.pool
            .with_connection_mut(|connection| {
                let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
                // Stale parks can compensate the node to Cancelled even when the patch leaves its
                // checklist alone (for example a provisional snapshot without `deliverableChecklist`),
                // so the pre-park value is always read and restored by the compensation SQL.
                let payload: Option<String> = transaction
                    .query_row(
                        "SELECT payload FROM workflow_node_runs WHERE id = ?1",
                        params![node_run_id.as_ref()],
                        |row| row.get::<_, Option<String>>(0),
                    )
                    .optional()?
                    .flatten();
                let prior_checklist =
                    super::payload_json::prior_deliverable_checklist(payload.as_deref());
                let updated = transaction.execute(
                    "UPDATE workflow_node_runs
                     SET status = ?3,
                         payload = CASE WHEN ?6 IS NULL
                             THEN json_patch(COALESCE(NULLIF(payload, ''), '{}'), ?4)
                             ELSE json_set(
                                 json_patch(
                                     json_remove(COALESCE(NULLIF(payload, ''), '{}'), '$.deliverableChecklist'),
                                     ?4
                                 ),
                                 '$.deliverableChecklist',
                                 json(?6)
                             )
                         END,
                         updated_at = ?5
                     WHERE id = ?1 AND status = ?2 AND is_deleted = 0",
                    params![
                        node_run_id.as_ref(),
                        WorkflowNodeStatus::Running.database_value(),
                        WorkflowNodeStatus::Pending.database_value(),
                        parts.patch,
                        now,
                        parts.checklist,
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
                    if is_task_block
                        && let Some(row) = super::super::workflow_run::find_node_run_by_id(&transaction, node_run_id)?
                        && row.status == WorkflowNodeStatus::Pending
                        && !super::task_block_position::active_task_block(&transaction, &row)?
                    {
                        if let Some(position) = super::task_block_position::iteration_position(&transaction, &row)?
                            && super::task_block_position::iteration_has_failed(&transaction, &row, &position)?
                        {
                            super::blocked_retry::cancel_failed_iteration_candidates(&transaction, &row, now)?;
                        } else if super::task_block_position::active_position(&transaction, &row)? {
                            // A malformed candidate at a live position cannot become a successful
                            // empty output through the normal projection.
                            super::failure_detail::fail_invalid_pending_run(&transaction, &row.run_id, now)?;
                        } else {
                            super::blocked_retry::preserve_candidate(&transaction, row.id.as_ref(), row.payload.as_deref())?;
                            transaction.execute(super::payload_json::RESTORE_CHECKLIST_WITH_CANCEL_SQL, params![row.id.as_ref(), WorkflowNodeStatus::Cancelled.database_value(), now, prior_checklist.as_deref()])?;
                        }
                    } else if !is_task_block
                        && let Some(row) = super::super::workflow_run::find_node_run_by_id(&transaction, node_run_id)?
                        && row.status == WorkflowNodeStatus::Pending
                        && !super::task_block_position::active_execution_position(&transaction, &row)?
                    {
                        // Stale interactive park compensation (ADR D3.1): never leave an orphan
                        // Pending row when the run failed, the foreach item failed, the while
                        // round exited/closed, or the attempt was debug-retracted.
                        if let Some(position) = super::task_block_position::iteration_position(&transaction, &row)?
                            && super::task_block_position::iteration_has_failed(&transaction, &row, &position)?
                        {
                            super::blocked_retry::cancel_failed_iteration_candidates(&transaction, &row, now)?;
                        } else {
                            super::blocked_retry::preserve_candidate(&transaction, row.id.as_ref(), row.payload.as_deref())?;
                            transaction.execute(super::payload_json::RESTORE_CHECKLIST_WITH_CANCEL_SQL, params![row.id.as_ref(), WorkflowNodeStatus::Cancelled.database_value(), now, prior_checklist.as_deref()])?;
                        }
                    }
                    transaction.commit()?;
                    return Ok(AdvanceWorkflowRunResult::Advanced);
                }
                // A cancelled attempt can receive its final observed evidence, but never its
                // former operation eligibility or any output in the variable pool. A declaration
                // sealed from memory after cancellation has no effect on a cancelled node either:
                // `parts.patch` already excludes `deliverableChecklist`, so the sealed revision and
                // confirmation (or their absence) stay byte-for-byte as persisted. Report the
                // persisted evidence as a committed advancement so readers refresh their view.
                if is_task_block
                    && let Some(row) = super::super::workflow_run::find_node_run_by_id(&transaction, node_run_id)?
                    && row.status == WorkflowNodeStatus::Cancelled
                    && ora_application::BlockedTaskOutcome::from_payload(row.payload.as_deref()).is_none()
                {
                    transaction.execute(
                        "UPDATE workflow_node_runs
                         SET payload = json_patch(COALESCE(NULLIF(payload, ''), '{}'), ?2),
                             updated_at = ?3
                         WHERE id = ?1",
                        params![row.id.as_ref(), parts.patch, now],
                    )?;
                    if let Some(row) = super::super::workflow_run::find_node_run_by_id(&transaction, node_run_id)? {
                        super::blocked_retry::preserve_candidate(&transaction,row.id.as_ref(),row.payload.as_deref())?;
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
