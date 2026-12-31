use super::attention::run_end_attention;
use super::executor::WorkflowRunNodeExecutor;
#[cfg(feature = "test-support")]
use super::owner_stream_drop::OwnerStreamDropControl;
use super::retry_timer::WorkflowRetryTimers;
use super::transitions::WorkflowRunTransitions;
use crate::agent_runtime::AgentRuntimeManager;
use crate::app_event::AppEventPublisher;
use crate::clock::SystemClock;
use crate::git_cleanup::KeyedResourceLocks;
use ora_application::{
    FileChange, NodeFailure, NodeType, UuidWorkflowNodeRunIdGenerator, WorkflowGraph,
    WorkflowRunCallback, WorkflowRunControlHandler, WorkflowRunEnded, WorkflowRunEngine,
    WorkflowRunEngineRepository, WorkflowRunInvalidationPublisher,
};
use ora_contracts::AppEvent;
use ora_db::{
    RepositoryPool, SqliteAgentDefinitionRepository, SqliteWorkflowRunEngineRepository,
    SqliteWorkflowRunRepository,
};
use ora_domain::{WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunId, WorkflowRunStatus};
use ora_logging::{ora_error, ora_warn};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, RwLock};

/// The concrete run engine as composed by the backend.
pub(crate) type ConcreteWorkflowRunEngine = WorkflowRunEngine<
    SqliteWorkflowRunEngineRepository,
    UuidWorkflowNodeRunIdGenerator,
    SystemClock,
>;

/// The concrete control handler exposed to the Web and Tauri adapters.
pub(crate) type ConcreteWorkflowRunControl = WorkflowRunControlHandler<
    SqliteWorkflowRunEngineRepository,
    UuidWorkflowNodeRunIdGenerator,
    SystemClock,
    SqliteWorkflowRunRepository,
>;

/// Routes session-driver completions back to the run engine.
///
/// The callback is created before the engine (the engine embeds the executor, which embeds this
/// callback), so the engine reference is attached once the composition root finishes building.
///
/// Every completion and failure is gated by the per-run lock, so a session-driver callback and a
/// manual completion against the same run serialize on the same gate as every other engine entry
/// point. The callback is invoked from a blocking worker (see `WorkflowRunNodeExecutor`), which
/// is what lets it hold the blocking lock across the synchronous engine call.
pub(crate) struct WorkflowRunEngineCallback {
    engine: RwLock<Option<Arc<ConcreteWorkflowRunEngine>>>,
    run_locks: Arc<KeyedResourceLocks>,
    pool: RepositoryPool,
    agent_signals: Arc<super::interactive::AgentSignalStore>,
}

impl WorkflowRunEngineCallback {
    /// Creates a callback with no engine attached yet.
    fn new(
        run_locks: Arc<KeyedResourceLocks>,
        pool: RepositoryPool,
        agent_signals: Arc<super::interactive::AgentSignalStore>,
    ) -> Self {
        Self {
            engine: RwLock::new(None),
            run_locks,
            pool,
            agent_signals,
        }
    }

    /// Attaches the engine once the composition root has built it.
    fn set_engine(&self, engine: Arc<ConcreteWorkflowRunEngine>) {
        if let Ok(mut guard) = self.engine.write() {
            *guard = Some(engine);
        }
    }
}

impl WorkflowRunCallback for WorkflowRunEngineCallback {
    /// Serializes cleanup acknowledgement with cancellation, recovery, and ordinary completions.
    fn finish_loop_exit(
        &self,
        run_id: &WorkflowRunId,
        parent_id: &WorkflowNodeRunId,
        scope_id: &ora_domain::WorkflowScopeId,
        result: Result<(), String>,
    ) {
        let _gate = self.run_locks.acquire_exclusive(run_id.as_ref());
        if let Ok(guard) = self.engine.read()
            && let Some(engine) = guard.as_ref()
            && let Err(error) = engine.finish_loop_exit(run_id, parent_id, scope_id, result)
        {
            ora_error!(run_id = %run_id, error = %error, "loop exit cleanup callback failed");
        }
    }

    fn complete_node(
        &self,
        run_id: &WorkflowRunId,
        node_run_id: &WorkflowNodeRunId,
        output: Option<String>,
        structured_output: Option<serde_json::Value>,
        stop_reason: Option<String>,
        file_changes: Vec<FileChange>,
        payload_patch: Option<serde_json::Value>,
    ) {
        // Serialize this completion against every other scheduling-affecting mutation for the run
        // before the synchronous engine call runs.
        let _gate = self.run_locks.acquire_exclusive(run_id.as_ref());
        if let Ok(guard) = self.engine.read()
            && let Some(engine) = guard.as_ref()
            && let Err(error) = engine.complete_node_with_payload_patch(
                run_id,
                node_run_id,
                output,
                structured_output,
                stop_reason,
                file_changes,
                payload_patch,
            )
        {
            ora_error!(run_id = %run_id, node_run_id = %node_run_id, error = %error, "node completion callback failed");
        }
    }

    /// Reprojects every committed automatic verdict park or late settlement. A late verdict can settle the
    /// final active sibling of a failed foreach item, so the owner needs a scheduling wave.
    fn advance_after_task_verdict(&self, run_id: &WorkflowRunId) {
        let _gate = self.run_locks.acquire_exclusive(run_id.as_ref());
        if let Ok(guard) = self.engine.read()
            && let Some(engine) = guard.as_ref()
            && let Err(error) = engine.resume(run_id)
        {
            ora_error!(run_id=%run_id,error=%error,"task verdict callback advance failed");
        }
    }

    fn fail_node(
        &self,
        run_id: &WorkflowRunId,
        node_run_id: &WorkflowNodeRunId,
        failure: NodeFailure,
    ) {
        let _gate = self.run_locks.acquire_exclusive(run_id.as_ref());
        if let Ok(guard) = self.engine.read()
            && let Some(engine) = guard.as_ref()
            && let Err(callback_error) = engine.fail_node(run_id, node_run_id, failure)
        {
            ora_error!(run_id = %run_id, node_run_id = %node_run_id, error = %callback_error, "node fail callback failed");
        }
        // Revoke completion, verdict, and handoff tokens for any sibling attempts cancelled by
        // this committed failure (foreach same-item failure or while fatal sibling failure).
        let repository = SqliteWorkflowRunEngineRepository::new(self.pool.clone());
        if let Ok(nodes) = repository.list_node_runs(run_id) {
            let cancelled: Vec<&str> = nodes
                .iter()
                .filter(|node| node.status == WorkflowNodeStatus::Cancelled)
                .map(|node| node.id.as_ref())
                .collect();
            if !cancelled.is_empty() {
                let _ = self
                    .agent_signals
                    .task_verdicts
                    .cancel_nodes(&cancelled, || Ok::<(), ()>(()));
                for id in cancelled {
                    self.agent_signals.revoke_node(id);
                    self.agent_signals.handoffs.revoke_node(id);
                    self.agent_signals.checklists.revoke_node(id);
                }
            }
        }
    }
}

/// The run engine control handler and the shared per-run lock, as built by the composition root.
pub(crate) struct WorkflowRunEngineAssembly {
    pub driver_tasks: Arc<super::executor::LoopExitTasks>,
    pub control: Arc<ConcreteWorkflowRunControl>,
    /// Serializes every scheduling-affecting mutation per run. Shared with the callback and the
    /// workflow-run control entry points so no two engine mutations for one run interleave.
    pub run_locks: Arc<KeyedResourceLocks>,
    /// The raw engine, used by boot recovery to resume scheduling on a stalled run.
    pub engine: Arc<ConcreteWorkflowRunEngine>,
    /// The commit-and-publish sink for node-run transitions committed outside the engine (the
    /// interactive chain), sharing the engine's invalidation mechanism.
    pub transitions: Arc<WorkflowRunTransitions>,
    /// Active script execution attempts shared with run cancel, loop-exit drain, and debug stop.
    pub script_attempts: Arc<super::script::ScriptAttemptRegistry>,
    /// E2E-only control for abandoning one node's real owning prompt stream.
    #[cfg(feature = "test-support")]
    pub owner_stream_drop: Arc<OwnerStreamDropControl>,
}

/// Projects the engine's run events onto the shared application event stream.
///
/// The engine publishes one invalidation after every committed run or node-run state
/// transition (ADR "node runtime orchestration" D7); the event identifies only which run's
/// persisted state changed, and observers re-query the authoritative persistence. A run end the
/// engine decided to announce becomes one `AttentionRequired` fact (ADR "workflow run end
/// attention" D2); this bridge never second-guesses that decision.
pub(crate) struct WorkflowRunInvalidations {
    events: AppEventPublisher,
    admissions: Option<(Arc<super::admission::RunAdmissions>, RepositoryPool)>,
}

impl WorkflowRunInvalidations {
    /// Broadcasts a view change without reloading admission state from SQLite.
    pub(super) fn new(events: AppEventPublisher) -> Self {
        Self {
            events,
            admissions: None,
        }
    }
}

impl WorkflowRunInvalidationPublisher for WorkflowRunInvalidations {
    fn publish_model_switch(&self, run: &WorkflowRunId, agent: &str, model: &str) {
        self.events.try_publish(AppEvent::WorkflowModelSwitched {
            run_id: run.to_string(),
            agent_ref: agent.to_owned(),
            model_id: model.to_owned(),
        });
    }

    fn publish_run_invalidated(&self, run_id: &WorkflowRunId) {
        if let Some((admissions, pool)) = &self.admissions {
            admissions.refresh_status(pool, run_id);
        }
        // Publishing is best-effort and non-blocking: a dropped event only leaves a stale view
        // that the next transition or refresh clears.
        self.events.try_publish(AppEvent::WorkflowRunInvalidated {
            run_id: run_id.to_string(),
        });
    }

    fn publish_run_ended(&self, ended: &WorkflowRunEnded) {
        if let Some((admissions, _)) = &self.admissions {
            admissions.end(&ended.run_id);
        }
        self.events
            .try_publish(AppEvent::AttentionRequired(run_end_attention(ended)));
    }
}

/// Builds the run engine, its session executor, and control handler.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_workflow_run_engine(
    agent_runtime: Arc<AgentRuntimeManager>,
    pool: RepositoryPool,
    skills_root: PathBuf,
    sessions_root: PathBuf,
    baselines_root: PathBuf,
    clock: SystemClock,
    app_events: AppEventPublisher,
    agent_signals: Arc<super::interactive::AgentSignalStore>,
    admissions: Arc<super::admission::RunAdmissions>,
) -> WorkflowRunEngineAssembly {
    let run_locks = KeyedResourceLocks::new();
    let callback = Arc::new(WorkflowRunEngineCallback::new(
        run_locks.clone(),
        pool.clone(),
        agent_signals.clone(),
    ));
    // One invalidation mechanism serves every commit site: the engine publishes its own
    // transitions, and the interactive chain's direct commits (parking an awaiting node,
    // human turns beginning and ending) publish through the same bridge via the transitions
    // sink (ADR "node runtime orchestration" D7).
    let invalidations = Arc::new(WorkflowRunInvalidations {
        events: app_events.clone(),
        admissions: Some((admissions.clone(), pool.clone())),
    });
    let transitions = Arc::new(
        WorkflowRunTransitions::with_view_events(
            pool.clone(),
            invalidations.clone(),
            run_locks.clone(),
            Arc::new(WorkflowRunInvalidations::new(app_events.clone())),
        )
        .with_attention(Arc::new(app_events)),
    );
    #[cfg(feature = "test-support")]
    let owner_stream_drop = Arc::new(OwnerStreamDropControl::default());
    let script_attempts = Arc::new(super::script::ScriptAttemptRegistry::default());
    let executor = WorkflowRunNodeExecutor::new(
        agent_runtime,
        pool.clone(),
        SqliteAgentDefinitionRepository::new(pool.clone()),
        callback.clone(),
        clock,
        skills_root,
        sessions_root,
        baselines_root,
        transitions.clone(),
        agent_signals,
        script_attempts.clone(),
        admissions,
        run_locks.clone(),
    );
    #[cfg(feature = "test-support")]
    let executor = executor.with_test_owner_stream_drop(owner_stream_drop.clone());
    let driver_tasks = executor.driver_tasks();
    let retry_timers = Arc::new(WorkflowRetryTimers::new(run_locks.clone(), clock));
    let engine = Arc::new(
        WorkflowRunEngine::with_run_events(
            SqliteWorkflowRunEngineRepository::new(pool.clone()),
            executor,
            UuidWorkflowNodeRunIdGenerator::new(),
            clock,
            invalidations,
        )
        .with_script_gate(Arc::new(super::script::ConfirmedScriptExecutionGate::new(
            pool.clone(),
        )))
        .with_retry_timer(retry_timers.clone()),
    );
    callback.set_engine(engine.clone());
    retry_timers.set_engine(&engine);
    let control = Arc::new(WorkflowRunControlHandler::new(
        (*engine).clone(),
        Arc::new(SqliteWorkflowRunRepository::new(pool)),
    ));
    WorkflowRunEngineAssembly {
        driver_tasks,
        control,
        run_locks,
        engine,
        transitions,
        script_attempts,
        #[cfg(feature = "test-support")]
        owner_stream_drop,
    }
}

/// Reconciles `Running` runs left by a previous process, after the orphan sweep has failed any run
/// still actively generating.
///
/// A `Pending` node survives only as a legal interactive wait or a valid task block in its active
/// execution position. Otherwise the persistence inconsistency fails closed. Ordinary scheduling
/// resumes from persisted state even when a legitimate wait remains: ready independent branches
/// can dispatch while projection keeps the parked attempt in flight.
pub(crate) fn reconcile_running_workflow_runs(
    engine: &Arc<ConcreteWorkflowRunEngine>,
    run_locks: &Arc<KeyedResourceLocks>,
    pool: &RepositoryPool,
) {
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_ids = match repository.list_recoverable_runs() {
        Ok(run_ids) => run_ids,
        Err(error) => {
            ora_error!(error = %error, "workflow run reconcile failed to list recoverable runs");
            return;
        }
    };
    for run_id in run_ids {
        let _gate = run_locks.acquire_exclusive(run_id.as_ref());
        let context = match repository.find_execution_context(&run_id) {
            Ok(Some(context)) => context,
            Ok(None) => continue,
            Err(error) => {
                ora_error!(run_id = %run_id, error = %error, "workflow run reconcile failed to read context");
                continue;
            }
        };
        if context.run.status != WorkflowRunStatus::Running {
            // Terminal runs are not resumed; the orphan sweep already failed any with a live node.
            continue;
        }
        let graph = match WorkflowGraph::parse(&context.graph_json) {
            Ok(graph) => graph,
            Err(error) => {
                ora_error!(run_id = %run_id, error = %error, "workflow run reconcile failed to parse graph; failing run closed");
                if let Err(fail_error) = repository.fail_invalid_pending_run(
                    &run_id,
                    ora_application::Clock::now_timestamp_millis(&SystemClock),
                ) {
                    ora_error!(run_id = %run_id, error = %fail_error, "failed to close run with unreadable graph");
                }
                continue;
            }
        };
        let node_runs = match repository.list_node_runs(&run_id) {
            Ok(node_runs) => node_runs,
            Err(error) => {
                ora_error!(run_id = %run_id, error = %error, "workflow run reconcile failed to list node runs");
                continue;
            }
        };

        // The sweep has dealt with independent interrupted attempts. A failed stop still owns
        // its old round/ledger: an ordinary reconciliation wave must not consume it.
        match repository.debug_dispatch_fence(&run_id) {
            Ok(Some(_)) => continue,
            Err(error) => {
                ora_error!(run_id=%run_id,error=%error,"could not check debug fence on boot");
                continue;
            }
            Ok(None) => {}
        }
        let waiting = match super::recovery::stable_waiting_nodes(&repository, &graph, &node_runs) {
            Ok(waiting) => waiting,
            Err(error) => {
                ora_error!(run_id=%run_id,error=%error,"could not validate waiting positions on boot");
                continue;
            }
        };
        if node_runs
            .iter()
            .any(|row| row.status == WorkflowNodeStatus::Pending && !waiting.contains(&row.id))
        {
            // Invalid Pending must close the affected run and scopes, rather than remain in
            // flight or attempt a Running-only failure transition.
            ora_warn!(run_id=%run_id, "failing run with invalid pending position after restart");
            if let Err(error) = repository.fail_invalid_pending_run(
                &run_id,
                ora_application::Clock::now_timestamp_millis(&SystemClock),
            ) {
                ora_error!(run_id=%run_id,error=%error,"failed to settle invalid pending run");
            }
            continue;
        }
        // Pending exits resume their cleanup, and a round reopened by an applied debug edit
        // awaits its first dispatch: neither Loop row is generating work.
        let exiting_loops = match super::recovery::pending_loop_exits(&repository, &node_runs)
            .and_then(|mut ids| {
                ids.extend(super::recovery::loops_only_waiting(
                    &repository,
                    &node_runs,
                    &waiting,
                )?);
                ids.extend(
                    ora_db::workflow_debug::WorkflowDebugStore::new(pool.clone())
                        .reopened_containers(run_id.as_ref())
                        .map_err(ora_application::RepositoryError::new)?,
                );
                Ok(ids)
            }) {
            Ok(ids) => ids,
            Err(error) => {
                ora_error!(run_id = %run_id, error = %error, "failed to inspect pending loop exits");
                continue;
            }
        };
        let scheduled_script_retries: Vec<_> = node_runs
            .iter()
            .filter(|node_run| super::recovery::is_scheduled_script_retry_wait(node_run))
            .map(|node_run| node_run.id.clone())
            .collect();
        if node_runs.iter().any(|node_run| {
            node_run.status == WorkflowNodeStatus::Running
                && !exiting_loops.contains(&node_run.id)
                && !super::recovery::is_scheduled_script_retry_wait(node_run)
                && NodeType::from_str(&node_run.node_type)
                    .map(|node_type| !node_type.is_composite())
                    .unwrap_or(true)
        }) {
            // A run still generating a non-composite row was already failed by the orphan
            // sweep; stay inert. A `Running` composite row is not generating — its runtime
            // re-plans from persisted facts, so the run resumes below (ADR "iteration
            // composite runtime" D2).
            continue;
        }
        if !scheduled_script_retries.is_empty() {
            for retry_id in scheduled_script_retries {
                if let Err(error) = engine.wake_retry(&run_id, &retry_id) {
                    ora_error!(
                        run_id = %run_id,
                        node_run_id = %retry_id,
                        error = %error,
                        "workflow run reconcile failed to wake scheduled script retry"
                    );
                }
            }
            if waiting.is_empty() {
                continue;
            }
        }
        // Legal stable waits stay in flight while the ordinary projection dispatches any
        // independent ready work. No special resume path can replace or resend the parked row.
        if let Err(error) = engine.resume(&run_id) {
            ora_error!(run_id = %run_id, error = %error, "workflow run reconcile failed to resume scheduling");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_fixture::{
        CONDITION_GRAPH, CONTROL_GRAPH, ClockAt, NoopExecutor, RecordingInvalidations, SeqGen,
        TWO_AGENT_GRAPH, bootstrap, run_test, seeded_pending_run, started_run,
    };
    use super::WorkflowRunInvalidations;
    use crate::app_event::AppEventHub;
    use crate::workflow::run::recovery::is_interactive_awaiting_input as is_awaiting_input;
    use ora_application::{
        UuidWorkflowNodeRunIdGenerator, WorkflowGraph, WorkflowRunEngine,
        WorkflowRunEngineRepository, WorkflowRunInvalidationPublisher, WorkflowRunRepository,
    };
    use ora_contracts::AppEvent;
    use ora_db::{SqliteWorkflowRunEngineRepository, SqliteWorkflowRunRepository};
    use ora_domain::{
        AuditFields, SessionId, WorkflowNodeRun, WorkflowNodeRunId, WorkflowNodeStatus,
        WorkflowRunId, WorkflowRunStatus,
    };
    use pretty_assertions::assert_eq;
    use std::sync::Arc;

    fn node_run(status: WorkflowNodeStatus, session_id: Option<&str>) -> WorkflowNodeRun {
        WorkflowNodeRun::new(
            WorkflowNodeRunId::new("node-1"),
            WorkflowRunId::new("run-1"),
            ora_domain::WorkflowScopeId::new("root:run-1"),
            "a",
            "agent",
            session_id.map(SessionId::new),
            status,
            None,
            None,
            None,
            None,
            Some(1),
            None,
            AuditFields::new(1, 1, false),
        )
    }

    const INTERACTIVE_GRAPH: &str = r#"{"nodes":[{"id":"a","data":{"kind":"agent","agentConfig":{"executor":{"agentCli":"c","modelId":"m"},"interactive":true,"prompt":"p"}}}],"edges":[]}"#;
    const AUTO_GRAPH: &str = r#"{"nodes":[{"id":"a","data":{"kind":"agent","agentConfig":{"executor":{"agentCli":"c","modelId":"m"},"prompt":"p"}}}],"edges":[]}"#;

    const LOOP_GRAPH: &str = r#"{
        "schemaVersion":2,
        "nodes":[
            {"id":"start","data":{"kind":"start"}},
            {"id":"loop","data":{"kind":"loop","loopConfig":{
                "maxIterations":3,
                "variables":[{"name":"draft","valueType":"string","initial":{"kind":"constant","value":""},"feedback":["writer","output"]}],
                "until":{"logic":"and","conditions":[{"variableSelector":["writer","output"],"operator":"equals","value":"done"}]},
                "outputs":[{"name":"result","variableSelector":["writer","output"]}]
            }}},
            {"id":"out","data":{"kind":"output","outputs":[{"name":"result","variableSelector":["loop","result"]}]}},
            {"id":"entry","parentId":"loop","data":{"kind":"start","containerId":"loop"}},
            {"id":"writer","data":{"kind":"agent","containerId":"loop","agentConfig":{"executor":{"agentCli":"c","modelId":"m"},"prompt":"Revise {{#loop.draft#}}"}}}
        ],
        "edges":[
            {"source":"start","target":"loop"},
            {"source":"loop","target":"out"},
            {"source":"entry","target":"writer"}
        ]
    }"#;

    /// Only a `Pending` interactive node with a bound session is a genuine awaiting node.
    #[test]
    fn awaiting_input_requires_pending_interactive_and_bound_session() {
        let interactive = WorkflowGraph::parse(INTERACTIVE_GRAPH).unwrap();
        let automatic = WorkflowGraph::parse(AUTO_GRAPH).unwrap();
        let missing = WorkflowGraph::parse(r#"{"nodes":[],"edges":[]}"#).unwrap();

        assert!(is_awaiting_input(
            &node_run(WorkflowNodeStatus::Pending, Some("s")),
            &interactive
        ));
        assert!(!is_awaiting_input(
            &node_run(WorkflowNodeStatus::Running, Some("s")),
            &interactive
        ));
        assert!(!is_awaiting_input(
            &node_run(WorkflowNodeStatus::Pending, None),
            &interactive
        ));
        assert!(!is_awaiting_input(
            &node_run(WorkflowNodeStatus::Pending, Some("s")),
            &automatic
        ));
        assert!(!is_awaiting_input(
            &node_run(WorkflowNodeStatus::Pending, Some("s")),
            &missing
        ));
    }

    /// A root Pending task must not suppress an independent ready branch after its predecessor
    /// committed before the old process could issue the next wave.
    #[test]
    fn root_wait_does_not_suppress_independent_ready_node_on_boot() {
        let (temp, pool) = bootstrap();
        let mut graph: serde_json::Value = serde_json::from_str(TWO_AGENT_GRAPH).unwrap();
        graph["nodes"][1]["data"]["agentConfig"]["schemaVersion"] = serde_json::json!(5);
        graph["nodes"][1]["data"]["agentConfig"]["failureBlock"] =
            serde_json::json!({"criteria":"done"});
        graph["nodes"].as_array_mut().unwrap().push(serde_json::json!({
            "id":"next","data":{"kind":"agent","agentConfig":{"executor":{"agentCli":"c","modelId":"m"},"prompt":"next"}}
        }));
        graph["edges"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"source":"r","target":"next"}));
        let (run_id, nodes) = started_run(&temp, &pool, &graph.to_string());
        let parked = nodes.iter().find(|node| node.node_id == "l").unwrap();
        let predecessor = nodes.iter().find(|node| node.node_id == "r").unwrap();
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        repository.park_node_run(&parked.id, &serde_json::json!({
            "taskVerdict":{"status":"missing"},
            "blockedOutcome":{"output":"draft","outputContractSatisfied":true,"stopReason":"end_turn","fileChanges":[]}
        }), 45).unwrap();
        repository
            .complete_node(
                &predecessor.id,
                Some("ready".into()),
                /*structured_output*/ None,
                /*stop_reason*/ None,
                vec![],
                /*payload_patch*/ None,
                46,
            )
            .unwrap();
        let engine = Arc::new(WorkflowRunEngine::new(
            repository.clone(),
            NoopExecutor,
            UuidWorkflowNodeRunIdGenerator,
            crate::clock::SystemClock,
        ));
        let locks = crate::workflow::run::test_fixture::locks().0;
        crate::workflow::run::recovery::sweep_one_run(&repository, &run_id, 50).unwrap();
        super::reconcile_running_workflow_runs(&engine, &locks, &pool);
        let rows = repository.list_node_runs(&run_id).unwrap();
        assert_eq!(
            rows.iter()
                .filter(|row| row.node_id == "l")
                .map(|row| (&row.id, row.status))
                .collect::<Vec<_>>(),
            vec![(&parked.id, WorkflowNodeStatus::Pending)]
        );
        assert_eq!(
            rows.iter()
                .find(|row| row.node_id == "next")
                .unwrap()
                .status,
            WorkflowNodeStatus::Running,
        );
    }

    /// A durably parked Loop remains in its original round, even through repeated boot sweeps.
    #[test]
    fn scoped_task_wait_survives_restart_and_reconciles_without_restarting_attempt() {
        let (temp, pool) = bootstrap();
        let mut graph: serde_json::Value = serde_json::from_str(LOOP_GRAPH).unwrap();
        graph["nodes"][4]["data"]["agentConfig"]["schemaVersion"] = serde_json::json!(8);
        graph["nodes"][4]["data"]["agentConfig"]["failureBlock"] =
            serde_json::json!({"criteria":"done"});
        let (run_id, nodes) = started_run(&temp, &pool, &graph.to_string());
        let writer = nodes.iter().find(|node| node.node_id == "writer").unwrap();
        let owner = nodes.iter().find(|node| node.node_id == "loop").unwrap();
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        repository.park_node_run(&writer.id, &serde_json::json!({
            "taskVerdict":{"status":"failed"},
            "blockedOutcome":{"output":"draft","outputContractSatisfied":true,"stopReason":"end_turn","fileChanges":[]}
        }), 45).unwrap();
        let before = repository
            .find_active_loop_round(&owner.id)
            .unwrap()
            .unwrap();
        let engine = Arc::new(WorkflowRunEngine::new(
            repository.clone(),
            NoopExecutor,
            UuidWorkflowNodeRunIdGenerator,
            crate::clock::SystemClock,
        ));
        let locks = crate::workflow::run::test_fixture::locks().0;
        for _ in 0..2 {
            crate::workflow::run::recovery::sweep_one_run(&repository, &run_id, 50).unwrap();
            super::reconcile_running_workflow_runs(&engine, &locks, &pool);
            let context = repository.find_execution_context(&run_id).unwrap().unwrap();
            assert_eq!(context.run.status, WorkflowRunStatus::Running);
            assert_eq!(
                repository.find_active_loop_round(&owner.id).unwrap(),
                Some(before.clone())
            );
            assert_eq!(
                repository
                    .list_node_runs(&run_id)
                    .unwrap()
                    .iter()
                    .filter(|row| row.node_id == "writer")
                    .map(|row| (&row.id, &row.scope_id, row.status))
                    .collect::<Vec<_>>(),
                vec![(&writer.id, &writer.scope_id, WorkflowNodeStatus::Pending)]
            );
        }
    }

    /// A legitimate task wait does not protect an interrupted ordinary child in its Loop.
    #[test]
    fn scoped_task_wait_does_not_mask_interrupted_while_child() {
        let (temp, pool) = bootstrap();
        let mut graph: serde_json::Value = serde_json::from_str(LOOP_GRAPH).unwrap();
        graph["nodes"][4]["data"]["agentConfig"]["schemaVersion"] = serde_json::json!(8);
        graph["nodes"][4]["data"]["agentConfig"]["failureBlock"] =
            serde_json::json!({"criteria":"done"});
        graph["nodes"].as_array_mut().unwrap().push(serde_json::json!({
            "id":"sibling","data":{"kind":"agent","containerId":"loop","agentConfig":{"executor":{"agentCli":"c","modelId":"m"},"prompt":"other"}}
        }));
        graph["edges"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"source":"entry","target":"sibling"}));
        let (run_id, nodes) = started_run(&temp, &pool, &graph.to_string());
        let writer = nodes.iter().find(|node| node.node_id == "writer").unwrap();
        let sibling = nodes.iter().find(|node| node.node_id == "sibling").unwrap();
        let owner = nodes.iter().find(|node| node.node_id == "loop").unwrap();
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        repository.park_node_run(&writer.id, &serde_json::json!({
            "taskVerdict":{"status":"failed"},
            "blockedOutcome":{"output":"draft","outputContractSatisfied":true,"stopReason":"end_turn","fileChanges":[{"path":"draft","additions":1,"deletions":0}]}
        }), 45).unwrap();
        assert_eq!(sibling.status, WorkflowNodeStatus::Running);
        crate::workflow::run::recovery::sweep_one_run(&repository, &run_id, 50).unwrap();
        let context = repository.find_execution_context(&run_id).unwrap().unwrap();
        assert_eq!(context.run.status, WorkflowRunStatus::Failed);
        let writer = repository.find_node_run_by_id(&writer.id).unwrap().unwrap();
        assert_eq!(writer.status, WorkflowNodeStatus::Failed);
        let snapshot: serde_json::Value =
            serde_json::from_str(writer.payload.as_deref().unwrap()).unwrap();
        assert_eq!(
            snapshot["file_changes"],
            snapshot["blockedOutcome"]["fileChanges"]
        );
        assert_eq!(repository.find_active_loop_round(&owner.id).unwrap(), None);
    }

    /// The production repository and scheduler execute isolated rounds and publish only final output.
    #[test]
    fn loop_runs_until_the_condition_exports_its_result() {
        let (temp, pool) = bootstrap();
        let (run_id, first_nodes) = started_run(&temp, &pool, LOOP_GRAPH);
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let first_writer = first_nodes
            .iter()
            .find(|node| node.node_id == "writer")
            .unwrap();
        assert_eq!(first_writer.status, WorkflowNodeStatus::Running);

        let engine = WorkflowRunEngine::new(
            repository.clone(),
            NoopExecutor,
            UuidWorkflowNodeRunIdGenerator,
            ClockAt(50),
        );
        repository
            .complete_node(
                &first_writer.id,
                Some("again".into()),
                None,
                None,
                vec![],
                /*payload_patch*/ None,
                45,
            )
            .unwrap();
        // Simulate a process stop after the child commit but before its scheduling callback.
        engine.resume(&run_id).unwrap();
        let second_writer = repository
            .list_node_runs(&run_id)
            .unwrap()
            .into_iter()
            .find(|node| node.node_id == "writer" && node.status == WorkflowNodeStatus::Running)
            .unwrap();
        assert_ne!(second_writer.scope_id, first_writer.scope_id);

        engine
            .complete_node(
                &run_id,
                &second_writer.id,
                Some("done".into()),
                None,
                None,
                vec![],
            )
            .unwrap();
        let run = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            (run.status, run.output),
            (
                WorkflowRunStatus::Succeeded,
                Some(r#"{"result":"done"}"#.into())
            )
        );
        let all_nodes = repository.list_node_runs(&run_id).unwrap();
        let loop_parent = all_nodes
            .iter()
            .find(|node| node.node_id == "loop")
            .unwrap();
        assert_eq!(
            repository.find_active_loop_round(&loop_parent.id).unwrap(),
            None
        );
        assert_eq!(
            all_nodes
                .iter()
                .filter(|node| {
                    node.node_id == "writer" && node.status == WorkflowNodeStatus::Succeeded
                })
                .count(),
            2
        );
    }

    /// A false condition on the final permitted round terminalizes the scope, parent, and run.
    #[test]
    fn loop_iteration_limit_fails_the_run() {
        let (temp, pool) = bootstrap();
        let graph = LOOP_GRAPH.replacen("\"maxIterations\":3", "\"maxIterations\":1", 1);
        let (run_id, nodes) = started_run(&temp, &pool, &graph);
        let writer = nodes.iter().find(|node| node.node_id == "writer").unwrap();
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let engine = WorkflowRunEngine::new(
            repository.clone(),
            NoopExecutor,
            UuidWorkflowNodeRunIdGenerator,
            ClockAt(50),
        );

        engine
            .complete_node(
                &run_id,
                &writer.id,
                Some("again".into()),
                None,
                None,
                vec![],
            )
            .unwrap();

        let run = SqliteWorkflowRunRepository::new(pool)
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        assert_eq!(run.status, WorkflowRunStatus::Failed);
        assert!(
            run.error
                .as_deref()
                .is_some_and(|error| error.contains("did not terminate within 1 rounds"))
        );
        let parent = repository
            .list_node_runs(&run_id)
            .unwrap()
            .into_iter()
            .find(|node| node.node_id == "loop")
            .unwrap();
        assert_eq!(parent.status, WorkflowNodeStatus::Failed);
        assert_eq!(repository.find_active_loop_round(&parent.id).unwrap(), None);
    }

    /// Cancelling a Loop run releases the active round and every child node together.
    #[test]
    fn cancelling_loop_settles_its_active_round() {
        let (temp, pool) = bootstrap();
        let (run_id, nodes) = started_run(&temp, &pool, LOOP_GRAPH);
        let parent = nodes.iter().find(|node| node.node_id == "loop").unwrap();
        let repository = SqliteWorkflowRunEngineRepository::new(pool);
        let engine = WorkflowRunEngine::new(
            repository.clone(),
            NoopExecutor,
            UuidWorkflowNodeRunIdGenerator,
            ClockAt(50),
        );

        assert_eq!(
            engine.cancel(&run_id).unwrap(),
            ora_application::CancelWorkflowRunResult::Cancelled
        );
        assert_eq!(repository.find_active_loop_round(&parent.id).unwrap(), None);
        assert!(
            repository
                .list_node_runs(&run_id)
                .unwrap()
                .iter()
                .filter(|node| node.status == WorkflowNodeStatus::Cancelled)
                .count()
                >= 2
        );
    }

    /// An engine assembled without an event bus drops every invalidation, so engines built by
    /// `new` (tests, tools) never observe events while remaining behavior-identical.
    #[test]
    fn engines_without_a_publisher_drop_invalidations() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let run_id = seeded_pending_run(&temp, &pool, CONTROL_GRAPH);
            let engine = WorkflowRunEngine::new(
                SqliteWorkflowRunEngineRepository::new(pool.clone()),
                NoopExecutor,
                SeqGen::default(),
                ClockAt(40),
            );
            engine.start(&run_id).unwrap();
            let run = SqliteWorkflowRunRepository::new(pool)
                .find_run(&run_id)
                .unwrap()
                .unwrap();
            assert_eq!(run.status, WorkflowRunStatus::Succeeded);
        });
    }

    /// Every committed state transition of a scheduling wave publishes one invalidation that
    /// carries only the run id (ADR D7): the run start, each swift completion, each started
    /// wave, and the run finish.
    #[test]
    fn scheduling_waves_publish_one_invalidation_per_committed_transition() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let run_id = seeded_pending_run(&temp, &pool, CONTROL_GRAPH);
            let published = Arc::new(RecordingInvalidations::default());
            let engine = WorkflowRunEngine::with_run_events(
                SqliteWorkflowRunEngineRepository::new(pool.clone()),
                NoopExecutor,
                SeqGen::default(),
                ClockAt(40),
                published.clone(),
            );
            engine.start(&run_id).unwrap();

            // start→output executes purely in-wave: run start, start-node completion, the
            // output wave, the output completion, and the run finish each commit one transition.
            assert_eq!(
                *published.published.lock().unwrap(),
                vec!["run-1".to_string(); 5]
            );

            let run = SqliteWorkflowRunRepository::new(pool)
                .find_run(&run_id)
                .unwrap()
                .unwrap();
            assert_eq!(run.status, WorkflowRunStatus::Succeeded);
        });
    }

    /// A duplicate or late completion report is an idempotent no-op: the repository rejects the
    /// transition and neither state nor invalidation events change.
    #[test]
    fn duplicate_completion_reports_are_idempotent_no_ops() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, TWO_AGENT_GRAPH);
            let left = node_runs
                .iter()
                .find(|node_run| node_run.node_id == "l")
                .unwrap();
            let published = Arc::new(RecordingInvalidations::default());
            let engine = WorkflowRunEngine::with_run_events(
                SqliteWorkflowRunEngineRepository::new(pool.clone()),
                NoopExecutor,
                SeqGen::default(),
                ClockAt(40),
                published.clone(),
            );
            engine
                .complete_node(
                    &run_id,
                    &left.id,
                    Some("done".to_string()),
                    None,
                    None,
                    Vec::new(),
                )
                .unwrap();
            let after_first = published.published.lock().unwrap().len();
            assert!(after_first > 0, "the committed completion publishes");

            // The duplicate report changes nothing: no transition, no event, and the sibling
            // node keeps running.
            engine
                .complete_node(
                    &run_id,
                    &left.id,
                    Some("again".to_string()),
                    None,
                    None,
                    Vec::new(),
                )
                .unwrap();
            assert_eq!(
                published.published.lock().unwrap().len(),
                after_first,
                "a rejected duplicate report must not publish"
            );
            let node_runs = SqliteWorkflowRunRepository::new(pool.clone())
                .list_node_runs(&run_id)
                .unwrap();
            let left = node_runs
                .iter()
                .find(|node_run| node_run.node_id == "l")
                .unwrap();
            let right = node_runs
                .iter()
                .find(|node_run| node_run.node_id == "r")
                .unwrap();
            assert_eq!(
                (left.status, left.output.as_deref()),
                (WorkflowNodeStatus::Succeeded, Some("done"))
            );
            assert_eq!(right.status, WorkflowNodeStatus::Running);
            let run = SqliteWorkflowRunRepository::new(pool)
                .find_run(&run_id)
                .unwrap()
                .unwrap();
            assert_eq!(run.status, WorkflowRunStatus::Running);
        });
    }

    /// Only the Agent runtime creates and binds sessions; every swift control node-run keeps
    /// `session_id` NULL while the control graph finishes synchronously.
    #[test]
    fn control_node_runs_keep_their_session_id_null() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let run_id = seeded_pending_run(&temp, &pool, CONDITION_GRAPH);
            let engine = WorkflowRunEngine::new(
                SqliteWorkflowRunEngineRepository::new(pool.clone()),
                NoopExecutor,
                SeqGen::default(),
                ClockAt(40),
            );
            engine.start(&run_id).unwrap();

            let node_runs = SqliteWorkflowRunRepository::new(pool.clone())
                .list_node_runs(&run_id)
                .unwrap();
            // start, condition, and output all ran and completed without any session binding.
            assert_eq!(node_runs.len(), 3);
            assert!(
                node_runs
                    .iter()
                    .all(|node_run| node_run.session_id.is_none())
            );
            assert!(
                node_runs
                    .iter()
                    .all(|node_run| node_run.status == WorkflowNodeStatus::Succeeded)
            );
            let run = SqliteWorkflowRunRepository::new(pool)
                .find_run(&run_id)
                .unwrap()
                .unwrap();
            assert_eq!(run.status, WorkflowRunStatus::Succeeded);
        });
    }

    /// The backend's invalidation bridge projects each engine publication onto the shared
    /// application event hub, which streams the raw contract event to subscribers.
    #[tokio::test]
    async fn invalidation_bridge_publishes_the_contract_event() {
        let hub = AppEventHub::new();
        let mut stream = hub.subscribe();
        assert_eq!(stream.recv().await.unwrap().unwrap(), AppEvent::Ready);

        let bridge = WorkflowRunInvalidations::new(hub.publisher());
        bridge.publish_run_invalidated(&WorkflowRunId::new("run-9"));

        assert_eq!(
            stream.recv().await.unwrap().unwrap(),
            AppEvent::WorkflowRunInvalidated {
                run_id: "run-9".to_string()
            }
        );
    }
}
