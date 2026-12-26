//! Automatic retry transactions: replacing a failed attempt by a waiting attempt, starting it
//! when its backoff elapses, and settling waits the run can no longer honour.

use super::failure_detail::{deleted_attempt_count, persist_failed_node_run};
use super::{SqliteWorkflowRunEngineRepository, engine_repository_error_from_database};
use ora_application::{
    AUTO_RETRY_KEY, BeginNodeRetryResult, NodeAutoRetry, NodeFailure, NodeRetryToSchedule,
    NodeRetryWait, RETRY_CHAIN_KEY, RETRY_WAIT_KEY, RepositoryError, ScheduleNodeRetryResult,
    WorkflowRetryRepository, retry_chain_from_payload,
};
use ora_domain::{WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunStatus};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Map, Value};

/// SQLite JSON path of the waiting marker (`payload.retry_wait`).
pub(super) const RETRY_WAIT_PATH: &str = "$.retry_wait";

/// Error recorded on a waiting attempt the run gave up on before it could start.
pub(super) const RETRY_ABANDONED: &str = r#"{"reason":"retry_abandoned"}"#;

impl SqliteWorkflowRunEngineRepository {
    /// Abandons pending backoffs atomically with a run failure, allowing immediate manual recovery.
    pub(crate) fn abandon_retry_waits(
        tx: &Transaction<'_>,
        run: &str,
        now: i64,
    ) -> rusqlite::Result<()> {
        settle_retry_waits(
            tx,
            run,
            WorkflowNodeStatus::Cancelled,
            Some(RETRY_ABANDONED),
            now,
        )
    }
}

impl WorkflowRetryRepository for SqliteWorkflowRunEngineRepository {
    fn schedule_node_retry(
        &self,
        failed_node_run_id: &WorkflowNodeRunId,
        failure: &NodeFailure,
        retry: &NodeRetryToSchedule,
        now: i64,
    ) -> Result<ScheduleNodeRetryResult, RepositoryError> {
        self.pool
            .with_connection_mut(|connection| {
                let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
                if crate::workflow_debug::attempt_fenced(&transaction, failed_node_run_id.as_ref())? {
                    return Ok(ScheduleNodeRetryResult::NotRunning);
                }
                let Some((run_id, node_id, node_type, status, scope_id, input, iteration, payload, run_status, bound)) = transaction
                    .query_row(
                        "SELECT nr.run_id, nr.node_id, nr.node_type, nr.status, nr.scope_id, nr.input,
                                nr.iteration, nr.payload, wr.run_status, nr.session_id IS NOT NULL
                         FROM workflow_node_runs nr
                         JOIN workflow_runs wr ON wr.id = nr.run_id
                         WHERE nr.id = ?1 AND nr.is_deleted = 0 AND wr.is_deleted = 0",
                        params![failed_node_run_id.as_ref()],
                        |row| {
                            Ok((
                                row.get::<_, String>(0)?,
                                row.get::<_, String>(1)?,
                                row.get::<_, String>(2)?,
                                row.get::<_, i64>(3)?,
                                row.get::<_, String>(4)?,
                                row.get::<_, Option<String>>(5)?,
                                row.get::<_, Option<u32>>(6)?,
                                row.get::<_, Option<String>>(7)?,
                                row.get::<_, i64>(8)?,
                                row.get::<_, bool>(9)?,
                            ))
                        },
                    )
                    .optional()?
                else {
                    return Ok(ScheduleNodeRetryResult::NotFound);
                };
                if WorkflowNodeStatus::from_database_value(status)? != WorkflowNodeStatus::Running {
                    return Ok(ScheduleNodeRetryResult::NotRunning);
                }
                if WorkflowRunStatus::from_database_value(run_status)? != WorkflowRunStatus::Running {
                    return Ok(ScheduleNodeRetryResult::RunNotActive);
                }
                if node_type == "agent" && bound { return Ok(ScheduleNodeRetryResult::AlreadyBound); }
                // The failed attempt keeps its full failure record and leaves the live set the
                // same way a resume clears it, so attempt numbering and the previous-failure
                // lookup treat both paths alike.
                persist_failed_node_run(
                    &transaction,
                    failed_node_run_id.as_ref(),
                    &run_id,
                    &node_id,
                    failure,
                    payload.as_deref(),
                    now,
                )?;
                transaction.execute(
                    "UPDATE workflow_node_runs SET is_deleted = 1, updated_at = ?2 WHERE id = ?1",
                    params![failed_node_run_id.as_ref(), now],
                )?;
                let attempt =
                    deleted_attempt_count(&transaction, &run_id, &node_id, iteration, &scope_id)?
                        .saturating_add(1);
                let wait = NodeRetryWait {
                    attempt,
                    max_attempt: attempt
                        .saturating_add(retry.max_retries.saturating_sub(retry.retry)),
                    retry: retry.retry,
                    max_retries: retry.max_retries,
                    delay_ms: retry.delay_ms,
                    scheduled_at: now,
                    due_at: retry.due_at,
                    previous_node_run_id: failed_node_run_id.to_string(),
                };
                let marker = NodeAutoRetry {
                    retry: retry.retry,
                    max_retries: retry.max_retries,
                };
                // The chain links every attempt since the last manual action, so a resume after
                // exhaustion can roll back all of them as one unit.
                let mut chain = retry_chain_from_payload(payload.as_deref());
                chain.push(failed_node_run_id.to_string());
                let additional_prompt = payload.as_deref()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .and_then(|value| value.get("taskRetryAdditionalPrompt").cloned());
                let mut payload = Value::Object(Map::from_iter([
                    (RETRY_WAIT_KEY.to_string(), serde_json::to_value(&wait)?),
                    (AUTO_RETRY_KEY.to_string(), serde_json::to_value(marker)?),
                    (RETRY_CHAIN_KEY.to_string(), serde_json::to_value(chain)?),
                ]));
                if let Some(prompt) = additional_prompt {
                    payload["taskRetryAdditionalPrompt"] = prompt;
                }
                // `started_at` stays NULL until the wait elapses; the row is `Running` so every
                // scheduling, cancel, and boot-sweep rule already treats it as in flight.
                transaction.execute(
                    "INSERT INTO workflow_node_runs (id, run_id, node_id, node_type, session_id, status, input, output, error, payload, iteration, started_at, finished_at, created_at, updated_at, is_deleted, scope_id)
                     VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, NULL, NULL, ?7, ?8, NULL, NULL, ?9, ?9, 0, ?10)",
                    params![
                        retry.node_run_id.as_ref(),
                        &run_id,
                        &node_id,
                        &node_type,
                        WorkflowNodeStatus::Running.database_value(),
                        input,
                        payload.to_string(),
                        iteration,
                        now,
                        &scope_id,
                    ],
                )?;
                transaction.commit()?;
                Ok(ScheduleNodeRetryResult::Scheduled)
            })
            .map_err(engine_repository_error_from_database)
    }

    fn begin_node_retry(
        &self,
        node_run_id: &WorkflowNodeRunId,
        now: i64,
    ) -> Result<BeginNodeRetryResult, RepositoryError> {
        self.pool
            .with_connection_mut(|connection| {
                let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
                if crate::workflow_debug::attempt_fenced(&transaction, node_run_id.as_ref())? {
                    return Ok(BeginNodeRetryResult::NotWaiting);
                }
                let Some((status, payload, run_status, started, created_at)) = transaction
                    .query_row(
                        "SELECT nr.status, nr.payload, wr.run_status, nr.started_at IS NOT NULL,
                                nr.created_at
                         FROM workflow_node_runs nr
                         JOIN workflow_runs wr ON wr.id = nr.run_id
                         WHERE nr.id = ?1 AND nr.is_deleted = 0 AND wr.is_deleted = 0",
                        params![node_run_id.as_ref()],
                        |row| {
                            Ok((
                                row.get::<_, i64>(0)?,
                                row.get::<_, Option<String>>(1)?,
                                row.get::<_, i64>(2)?,
                                row.get::<_, bool>(3)?,
                                row.get::<_, i64>(4)?,
                            ))
                        },
                    )
                    .optional()?
                else {
                    return Ok(BeginNodeRetryResult::NotFound);
                };
                let mut payload = match payload
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                {
                    Some(Value::Object(payload)) => payload,
                    _ => Map::new(),
                };
                if started
                    || WorkflowNodeStatus::from_database_value(status)?
                        != WorkflowNodeStatus::Running
                {
                    return Ok(BeginNodeRetryResult::NotWaiting);
                }
                let raw_wait = payload.remove(RETRY_WAIT_KEY);
                if WorkflowRunStatus::from_database_value(run_status)? != WorkflowRunStatus::Running
                {
                    // Every path that ends a run settles its waits; this is the safety net for a
                    // run that left `Running` some other way.
                    transaction.execute(
                        "UPDATE workflow_node_runs SET status = ?2, error = ?3, payload = ?4,
                                finished_at = ?5, updated_at = ?5
                         WHERE id = ?1",
                        params![
                            node_run_id.as_ref(),
                            WorkflowNodeStatus::Cancelled.database_value(),
                            RETRY_ABANDONED,
                            Value::Object(payload).to_string(),
                            now,
                        ],
                    )?;
                    transaction.commit()?;
                    return Ok(BeginNodeRetryResult::Abandoned);
                }
                let raw_wait = raw_wait.unwrap_or(Value::Null);
                let marker = payload
                    .get(AUTO_RETRY_KEY)
                    .and_then(|value| NodeAutoRetry::deserialize(value).ok());
                let chain = payload
                    .get(RETRY_CHAIN_KEY)
                    .and_then(|value| Vec::<String>::deserialize(value).ok());
                // A wait may fall back to one verified predecessor pointer, but dispatch also
                // requires intact budget and chain metadata so retry accounting cannot reset.
                let wait = NodeRetryWait::deserialize(&raw_wait).ok().filter(|wait| {
                    wait.has_valid_deadline(created_at)
                        && (1..=wait.max_retries).contains(&wait.retry)
                        && marker
                            == Some(NodeAutoRetry {
                                retry: wait.retry,
                                max_retries: wait.max_retries,
                            })
                        && chain.as_ref().and_then(|chain| chain.last())
                            == Some(&wait.previous_node_run_id)
                });
                if let Some(wait) = &wait
                    && now < wait.due_at
                {
                    return Ok(BeginNodeRetryResult::NotDue {
                        due_at: wait.due_at,
                    });
                }
                let prior = recover_wait_failure(&transaction, node_run_id, &payload, &raw_wait)?
                    .map(Box::new);
                let Some(wait) = wait else {
                    // Leave the marker in place until failure persistence removes it. The
                    // per-run gate serializes settlement with other wakes and cancellation.
                    return Ok(BeginNodeRetryResult::InvalidWait(prior));
                };
                let Some(prior) = prior else {
                    return Ok(BeginNodeRetryResult::InvalidWait(None));
                };
                transaction.execute(
                    "UPDATE workflow_node_runs SET payload = ?2, started_at = ?3, updated_at = ?3
                     WHERE id = ?1",
                    params![
                        node_run_id.as_ref(),
                        Value::Object(payload).to_string(),
                        now
                    ],
                )?;
                let started =
                    super::super::workflow_run::find_node_run_by_id(&transaction, node_run_id)?
                        .ok_or(crate::DatabaseError::IncompleteWorkflowRunContext)?;
                transaction.commit()?;
                Ok(BeginNodeRetryResult::Started(
                    Box::new(started),
                    wait,
                    prior,
                ))
            })
            .map_err(engine_repository_error_from_database)
    }
}

/// Recover only a failed predecessor in this exact run, node and round.
fn recover_wait_failure(
    tx: &Transaction<'_>,
    id: &WorkflowNodeRunId,
    payload: &Map<String, Value>,
    wait: &Value,
) -> Result<Option<NodeFailure>, crate::DatabaseError> {
    let previous = wait.get("previous_node_run_id").and_then(Value::as_str);
    let last = payload
        .get(RETRY_CHAIN_KEY)
        .and_then(Value::as_array)
        .and_then(|chain| chain.last())
        .and_then(Value::as_str);
    if previous.is_some() && last.is_some() && previous != last {
        return Ok(None);
    }
    let Some(previous) = previous.or(last) else {
        return Ok(None);
    };
    let record = tx
        .query_row(
            "SELECT p.payload, p.output, w.run_id, w.node_id, w.iteration, w.scope_id, w.node_type FROM workflow_node_runs p
         JOIN workflow_node_runs w ON w.run_id = p.run_id AND w.scope_id = p.scope_id
           AND w.node_id = p.node_id AND w.iteration IS p.iteration AND w.node_type = p.node_type
         WHERE w.id = ?1 AND p.id = ?2 AND p.is_deleted = 1 AND p.status = ?3",
            params![
                id.as_ref(),
                previous,
                WorkflowNodeStatus::Failed.database_value()
            ],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?, row.get::<_, String>(3)?,
                    row.get::<_, Option<u32>>(4)?, row.get::<_, String>(5)?, row.get::<_, String>(6)?,
                ))
            },
        )
        .optional()?;
    let Some((Some(raw), output, run, node, iteration, scope, node_type)) = record else {
        return Ok(None);
    };
    let expected = deleted_attempt_count(tx, &run, &node, iteration, &scope)?;
    let Ok(value) = serde_json::from_str::<Value>(&raw) else {
        return Ok(None);
    };
    let Ok(detail) = ora_application::NodeFailureDetail::deserialize(&value["error_detail"]) else {
        return Ok(None);
    };
    if detail.attempt != expected {
        return Ok(None);
    }
    let mut failure = NodeFailure::new(detail.kind, detail.message)
        .with_source_chain(detail.source_chain)
        .with_output(output);
    if node_type == "script" {
        failure.script_system_outputs = value["script_system_outputs"].as_object().map(|outputs| {
            outputs
                .iter()
                .filter(|(key, v)| match key.as_str() {
                    "stdout" | "stderr" => v.is_string(),
                    "exitCode" => v.is_i64(),
                    _ => false,
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        });
    }
    Ok(Some(failure))
}

/// Settles every waiting attempt of one run as `status`, inside a larger transaction.
///
/// Called wherever a run leaves `Running`, so a pending retry never fires into a terminal run
/// and a failed run is immediately resumable. `error` is kept when `None` (cancel records none).
pub(super) fn settle_retry_waits(
    transaction: &Transaction<'_>,
    run_id: &str,
    status: WorkflowNodeStatus,
    error: Option<&str>,
    now: i64,
) -> Result<(), rusqlite::Error> {
    transaction.execute(
        "UPDATE workflow_node_runs
         SET status = ?2, error = COALESCE(?3, error), payload = CASE WHEN json_valid(payload) THEN json_remove(payload, ?4) ELSE NULL END,
             finished_at = ?5, updated_at = ?5
         WHERE run_id = ?1 AND status = ?6 AND is_deleted = 0
           AND started_at IS NULL",
        params![
            run_id,
            status.database_value(),
            error,
            RETRY_WAIT_PATH,
            now,
            WorkflowNodeStatus::Running.database_value(),
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// The SQL path and the payload key the application writes must name the same member.
    #[test]
    fn retry_wait_path_addresses_the_application_payload_key() {
        assert_eq!(RETRY_WAIT_PATH, format!("$.{RETRY_WAIT_KEY}"));
    }
}
