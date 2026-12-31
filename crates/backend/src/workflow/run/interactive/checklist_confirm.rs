//! Manual confirmation of an awaiting node's current runtime checklist revision.
//!
//! Confirmation runs inside the per-run gate, checks the completion claim set and writes only the
//! checklist confirmation field, returning the updated run through the shared read projection.

use super::CompletingNodeRuns;
use super::checklist::{
    ChecklistState, checklist_enabled, checklist_payload_replacement, confirmation_snapshot,
    now_epoch_millis, parse_checklist,
};
use super::completion::completion_rejected;
use crate::error::BackendError;
use crate::git_cleanup::KeyedResourceLocks;
use ora_application::{
    ApplicationError, RepositoryError, WorkflowGraph, WorkflowRunEngineRepository,
};
use ora_contracts::{
    ConfirmWorkflowNodeChecklistRequest, PublicError, WorkflowNodeChecklistChangedParams,
    WorkflowNodeCompletionBlocker, WorkflowNodeCompletionBlockerKind, WorkflowNodeIncompleteParams,
};
use ora_db::{RepositoryPool, SqliteWorkflowRunEngineRepository};
use ora_domain::{WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunId, WorkflowRunStatus};
use std::sync::Arc;

/// Runs the confirmation checks and guarded payload write while the caller holds no run gate.
///
/// Returns whether a new confirmation was written; an idempotent repeat of the same revision and
/// digest succeeds without rewriting its timestamp or items snapshot.
pub(crate) fn confirm_checklist_blocking(
    pool: &RepositoryPool,
    run_locks: &Arc<KeyedResourceLocks>,
    completing_node_runs: &Arc<CompletingNodeRuns>,
    request: &ConfirmWorkflowNodeChecklistRequest,
) -> Result<bool, BackendError> {
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_id = WorkflowRunId::new(&request.run_id);
    let node_run_id = WorkflowNodeRunId::new(&request.node_run_id);
    let _gate = run_locks.acquire_exclusive(run_id.as_ref());
    let not_awaiting = || -> BackendError {
        ApplicationError::WorkflowNodeNotAwaitingInput {
            node_id: request.node_id.clone(),
        }
        .into()
    };
    let context = repository
        .find_execution_context(&run_id)
        .map_err(repository_error)?
        .ok_or_else(|| ApplicationError::WorkflowRunNotFound {
            run_id: request.run_id.clone(),
        })?;
    if context.run.status != WorkflowRunStatus::Running {
        return Err(not_awaiting());
    }
    let node_run = repository
        .find_node_run_by_id(&node_run_id)
        .map_err(repository_error)?
        .filter(|row| {
            row.run_id == run_id
                && row.node_id == request.node_id
                && row.status == WorkflowNodeStatus::Pending
        })
        .ok_or_else(not_awaiting)?;
    if repository
        .debug_dispatch_fence(&run_id)
        .map_err(repository_error)?
        .is_some_and(|fence| fence.affected_attempts.contains(&node_run.id))
        || !repository
            .active_interactive_position(&node_run.id)
            .map_err(repository_error)?
    {
        return Err(not_awaiting());
    }
    if completing_node_runs
        .lock()
        .map_err(|_poisoned| not_awaiting())?
        .contains(&node_run.id)
    {
        return Err(not_awaiting());
    }
    let graph = match repository
        .revised_graph(&run_id, &node_run.id)
        .map_err(repository_error)?
    {
        Some(revised) => revised,
        None => WorkflowGraph::parse(&context.graph_json)
            .map_err(ApplicationError::WorkflowRunGraphParse)?,
    };
    let enabled = graph
        .execution_node(&node_run.node_id)
        .and_then(|node| node.agent_config.as_ref())
        .is_some_and(|config| config.interactive && checklist_enabled(config.completion.as_ref()));
    if !enabled {
        return Err(not_awaiting());
    }
    let view = parse_checklist(node_run.payload.as_deref());
    let Some(current) = view.valid_current() else {
        return Err(completion_rejected(PublicError::WorkflowNodeIncomplete(
            WorkflowNodeIncompleteParams {
                node_id: node_run.node_id,
                blockers: vec![WorkflowNodeCompletionBlocker {
                    kind: WorkflowNodeCompletionBlockerKind::ChecklistMissing,
                    message: None,
                    params: None,
                }],
            },
        )));
    };
    if current.revision != request.revision || current.digest != request.digest {
        return Err(completion_rejected(
            PublicError::WorkflowNodeChecklistChanged(Box::new(
                WorkflowNodeChecklistChangedParams {
                    node_id: node_run.node_id,
                    expected_revision: request.revision,
                    expected_digest: request.digest.clone(),
                    actual_revision: Some(current.revision),
                    actual_digest: Some(current.digest.clone()),
                },
            )),
        ));
    }
    if view.state == ChecklistState::Confirmed {
        return Ok(false);
    }
    let now = now_epoch_millis();
    let confirmation = confirmation_snapshot(current, now);
    let patch =
        checklist_payload_replacement(current, Some(&confirmation), view.observation.as_ref());
    let updated = repository
        .repair_node_payload(&node_run.id, &patch, now)
        .map_err(repository_error)?;
    if !updated {
        return Err(not_awaiting());
    }
    Ok(true)
}

/// Maps a workflow engine repository failure onto the public backend error.
fn repository_error(source: RepositoryError) -> BackendError {
    BackendError::from(ApplicationError::WorkflowRunRepository { source })
}
