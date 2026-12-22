//! Creates the replacement attempt and preserves the old attempt's rollback evidence.

use super::SqliteWorkflowRunEngineRepository;
use super::failure_detail::persist_failed_node_run;
use crate::{DatabaseError, repository::workflow_run::find_node_run_by_id};
use ora_application::{
    BlockedTaskOutcome, BlockedTaskVerdict, NodeFailure, RETRY_CHAIN_KEY, retry_chain_from_payload,
};
use ora_domain::{WorkflowNodeRun, WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunId};
use rusqlite::{Transaction, TransactionBehavior, params};
use serde_json::{Value, json};

impl SqliteWorkflowRunEngineRepository {
    /// Retires a live scoped Agent's parked attempt and inserts its replacement in one commit.
    pub fn retry_blocked_agent(
        &self,
        run: &WorkflowRunId,
        previous_id: &WorkflowNodeRunId,
        next_id: &WorkflowNodeRunId,
        additional_prompt: Option<&str>,
        now: i64,
    ) -> Result<Option<WorkflowNodeRun>, DatabaseError> {
        self.pool.with_connection_mut(|db| {
            let tx = Transaction::new(db, TransactionBehavior::Immediate)?;
            crate::repository::ensure_workflow_live(&tx, run.as_ref())?;
            crate::workflow_debug::fence::ensure_inactive(&tx, run.as_ref())?;
            let Some(previous) = find_node_run_by_id(&tx, previous_id)?.filter(|row| {
                &row.run_id == run && row.node_type == "agent"
                    && row.status == WorkflowNodeStatus::Pending
            }) else { return Ok(None) };
            if !super::task_block_position::active_task_block(&tx, &previous)? { return Ok(None); }
            let raw = previous.payload.as_deref();
            let Some(failure) = blocked_failure(raw) else {
                return Ok(None);
            };
            persist_failed_node_run(&tx, previous_id.as_ref(), run.as_ref(), &previous.node_id, &failure, raw, now)?;
            tx.execute("UPDATE workflow_node_runs SET is_deleted=1 WHERE id=?1", [previous_id.as_ref()])?;

            let mut chain = retry_chain_from_payload(raw);
            chain.push(previous_id.to_string());
            let mut payload = json!({ (RETRY_CHAIN_KEY): chain });
            if let Some(prompt) = additional_prompt {
                payload["taskRetryAdditionalPrompt"] = json!(prompt);
            }
            tx.execute(
                "INSERT INTO workflow_node_runs
                 (id,run_id,node_id,node_type,status,input,payload,started_at,created_at,updated_at,is_deleted,scope_id,iteration)
                 VALUES (?1,?2,?3,'agent',?4,?5,?6,?7,?7,?7,0,?8,?9)",
                params![next_id.as_ref(),run.as_ref(),previous.node_id,WorkflowNodeStatus::Running.database_value(),
                    previous.input,payload.to_string(),now,previous.scope_id.as_ref(),previous.iteration],
            )?;
            let replacement = find_node_run_by_id(&tx, next_id)?.ok_or(DatabaseError::IncompleteWorkflowRunContext)?;
            tx.commit()?;
            Ok(Some(replacement))
        })
    }
}

/// Converts a blocked candidate into a resumable failure with its original rollback evidence.
fn blocked_failure(raw: Option<&str>) -> Option<NodeFailure> {
    let verdict = BlockedTaskVerdict::from_payload(raw)?;
    let outcome = BlockedTaskOutcome::from_payload(raw)?;
    let payload: Value = serde_json::from_str(raw?).ok()?;
    let message = match verdict {
        BlockedTaskVerdict::Missing => "The agent did not report a task verdict.".to_owned(),
        BlockedTaskVerdict::Failed => {
            let detail = &payload["taskVerdict"];
            let reason = detail["reason"]
                .as_str()
                .unwrap_or("The task did not meet its success criteria.");
            let unmet = detail["unmetCriteria"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>();
            if unmet.is_empty() {
                reason.to_owned()
            } else {
                format!("{reason}\nUnmet criteria:\n- {}", unmet.join("\n- "))
            }
        }
    };
    let mut failure = NodeFailure::new(verdict.failure_kind(), message).with_output(outcome.output);
    failure.file_changes = outcome.file_changes;
    failure.file_changes_status = payload
        .get("file_changes_status")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Some(failure)
}

/// Settles parked verdicts when an independent branch has failed the enclosing run.
pub(super) fn settle_blocked_agents(
    tx: &Transaction<'_>,
    run: &str,
    now: i64,
) -> Result<(), DatabaseError> {
    let rows = {
        let mut statement = tx.prepare(
            "SELECT id, node_id, payload FROM workflow_node_runs
             WHERE run_id = ?1 AND status = ?2 AND node_type = 'agent' AND is_deleted = 0",
        )?;
        let rows = statement.query_map(
            params![run, WorkflowNodeStatus::Pending.database_value()],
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
    for (id, node, payload) in rows {
        if let Some(failure) = blocked_failure(payload.as_deref()) {
            persist_failed_node_run(tx, &id, run, &node, &failure, payload.as_deref(), now)?;
        }
    }
    Ok(())
}

/// Copies a parked candidate's captured file evidence into the terminal row's standard fields.
pub(super) fn preserve_candidate(
    tx: &Transaction<'_>,
    id: &str,
    raw: Option<&str>,
) -> Result<(), DatabaseError> {
    use super::payload_json::{file_changes_json, merge_payload_keys};
    if BlockedTaskVerdict::from_payload(raw).is_some()
        && let Some(outcome) = BlockedTaskOutcome::from_payload(raw)
        && !outcome.file_changes.is_empty()
    {
        let payload = merge_payload_keys(
            raw,
            [("file_changes", file_changes_json(&outcome.file_changes))],
        )?;
        tx.execute(
            "UPDATE workflow_node_runs SET payload=?2 WHERE id=?1",
            params![id, payload],
        )?;
    }
    Ok(())
}

/// Preserves candidates in a run before its cancellation fences every live attempt.
pub(super) fn preserve_run_candidates(
    tx: &Transaction<'_>,
    run: &str,
) -> Result<(), DatabaseError> {
    preserve_candidates(tx, "run_id", run)
}

/// Preserves candidates in a Loop scope before sibling failure or loopExit cancels them.
pub(super) fn preserve_scope_candidates(
    tx: &Transaction<'_>,
    scope: &str,
) -> Result<(), DatabaseError> {
    preserve_candidates(tx, "scope_id", scope)
}

/// Selects only the parked automatic rows in a known run or scope.
fn preserve_candidates(
    tx: &Transaction<'_>,
    owner_column: &str,
    owner: &str,
) -> Result<(), DatabaseError> {
    let rows = {
        let mut statement = tx.prepare(&format!("SELECT id,payload FROM workflow_node_runs WHERE {owner_column}=?1 AND status=?2 AND node_type='agent' AND is_deleted=0"))?;
        let rows = statement.query_map(
            params![owner, WorkflowNodeStatus::Pending.database_value()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
        )?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    for (id, payload) in rows {
        preserve_candidate(tx, &id, payload.as_deref())?;
    }
    Ok(())
}

/// Retires only parked verdict attempts belonging to the same doomed iteration item.
pub(super) fn cancel_failed_iteration_candidates(
    tx: &Transaction<'_>,
    failed: &WorkflowNodeRun,
    now: i64,
) -> Result<(), DatabaseError> {
    let Some(position) = super::task_block_position::iteration_position(tx, failed)? else {
        return Ok(());
    };
    let members = serde_json::to_string(&position.members)?;
    let rows = {
        let mut statement=tx.prepare("SELECT n.id,n.payload FROM workflow_node_runs n WHERE n.scope_id=?1 AND n.iteration=?2 AND n.node_id IN (SELECT value FROM json_each(?3)) AND n.status=?4 AND n.node_type='agent' AND n.is_deleted=0
          AND NOT EXISTS(SELECT 1 FROM workflow_debug_attempts a, workflow_debug_attempts b
              WHERE a.node_run_id=?5 AND b.node_run_id=n.id AND a.container_attempt IS NOT NULL
                AND b.container_attempt IS NOT NULL AND a.container_attempt<>b.container_attempt)")?;
        let rows = statement.query_map(
            params![
                failed.scope_id.as_ref(),
                position.index,
                members,
                WorkflowNodeStatus::Pending.database_value(),
                failed.id.as_ref()
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
        )?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    for (id, payload) in rows {
        if BlockedTaskVerdict::from_payload(payload.as_deref()).is_none() {
            continue;
        }
        preserve_candidate(tx, &id, payload.as_deref())?;
        tx.execute("UPDATE workflow_node_runs SET status=?2,error=COALESCE(error,?4),finished_at=?3,updated_at=?3 WHERE id=?1",params![id,WorkflowNodeStatus::Cancelled.database_value(),now,r#"{"reason":"sibling_failed"}"#])?;
    }
    Ok(())
}
