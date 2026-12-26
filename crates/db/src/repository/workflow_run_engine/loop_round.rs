//! Atomic persistence operations for isolated Loop rounds.

use super::iteration::write_pool_variable;
use super::payload_json::merge_complete_payload;
use super::*;
use ora_application::LoopCompletionReason;

impl SqliteWorkflowRunEngineRepository {
    /// Compare logical positions across physical scopes, including retired attempts.
    /// Resuming a Loop creates a new parent attempt and a new scope for the same round.
    pub fn is_only_attempt_at_position(
        &self,
        row: &WorkflowNodeRun,
    ) -> Result<bool, RepositoryError> {
        self.pool
            .with_connection(|db| {
                Ok(db.query_row(
                    "SELECT COUNT(*) = 1 AND MAX(n.id = ?1 AND n.is_deleted = 0)
                     FROM workflow_execution_scopes current_scope
                     LEFT JOIN workflow_node_runs owner
                       ON owner.id = current_scope.parent_loop_node_run_id
                     JOIN workflow_node_runs n
                       ON n.run_id = current_scope.run_id AND n.node_id = ?2 AND n.iteration IS ?3
                     JOIN workflow_execution_scopes s ON s.id = n.scope_id AND s.run_id = n.run_id
                     LEFT JOIN workflow_node_runs prior_owner ON prior_owner.id = s.parent_loop_node_run_id
                     WHERE current_scope.id = ?4 AND current_scope.run_id = ?5
                       AND (s.id = current_scope.id OR
                            (s.round_index = current_scope.round_index AND prior_owner.node_id = owner.node_id
                             AND prior_owner.scope_id = owner.scope_id))",
                    params![row.id.as_ref(), row.node_id, row.iteration, row.scope_id.as_ref(), row.run_id.as_ref()],
                    |record| record.get(0),
                )?)
            })
            .map_err(RepositoryError::new)
    }
}

/// Creates a round scope and its Start node in one transaction.
pub(super) fn start(
    repository: &SqliteWorkflowRunEngineRepository,
    run_id: &WorkflowRunId,
    round: &LoopRoundToStart,
    now: i64,
) -> Result<(), RepositoryError> {
    repository
        .pool
        .with_connection_mut(|connection| {
            let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
            if round.start_node_run.scope_id != round.id {
                return Err(crate::DatabaseError::IncompleteWorkflowRunContext);
            }
            transaction.execute(
                "INSERT INTO workflow_execution_scopes
                 (id, run_id, parent_loop_node_run_id, round_index, status, state, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
                params![
                    round.id.as_ref(),
                    run_id.as_ref(),
                    round.parent_loop_node_run_id.as_ref(),
                    round.round_index,
                    WorkflowScopeStatus::Running.database_value(),
                    &round.state,
                    now,
                ],
            )?;
            insert_node_run(&transaction, run_id, &round.start_node_run, now)?;
            transaction.commit()?;
            Ok(())
        })
        .map_err(engine_repository_error_from_database)
}

/// Starts every newly ready child in the specified active round.
pub(super) fn start_ready_nodes(
    repository: &SqliteWorkflowRunEngineRepository,
    scope_id: &WorkflowScopeId,
    node_runs: &[NodeRunToStart],
    now: i64,
) -> Result<(), RepositoryError> {
    repository
        .pool
        .with_connection_mut(|connection| {
            let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
            let run_id = transaction.query_row(
                "SELECT run_id FROM workflow_execution_scopes WHERE id = ?1 AND status = 1",
                params![scope_id.as_ref()],
                |row| row.get::<_, String>(0),
            )?;
            let run_id = WorkflowRunId::new(run_id);
            for node_run in node_runs {
                if node_run.scope_id != *scope_id {
                    return Err(crate::DatabaseError::IncompleteWorkflowRunContext);
                }
                insert_node_run(&transaction, &run_id, node_run, now)?;
            }
            transaction.commit()?;
            Ok(())
        })
        .map_err(engine_repository_error_from_database)
}

/// Settles one round and atomically continues, succeeds, or fails its parent Loop.
///
/// Only a failing settlement can end the run; it reports `Ended` from the rows its guarded run
/// update changed.
pub(super) fn advance(
    repository: &SqliteWorkflowRunEngineRepository,
    scope_id: &WorkflowScopeId,
    advance: &LoopRoundAdvance,
    now: i64,
) -> Result<RunEndingAdvanceResult, RepositoryError> {
    repository
        .pool
        .with_connection_mut(|connection| {
            let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
            let round = transaction
                .query_row(
                    "SELECT scope.run_id, scope.parent_loop_node_run_id, parent.node_id,
                            scope.status, run.payload, parent.status, run.run_status,
                            parent.payload
                     FROM workflow_execution_scopes scope
                     JOIN workflow_node_runs parent ON parent.id = scope.parent_loop_node_run_id
                     JOIN workflow_runs run ON run.id = scope.run_id
                     WHERE scope.id = ?1 AND parent.is_deleted = 0 AND run.is_deleted = 0",
                    params![scope_id.as_ref()],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, i64>(3)?,
                            row.get::<_, Option<String>>(4)?,
                            row.get::<_, i64>(5)?,
                            row.get::<_, i64>(6)?,
                            row.get::<_, Option<String>>(7)?,
                        ))
                    },
                )
                .optional()?;
            let Some((
                run_id,
                parent_run_id,
                parent_node_id,
                status,
                run_payload,
                parent_status,
                run_status,
                parent_payload,
            )) = round
            else {
                return Ok(RunEndingAdvanceResult::NotFound);
            };
            if WorkflowScopeStatus::from_database_value(status)? != WorkflowScopeStatus::Running
                || WorkflowNodeStatus::from_database_value(parent_status)?
                    != WorkflowNodeStatus::Running
                || WorkflowRunStatus::from_database_value(run_status)? != WorkflowRunStatus::Running
            {
                return Ok(RunEndingAdvanceResult::NotRunning);
            }
            let active_children = transaction.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM workflow_node_runs
                    WHERE scope_id = ?1 AND status IN (0, 1) AND is_deleted = 0
                )",
                params![scope_id.as_ref()],
                |row| row.get::<_, bool>(0),
            )?;
            if active_children && !matches!(advance, LoopRoundAdvance::Fail { .. } | LoopRoundAdvance::RequestExit { .. }) {
                return Ok(RunEndingAdvanceResult::NotRunning);
            }

            let settlement;
            let advance = if let LoopRoundAdvance::FinishExit { node_run_id, cleanup } = advance {
                let Some(outcome) = super::loop_exit::acknowledge(&transaction, scope_id, node_run_id, cleanup)? else {
                    return Ok(RunEndingAdvanceResult::NotRunning);
                };
                settlement = outcome;
                &settlement
            } else {
                advance
            };
            let run = match advance {
                LoopRoundAdvance::FinishExit { .. } => unreachable!("exit receipt already resolved"),
                LoopRoundAdvance::RequestExit { node_run_id, result } => {
                    super::loop_exit::request(&transaction, scope_id, node_run_id, result, now)?;
                    RunTransition::Unchanged
                }
                LoopRoundAdvance::Continue { next } => {
                    if next.parent_loop_node_run_id.as_ref() != parent_run_id
                        || next.start_node_run.scope_id != next.id
                    {
                        return Err(crate::DatabaseError::IncompleteWorkflowRunContext);
                    }
                    settle(&transaction, scope_id, WorkflowScopeStatus::Succeeded, now)?;
                    // A debug rewind can leave an archived logical round at this index.
                    // Reactivate that slot with only the freshly computed input; its old
                    // attempts stay retired and no old branch/exit decision is replayed.
                    let archived: Option<String> = transaction.query_row(
                        "SELECT s.id FROM workflow_execution_scopes s JOIN workflow_debug_round_history h ON h.scope_id=s.id
                         WHERE s.parent_loop_node_run_id=?1 AND s.round_index=?2 AND h.awaiting_replay=1",
                        params![parent_run_id, next.round_index],
                        |r| r.get(0),
                    ).optional()?;
                    let mut start = next.start_node_run.clone();
                    if let Some(id) = archived {
                        transaction.execute(
                            "UPDATE workflow_execution_scopes SET state=?2, status=1, updated_at=?3 WHERE id=?1",
                            params![id, next.state, now],
                        )?;
                        transaction.execute(
                            "UPDATE workflow_debug_round_history SET awaiting_replay=0
                             WHERE scope_id=?1 AND awaiting_replay=1",
                            [&id],
                        )?;
                        start.scope_id = ora_domain::WorkflowScopeId::new(id);
                    } else {
                        transaction.execute(
                            "INSERT INTO workflow_execution_scopes
                             (id, run_id, parent_loop_node_run_id, round_index, status, state, created_at, updated_at)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
                            params![
                                next.id.as_ref(),
                                &run_id,
                                next.parent_loop_node_run_id.as_ref(),
                                next.round_index,
                                WorkflowScopeStatus::Running.database_value(),
                                &next.state,
                                now,
                            ],
                        )?;
                    }
                    insert_node_run(
                        &transaction,
                        &WorkflowRunId::new(run_id),
                        &start,
                        now,
                    )?;
                    RunTransition::Unchanged
                }
                LoopRoundAdvance::Succeed { outputs, reason } => {
                    let stop_reason = match reason {
                        LoopCompletionReason::ConditionSatisfied => "loop_succeeded",
                        LoopCompletionReason::MaxIterations => "loop_max_iterations",
                        LoopCompletionReason::LoopExit => "loop_exit",
                    };
                    settle(&transaction, scope_id, WorkflowScopeStatus::Succeeded, now)?;
                    let mut payload = run_payload
                        .as_deref()
                        .map(serde_json::from_str::<WorkflowRunPayload>)
                        .transpose()?
                        .ok_or(crate::DatabaseError::IncompleteWorkflowRunContext)?;
                    for (name, value) in outputs {
                        write_pool_variable(
                            &mut payload.variable_pool,
                            &format!("{parent_node_id}.{name}"),
                            &parent_node_id,
                            value.clone(),
                        )?;
                    }
                    let serialized_output = serde_json::to_string(outputs)?;
                    transaction.execute(
                        "UPDATE workflow_node_runs SET status = ?2, output = ?3, payload = ?4,
                                finished_at = ?5, updated_at = ?5
                         WHERE id = ?1 AND status = 1 AND is_deleted = 0",
                        params![
                            &parent_run_id,
                            WorkflowNodeStatus::Succeeded.database_value(),
                            &serialized_output,
                            // Merge onto the Loop row's own payload so the pre-loop checkpoint
                            // recorded before the rounds ran survives the Loop's completion.
                            merge_complete_payload(
                                parent_payload,
                                Some(stop_reason.into()),
                                vec![],
                                None,
                            )?,
                            now,
                        ],
                    )?;
                    transaction.execute(
                        "UPDATE workflow_runs SET payload = ?2, updated_at = ?3 WHERE id = ?1",
                        params![&run_id, serde_json::to_string(&payload)?, now],
                    )?;
                    rewrite_current_nodes(
                        &transaction,
                        &WorkflowRunId::new(run_id),
                        now,
                        |current_nodes| current_nodes.retain(|id| id != &parent_node_id),
                    )?;
                    RunTransition::Unchanged
                }
                LoopRoundAdvance::Fail { error } => {
                    // The run fails with the round, so pending retries elsewhere never fire.
                    super::retry::settle_retry_waits(
                        &transaction,
                        &run_id,
                        WorkflowNodeStatus::Cancelled,
                        Some(super::retry::RETRY_ABANDONED),
                        now,
                    )?;
                    super::blocked_retry::preserve_scope_candidates(&transaction, scope_id.as_ref())?;
                    transaction.execute(
                        "UPDATE workflow_node_runs SET status = ?2, error = ?3,
                                finished_at = ?4, updated_at = ?4
                         WHERE scope_id = ?1 AND status IN (0, 1) AND is_deleted = 0",
                        params![
                            scope_id.as_ref(),
                            WorkflowNodeStatus::Failed.database_value(),
                            error,
                            now,
                        ],
                    )?;
                    settle(&transaction, scope_id, WorkflowScopeStatus::Failed, now)?;
                    transaction.execute(
                        "UPDATE workflow_node_runs SET status = ?2, error = ?3,
                                finished_at = ?4, updated_at = ?4
                         WHERE id = ?1 AND status = 1 AND is_deleted = 0",
                        params![
                            &parent_run_id,
                            WorkflowNodeStatus::Failed.database_value(),
                            error,
                            now,
                        ],
                    )?;
                    let changed = transaction.execute(
                        "UPDATE workflow_runs SET run_status = ?2, error = ?3,
                                finished_at = ?4, updated_at = ?4
                         WHERE id = ?1 AND run_status = 1 AND is_deleted = 0",
                        params![
                            &run_id,
                            WorkflowRunStatus::Failed.database_value(),
                            error,
                            now,
                        ],
                    )?;
                    if changed > 0 {
                        super::blocked_retry::settle_blocked_agents(&transaction, &run_id, now)?;
                    }
                    RunTransition::from_changed_rows(changed)
                }
            };
            transaction.commit()?;
            Ok(RunEndingAdvanceResult::Advanced { run })
        })
        .map_err(engine_repository_error_from_database)
}

/// Moves one active Loop scope to its terminal status within a larger transaction.
fn settle(
    transaction: &Transaction<'_>,
    scope_id: &WorkflowScopeId,
    status: WorkflowScopeStatus,
    now: i64,
) -> Result<(), rusqlite::Error> {
    transaction.execute(
        "UPDATE workflow_execution_scopes SET status = ?2, updated_at = ?3
         WHERE id = ?1 AND status = 1",
        params![scope_id.as_ref(), status.database_value(), now],
    )?;
    Ok(())
}
