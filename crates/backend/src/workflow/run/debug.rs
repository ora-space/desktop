//! Execution coordination for run-local debugging (ADR D5): from a confirmed preview to the new
//! attempts actually dispatching. The shared store (#1428) owns receipts, revisions and history;
//! this coordinator owns the dispatch fence, quiescing the affected scope, the atomic apply, the
//! invalidation notice and the re-dispatch. Independent branches keep running throughout.

use super::engine::ConcreteWorkflowRunEngine;
use super::operations::RunCancelFences;
use super::transitions::WorkflowRunTransitions;
use crate::agent_runtime::AgentRuntimeManager;
use crate::clock::SystemClock;
use crate::error::BackendError;
use crate::git_cleanup::KeyedResourceLocks;
use ora_application::{
    ApplicationError, Clock, NodeType, WorkflowGraph, WorkflowRunEndOutcome, WorkflowRunEnded,
    WorkflowRunEngineRepository,
};
use ora_contracts::{
    CommitWorkflowDebugRequest, PreviewWorkflowDebugRequest, StopSessionRequest,
    WorkflowDebugOperation, WorkflowDebugPreview,
};
use ora_db::workflow_debug::{DebugApplyOutcome, DebugClaim, WorkflowDebugStore};
use ora_db::{RepositoryPool, SqliteWorkflowRunEngineRepository};
use ora_domain::{WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunId};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

pub(super) mod strategy;

/// Maps a debug-store failure onto the backend error surface like the other run use cases.
pub(super) fn store_error(error: ora_db::DatabaseError) -> BackendError {
    BackendError::from_debug_store(error)
}

/// Stops one bound session and proves it unloaded. The agent runtime implements it; coordination
/// tests inject a double so the fence/apply/re-dispatch path runs without a live session host.
pub(crate) trait DebugSessionStopper: Send + Sync {
    /// Stops the session, resolving only once the runtime has unloaded it (or reporting why not).
    fn stop<'a>(
        &'a self,
        session_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), BackendError>> + Send + 'a>>;
}

impl DebugSessionStopper for AgentRuntimeManager {
    fn stop<'a>(
        &'a self,
        session_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), BackendError>> + Send + 'a>> {
        Box::pin(async move {
            self.stop_session(StopSessionRequest { session_id }).await?;
            Ok(())
        })
    }
}

/// Drives one debug confirmation through fence → quiesce → apply → notify → re-dispatch.
pub(crate) struct WorkflowDebugCoordinator {
    pool: RepositoryPool,
    skill_initializer: Option<super::prerequisites::SkillRoleWorkspaceInitializer>,
    run_locks: Arc<KeyedResourceLocks>,
    stopper: Arc<dyn DebugSessionStopper>,
    script_attempts: Arc<super::script::ScriptAttemptRegistry>,
    driver_tasks: Arc<super::executor::LoopExitTasks>,
    cancel_fences: RunCancelFences,
    engine: Arc<ConcreteWorkflowRunEngine>,
    transitions: Arc<WorkflowRunTransitions>,
    clock: SystemClock,
    agent_signals: Arc<super::interactive::AgentSignalStore>,
}

impl WorkflowDebugCoordinator {
    /// Composes the coordinator from the same runtime, gate and engine the run use cases share.
    pub(crate) fn new(
        pool: RepositoryPool,
        run_locks: Arc<KeyedResourceLocks>,
        stopper: Arc<dyn DebugSessionStopper>,
        engine: Arc<ConcreteWorkflowRunEngine>,
        transitions: Arc<WorkflowRunTransitions>,
        clock: SystemClock,
    ) -> Self {
        Self {
            pool,
            skill_initializer: None,
            run_locks,
            stopper,
            script_attempts: Arc::default(),
            driver_tasks: Arc::default(),
            cancel_fences: RunCancelFences::default(),
            engine,
            transitions,
            clock,
            agent_signals: Arc::new(super::interactive::AgentSignalStore::default()),
        }
    }

    /// Attaches the shared host-attempt token store so retracting an attempt revokes its checklist
    /// token and pending declaration together with the committed status change.
    pub(super) fn with_agent_signals(
        mut self,
        agent_signals: Arc<super::interactive::AgentSignalStore>,
    ) -> Self {
        self.agent_signals = agent_signals;
        self
    }

    /// Uses the same live Skill catalog as workflow startup to freeze deferred debug dependencies.
    pub(crate) fn with_skills_root(mut self, skills_root: PathBuf) -> Self {
        self.skill_initializer = Some(super::prerequisites::SkillRoleWorkspaceInitializer::new(
            skills_root,
            self.pool.clone(),
        ));
        self
    }
    /// Attaches the shared script-attempt registry so debug commits stop live script trees.
    pub(crate) fn with_script_attempts(
        mut self,
        script_attempts: Arc<super::script::ScriptAttemptRegistry>,
    ) -> Self {
        self.script_attempts = script_attempts;
        self
    }

    /// Observes the same startup drivers as the executor before their session is bound.
    pub(crate) fn with_driver_tasks(
        mut self,
        driver_tasks: Arc<super::executor::LoopExitTasks>,
    ) -> Self {
        self.driver_tasks = driver_tasks;
        self
    }

    /// Attaches the shared cancel-teardown fence so `commit` checks it inside the run gate.
    pub(super) fn with_cancel_fences(mut self, cancel_fences: RunCancelFences) -> Self {
        self.cancel_fences = cancel_fences;
        self
    }

    /// Plans a read-only preview through the top-level strategy; no execution side effects.
    pub(crate) fn preview(
        &self,
        request: PreviewWorkflowDebugRequest,
    ) -> Result<WorkflowDebugPreview, BackendError> {
        WorkflowDebugStore::new(self.pool.clone())
            .preview(&request, strategy::plan)
            .map_err(store_error)
    }

    /// Refuses a normal scheduling entry point while a debug confirmation holds the fence (ADR D5.1):
    /// failure recovery, restart and snapshot switch must not write, re-root or dispatch under an
    /// active stopping or unreleased failed stop.
    pub(crate) fn ensure_no_fence(&self, run_id: &str) -> Result<(), BackendError> {
        let store = WorkflowDebugStore::new(self.pool.clone());
        store
            .ensure_debug_operation_inactive(run_id)
            .map_err(store_error)
    }

    /// Exercises coordination in tests whose workflows do not use the script confirmation gate.
    #[cfg(test)]
    pub(crate) async fn commit(
        &self,
        request: CommitWorkflowDebugRequest,
    ) -> Result<WorkflowDebugOperation, BackendError> {
        self.commit_checked(request, |_| Ok(())).await
    }

    /// Confirms a preview and carries it to the new dispatch, or returns the durable operation.
    ///
    /// Only the client whose claim is `Claimed` drives stopping; a reconnect or duplicate reads the
    /// same operation back. The affected scope is fenced by the durable `stopping` operation, its
    /// in-flight attempts are cancelled and stopped outside the run gate, and the revision applies
    /// in one commit under the gate before the invalidation notice and the scheduling wave.
    pub(crate) async fn commit_checked(
        &self,
        request: CommitWorkflowDebugRequest,
        check_scripts: impl FnOnce(&WorkflowGraph) -> Result<(), BackendError>,
    ) -> Result<WorkflowDebugOperation, BackendError> {
        let store = WorkflowDebugStore::new(self.pool.clone());
        let run_id = WorkflowRunId::new(&request.run_id);
        let (stop_ids, mut driver_receipts) = {
            let _gate = self.run_locks.acquire_exclusive(request.run_id.clone());
            if let Some(operation) = store.existing_operation(&request).map_err(store_error)? {
                return Ok(operation);
            }
            self.cancel_fences.ensure_open(&request.run_id)?;
            let candidate = store
                .effective_claim_dependencies(&request)
                .map_err(store_error)?;
            super::precheck::validate_executors(
                candidate
                    .graph
                    .execution_scopes()
                    .into_iter()
                    .flat_map(WorkflowGraph::nodes)
                    .filter(|node| candidate.node_ids.contains(&node.id)),
            )?;
            check_scripts(&candidate.graph)?;
            let mut resolved = ora_application::WorkflowSkillReceipt::default();
            if let Some(initializer) = &self.skill_initializer {
                let nodes: Vec<_> = candidate
                    .graph
                    .execution_scopes()
                    .into_iter()
                    .flat_map(WorkflowGraph::nodes)
                    .filter(|node| candidate.node_ids.contains(&node.id))
                    .filter(|node| {
                        node.agent_config.as_ref().is_some_and(|config| {
                            config.skills.iter().any(|skill| {
                                skill.enabled
                                    && !candidate.receipt.bindings.iter().any(|binding| {
                                        binding.node_id == node.id
                                            && binding.skill_id == skill.skill_id
                                    })
                            })
                        })
                    })
                    .collect();
                let validated = initializer
                    .resolve_nodes(&nodes, Some(&candidate.receipt))
                    .map_err(ApplicationError::from_start_prerequisites_error)?;
                resolved.bindings = validated
                    .bindings
                    .into_iter()
                    .filter(|binding| {
                        !candidate.receipt.bindings.iter().any(|existing| {
                            binding.node_id == existing.node_id
                                && binding.skill_id == existing.skill_id
                        })
                    })
                    .collect();
            }
            let entry = match store
                .claim_with_deferred_skills(&request, &resolved)
                .map_err(store_error)?
            {
                DebugClaim::Claimed(entry) => entry,
                DebugClaim::Existing(entry) => return Ok(entry.operation),
            };

            let stop_ids: Vec<WorkflowNodeRunId> = entry
                .preview
                .impact
                .stop
                .iter()
                .map(WorkflowNodeRunId::new)
                .collect();
            let driver_receipts = stop_ids
                .iter()
                .filter_map(|id| {
                    self.driver_tasks
                        .pin(id)
                        .map(|receipt| (id.clone(), receipt))
                })
                .collect::<std::collections::HashMap<_, _>>();

            // Cancel the affected attempts under the gate so their late callbacks and retries become
            // no-ops through the existing status guards, without failing the run or its siblings.
            // The checklist token and pending declaration are revoked here, in the same gate as the
            // status change: stopping the session happens outside the gate afterwards, and a
            // declaration accepted in that window would otherwise survive the retraction.
            let now = self.clock.now_timestamp_millis();
            {
                let repository = SqliteWorkflowRunEngineRepository::new(self.pool.clone());
                for id in &stop_ids {
                    repository
                        .transition_node_run_status(
                            id,
                            WorkflowNodeStatus::Running,
                            WorkflowNodeStatus::Cancelled,
                            now,
                        )
                        .map_err(|source| ApplicationError::WorkflowRunRepository { source })?;
                    self.agent_signals.checklists.revoke_node(id.as_ref());
                }
            }

            // Stop the bound sessions outside the gate: a driver callback acquires the gate on its own,
            // so waiting here must never hold it. A stop that cannot be proven records stop_failed and
            // keeps the fence; no revision and no new dispatch follow.
            (stop_ids, driver_receipts)
        };
        for receipt in driver_receipts.values() {
            receipt.cancel_startup();
        }
        let repository = SqliteWorkflowRunEngineRepository::new(self.pool.clone());
        for (index, id) in stop_ids.iter().enumerate() {
            let row = repository.find_node_run_by_id(id).map_err(|source| {
                BackendError::from(ApplicationError::WorkflowRunRepository { source })
            })?;
            let result = match row {
                Some(ora_domain::WorkflowNodeRun {
                    session_id: Some(session_id),
                    ..
                }) => self
                    .stopper
                    .stop(session_id.to_string())
                    .await
                    .map_err(|e| e.to_string()),
                // Engine-owned containers have a separate stop entry for each external member.
                Some(node)
                    if matches!(
                        node.node_type.parse(),
                        Ok(NodeType::Iteration | NodeType::Loop)
                    ) =>
                {
                    Ok(())
                }
                // Script nodes have no Agent session; cancel their registered attempt and wait for
                // the entire process tree to exit before lifting the debug fence.
                Some(node) if node.node_type == "script" => {
                    self.script_attempts.stop_and_wait(id).await
                }
                Some(node)
                    if node.started_at.is_none()
                        && node
                            .payload
                            .as_deref()
                            .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                            .is_some_and(|v| v[ora_application::RETRY_WAIT_KEY].is_object()) =>
                {
                    Ok(())
                }
                Some(node) if node.node_type == "agent" => match driver_receipts.remove(id) {
                    Some(receipt) => receipt.wait().await,
                    None => Err("cannot prove isolation before session binding".to_owned()),
                },
                _ => Err("cannot prove isolation before session binding".to_owned()),
            };
            if let Err(error) = result {
                let reason = format!("failed to stop attempt {id}: {error}");
                store
                    .record_stop_failure(
                        &request.run_id,
                        &request.request_id,
                        &reason,
                        &stop_ids[index..],
                    )
                    .map_err(store_error)?;
                let DebugClaim::Existing(failed) = store.claim(&request).map_err(store_error)?
                else {
                    return Err(store_error(
                        ora_db::DatabaseError::IncompleteWorkflowRunContext,
                    ));
                };
                return Ok(failed.operation);
            }
        }

        // Apply the revision and the projection in one commit under the gate, then notify and
        // re-dispatch. The fence lifts with the applied operation, so the wave reads the new scope.
        let _gate = self.run_locks.acquire_exclusive(request.run_id.clone());
        let now = self.clock.now_timestamp_millis();
        let DebugApplyOutcome {
            operation: applied,
            run: run_transition,
        } = store
            .apply_after_stop_with_run_end(
                &request.run_id,
                &request.request_id,
                now,
                |tx, preview| strategy::settle(tx, &request.run_id, now, preview),
            )
            .map_err(store_error)?;
        self.transitions.publish_run_invalidated(&run_id);
        // This commit is not the engine's, but its run end is announced by the engine's single
        // decision point (ADR "workflow run end attention" D2). Only a projection rejected while
        // the run was still running ends it, and no single node run caused that failure.
        self.engine.report_run_end(
            run_transition,
            WorkflowRunEnded {
                run_id: run_id.clone(),
                finished_at: now,
                outcome: WorkflowRunEndOutcome::Failed { failed: None },
            },
        );
        if matches!(
            applied.phase,
            ora_contracts::WorkflowDebugPhase::Applied { .. }
        ) {
            drop(_gate);
            let _dispatch_gate = self.run_locks.acquire_exclusive(request.run_id.clone());
            self.engine
                .resume(&run_id)
                .map_err(ApplicationError::from_workflow_engine_error)?;
        } else if matches!(&applied.phase,ora_contracts::WorkflowDebugPhase::StopFailed {reason,..} if reason=="run_cancelled")
        {
            // All the requested stops just acknowledged. Releasing the old fence grants no
            // dispatch and does not replace the cancellation receipt.
            store
                .release_failed_stop(&request.run_id, &request.request_id)
                .map_err(store_error)?;
        }
        Ok(applied)
    }
}
