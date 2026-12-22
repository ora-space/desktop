//! Node completion and failure transactions shared by root and Loop scopes.

use super::failure_detail::persist_failed_node_run;
use super::iteration::write_pool_variable;
use super::payload_json::merge_complete_payload;
use super::*;

/// Completes one node and writes its outputs to the owning execution scope.
#[allow(clippy::too_many_arguments)]
pub(super) fn complete(
    repository: &SqliteWorkflowRunEngineRepository,
    node_run_id: &WorkflowNodeRunId,
    output: Option<String>,
    structured_output: Option<serde_json::Value>,
    stop_reason: Option<String>,
    file_changes: Vec<FileChange>,
    payload_patch: Option<&serde_json::Value>,
    now: i64,
) -> Result<AdvanceWorkflowRunResult, RepositoryError> {
    repository
        .pool
        .with_connection_mut(|connection| {
            let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
            let Some((run_id, node_id, node_type, status, run_payload, scope_id, root_scope_id, scope_state, iteration, node_payload)) = transaction
                .query_row(
                    "SELECT nr.run_id, nr.node_id, nr.node_type, nr.status, wr.payload,
                            nr.scope_id, root.scope_id, scope.state, nr.iteration, nr.payload
                     FROM workflow_node_runs nr
                     JOIN workflow_runs wr ON wr.id = nr.run_id
                     JOIN workflow_run_root_scopes root ON root.run_id = nr.run_id
                     JOIN workflow_execution_scopes scope ON scope.id = nr.scope_id
                     WHERE nr.id = ?1 AND nr.is_deleted = 0 AND wr.is_deleted = 0",
                    params![node_run_id.as_ref()],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, i64>(3)?,
                            row.get::<_, Option<String>>(4)?,
                            row.get::<_, String>(5)?,
                            row.get::<_, String>(6)?,
                            row.get::<_, Option<String>>(7)?,
                            row.get::<_, Option<u32>>(8)?,
                            row.get::<_, Option<String>>(9)?,
                        ))
                    },
                )
                .optional()?
            else {
                return Ok(AdvanceWorkflowRunResult::NotFound);
            };
            // Pending interactive nodes complete through the same callback path as running nodes.
            if !matches!(
                WorkflowNodeStatus::from_database_value(status)?,
                WorkflowNodeStatus::Running | WorkflowNodeStatus::Pending
            ) {
                return Ok(AdvanceWorkflowRunResult::NotRunning);
            }
            if ora_application::BlockedTaskVerdict::from_payload(node_payload.as_deref()).is_some() && WorkflowNodeStatus::from_database_value(status)? == WorkflowNodeStatus::Pending {
                let Some(row) = super::super::workflow_run::find_node_run_by_id(&transaction, node_run_id)? else { return Ok(AdvanceWorkflowRunResult::NotFound); };
                let force = payload_patch.and_then(|patch| patch.get("completion_forced")).is_some();
                let valid_candidate = ora_application::BlockedTaskOutcome::from_payload(node_payload.as_deref())
                    .is_some_and(|candidate| candidate.output_contract_satisfied);
                if !force || !valid_candidate || !super::task_block_position::active_task_block(&transaction, &row)? || crate::workflow_debug::attempt_fenced(&transaction, node_run_id.as_ref())? { return Ok(AdvanceWorkflowRunResult::NotRunning); }
            }
            // Merge onto the existing payload so a success never drops the checkpoint keys.
            let mut patch = payload_patch.cloned();
            if node_type == "condition"
                && let Some(condition) = patch.as_mut().and_then(|p| p.get_mut("debugCondition"))
                && let Some(pool) = condition.as_object_mut().and_then(|c| c.remove("variablePool"))
            {
                crate::workflow_debug::record_condition_pool(
                    &transaction, &run_id, node_run_id.as_ref(), pool,
                )?;
            }
            let handoff_variable = patch
                .as_ref()
                .and_then(|value| value.get("handoff"))
                .filter(|handoff| handoff.get("status").and_then(serde_json::Value::as_str) == Some("submitted"))
                .and_then(|handoff| handoff.get("variableValue"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            let payload = merge_complete_payload(
                node_payload,
                stop_reason,
                file_changes,
                patch,
            )?;
            if scope_id == root_scope_id {
                update_run_execution_state(
                    &transaction,
                    &run_id,
                    &node_id,
                    &node_type,
                    iteration,
                    output.as_deref(),
                    structured_output.as_ref(),
                    handoff_variable.as_deref(),
                    run_payload.as_deref(),
                )?;
            } else {
                update_scope_execution_state(
                    &transaction,
                    &scope_id,
                    scope_state.as_deref(),
                    ScopeNodeCompletion {
                        node_id: &node_id,
                        node_type: &node_type,
                        output: output.as_deref(),
                        structured_output: structured_output.as_ref(),
                        handoff: handoff_variable.as_deref(),
                    },
                    now,
                )?;
            }
            // Condition decisions are scheduler state and must not become public node output.
            let persisted_output = (node_type != "condition").then_some(output).flatten();
            transaction.execute(
                "UPDATE workflow_node_runs SET status = ?2, output = ?3, payload = ?4, finished_at = ?5, updated_at = ?5
                 WHERE id = ?1 AND is_deleted = 0",
                params![
                    node_run_id.as_ref(),
                    WorkflowNodeStatus::Succeeded.database_value(),
                    persisted_output,
                    payload,
                    now,
                ],
            )?;
            if scope_id == root_scope_id {
                let run_id = WorkflowRunId::new(&run_id);
                rewrite_current_nodes(&transaction, &run_id, now, |current_nodes| {
                    current_nodes.retain(|id| id != &node_id);
                })?;
            }
            super::blocked_retry::settle_drained_task_blocked_containers(&transaction, &run_id, now)?;
            transaction.commit()?;
            Ok(AdvanceWorkflowRunResult::Advanced)
        })
        .map_err(engine_repository_error_from_database)
}

/// Fails one node and propagates the failure to its owner.
///
/// Root-scope nodes follow design rule D2: only the failed row and the run change state, and
/// in-flight siblings finish on their own merits. Inside a Loop round the round is isolated,
/// so its active siblings are cancelled and the failure climbs to the parent Loop node.
///
/// The result reports whether this transaction is the one that failed the run: a late sibling
/// failure still fails its own row but leaves an already-terminal run `Unchanged`.
pub(super) fn fail(
    repository: &SqliteWorkflowRunEngineRepository,
    node_run_id: &WorkflowNodeRunId,
    failure: NodeFailure,
    propagation: FailurePropagation,
    now: i64,
) -> Result<RunEndingAdvanceResult, RepositoryError> {
    repository
        .pool
        .with_connection_mut(|connection| {
            let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
            let Some((run_id, node_id, status, scope_id, root_scope_id, parent_loop_id, parent_node_id, node_payload)) = transaction
                .query_row(
                    "SELECT node.run_id, node.node_id, node.status, node.scope_id, root.scope_id,
                            scope.parent_loop_node_run_id, parent.node_id, node.payload
                     FROM workflow_node_runs node
                     JOIN workflow_run_root_scopes root ON root.run_id = node.run_id
                     JOIN workflow_execution_scopes scope ON scope.id = node.scope_id
                     LEFT JOIN workflow_node_runs parent ON parent.id = scope.parent_loop_node_run_id
                     WHERE node.id = ?1 AND node.is_deleted = 0",
                    params![node_run_id.as_ref()],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, i64>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, String>(4)?,
                            row.get::<_, Option<String>>(5)?,
                            row.get::<_, Option<String>>(6)?,
                            row.get::<_, Option<String>>(7)?,
                        ))
                    },
                )
                .optional()?
            else {
                return Ok(RunEndingAdvanceResult::NotFound);
            };
            if WorkflowNodeStatus::from_database_value(status)? != WorkflowNodeStatus::Running {
                return Ok(RunEndingAdvanceResult::NotRunning);
            }
            persist_failed_node_run(
                &transaction,
                node_run_id.as_ref(),
                &run_id,
                &node_id,
                &failure,
                node_payload.as_deref(),
                now,
            )?;
            if propagation == FailurePropagation::FailureRoute {
                commit_failure_route(&transaction, node_run_id, &failure, now)?;
                if scope_id == root_scope_id {
                    rewrite_current_nodes(&transaction, &WorkflowRunId::new(&run_id), now, |nodes| {
                        nodes.retain(|id| id != &node_id);
                    })?;
                }
                super::blocked_retry::settle_drained_task_blocked_containers(&transaction, &run_id, now)?;
                transaction.commit()?;
                return Ok(RunEndingAdvanceResult::Advanced {
                    run: RunTransition::Unchanged,
                });
            }
            if let Some(row) = super::super::workflow_run::find_node_run_by_id(&transaction, node_run_id)? {
                super::blocked_retry::cancel_failed_iteration_candidates(&transaction, &row, now)?;
            }
            let error = failure.message;
            if propagation == FailurePropagation::Composite {
                rewrite_current_nodes(&transaction, &WorkflowRunId::new(&run_id), now, |nodes| {
                    nodes.retain(|id| id != &node_id);
                })?;
                super::blocked_retry::settle_drained_task_blocked_containers(&transaction, &run_id, now)?;
                transaction.commit()?;
                return Ok(RunEndingAdvanceResult::Advanced {
                    run: RunTransition::Unchanged,
                });
            }
            // The run fails now, so no pending retry of any node may fire into it.
            SqliteWorkflowRunEngineRepository::abandon_retry_waits(&transaction, &run_id, now)?;
            if scope_id != root_scope_id {
                super::blocked_retry::preserve_scope_candidates(&transaction, &scope_id)?;
                transaction.execute(
                    "UPDATE workflow_node_runs SET status = ?2,
                            error = COALESCE(error, '{\"reason\":\"sibling_failed\"}'),
                            finished_at = COALESCE(finished_at, ?3), updated_at = ?3
                     WHERE scope_id = ?1 AND id != ?4 AND status IN (0, 1) AND is_deleted = 0",
                    params![
                        &scope_id,
                        WorkflowNodeStatus::Cancelled.database_value(),
                        now,
                        node_run_id.as_ref(),
                    ],
                )?;
                transaction.execute(
                    "UPDATE workflow_execution_scopes SET status = ?2, updated_at = ?3
                     WHERE id = ?1 AND status IN (0, 1)",
                    params![
                        &scope_id,
                        WorkflowScopeStatus::Failed.database_value(),
                        now,
                    ],
                )?;
                if let Some(parent_loop_id) = parent_loop_id.as_deref() {
                    transaction.execute(
                        "UPDATE workflow_node_runs SET status = ?2, error = ?3,
                                finished_at = ?4, updated_at = ?4
                         WHERE id = ?1 AND status IN (0, 1) AND is_deleted = 0",
                        params![
                            parent_loop_id,
                            WorkflowNodeStatus::Failed.database_value(),
                            &error,
                            now,
                        ],
                    )?;
                }
            }
            let run_id = WorkflowRunId::new(run_id);
            // D2: only promote the run while it is still Running so a late sibling failure
            // cannot overwrite an already-terminal run.
            let changed = transaction.execute(
                "UPDATE workflow_runs SET run_status = ?2, error = ?3, finished_at = ?4, updated_at = ?4
                 WHERE id = ?1 AND is_deleted = 0 AND run_status = ?5",
                params![
                    run_id.as_ref(),
                    WorkflowRunStatus::Failed.database_value(),
                    error,
                    now,
                    WorkflowRunStatus::Running.database_value(),
                ],
            )?;
            if changed > 0 {
                let anchor = parent_node_id.unwrap_or(node_id);
                rewrite_current_nodes(&transaction, &run_id, now, |current_nodes| {
                    current_nodes.clear();
                    current_nodes.push(anchor.clone());
                })?;
                super::blocked_retry::settle_blocked_agents(&transaction, run_id.as_ref(), now)?;
            } else {
                super::blocked_retry::settle_drained_task_blocked_containers(&transaction, run_id.as_ref(), now)?;
            }
            transaction.commit()?;
            Ok(RunEndingAdvanceResult::Advanced {
                run: RunTransition::from_changed_rows(changed),
            })
        })
        .map_err(engine_repository_error_from_database)
}

/// Commits the eligible failure and its typed variables before its route becomes visible.
fn commit_failure_route(
    transaction: &Transaction<'_>,
    node_run_id: &WorkflowNodeRunId,
    failure: &NodeFailure,
    now: i64,
) -> Result<(), crate::DatabaseError> {
    let (run_id, node_id, scope_id, is_root, state): (String, String, String, bool, String) =
        transaction.query_row(
            "SELECT node.run_id, node.node_id, node.scope_id, node.scope_id = root.scope_id,
                CASE WHEN node.scope_id = root.scope_id THEN run.payload ELSE scope.state END
         FROM workflow_node_runs node
         JOIN workflow_runs run ON run.id = node.run_id
         JOIN workflow_run_root_scopes root ON root.run_id = run.id
         JOIN workflow_execution_scopes scope ON scope.id = node.scope_id
         WHERE node.id = ?1",
            [node_run_id.as_ref()],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )?;
    let mut outputs = failure.script_system_outputs.clone().unwrap_or_default();
    outputs.insert("errorType".into(), failure.kind.as_str().into());
    outputs.insert("errorMessage".into(), failure.message.clone().into());
    let mut write_outputs = |pool: &mut ora_application::WorkflowVariablePool| {
        pool.values.retain(|selector, _| {
            pool.catalog
                .get(selector)
                .is_none_or(|definition| definition.writer != node_id)
        });
        for (name, value) in std::mem::take(&mut outputs) {
            write_pool_variable(pool, &format!("{node_id}.{name}"), &node_id, value)?;
        }
        Ok::<_, crate::DatabaseError>(())
    };
    if is_root {
        let mut state: WorkflowRunPayload = serde_json::from_str(&state)?;
        write_outputs(&mut state.variable_pool)?;
        transaction.execute(
            "UPDATE workflow_runs SET payload = ?2 WHERE id = ?1",
            params![run_id, serde_json::to_string(&state)?],
        )?;
    } else {
        let mut state: LoopRoundExecutionState = serde_json::from_str(&state)?;
        write_outputs(&mut state.variable_pool)?;
        transaction.execute(
            "UPDATE workflow_execution_scopes SET state = ?2, updated_at = ?3 WHERE id = ?1",
            params![scope_id, serde_json::to_string(&state)?, now],
        )?;
    }
    transaction.execute(
        "UPDATE workflow_node_runs SET status = ?2,
                output = CASE WHEN node_type = 'script' THEN output ELSE NULL END
         WHERE id = ?1",
        params![
            node_run_id.as_ref(),
            WorkflowNodeStatus::FailedHandled.database_value()
        ],
    )?;
    Ok(())
}

/// The child result fields consumed while updating one round's isolated state.
struct ScopeNodeCompletion<'a> {
    node_id: &'a str,
    node_type: &'a str,
    output: Option<&'a str>,
    structured_output: Option<&'a serde_json::Value>,
    handoff: Option<&'a str>,
}

/// Commits child outputs and branch decisions to the owning round.
fn update_scope_execution_state(
    transaction: &Transaction<'_>,
    scope_id: &str,
    serialized_state: Option<&str>,
    completion: ScopeNodeCompletion<'_>,
    now: i64,
) -> Result<(), crate::DatabaseError> {
    let Some(serialized_state) = serialized_state else {
        return Err(crate::DatabaseError::IncompleteWorkflowRunContext);
    };
    let mut state: LoopRoundExecutionState = serde_json::from_str(serialized_state)?;
    let mut changed = if !matches!(completion.node_type, "condition" | "aggregator")
        && let Some(output) = completion.output
    {
        write_pool_variable(
            &mut state.variable_pool,
            &format!("{}.output", completion.node_id),
            completion.node_id,
            serde_json::Value::String(output.to_string()),
        )?
    } else {
        false
    };
    match completion.node_type {
        "start" => {}
        "condition" => {
            if let Some(output) = completion.output {
                changed |= state
                    .condition_decisions
                    .get(completion.node_id)
                    .map(String::as_str)
                    != Some(output);
                state
                    .condition_decisions
                    .insert(completion.node_id.to_string(), output.to_string());
            }
        }
        "agent" => {
            if let Some(structured) = completion.structured_output {
                changed |= write_pool_variable(
                    &mut state.variable_pool,
                    &format!("{}.structured_output", completion.node_id),
                    completion.node_id,
                    structured.clone(),
                )?;
            }
            if let Some(handoff) = completion.handoff {
                changed |= write_pool_variable(
                    &mut state.variable_pool,
                    &format!("{}.handoff", completion.node_id),
                    completion.node_id,
                    serde_json::Value::String(handoff.to_string()),
                )?;
            }
        }
        "script" => {
            if let Some(serde_json::Value::Object(entries)) = completion.structured_output {
                for (key, value) in entries {
                    let selector = format!("{}.{key}", completion.node_id);
                    if state.variable_pool.catalog.contains_key(&selector) {
                        changed |= write_pool_variable(
                            &mut state.variable_pool,
                            &selector,
                            completion.node_id,
                            value.clone(),
                        )?;
                    }
                }
            }
        }
        "aggregator" => {
            if let Some(output) = completion.output {
                // The runtime serializes the selected pool value as JSON into the output
                // column; parse it back so the typed declaration check sees the real value.
                let value: serde_json::Value = serde_json::from_str(output)?;
                changed |= write_pool_variable(
                    &mut state.variable_pool,
                    &format!("{}.output", completion.node_id),
                    completion.node_id,
                    value,
                )?;
            }
        }
        _ => {}
    }
    if changed {
        transaction.execute(
            "UPDATE workflow_execution_scopes SET state = ?2, updated_at = ?3
             WHERE id = ?1 AND status = 1",
            params![scope_id, serde_json::to_string(&state)?, now],
        )?;
    }
    Ok(())
}

/// Loads the frozen snapshot graph and fail-closed effective workflow provenance for a run.
///
/// Pre-0031 downgraded databases lack the `origin` column; those fail closed to
/// [`ora_domain::WorkflowOrigin::Unknown`] so archive/downgrade tests and migrations stay valid.
pub(super) fn load_snapshot_graph_and_origin(
    connection: &rusqlite::Connection,
    snapshot_id: &ora_domain::WorkflowSnapshotId,
) -> Result<(String, ora_domain::WorkflowOrigin), crate::DatabaseError> {
    if connection
        .prepare("SELECT origin FROM workflow_snapshots LIMIT 0")
        .is_err()
    {
        let mut statement = connection
            .prepare("SELECT graph FROM workflow_snapshots WHERE id = ?1 AND is_deleted = 0")?;
        let mut rows = statement.query(params![snapshot_id.as_ref()])?;
        let Some(row) = rows.next()? else {
            return Err(crate::DatabaseError::IncompleteWorkflowRunContext);
        };
        return Ok((
            row.get::<_, String>(0)?,
            ora_domain::WorkflowOrigin::Unknown,
        ));
    }
    let mut statement = connection.prepare(
        "SELECT ws.graph, ws.origin, w.origin FROM workflow_snapshots ws
         LEFT JOIN workflows w ON w.id = ws.workflow_id
         WHERE ws.id = ?1 AND ws.is_deleted = 0",
    )?;
    let mut rows = statement.query(params![snapshot_id.as_ref()])?;
    let Some(row) = rows.next()? else {
        return Err(crate::DatabaseError::IncompleteWorkflowRunContext);
    };
    let snap = ora_domain::WorkflowOrigin::parse_or_unknown(&row.get::<_, String>(1)?);
    let wf = row
        .get::<_, Option<String>>(2)?
        .map_or(ora_domain::WorkflowOrigin::Unknown, |raw| {
            ora_domain::WorkflowOrigin::parse_or_unknown(&raw)
        });
    Ok((
        row.get::<_, String>(0)?,
        ora_domain::WorkflowOrigin::combine_fail_closed(snap, wf),
    ))
}
