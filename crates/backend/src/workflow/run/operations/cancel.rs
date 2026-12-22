//! Cancels workflow runs and stops their pinned execution attempts.

use super::super::script::{PinnedScriptAttempt, ScriptStopFailure};
use super::WorkflowRuns;
use super::cancel_fences::CancelFence;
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
        let agent_signals = self.agent_signals.clone();
        let script_attempts = self.script_attempts.clone();
        let driver_tasks = self.driver_tasks.clone();
        let (response, teardown) = spawn_repository_work(move || {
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
            let startup_receipts = pinned_nodes
                .as_ref()
                .into_iter()
                .flatten()
                .filter(|node| {
                    node.node_type == "agent"
                        && node.session_id.is_none()
                        && matches!(
                            node.status,
                            ora_domain::WorkflowNodeStatus::Running
                                | ora_domain::WorkflowNodeStatus::Cancelled
                        )
                })
                .filter_map(|node| driver_tasks.pin(&node.id))
                .collect::<Vec<_>>();
            agent_signals.task_verdicts.cancel_nodes(&pinned_ids, || {
                engine
                    .cancel_transition(&run_id_inner)
                    .map_err(BackendError::from)?;
                for id in &pinned_ids {
                    agent_signals.revoke_node(id);
                    agent_signals.handoffs.revoke_node(id);
                }
                Ok::<_, BackendError>(())
            })?;
            let teardown = pinned_nodes.map(|nodes| {
                let fence = CancelFence::new();
                let generation = fence.generation();
                states.insert(run_id_inner.to_string(), fence);
                let pinned = nodes
                    .into_iter()
                    .map(|node| {
                        if let Some(receipt) = driver_tasks.pin(&node.id) {
                            receipt.cancel_startup();
                        }
                        let attempts = if node.node_type == "script" {
                            script_attempts.pin_for_cancel(&node.id)
                        } else {
                            Vec::new()
                        };
                        (node, attempts)
                    })
                    .collect::<Vec<_>>();
                (generation, pinned, startup_receipts)
            });
            // Keep teardown armed even if the committed run cannot be read for the response.
            let response = engine
                .cancel_response(&run_id_inner)
                .map_err(BackendError::from);
            Ok((response, teardown))
        })
        .await?;
        if let Some((generation, node_runs, startup_receipts)) = teardown {
            let failures = self
                .stop_pinned_workflow_run_attempts(&run_id, node_runs)
                .await;
            let startup_failures = futures::future::join_all(
                startup_receipts
                    .into_iter()
                    .map(super::super::executor::DriverStopReceipt::stop),
            )
            .await
            .into_iter()
            .filter_map(Result::err)
            .collect();
            self.run_admissions.release_if_inactive(&self.pool, &run_id);
            let run_locks = self.run_locks.clone();
            let cancel_fences = self.cancel_fences.clone();
            let id = run_id.to_string();
            if let Err(error) = spawn_repository_work(move || {
                let _gate = run_locks.acquire_exclusive(id.clone());
                cancel_fences.finish_with_startup(
                    &id,
                    generation,
                    failures,
                    startup_failures,
                    &run_locks,
                );
                Ok(())
            })
            .await
            {
                // A failed settlement worker leaves the fence closed, while preserving the
                // already committed cancel response.
                ora_warn!(run_id = %run_id, error = %error, "cancel: could not settle teardown fence");
            }
        } else {
            self.run_admissions.release_if_inactive(&self.pool, &run_id);
        }
        response
    }

    /// Stops every agent session and script process tree pinned during the cancel transaction,
    /// releasing the cancel fence only once every pinned script tree exit is confirmed.
    async fn stop_pinned_workflow_run_attempts(
        &self,
        run_id: &ora_domain::WorkflowRunId,
        node_runs: Vec<(ora_domain::WorkflowNodeRun, Vec<PinnedScriptAttempt>)>,
    ) -> Vec<ScriptStopFailure> {
        let mut script_stop_failures = Vec::new();
        // Revoke every node's attempt tokens before stopping anything: a node whose stop is queued
        // behind another must not keep a callable completion, verdict or handoff token meanwhile.
        for (node_run, _) in &node_runs {
            self.agent_signals.revoke_node(node_run.id.as_ref());
            self.agent_signals
                .handoffs
                .revoke_node(node_run.id.as_ref());
        }
        for (node_run, attempts) in node_runs {
            for attempt in attempts {
                if let Err(failure) = attempt.stop().await {
                    ora_warn!(
                        run_id = %run_id,
                        node_run_id = %node_run.id,
                        error = %failure.reason,
                        "cancel: failed to confirm script process tree exit; keeping cancel fence closed"
                    );
                    script_stop_failures.push(failure);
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
        script_stop_failures
    }
}
