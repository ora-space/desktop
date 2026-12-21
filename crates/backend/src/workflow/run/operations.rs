//! Workflow-run use cases own scheduling gates, manual completion, and session cleanup.

use super::api::WorkflowRunApi;
use super::attention::AutoAcceptOutcome;
use super::debug::WorkflowDebugCoordinator;
use super::engine::ConcreteWorkflowRunControl;
use super::interactive::{
    AgentSignalStore, CompletingNodeRuns, CompletionApproval, WorkflowSessionTurns,
    merge_completion_patch, signal_fingerprint,
};
#[cfg(feature = "test-support")]
use super::owner_stream_drop::OwnerStreamDropControl;
use super::precheck::{DependencySources, StartOperation, ensure_dependencies_available};
use super::transitions::WorkflowRunTransitions;
use crate::agent_runtime::AgentRuntimeManager;
use crate::clock::SystemClock;
use crate::error::BackendError;
use crate::git_cleanup::KeyedResourceLocks;
use crate::repository_work::spawn_repository_work;
use ora_application::{ApplicationError, Clock, WorkflowRunEngineRepository};
use ora_contracts::*;
use ora_db::{RepositoryPool, SqliteWorkflowRunEngineRepository};
use ora_logging::{ora_info, ora_warn};
use std::path::PathBuf;
use std::sync::Arc;

mod asset_impact;
mod blocked_retry;
mod cancel_fences;
mod script_confirmation;

use cancel_fences::CancelFenceState;
pub(crate) use cancel_fences::RunCancelFences;

#[cfg(test)]
mod debug_fence_tests;
#[cfg(test)]
mod debug_script_confirmation_tests;
#[cfg(test)]
mod precheck_tests;
mod script_dry_run;
mod setup;
#[cfg(test)]
mod tests;

pub(crate) use setup::WorkflowRunSetup;

/// Executes complete workflow-run use cases against one shared scheduling/runtime instance.
///
/// Callers do not acquire locks or stop node sessions themselves: terminal transitions commit
/// before best-effort session cleanup, and every scheduling mutation uses the callback's run gate.
pub struct WorkflowRuns {
    pool: RepositoryPool,
    records: WorkflowRunApi,
    sessions_root: PathBuf,
    baselines_root: PathBuf,
    skills_root: PathBuf,
    /// Live plugin host used to re-resolve MCP dependencies before scheduling starts.
    plugin_api: Arc<crate::plugin::PluginApi>,
    agent_runtime: Arc<AgentRuntimeManager>,
    engine: Arc<ConcreteWorkflowRunControl>,
    /// Execution coordination for run-local debugging (fence → quiesce → apply → re-dispatch).
    debug: WorkflowDebugCoordinator,
    run_locks: Arc<KeyedResourceLocks>,
    completing_node_runs: Arc<CompletingNodeRuns>,
    transitions: Arc<WorkflowRunTransitions>,
    /// E2E-only owner-stream drop control shared with the node executor.
    #[cfg(feature = "test-support")]
    owner_stream_drop: Arc<OwnerStreamDropControl>,
    /// Consumed by session prompt/cleanup in the next step of #1070.
    #[allow(dead_code)]
    agent_signals: Arc<AgentSignalStore>,
    script_attempts: Arc<super::script::ScriptAttemptRegistry>,
    run_admissions: Arc<super::admission::RunAdmissions>,
    script_dry_runs: Arc<super::script::ScriptDryRunRegistry>,
    cancel_fences: RunCancelFences,
    #[cfg(test)]
    interpreter_probe: std::sync::RwLock<super::precheck::InterpreterProbe>,
}

impl WorkflowRuns {
    /// Reads the active graph at a selected execution for the run editor.
    pub fn debug_context(
        &self,
        request: GetWorkflowDebugContextRequest,
    ) -> Result<GetWorkflowDebugContextResponse, BackendError> {
        ora_db::workflow_debug::WorkflowDebugStore::new(self.pool.clone())
            .edit_context(&request)
            .map_err(BackendError::from_debug_store)
    }

    /// Reads one physical attempt and its bound configuration.
    pub fn debug_attempt(
        &self,
        request: GetWorkflowDebugAttemptRequest,
    ) -> Result<GetWorkflowDebugAttemptResponse, BackendError> {
        let store = ora_db::workflow_debug::WorkflowDebugStore::new(self.pool.clone());
        store
            .attempt(&request)
            .map_err(BackendError::from_debug_store)
    }

    /// Reads durable workflow debug confirmations in order.
    pub fn debug_history(
        &self,
        request: GetWorkflowDebugHistoryRequest,
    ) -> Result<GetWorkflowDebugHistoryResponse, BackendError> {
        let store = ora_db::workflow_debug::WorkflowDebugStore::new(self.pool.clone());
        store
            .history(&request.run_id)
            .map(|entries| GetWorkflowDebugHistoryResponse { entries })
            .map_err(BackendError::from_debug_store)
    }

    /// Plans a read-only debug preview of an edit from a selected execution position.
    pub fn debug_preview(
        &self,
        request: PreviewWorkflowDebugRequest,
    ) -> Result<WorkflowDebugPreview, BackendError> {
        self.ensure_workflow_live(&request.run_id)?;
        self.ensure_no_cancel_fence(&request.run_id)?;
        let run_id = request.run_id.clone();
        let preview = self.debug.preview(request)?;
        // Probe required script interpreters across the recompute scope (including any edited
        // runtime) so missing host interpreters fail early at preview (ADR D2).
        let store = ora_db::workflow_debug::WorkflowDebugStore::new(self.pool.clone());
        let entries = store
            .effective_scripts_for_preview(&run_id, &preview.preview_id)
            .map_err(BackendError::from_debug_store)?;
        super::precheck::validate_effective_script_prerequisites(
            &entries,
            None,
            self.dependency_sources().interpreter_probe,
        )?;
        Ok(preview)
    }

    /// Shares ordinary cancellation coordination with workflow definition deletion.
    pub(crate) fn cancel_fences(&self) -> RunCancelFences {
        self.cancel_fences.clone()
    }

    /// Captures the instances composed at startup; no lock, worker, or supervisor is restarted.
    pub(crate) fn new(setup: WorkflowRunSetup) -> Self {
        let cancel_fences = RunCancelFences::default();
        let debug = WorkflowDebugCoordinator::new(
            setup.pool.clone(),
            setup.run_locks.clone(),
            setup.agent_runtime.clone(),
            setup.raw_engine,
            setup.transitions.clone(),
            setup.clock,
        )
        .with_skills_root(setup.skills_root.clone())
        .with_script_attempts(setup.script_attempts.clone())
        .with_cancel_fences(cancel_fences.clone());
        Self {
            records: WorkflowRunApi::new(
                setup.pool.clone(),
                setup.skills_root.clone(),
                setup.clock,
            ),
            pool: setup.pool,
            sessions_root: setup.sessions_root,
            baselines_root: setup.baselines_root,
            skills_root: setup.skills_root,
            plugin_api: setup.plugin_api,
            agent_runtime: setup.agent_runtime,
            engine: setup.engine,
            debug,
            run_locks: setup.run_locks,
            completing_node_runs: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
            transitions: setup.transitions,
            #[cfg(feature = "test-support")]
            owner_stream_drop: setup.owner_stream_drop,
            agent_signals: setup.agent_signals,
            script_attempts: setup.script_attempts,
            run_admissions: setup.run_admissions,
            script_dry_runs: Arc::new(super::script::ScriptDryRunRegistry::default()),
            cancel_fences,
            #[cfg(test)]
            interpreter_probe: std::sync::RwLock::new(super::script::probe_interpreter),
        }
    }

    /// Arms one node whose real owning prompt stream an E2E test will abandon.
    #[cfg(feature = "test-support")]
    pub fn arm_test_owner_stream_drop(&self, node_id: &str) {
        self.owner_stream_drop.arm(node_id);
    }

    /// Waits for the executor to claim the armed node and returns its real session id.
    #[cfg(feature = "test-support")]
    pub async fn wait_for_test_owner_stream_session(&self) -> Option<String> {
        self.owner_stream_drop.wait_for_claimed_session().await
    }

    /// Confirms prompt receipt for the claimed session and requests the owner drop.
    #[cfg(feature = "test-support")]
    pub fn confirm_test_owner_stream_prompt(&self, session_id: &str) -> Result<(), String> {
        self.owner_stream_drop.confirm_prompt_received(session_id)
    }

    /// Shares the per-attempt completion signal store with session coordination.
    #[allow(dead_code)]
    pub(crate) fn agent_signals(&self) -> Arc<AgentSignalStore> {
        self.agent_signals.clone()
    }

    #[cfg(test)]
    pub(super) fn script_attempts_for_test(&self) -> &Arc<super::script::ScriptAttemptRegistry> {
        &self.script_attempts
    }

    #[cfg(test)]
    pub(super) fn pool_for_test(&self) -> &RepositoryPool {
        &self.pool
    }

    /// Exposes the shared physical coordinator for deterministic public-entry concurrency tests.
    #[cfg(test)]
    pub(super) fn worktree_admission_for_test(
        &self,
    ) -> &crate::worktree_admission::WorktreeAdmission {
        self.run_admissions.coordinator_for_test()
    }

    #[cfg(test)]
    pub(super) fn run_locks_for_test(&self) -> &Arc<KeyedResourceLocks> {
        &self.run_locks
    }

    #[cfg(test)]
    pub(super) fn cancel_fences_for_test(&self) -> &RunCancelFences {
        &self.cancel_fences
    }

    /// Grants Sessions only the admission/cleanup capability sharing this run's coordination.
    pub(crate) fn session_turns(self: &Arc<Self>) -> WorkflowSessionTurns {
        WorkflowSessionTurns::new(
            self.pool.clone(),
            self.run_locks.clone(),
            self.completing_node_runs.clone(),
            self.transitions.clone(),
            self.sessions_root.clone(),
            self.baselines_root.clone(),
            self.agent_signals.clone(),
            Some(Arc::downgrade(self)),
        )
    }

    /// Starts a workflow run against its frozen snapshot graph.
    ///
    /// Every declared dependency is re-resolved first, so a Skill or MCP plugin uninstalled after
    /// the run was created fails the start instead of letting the node run without it.
    pub fn start(
        &self,
        request: StartWorkflowRunRequest,
    ) -> Result<StartWorkflowRunResponse, BackendError> {
        let _gate = self.run_locks.acquire_exclusive(request.run_id.clone());
        self.ensure_workflow_live(&request.run_id)?;
        self.ensure_no_cancel_fence(&request.run_id)?;
        self.precheck_dependencies(&request.run_id, StartOperation::Start)?;
        let run_id = ora_domain::WorkflowRunId::new(&request.run_id);
        self.run_admissions
            .reserve(&self.pool, &self.agent_runtime, &run_id)?;
        let result = self
            .engine
            .start(request)
            .map_err(BackendError::from_run_use_case);
        self.run_admissions.release_if_inactive(&self.pool, &run_id);
        result
    }

    /// Rejects scheduling operations while a previous cancel is still stopping pinned script
    /// attempts or failed to confirm that a cancelled script process tree exited.
    fn ensure_no_cancel_fence(&self, run_id: &str) -> Result<(), BackendError> {
        self.cancel_fences.ensure_open(run_id)
    }

    /// Refuses archived runs before prechecking dependencies or preparing external effects.
    pub(super) fn ensure_workflow_live(&self, run_id: &str) -> Result<(), BackendError> {
        ora_db::SqliteWorkflowRunRepository::new(self.pool.clone())
            .ensure_workflow_live(run_id)
            .map_err(BackendError::from_debug_store)
    }

    /// Groups the live sources a dependency precheck resolves against.
    fn dependency_sources(&self) -> DependencySources<'_> {
        let sources = DependencySources::new(
            &self.pool,
            &self.agent_runtime,
            &self.skills_root,
            &self.plugin_api,
        );
        #[cfg(test)]
        {
            let probe = *self
                .interpreter_probe
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            return sources.with_interpreter_probe(probe);
        }
        #[cfg(not(test))]
        sources
    }

    /// Overrides the script interpreter probe for deterministic precheck tests.
    #[cfg(test)]
    pub(super) fn set_interpreter_probe_for_test(&self, probe: super::precheck::InterpreterProbe) {
        *self
            .interpreter_probe
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = probe;
    }

    /// Refuses to begin scheduling when a dependency of the frozen graph is no longer installed.
    fn precheck_dependencies(
        &self,
        run_id: &str,
        operation: StartOperation,
    ) -> Result<(), BackendError> {
        ensure_dependencies_available(
            self.dependency_sources(),
            &ora_domain::WorkflowRunId::new(run_id),
            operation,
        )
    }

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
            let response = engine.cancel(request).map_err(BackendError::from)?;
            if was_running {
                states.insert(run_id_inner.to_string(), CancelFenceState::Stopping);
            }
            Ok((response, pinned_nodes))
        })
        .await?;
        if let Some(node_runs) = pinned_nodes {
            self.stop_pinned_workflow_run_attempts(&run_id, node_runs)
                .await;
        }
        self.run_admissions.release_if_inactive(&self.pool, &run_id);
        Ok(response)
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

    /// Completes one awaiting interactive workflow node as a human request.
    ///
    /// The node is fenced first so no concurrent prompt can start, then its final assistant output
    /// and file diff are read from persisted state, the completion is committed through the engine
    /// under the per-run gate, and finally its session is stopped best-effort. Committing before
    /// stopping means a failed stop can no longer leave a "stopped session but still awaiting node"
    /// gap: once the node is terminal, prompt policy treats the session as read-only.
    pub async fn complete_node(
        &self,
        request: CompleteWorkflowNodeRequest,
    ) -> Result<CompleteWorkflowNodeResponse, BackendError> {
        self.complete_node_with_auto(request, false).await
    }

    /// Completes a settled human turn automatically when the node opted into auto-accept.
    ///
    /// Runs after the turn parks, so the snapshot and signal are already durable. A no-op when the
    /// policy, signal or auto-accept flag is absent; a failed auto-completion is logged and left to
    /// the user rather than failing the turn's cleanup. The outcome tells the caller whether the
    /// node still waits for the user.
    pub(crate) async fn auto_complete_node(
        &self,
        node_run_id: &ora_domain::WorkflowNodeRunId,
    ) -> Result<AutoAcceptOutcome, BackendError> {
        let pool = self.pool.clone();
        let node_run_id = node_run_id.clone();
        let node_run = spawn_repository_work(move || {
            SqliteWorkflowRunEngineRepository::new(pool)
                .find_node_run_by_id(&node_run_id)
                .map_err(|error| BackendError::internal("failed to load node run", error))
        })
        .await?;
        let Some(node_run) = node_run else {
            return Ok(AutoAcceptOutcome::NotEligible);
        };
        let meta = crate::workflow::run::completion_snapshot::CompletionMeta::from_payload(
            node_run.payload.as_deref(),
        );
        if meta.policy != crate::workflow::run::completion_snapshot::CompletionPolicy::Agent
            || !meta.auto_accept
        {
            return Ok(AutoAcceptOutcome::NotEligible);
        }
        let Some(signal) = meta.agent_signal else {
            return Ok(AutoAcceptOutcome::NotEligible);
        };
        let request = CompleteWorkflowNodeRequest {
            node_run_id: Some(node_run.id.to_string()),
            run_id: node_run.run_id.to_string(),
            node_id: node_run.node_id,
            force: false,
            confirm_initial_turn: None,
            confirm_agent_completion: Some(ConfirmAgentCompletion {
                signal_id: signal.signal_id,
            }),
            requester: None,
        };
        match self.complete_node_with_auto(request, true).await {
            Ok(_response) => Ok(AutoAcceptOutcome::Completed),
            Err(error) => {
                ora_warn!(
                    node_run_id = %node_run.id,
                    error = %error,
                    "auto-accept completion failed; leaving the node for the user"
                );
                Ok(AutoAcceptOutcome::Failed)
            }
        }
    }

    /// Completes one node with an explicit auto-confirm flag for the headless auto-accept path.
    async fn complete_node_with_auto(
        &self,
        request: CompleteWorkflowNodeRequest,
        auto_confirm: bool,
    ) -> Result<CompleteWorkflowNodeResponse, BackendError> {
        let confirm_initial_turn = request.confirm_initial_turn.unwrap_or(false);
        let mut approval = CompletionApproval::PLAIN;
        approval.force = request.force;
        approval.confirm_initial_turn = confirm_initial_turn;
        approval.confirm_agent_completion = request
            .confirm_agent_completion
            .as_ref()
            .map(|confirmation| signal_fingerprint(&confirmation.signal_id));
        approval.auto_confirm = auto_confirm;
        let run_id = ora_domain::WorkflowRunId::new(&request.run_id);
        let node_id = request.node_id.clone();

        // Fence the node against concurrent prompts and completions before doing any expensive
        // work: once claimed, a prompt is rejected and the worktree stays stable until the commit.
        let claimed_node_run_id = {
            let pool = self.pool.clone();
            let run_locks = self.run_locks.clone();
            let completing = self.completing_node_runs.clone();
            let run_id = run_id.clone();
            let node_id = node_id.clone();
            let observed = request.node_run_id;
            spawn_repository_work(move || {
                crate::workflow::run::interactive::claim_node_for_completion(
                    &pool,
                    &run_locks,
                    &completing,
                    &run_id,
                    &node_id,
                    observed.as_deref(),
                    &approval,
                )
            })
            .await?
        };

        // Prepare the final output and diff outside the gate; on failure release the claim so the
        // node returns to its awaitable state. The worktree diff needs the runtime's workspace
        // directory, so it is resolved here on the same blocking worker as the prepare itself.
        let (prepared, file_changes) = {
            let pool = self.pool.clone();
            let sessions_root = self.sessions_root.clone();
            let baselines_root = self.baselines_root.clone();
            let agent_runtime = self.agent_runtime.clone();
            let run_id = run_id.clone();
            let attempt = claimed_node_run_id.clone();
            let node_id = node_id.clone();
            match spawn_repository_work(move || {
                // Resolve the run workspace before preparing: the file gate reads the same
                // workspace the node ran in, and both reads happen outside the per-run gate.
                let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
                let workspace_id = repository
                    .find_execution_context(&run_id)
                    .map_err(|source| {
                        BackendError::from(ApplicationError::WorkflowRunRepository { source })
                    })?
                    .ok_or_else(|| {
                        BackendError::from(ApplicationError::WorkflowRunNotFound {
                            run_id: run_id.to_string(),
                        })
                    })?
                    .workspace
                    .id;
                let worktree_root = agent_runtime.workspace_cwd(&workspace_id)?;
                let prepared = crate::workflow::run::interactive::prepare_completion(
                    &pool,
                    &sessions_root,
                    &baselines_root,
                    &worktree_root,
                    &run_id,
                    (&node_id, &attempt),
                    approval,
                )?;
                let file_changes = prepared.parked_file_changes.clone().unwrap_or_else(|| {
                    crate::workflow::run::interactive::completion_file_changes(
                        &baselines_root,
                        &prepared.node_run_id,
                        &worktree_root,
                        prepared.completion.as_ref(),
                    )
                });
                Ok((prepared, file_changes))
            })
            .await
            {
                Ok(prepared) => prepared,
                Err(error) => {
                    self.release_completion_claim(&claimed_node_run_id).await;
                    return Err(error);
                }
            }
        };

        // Commit the node completion under the gate and release the claim in the same critical
        // section, so a prompt cannot slip in between the commit and the release. Revalidate first:
        // a cancel that won during prepare must abort this completion rather than report success.
        // The payload patch carries a forced audit and/or a warning snapshot in that same
        // transaction, so a committed node always carries the record of how it completed.
        let pool = self.pool.clone();
        let engine = self.engine.clone();
        let run_locks = self.run_locks.clone();
        let completing = self.completing_node_runs.clone();
        let node_run_id = prepared.node_run_id.clone();
        let output = prepared.output.clone();
        let structured_output = prepared.structured_output.clone();
        let stop_reason = prepared.stop_reason.clone();
        let payload_patch = merge_completion_patch(
            prepared.payload_patch.clone(),
            prepared.confirmation.clone(),
            prepared.requester,
        );
        let response = spawn_repository_work(move || {
            let _gate = run_locks.acquire_exclusive(run_id.as_ref());
            let result = crate::workflow::run::interactive::revalidate_completion(
                &pool,
                &run_id,
                (&node_id, &node_run_id),
            )
            .and_then(|()| {
                engine
                    .complete_node_with_payload_patch(
                        &run_id,
                        &node_run_id,
                        output,
                        structured_output,
                        stop_reason,
                        file_changes,
                        payload_patch,
                    )
                    .map_err(BackendError::from)
            });
            completing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&node_run_id);
            result
        })
        .await?;

        // The node is terminal now, so its worktree baseline is no longer needed for a diff.
        let baseline_path = self
            .baselines_root
            .join(format!("{}.json", prepared.node_run_id.as_ref()));
        let _ = spawn_repository_work(move || {
            std::fs::remove_file(baseline_path).ok();
            Ok(())
        })
        .await;

        // Stop the session best-effort after the commit: the node is terminal now, so a failure
        // here only leaves a lingering session that prompt policy already treats as read-only.
        if let Some(session_id) = prepared.session_id.as_ref()
            && let Err(error) = self
                .agent_runtime
                .stop_session(StopSessionRequest {
                    session_id: session_id.to_string(),
                })
                .await
        {
            ora_warn!(session_id = %session_id, error = %error, "complete: failed to stop completed node session");
        }

        // The node is terminal: no attempt token may remain callable for it.
        self.agent_signals
            .revoke_node(prepared.node_run_id.as_ref());

        Ok(response)
    }

    /// Releases a completion claim after a prepare failure, returning the node to its awaitable
    /// state. Best-effort: a poisoned or contended completing set must not mask the real error.
    async fn release_completion_claim(&self, node_run_id: &ora_domain::WorkflowNodeRunId) {
        let completing = self.completing_node_runs.clone();
        let node_run_id = node_run_id.clone();
        let _ = spawn_repository_work(move || {
            completing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&node_run_id);
            Ok(())
        })
        .await;
    }

    /// Restarts a finished workflow run.
    ///
    /// A restart re-executes the frozen graph, so it re-validates the same dependencies a start
    /// does and cannot be used to bypass the precheck.
    pub fn restart(
        &self,
        request: RestartWorkflowRunRequest,
    ) -> Result<RestartWorkflowRunResponse, BackendError> {
        let _gate = self.run_locks.acquire_exclusive(request.run_id.clone());
        self.ensure_workflow_live(&request.run_id)?;
        self.ensure_no_cancel_fence(&request.run_id)?;
        self.debug.ensure_no_fence(&request.run_id)?;
        self.precheck_dependencies(&request.run_id, StartOperation::Restart)?;
        let run_id = ora_domain::WorkflowRunId::new(&request.run_id);
        self.run_admissions
            .reserve(&self.pool, &self.agent_runtime, &run_id)?;
        let result = self
            .engine
            .restart(request)
            .map_err(BackendError::from_run_use_case);
        self.run_admissions.release_if_inactive(&self.pool, &run_id);
        result
    }

    /// Resumes a failed or cancelled workflow run from its failed nodes.
    pub fn resume_from_failure(
        &self,
        request: ResumeWorkflowRunRequest,
    ) -> Result<ResumeWorkflowRunResponse, BackendError> {
        let _gate = self.run_locks.acquire_exclusive(request.run_id.clone());
        self.ensure_workflow_live(&request.run_id)?;
        // Rollback may restore files before the repository writes the new run state.
        self.ensure_no_cancel_fence(&request.run_id)?;
        self.debug.ensure_no_fence(&request.run_id)?;
        let run_id = ora_domain::WorkflowRunId::new(&request.run_id);
        let recovery = if matches!(
            request.rollback,
            Some(ResumeRollbackMode::Checkpoint | ResumeRollbackMode::NodeFiles)
        ) {
            Some(
                self.run_admissions
                    .reserve_recovery(&self.pool, &self.agent_runtime, &run_id)?,
            )
        } else {
            self.run_admissions
                .reserve(&self.pool, &self.agent_runtime, &run_id)?;
            None
        };
        let result = super::rollback::resume_from_failure(
            self.dependency_sources(),
            &self.agent_runtime,
            &self.engine,
            &self.transitions,
            request,
            SystemClock.now_timestamp_millis(),
            &self.run_admissions,
            recovery,
        );
        self.run_admissions.release_if_inactive(&self.pool, &run_id);
        result
    }

    /// Previews explicit file recovery for a rejected rollback, including archived runs.
    pub fn preview_rollback_recovery(
        &self,
        request: PreviewRollbackRecoveryRequest,
    ) -> Result<PreviewRollbackRecoveryResponse, BackendError> {
        let _gate = self.run_locks.acquire_exclusive(request.run_id.clone());
        self.ensure_no_cancel_fence(&request.run_id)?;
        self.debug.ensure_no_fence(&request.run_id)?;
        super::rollback::recovery::preview(&self.pool, &self.agent_runtime, request)
    }

    /// Restores only the confirmed files after checkpoint provenance and activity are revalidated.
    pub fn restore_rollback_recovery(
        &self,
        request: RestoreRollbackRecoveryRequest,
    ) -> Result<RestoreRollbackRecoveryResponse, BackendError> {
        let _gate = self.run_locks.acquire_exclusive(request.run_id.clone());
        self.ensure_no_cancel_fence(&request.run_id)?;
        self.debug.ensure_no_fence(&request.run_id)?;
        let reservation = self.run_admissions.reserve_recovery(
            &self.pool,
            &self.agent_runtime,
            &ora_domain::WorkflowRunId::new(&request.run_id),
        )?;
        super::rollback::recovery::restore(&self.pool, &self.agent_runtime, request, &reservation)
    }
    #[cfg(test)]
    pub(super) fn confirm_resume_for_test(
        &self,
        run_id: &str,
        mode: ResumeRollbackMode,
    ) -> Option<String> {
        let preview = self
            .preview_resume(PreviewWorkflowRunResumeRequest {
                run_id: run_id.to_string(),
            })
            .ok()?;
        match mode {
            ResumeRollbackMode::Keep => None,
            ResumeRollbackMode::NodeFiles => preview
                .node_files_confirmation
                .map(|value| value.confirmation),
            ResumeRollbackMode::Checkpoint => preview
                .checkpoint_confirmation
                .map(|value| value.confirmation),
        }
    }

    /// Reads rollback availability and live worktree diffs without mutating the run.
    pub fn preview_resume(
        &self,
        request: PreviewWorkflowRunResumeRequest,
    ) -> Result<PreviewWorkflowRunResumeResponse, BackendError> {
        let _gate = self.run_locks.acquire_shared(request.run_id.clone());
        self.ensure_workflow_live(&request.run_id)?;
        super::rollback::preview_resume(&self.pool, &self.agent_runtime, request)
    }

    /// Asks the node's own agent to guess why it failed. The answer is stored as provenance only.
    pub async fn diagnose_node_failure(
        &self,
        request: DiagnoseWorkflowNodeFailureRequest,
    ) -> Result<DiagnoseWorkflowNodeFailureResponse, BackendError> {
        let run_id = request.run_id.clone();
        let node_id = request.node_id.clone();
        let pool = self.pool.clone();
        let sessions_root = self.sessions_root.clone();
        let run_locks = self.run_locks.clone();
        let cancel_fences = self.cancel_fences.clone();
        let (input, executor, workspace_id, node_run_id, diagnosis_guard) =
            spawn_repository_work({
                let run_id = run_id.clone();
                move || {
                    let _gate = run_locks.acquire_shared(run_id.clone());
                    let guard = cancel_fences.begin_diagnosis(&pool, &run_id)?;
                    let (input, executor, workspace_id, node_run_id) =
                        super::diagnosis::load_input(&pool, &sessions_root, &run_id, &node_id)?;
                    Ok((input, executor, workspace_id, node_run_id, guard))
                }
            })
            .await?;
        let prompt = super::diagnosis::build_diagnosis_prompt(&input);
        let runtime = self.agent_runtime.clone();
        let diagnosis_executor = executor.clone();
        // The diagnosis owns its admission guard until session cleanup even if the request is dropped.
        let (text, _diagnosis_guard) = tokio::spawn(async move {
            let text = super::diagnosis::run_diagnosis(
                &runtime,
                workspace_id,
                &diagnosis_executor,
                prompt,
            )
            .await?;
            Ok::<_, BackendError>((text, diagnosis_guard))
        })
        .await
        .map_err(|error| BackendError::internal("diagnosis task failed", error))??;
        let generated_at = SystemClock.now_timestamp_millis();
        let diagnosis = WorkflowNodeAiDiagnosis {
            text,
            agent_cli: executor.agent_cli.clone(),
            model: executor.model_id.clone(),
            generated_at,
        };
        let diagnosis_json = serde_json::json!({
            "text": diagnosis.text,
            "agent_cli": diagnosis.agent_cli,
            "model": diagnosis.model,
            "generated_at": diagnosis.generated_at,
        })
        .to_string();
        let pool = self.pool.clone();
        let run_locks = self.run_locks.clone();
        spawn_repository_work(move || {
            let _gate = run_locks.acquire_shared(run_id.clone());
            SqliteWorkflowRunEngineRepository::new(pool)
                .record_node_ai_diagnosis(&node_run_id, &diagnosis_json, generated_at)
                .map_err(|source| {
                    BackendError::from_run_use_case(ApplicationError::WorkflowRunRepository {
                        source,
                    })
                })
        })
        .await?;
        ora_info!(
            run_id = %request.run_id,
            node_id = %request.node_id,
            agent = %diagnosis.agent_cli,
            model = %diagnosis.model,
            text_len = diagnosis.text.chars().count(),
            "recorded workflow node AI diagnosis"
        );
        Ok(DiagnoseWorkflowNodeFailureResponse { diagnosis })
    }

    /// Sets the kickoff input of a pending workflow run.
    pub fn update_input(
        &self,
        request: UpdateWorkflowRunInputRequest,
    ) -> Result<UpdateWorkflowRunInputResponse, BackendError> {
        let _gate = self.run_locks.acquire_exclusive(request.run_id.clone());
        self.ensure_workflow_live(&request.run_id)?;
        self.engine
            .update_input(request)
            .map_err(BackendError::from_run_use_case)
    }

    /// Creates one workflow run through the shared application composition.
    pub fn create(
        &self,
        request: CreateWorkflowRunRequest,
    ) -> Result<CreateWorkflowRunResponse, BackendError> {
        self.records.create(request).map_err(BackendError::from)
    }

    /// Inspects whole-graph bare-name skill ambiguities for a target workflow snapshot.
    pub fn inspect_skill_ambiguities(
        &self,
        request: ora_contracts::InspectWorkflowSkillAmbiguitiesRequest,
    ) -> Result<ora_contracts::InspectWorkflowSkillAmbiguitiesResponse, BackendError> {
        self.records.inspect_skill_ambiguities(request)
    }
    /// Gets one workflow run through the shared application composition.
    pub fn get(
        &self,
        request: GetWorkflowRunRequest,
    ) -> Result<GetWorkflowRunResponse, BackendError> {
        self.records.get(request).map_err(BackendError::from)
    }
    /// Lists workflow runs for one project through the shared application composition.
    pub fn list(
        &self,
        request: ListWorkflowRunsRequest,
    ) -> Result<ListWorkflowRunsResponse, BackendError> {
        self.records.list(request).map_err(BackendError::from)
    }
    /// Lists workflow runs for one workflow through the shared application composition.
    pub fn list_by_workflow(
        &self,
        request: ListWorkflowRunsByWorkflowRequest,
    ) -> Result<ListWorkflowRunsByWorkflowResponse, BackendError> {
        self.records
            .list_by_workflow(request)
            .map_err(BackendError::from)
    }
    /// Lists the node-run history of one run through the shared application composition.
    pub fn list_node_runs(
        &self,
        request: ListWorkflowNodeRunsRequest,
    ) -> Result<ListWorkflowNodeRunsResponse, BackendError> {
        self.records
            .list_node_runs(request)
            .map_err(BackendError::from)
    }
    /// Deletes one workflow run through the shared application composition.
    pub fn delete(
        &self,
        request: DeleteWorkflowRunRequest,
    ) -> Result<DeleteWorkflowRunResponse, BackendError> {
        let _gate = self.run_locks.acquire_exclusive(request.run_id.clone());
        self.ensure_no_cancel_fence(&request.run_id)?;
        self.records.delete(request).map_err(BackendError::from)
    }

    /// Renames one workflow run through its Workspace-owned display field.
    pub fn rename(
        &self,
        request: RenameWorkflowRunRequest,
    ) -> Result<RenameWorkflowRunResponse, BackendError> {
        self.records.rename(request).map_err(BackendError::from)
    }
}
