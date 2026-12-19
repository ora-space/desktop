use super::current_nodes::current_nodes_from_state;
use super::engine_repository_error_from_database;
use super::payload::{
    UpdateTaskInputError, mirror_run_input_into_pool, update_task_input_in_payload,
};
use crate::repository::RepositoryPool;
use ora_application::{RepositoryError, RunInputRejection, UpdateWorkflowRunInputResult};
use ora_domain::{WorkflowRunId, WorkflowRunStatus};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

/// Updates an editable run's kickoff input while enforcing the archive boundary in the same transaction.
pub(super) fn update_run_input(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
    input: Option<String>,
    variables: std::collections::BTreeMap<String, serde_json::Value>,
    now: i64,
) -> Result<UpdateWorkflowRunInputResult, RepositoryError> {
    pool
        .with_connection_mut(|connection| {
            let transaction =
                Transaction::new(connection, TransactionBehavior::Immediate)?;
            crate::repository::ensure_workflow_live(&transaction, run_id.as_ref())?;
            let Some((status, state, payload)) = transaction
                .query_row(
                    "SELECT run_status, state, payload FROM workflow_runs WHERE id = ?1 AND is_deleted = 0",
                    params![run_id.as_ref()],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, Option<String>>(2)?,
                        ))
                    },
                )
                .optional()?
            else {
                return Ok(UpdateWorkflowRunInputResult::NotFound);
            };
            let status = WorkflowRunStatus::from_database_value(status)?;
            let current_nodes = current_nodes_from_state(state.as_deref())?;
            // The kickoff input is frozen only while the run is executing: a `Running` run (or
            // a `Pending` pause with in-flight nodes) is using it, but a not-started `Pending`
            // run and any terminal run may be edited to prepare the next execution.
            let editable = (status == WorkflowRunStatus::Pending && current_nodes.is_empty())
                || matches!(
                    status,
                    WorkflowRunStatus::Succeeded
                        | WorkflowRunStatus::Failed
                        | WorkflowRunStatus::Cancelled
                );
            if !editable {
                return Ok(UpdateWorkflowRunInputResult::NotEditable);
            }
            let payload = match update_task_input_in_payload(payload.as_deref(), &variables) {
                Ok(payload) => payload,
                Err(UpdateTaskInputError::Rejected { variable, reason }) => {
                    // A rejected value is the user's input problem, not a repository failure:
                    // no row was written, so the transaction stays empty and the caller sees
                    // which Start variable to fix.
                    return Ok(UpdateWorkflowRunInputResult::Rejected(RunInputRejection {
                        variable,
                        reason,
                    }));
                }
                Err(UpdateTaskInputError::Database(error)) => return Err(error),
            };
            // Keep the reserved `{start_id}.input` selector in sync with the dedicated run
            // instruction column so template references render the text the user just set.
            let payload = mirror_run_input_into_pool(payload.as_deref(), input.as_deref())?;
            transaction.execute(
                "UPDATE workflow_runs SET input = ?2, payload = ?3, updated_at = ?4
                 WHERE id = ?1 AND is_deleted = 0",
                params![run_id.as_ref(), input, payload, now],
            )?;
            transaction.commit()?;
            Ok(UpdateWorkflowRunInputResult::Updated)
        })
        .map_err(engine_repository_error_from_database)
}
