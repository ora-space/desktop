//! Creates the replacement attempt and preserves the old attempt's rollback evidence.

use super::SqliteWorkflowRunEngineRepository;
use super::failure_detail::persist_failed_node_run;
use crate::{DatabaseError, repository::workflow_run::find_node_run_by_id};
use ora_application::{
    BlockedTaskOutcome, BlockedTaskVerdict, NodeFailure, RETRY_CHAIN_KEY, retry_chain_from_payload,
};
use ora_domain::{
    WorkflowNodeRun, WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunId, WorkflowRunStatus,
};
use rusqlite::{Transaction, TransactionBehavior, params};
use serde_json::{Value, json};

impl SqliteWorkflowRunEngineRepository {
    /// Retires a live root Agent's parked attempt and inserts its replacement in one commit.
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
                &row.run_id == run && row.node_type == "agent" && row.iteration.is_none()
                    && row.status == WorkflowNodeStatus::Pending
            }) else { return Ok(None) };
            let active: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM workflow_runs r
                JOIN workflow_execution_scopes s ON s.run_id=r.id AND s.id=?2 AND s.parent_loop_node_run_id IS NULL
                WHERE r.id=?1 AND r.run_status=?3 AND r.is_deleted=0)",
                params![run.as_ref(), previous.scope_id.as_ref(), WorkflowRunStatus::Running.database_value()],
                |row| row.get(0),
            )?;
            if !active { return Ok(None); }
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
                 (id,run_id,node_id,node_type,status,input,payload,started_at,created_at,updated_at,is_deleted,scope_id)
                 VALUES (?1,?2,?3,'agent',?4,?5,?6,?7,?7,?7,0,?8)",
                params![next_id.as_ref(),run.as_ref(),previous.node_id,WorkflowNodeStatus::Running.database_value(),
                    previous.input,payload.to_string(),now,previous.scope_id.as_ref()],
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
