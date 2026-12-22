use super::current_nodes::current_nodes_to_state;
use super::engine_repository_error_from_database;
use crate::repository::RepositoryPool;
use ora_application::{
    NodeRunToStart, RepositoryError, ResumeWorkflowRunResult, WorkflowRunPayload,
    running_row_blocks_resume,
};
use ora_domain::{WorkflowNodeStatus, WorkflowRunId, WorkflowRunStatus, WorkflowScopeStatus};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params, params_from_iter};
use std::collections::BTreeSet;

/// Soft-deletes the listed node runs and their pool writes, then returns the run to `Running`.
pub(super) fn resume_from_failure(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
    node_ids_to_clear: &[String],
    now: i64,
) -> Result<ResumeWorkflowRunResult, RepositoryError> {
    pool.with_connection_mut(|connection| {
        let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
        let (result, _) = resume_in_transaction(&transaction, run_id, node_ids_to_clear, now)?;
        transaction.commit()?;
        Ok(result)
    })
    .map_err(engine_repository_error_from_database)
}

/// Binds a newly inserted composite owner to the exact source retired by ordinary resume.
pub(super) fn bind_replacement_owner(
    transaction: &Transaction<'_>,
    run_id: &WorkflowRunId,
    node_run: &NodeRunToStart,
) -> Result<(), rusqlite::Error> {
    if node_run.iteration.is_none() && matches!(node_run.node_type.as_str(), "iteration" | "loop") {
        // The marker is set only by the ordinary recovery transaction retiring this owner.
        // Consume it together with the replacement insert so a crash or a later fresh run
        // cannot accidentally inherit unrelated history.
        let predecessor: Option<(String, i64)> = transaction.query_row(
            "SELECT MIN(id), MIN(json_extract(payload,'$.resumeOwnerPending')) FROM workflow_node_runs
             WHERE run_id=?1 AND scope_id=?2 AND node_id=?3 AND node_type=?4
               AND is_deleted=1 AND CASE WHEN json_valid(payload)
                   THEN json_type(payload,'$.resumeOwnerPending') END='integer'
             HAVING COUNT(*)=1",
            params![run_id.as_ref(),node_run.scope_id.as_ref(),node_run.node_id,node_run.node_type],
            |row| Ok((row.get(0)?,row.get(1)?)),
        ).optional()?;
        if let Some((predecessor, item)) = predecessor {
            transaction.execute(
                "UPDATE workflow_node_runs SET payload=json_set(COALESCE(payload,'{}'),
                  '$.resumePredecessor',?2,'$.resumePredecessorIndex',?3)
                 WHERE id=?1",
                params![
                    node_run.id.as_ref(),
                    predecessor,
                    (item >= 0).then_some(item)
                ],
            )?;
            transaction.execute(
                "UPDATE workflow_node_runs SET payload=json_remove(payload,'$.resumeOwnerPending') WHERE id=?1",
                [&predecessor],
            )?;
        }
    }
    Ok(())
}

/// Applies the recovery transition within the caller's transaction.
pub(super) fn resume_in_transaction(
    transaction: &Transaction<'_>,
    run_id: &WorkflowRunId,
    node_ids_to_clear: &[String],
    now: i64,
) -> Result<(ResumeWorkflowRunResult, BTreeSet<String>), crate::DatabaseError> {
    crate::repository::ensure_workflow_live(transaction, run_id.as_ref())?;
    let run = transaction
        .query_row(
            "SELECT run_status, payload FROM workflow_runs WHERE id = ?1 AND is_deleted = 0",
            params![run_id.as_ref()],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?)),
        )
        .optional()?;
    let Some((status, serialized_payload)) = run else {
        return Ok((ResumeWorkflowRunResult::NotFound, BTreeSet::new()));
    };
    // Recovery re-dispatches under the current revision; it must not overtake a confirmation
    // that is still stopping or holds an unreleased fence.
    crate::workflow_debug::fence::ensure_inactive(transaction, run_id.as_ref())?;
    if !matches!(
        WorkflowRunStatus::from_database_value(status)?,
        WorkflowRunStatus::Failed | WorkflowRunStatus::Cancelled
    ) || node_ids_to_clear.is_empty()
    {
        return Ok((ResumeWorkflowRunResult::NotResumable, BTreeSet::new()));
    }
    // Container rows parked by the terminal run do not count as live work; see
    // `running_row_blocks_resume`.
    let has_running_node = transaction
        .prepare(
            "SELECT node_type FROM workflow_node_runs
                 WHERE run_id = ?1 AND status = ?2 AND is_deleted = 0",
        )?
        .query_map(
            params![
                run_id.as_ref(),
                WorkflowNodeStatus::Running.database_value()
            ],
            |row| row.get::<_, String>(0),
        )?
        .collect::<Result<Vec<_>, _>>()?
        .iter()
        .any(|node_type| running_row_blocks_resume(node_type));
    if has_running_node {
        return Ok((ResumeWorkflowRunResult::NotResumable, BTreeSet::new()));
    }

    let placeholders = std::iter::repeat_n("?", node_ids_to_clear.len())
        .collect::<Vec<_>>()
        .join(", ");
    // A cleared Loop owner takes its rounds with it: the round scopes close and their
    // child rows are soft-deleted, so the rerun starts from round 1 with no active round.
    let owners_sql = format!(
        "SELECT id FROM workflow_node_runs WHERE run_id = ? AND is_deleted = 0 AND node_id IN ({placeholders})"
    );
    let mut owner_parameters =
        Vec::<rusqlite::types::Value>::with_capacity(node_ids_to_clear.len() + 1);
    owner_parameters.push(run_id.as_ref().to_string().into());
    owner_parameters.extend(node_ids_to_clear.iter().cloned().map(Into::into));
    // A resumed container gets a new physical owner. Record the exact retired source before
    // deleting it, rather than later guessing from node names or round numbers. A prior
    // unconsumed marker must not survive a second resume that never reached that owner.
    transaction.execute(
        "UPDATE workflow_node_runs SET payload=json_remove(payload,'$.resumeOwnerPending')
         WHERE run_id=?1 AND CASE WHEN json_valid(payload)
           THEN json_type(payload,'$.resumeOwnerPending') END IS NOT NULL",
        [run_id.as_ref()],
    )?;
    transaction.execute(
        &format!(
            "UPDATE workflow_node_runs AS owner
            SET payload=json_set(COALESCE(NULLIF(payload,''),'{{}}'),'$.resumeOwnerPending',
                CASE WHEN owner.node_type='loop' THEN -1 ELSE (
                    SELECT MAX(member.iteration) FROM workflow_node_runs member
                    JOIN workflow_debug_attempts binding ON binding.node_run_id=member.id
                    WHERE binding.container_attempt=owner.id AND member.is_deleted=0
                ) END)
            WHERE owner.id IN ({owners_sql}) AND owner.node_type IN ('loop','iteration')
              AND owner.status IN (?, ?, ?)
              AND (owner.payload IS NULL OR owner.payload='' OR json_valid(owner.payload))"
        ),
        params_from_iter(owner_parameters.iter().cloned().chain([
            WorkflowNodeStatus::Running.database_value().into(),
            WorkflowNodeStatus::Failed.database_value().into(),
            WorkflowNodeStatus::Cancelled.database_value().into(),
        ])),
    )?;
    transaction.execute(
        &format!(
            "UPDATE workflow_node_runs SET is_deleted = 1, updated_at = ?
                 WHERE is_deleted = 0 AND scope_id IN (
                     SELECT id FROM workflow_execution_scopes
                     WHERE parent_loop_node_run_id IN ({owners_sql}))"
        ),
        params_from_iter(
            std::iter::once(rusqlite::types::Value::from(now))
                .chain(owner_parameters.iter().cloned()),
        ),
    )?;
    transaction.execute(
        &format!(
            "UPDATE workflow_execution_scopes SET status = ?, updated_at = ?
                 WHERE status IN (0, 1) AND parent_loop_node_run_id IN ({owners_sql})"
        ),
        params_from_iter(
            [
                rusqlite::types::Value::from(WorkflowScopeStatus::Cancelled.database_value()),
                rusqlite::types::Value::from(now),
            ]
            .into_iter()
            .chain(owner_parameters),
        ),
    )?;
    let sql = format!(
        "UPDATE workflow_node_runs SET is_deleted = 1, updated_at = ?
                     WHERE run_id = ? AND is_deleted = 0 AND node_id IN ({placeholders})"
    );
    let mut parameters = Vec::<rusqlite::types::Value>::with_capacity(node_ids_to_clear.len() + 2);
    parameters.push(now.into());
    parameters.push(run_id.as_ref().to_string().into());
    parameters.extend(node_ids_to_clear.iter().cloned().map(Into::into));
    transaction.execute(&sql, params_from_iter(parameters))?;

    if let Some(serialized_payload) = serialized_payload {
        let cleared_writers = node_ids_to_clear.iter().cloned().collect::<BTreeSet<_>>();
        let mut payload: WorkflowRunPayload = serde_json::from_str(&serialized_payload)?;
        payload.withdraw_writers(&cleared_writers);
        // A debug edit that applied while the run was terminal retired these writers'
        // results; recovery is the point at which they leave the projection.
        payload.withdraw_parked();
        transaction.execute(
            "UPDATE workflow_runs SET payload = ?2 WHERE id = ?1 AND is_deleted = 0",
            params![run_id.as_ref(), serde_json::to_string(&payload)?],
        )?;
    }

    let restored =
        crate::workflow_debug::resume_foreach_replays(transaction, run_id.as_ref(), &[])?;
    crate::workflow_debug::resume_while_replays(transaction, run_id.as_ref(), &[])?;
    let state = current_nodes_to_state(&[])?;
    transaction.execute(
            "UPDATE workflow_runs SET run_status = ?2, error = NULL, finished_at = NULL, state = ?3, updated_at = ?4
                     WHERE id = ?1 AND is_deleted = 0",
            params![
                run_id.as_ref(),
                WorkflowRunStatus::Running.database_value(),
                state,
                now,
            ],
        )?;
    Ok((ResumeWorkflowRunResult::Resumed, restored))
}
