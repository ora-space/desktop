//! Cancels workflow runs and stops their pinned execution attempts.

use super::WorkflowRuns;
use super::cancel_fences::CancelFenceState;
use crate::error::BackendError;
use crate::repository_work::spawn_repository_work;
use ora_application::{ApplicationError, WorkflowRunEngineRepository};
use ora_contracts::{CancelWorkflowRunRequest, CancelWorkflowRunResponse, StopSessionRequest};
use ora_db::SqliteWorkflowRunEngineRepository;
use ora_logging::ora_warn;

impl WorkflowRuns {
    /// Cancels a running workflow run and stops its live node sessions.
    ///
    /// The engine commits the `Cancelled` transition first; then every session still bound to the
    /// run's node runs is stopped. Without this second step the agent keeps executing its prompt
    /// and the delete guard treats the lingering `Running` session as an active run.
    pub async fn cancel(
        &self,
        request: CancelWorkflowRunRequest,
    ) -> Result<CancelWorkflowRunResponse, BackendError> {
        let run_id = ora_domain::WorkflowRunId::new(&request.run_id);
        let engine = self.engine.clone();
        let run_locks = self.run_locks.clone();
        let pool = self.pool.clone();
        let cancel_fences = self.cancel_fences.clone();
        let task_verdicts = self.agent_signals.task_verdicts.clone();
        let (response, pinned_nodes) = spawn_repository_work(move || {
            // Serialize the `Cancelled` transition against every other mutation for the run, pin
            // the attempts to stop, and raise the cancel teardown fence while holding the gate so
            // no restart or resume can slip in and soft-delete the old attempts before they stop.
            let _gate = run_locks.acquire_exclusive(request.run_id.clone());
            let repository = SqliteWorkflowRunEngineRepository::new(pool);
            let run_id_inner = ora_domain::WorkflowRunId::new(&request.run_id);
            let was_running = repository
                .find_execution_context(&run_id_inner)
                .map_err(|source| ApplicationError::WorkflowRunRepository { source })?
                .is_some_and(|ctx| ctx.run.status == ora_domain::WorkflowRunStatus::Running);
            let mut states = cancel_fences
                .states
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let pinned_nodes = if was_running {
                Some(
                    repository
                        .list_node_runs(&run_id_inner)
                        .map_err(|source| ApplicationError::WorkflowRunRepository { source })?,
                )
            } else {
                None
            };
            let pinned_ids = pinned_nodes
                .as_ref()
                .into_iter()
                .flatten()
                .map(|node| node.id.as_ref())
                .collect::<Vec<_>>();
            task_verdicts.cancel_nodes(&pinned_ids, || {
                engine
                    .cancel_transition(&run_id_inner)
                    .map_err(BackendError::from)
            })?;
            if was_running {
                states.insert(run_id_inner.to_string(), CancelFenceState::Stopping);
            }
            // Keep teardown armed even if the committed run cannot be read for the response.
            let response = engine
                .cancel_response(&run_id_inner)
                .map_err(BackendError::from);
            Ok((response, pinned_nodes))
        })
        .await?;
        if let Some(node_runs) = pinned_nodes {
            self.stop_pinned_workflow_run_attempts(&run_id, node_runs)
                .await;
        }
        self.run_admissions.release_if_inactive(&self.pool, &run_id);
        response
    }

    /// Stops every agent session and script process tree pinned during the cancel transaction,
    /// releasing the cancel fence only once every pinned script tree exit is confirmed.
    async fn stop_pinned_workflow_run_attempts(
        &self,
        run_id: &ora_domain::WorkflowRunId,
        node_runs: Vec<ora_domain::WorkflowNodeRun>,
    ) {
        let mut script_stop_failure: Option<String> = None;
        for node_run in node_runs {
            // The run is cancelled, so no token from any of its nodes may stay callable.
            self.agent_signals.revoke_node(node_run.id.as_ref());
            if node_run.node_type == "script"
                && let Err(error) = self.script_attempts.stop_and_wait(&node_run.id).await
            {
                ora_warn!(
                    run_id = %run_id,
                    node_run_id = %node_run.id,
                    error = %error,
                    "cancel: failed to confirm script process tree exit; keeping cancel fence closed"
                );
                if script_stop_failure.is_none() {
                    script_stop_failure = Some(error);
                }
            }
            let Some(session_id) = node_run.session_id else {
                continue;
            };
            if let Err(error) = self
                .agent_runtime
                .stop_session(StopSessionRequest {
                    session_id: session_id.to_string(),
                })
                .await
            {
                ora_warn!(
                    run_id = %run_id,
                    session_id = %session_id,
                    error = %error,
                    "cancel: failed to stop workflow run session"
                );
            }
        }
        self.cancel_fences
            .finish(run_id.as_ref(), script_stop_failure);
    }
}
