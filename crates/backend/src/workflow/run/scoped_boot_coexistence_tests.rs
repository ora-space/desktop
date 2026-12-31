//! V21: scoped task-verdict boot recovery coexisting with scheduled script retry backoff,
//! debug fence/replay, and pending `loopExit` cleanup.

use super::debug::{DebugSessionStopper, WorkflowDebugCoordinator};
use super::loop_exit_tests::{PendingCleanup, graph as loop_exit_graph};
use super::recovery::run_workflow_run_boot_sweep;
use super::retry_tests::{agent, graph, retry};
use super::test_fixture::{
    ClockAt, RecordingExecutor, bootstrap, run_test, seeded_pending_run, started_run_with,
};
use super::transitions::WorkflowRunTransitions;
use crate::clock::SystemClock;
use crate::error::BackendError;
use crate::git_cleanup::KeyedResourceLocks;
use ora_application::{
    ExecutionContext, LoopExitCleanup, LoopRoundExecutionState, NodeExecutor, NodeFailure,
    NodeFailureKind, UuidWorkflowNodeRunIdGenerator, WorkflowGraph, WorkflowGraphNode,
    WorkflowRunEngine, WorkflowRunEngineRepository, WorkflowRunInvalidationPublisher,
    WorkflowRunRepository, WorkflowVariablePool,
};
use ora_contracts::{CommitWorkflowDebugRequest, PublicError, WorkflowDebugPhase};
use ora_db::workflow_debug::WorkflowDebugStore;
use ora_db::{SqliteWorkflowRunEngineRepository, SqliteWorkflowRunRepository};
use ora_domain::{
    SessionId, WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunId, WorkflowRunStatus,
    WorkflowScopeId,
};
use ora_logging::with_trace_logging;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

/// No-op session stopper for debug replay on parked attempts without a live session host.
struct NoSessions;
impl DebugSessionStopper for NoSessions {
    fn stop(
        &self,
        _session_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), BackendError>> + Send + '_>> {
        Box::pin(async { Ok(()) })
    }
}

/// Unprovable session stopper that forces a `StopFailed` debug fence.
struct UnprovableStop;
impl DebugSessionStopper for UnprovableStop {
    fn stop(
        &self,
        _session_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), BackendError>> + Send + '_>> {
        Box::pin(async {
            Err(BackendError::internal(
                "stop",
                std::io::Error::other("cannot prove isolation"),
            ))
        })
    }
}

/// Minimal invalidation sink for coordinator construction in tests.
struct NoopInvalidations;
impl WorkflowRunInvalidationPublisher for NoopInvalidations {
    fn publish_run_invalidated(&self, _run_id: &WorkflowRunId) {}
    fn publish_run_ended(&self, _ended: &ora_application::WorkflowRunEnded) {}
}

/// Records every `cleanup_loop_exit` invocation during boot reconcile while keeping cleanup pending.
#[derive(Clone, Default)]
struct RecordingPendingCleanup {
    cleanups: Arc<Mutex<Vec<(WorkflowNodeRunId, WorkflowScopeId)>>>,
}

impl NodeExecutor for RecordingPendingCleanup {
    fn dispatch(
        &self,
        _: &WorkflowNodeRunId,
        _: &WorkflowGraphNode,
        _: &WorkflowGraph,
        _: &ExecutionContext,
        _: &WorkflowScopeId,
        _: &WorkflowVariablePool,
    ) {
    }

    fn cleanup_loop_exit(
        &self,
        _: &ExecutionContext,
        parent: &WorkflowNodeRunId,
        scope: &WorkflowScopeId,
    ) -> LoopExitCleanup {
        self.cleanups
            .lock()
            .unwrap()
            .push((parent.clone(), scope.clone()));
        LoopExitCleanup::Pending
    }
}

/// Builds a failed task-verdict park payload with candidate output and file changes.
fn failed_park_payload(output: &str, file_changes: Value) -> Value {
    json!({
        "taskVerdict": {"status": "failed", "reason": "criteria unmet"},
        "blockedOutcome": {
            "output": output,
            "outputContractSatisfied": true,
            "stopReason": "end_turn",
            "fileChanges": file_changes
        }
    })
}

/// Builds a foreach or while graph containing a verdict-blocked `worker` and optional parallel
/// retryable script sibling `s1` or agent sibling `sibling`.
fn scoped_coexistence_graph(is_while: bool, with_script: bool, with_agent_sibling: bool) -> String {
    let mut worker = agent("worker", retry(false, 0, 0));
    worker["parentId"] = json!("container");
    worker["data"]["agentConfig"]["schemaVersion"] = json!(8);
    worker["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "old"});

    let mut nodes = vec![json!({"id": "start", "data": {"kind": "start"}})];
    let mut edges = vec![("start", "container"), ("container", "out")];

    if is_while {
        worker["data"]["containerId"] = json!("container");
        nodes.push(json!({"id": "container", "data": {"kind": "loop", "loopConfig": {
            "maxIterations": 3,
            "maxIterationsBehavior": "fail",
            "variables": [{"name": "draft", "valueType": "string",
                "initial": {"kind": "constant", "value": "seed"}, "feedback": ["worker", "output"]}],
            "until": {"logic": "and", "conditions": [
                {"variableSelector": ["worker", "output"], "operator": "equals", "value": "done"}
            ]},
            "outputs": [{"name": "result", "variableSelector": ["worker", "output"]}]
        }}}));
        nodes.push(json!({"id": "entry", "parentId": "container", "data": {"kind": "start", "containerId": "container"}}));
        edges.push(("entry", "worker"));
        if with_script {
            nodes.push(json!({
                "id": "s1",
                "parentId": "container",
                "data": {
                    "kind": "script",
                    "containerId": "container",
                    "scriptConfig": {
                        "runtime": "javascript",
                        "source": {"kind": "inline", "code": "function main() { return { ok: true }; }"},
                        "outputs": [{"name": "ok", "valueType": "boolean"}],
                        "timeoutMs": 5000,
                        "retry": {"enabled": true, "maxRetries": 2, "initialDelaySeconds": 1}
                    }
                }
            }));
            edges.push(("entry", "s1"));
        }
        if with_agent_sibling {
            let mut sibling = agent("sibling", retry(false, 0, 0));
            sibling["parentId"] = json!("container");
            sibling["data"]["containerId"] = json!("container");
            nodes.push(sibling);
            edges.push(("entry", "sibling"));
        }
        nodes.push(worker);
        nodes.push(json!({"id": "out", "data": {"kind": "output", "outputs": [
            {"name": "result", "variableSelector": ["container", "result"]}
        ]}}));
    } else {
        nodes[0]["data"]["inputVariables"] =
            json!([{"name": "items", "valueType": "array[string]"}]);
        nodes.push(
            json!({"id": "container", "data": {"kind": "iteration", "iterationConfig": {
                "iteratorSelector": ["start", "items"],
                "collectSelector": ["worker", "output"],
                "errorStrategy": "continue",
                "maxIterations": 10
            }}}),
        );
        edges.push(("container", "worker"));
        if with_script {
            nodes.push(json!({
                "id": "s1",
                "parentId": "container",
                "data": {
                    "kind": "script",
                    "scriptConfig": {
                        "runtime": "javascript",
                        "source": {"kind": "inline", "code": "function main() { return { ok: true }; }"},
                        "outputs": [{"name": "ok", "valueType": "boolean"}],
                        "timeoutMs": 5000,
                        "retry": {"enabled": true, "maxRetries": 2, "initialDelaySeconds": 1}
                    }
                }
            }));
            edges.push(("container", "s1"));
        }
        if with_agent_sibling {
            let mut sibling = agent("sibling", retry(false, 0, 0));
            sibling["parentId"] = json!("container");
            nodes.push(sibling);
            edges.push(("container", "sibling"));
        }
        nodes.push(worker);
        nodes.push(json!({"id": "out", "data": {"kind": "output", "outputs": [
            {"name": "collected", "variableSelector": ["container", "output"]}
        ]}}));
    }

    let mut doc: Value = serde_json::from_str(&graph(nodes, &edges)).unwrap();
    if is_while {
        doc["schemaVersion"] = json!(2);
    }
    doc.to_string()
}

/// V21 (script backoff): a parked scoped verdict coexisting with a scheduled script retry wait
/// survives boot sweep + reconcile in both `foreach` and `while`; reconcile wakes the due script
/// retry without re-dispatching the parked verdict, and both settle cleanly afterwards.
#[test]
fn scoped_parked_verdict_coexists_with_scheduled_script_retry_across_boot_sweep() {
    run_test(async {
        for is_while in [false, true] {
            let (temp, pool) = bootstrap();
            let raw = scoped_coexistence_graph(
                is_while, /*with_script*/ true, /*with_agent_sibling*/ false,
            );
            let run_id = seeded_pending_run(&temp, &pool, &raw);
            let repo = SqliteWorkflowRunEngineRepository::new(pool.clone());
            if !is_while {
                repo.update_run_input(
                    &run_id,
                    Some("kickoff".into()),
                    BTreeMap::from([("items".into(), json!(["i0"]))]),
                    35,
                )
                .unwrap();
            }
            let executor = RecordingExecutor::default();
            let engine = Arc::new(WorkflowRunEngine::new(
                repo.clone(),
                executor.clone(),
                UuidWorkflowNodeRunIdGenerator::new(),
                SystemClock,
            ));
            engine.start(&run_id).unwrap();

            let rows = repo.list_node_runs(&run_id).unwrap();
            let worker = rows
                .iter()
                .find(|row| row.node_id == "worker" && row.status == WorkflowNodeStatus::Running)
                .expect("initial worker attempt")
                .clone();
            let script = rows
                .iter()
                .find(|row| row.node_id == "s1" && row.status == WorkflowNodeStatus::Running)
                .expect("initial script attempt")
                .clone();

            repo.park_node_run(&worker.id, &failed_park_payload("cand", json!([])), 50)
                .unwrap();
            engine
                .fail_node(
                    &run_id,
                    &script.id,
                    NodeFailure::new(NodeFailureKind::ScriptNonZeroExit, "transient exit 1"),
                )
                .unwrap();

            let waiting_script = repo
                .list_node_runs(&run_id)
                .unwrap()
                .into_iter()
                .find(|row| row.node_id == "s1" && row.status == WorkflowNodeStatus::Running)
                .expect("scheduled script retry");
            assert!(waiting_script.started_at.is_none());

            // Backdate the waiting row and its deadline so boot reconcile wakes it immediately.
            let conn = rusqlite::Connection::open(temp.path().join("repository.sqlite3")).unwrap();
            let mut wait_payload: Value =
                serde_json::from_str(waiting_script.payload.as_deref().unwrap()).unwrap();
            let scheduled_at = 1_i64;
            wait_payload["retry_wait"]["scheduled_at"] = json!(scheduled_at);
            wait_payload["retry_wait"]["due_at"] =
                json!(scheduled_at + wait_payload["retry_wait"]["delay_ms"].as_i64().unwrap());
            conn.execute(
                "UPDATE workflow_node_runs SET payload = ?1, created_at = ?2, updated_at = ?2
                 WHERE id = ?3",
                rusqlite::params![
                    wait_payload.to_string(),
                    scheduled_at,
                    waiting_script.id.as_ref()
                ],
            )
            .unwrap();

            // Simulate process restart: fresh engine + executor + boot sweep.
            let recovered_executor = RecordingExecutor::default();
            let recovered_engine = Arc::new(WorkflowRunEngine::new(
                repo.clone(),
                recovered_executor.clone(),
                UuidWorkflowNodeRunIdGenerator::new(),
                SystemClock,
            ));
            run_workflow_run_boot_sweep(
                &pool,
                &recovered_engine,
                &KeyedResourceLocks::new(),
                SystemClock,
            );

            let run = SqliteWorkflowRunRepository::new(pool.clone())
                .find_run(&run_id)
                .unwrap()
                .unwrap();
            assert_eq!(run.status, WorkflowRunStatus::Running);

            let worker_after = repo.find_node_run_by_id(&worker.id).unwrap().unwrap();
            assert_eq!(worker_after.status, WorkflowNodeStatus::Pending);
            assert_eq!(worker_after.scope_id, worker.scope_id);
            assert_eq!(worker_after.iteration, worker.iteration);

            // Reconcile woke only the due script retry and did not re-dispatch the parked worker.
            let recovered_dispatches = recovered_executor.dispatches.lock().unwrap().clone();
            assert_eq!(recovered_dispatches, vec!["s1".to_string()]);

            // Complete the woken script retry, then manually retry `worker` to finish the run.
            recovered_engine
                .complete_node(
                    &run_id,
                    &waiting_script.id,
                    Some("ok".into()),
                    None,
                    None,
                    vec![],
                )
                .unwrap();
            let retry_id = WorkflowNodeRunId::new(format!("v21-retry-{is_while}"));
            let replacement = repo
                .retry_blocked_agent(&run_id, &worker.id, &retry_id, None, 100)
                .unwrap()
                .expect("parked worker remains retryable after boot recovery");
            assert_eq!(replacement.scope_id, worker.scope_id);
            assert_eq!(replacement.iteration, worker.iteration);
            recovered_engine
                .dispatch_blocked_retry(&run_id, &replacement)
                .unwrap();
            recovered_engine
                .complete_node(
                    &run_id,
                    &replacement.id,
                    Some("done".into()),
                    None,
                    None,
                    vec![],
                )
                .unwrap();

            let finished = SqliteWorkflowRunRepository::new(pool.clone())
                .find_run(&run_id)
                .unwrap()
                .unwrap();
            assert_eq!(finished.status, WorkflowRunStatus::Succeeded);
        }
    });
}

/// Records the exact scoped `WorkflowVariablePool` passed by the engine on dispatch.
fn record_scoped_dispatch(
    executor: &RecordingExecutor,
    store: &WorkflowDebugStore,
    run_id: &WorkflowRunId,
    worker: &ora_domain::WorkflowNodeRun,
) {
    let record = executor
        .records()
        .into_iter()
        .find(|record| record.node_run_id == worker.id.as_ref())
        .expect("recorded worker dispatch");
    assert!(
        store
            .record_agent_dispatch(
                run_id.as_ref(),
                worker.id.as_ref(),
                &json!({"variablePool": record.variable_pool}),
            )
            .unwrap()
    );
}

/// V21 (debug fence & replay): a parked scoped verdict survives restart and can be replayed via
/// debug revision without recording failure history, while a `StopFailed` debug fence remains
/// closed across restart without dispatching past the fence.
#[test]
fn scoped_parked_verdict_with_debug_fence_and_replay_survives_restart() {
    run_test(async {
        for is_while in [false, true] {
            // Part A: restart while parked, then apply debug replay revising `failureBlock`.
            let (temp, pool) = bootstrap();
            let raw = scoped_coexistence_graph(
                is_while, /*with_script*/ false, /*with_agent_sibling*/ false,
            );
            let run_id = seeded_pending_run(&temp, &pool, &raw);
            let repo = SqliteWorkflowRunEngineRepository::new(pool.clone());
            if !is_while {
                repo.update_run_input(
                    &run_id,
                    Some("kickoff".into()),
                    BTreeMap::from([("items".into(), json!(["i0"]))]),
                    35,
                )
                .unwrap();
            }
            let executor = RecordingExecutor::default();
            let engine = Arc::new(WorkflowRunEngine::new(
                repo.clone(),
                executor.clone(),
                UuidWorkflowNodeRunIdGenerator::new(),
                SystemClock,
            ));
            engine.start(&run_id).unwrap();

            let worker = repo
                .list_node_runs(&run_id)
                .unwrap()
                .into_iter()
                .find(|row| row.node_id == "worker")
                .expect("worker attempt");
            let store = WorkflowDebugStore::new(pool.clone());
            record_scoped_dispatch(&executor, &store, &run_id, &worker);
            repo.park_node_run(&worker.id, &failed_park_payload("cand", json!([])), 50)
                .unwrap();

            // Restart before debug replay: boot sweep preserves parked worker with zero dispatches.
            let recovered_executor = RecordingExecutor::default();
            let recovered_engine = Arc::new(WorkflowRunEngine::new(
                repo.clone(),
                recovered_executor.clone(),
                UuidWorkflowNodeRunIdGenerator::new(),
                SystemClock,
            ));
            let locks = KeyedResourceLocks::new();
            run_workflow_run_boot_sweep(&pool, &recovered_engine, &locks, SystemClock);
            assert!(recovered_executor.dispatches.lock().unwrap().is_empty());

            let transitions = Arc::new(WorkflowRunTransitions::new(
                pool.clone(),
                Arc::new(NoopInvalidations),
                locks.clone(),
            ));
            let coordinator = WorkflowDebugCoordinator::new(
                pool.clone(),
                locks.clone(),
                Arc::new(NoSessions),
                recovered_engine.clone(),
                transitions,
                SystemClock,
            )
            .with_skills_root(temp.path().join("skills"));

            let preview = coordinator
                .preview(
                    serde_json::from_value(json!({
                        "runId": run_id.as_ref(),
                        "nodeRunId": worker.id.as_ref(),
                        "baseRevision": 0,
                        "patch": [{"op": "replace", "path": "/agentConfig/failureBlock/criteria", "value": "new"}]
                    }))
                    .unwrap(),
                )
                .unwrap();
            let committed = coordinator
                .commit(CommitWorkflowDebugRequest {
                    run_id: run_id.as_ref().to_string(),
                    preview_id: preview.preview_id,
                    request_id: format!("v21-replay-{is_while}"),
                })
                .await
                .unwrap();
            assert_eq!(committed.phase, WorkflowDebugPhase::Applied { revision: 1 });

            let replacement = repo
                .list_node_runs(&run_id)
                .unwrap()
                .into_iter()
                .find(|row| row.node_id == "worker" && row.status == WorkflowNodeStatus::Running)
                .expect("debug replacement worker");
            assert_ne!(replacement.id, worker.id);
            assert_eq!(replacement.scope_id, worker.scope_id);
            assert_eq!(replacement.iteration, worker.iteration);
            assert_eq!(
                recovered_executor.dispatches.lock().unwrap().as_slice(),
                &["worker".to_string()]
            );
            assert!(repo.find_node_run_by_id(&worker.id).unwrap().is_none());
            assert!(
                repo.find_last_failed_attempt(
                    &run_id,
                    "worker",
                    replacement.iteration,
                    &replacement.scope_id
                )
                .unwrap()
                .is_none()
            );
            let revised = store
                .revised_graph(run_id.as_ref(), replacement.id.as_ref())
                .unwrap()
                .expect("revised graph recorded");
            assert_eq!(
                revised
                    .execution_node("worker")
                    .unwrap()
                    .agent_config
                    .as_ref()
                    .unwrap()
                    .failure_block_criteria
                    .as_deref(),
                Some("new")
            );

            // Part B: `StopFailed` debug fence coexisting with a parked scoped verdict stays
            // closed across restart (stopping an in-scope Running sibling fails to prove exit).
            let (temp_b, pool_b) = bootstrap();
            let raw_b = scoped_coexistence_graph(
                is_while, /*with_script*/ false, /*with_agent_sibling*/ true,
            );
            let run_b = seeded_pending_run(&temp_b, &pool_b, &raw_b);
            let repo_b = SqliteWorkflowRunEngineRepository::new(pool_b.clone());
            if !is_while {
                repo_b
                    .update_run_input(
                        &run_b,
                        Some("kickoff".into()),
                        BTreeMap::from([("items".into(), json!(["i0"]))]),
                        35,
                    )
                    .unwrap();
            }
            let exec_b = RecordingExecutor::default();
            let engine_b = Arc::new(WorkflowRunEngine::new(
                repo_b.clone(),
                exec_b.clone(),
                UuidWorkflowNodeRunIdGenerator::new(),
                SystemClock,
            ));
            engine_b.start(&run_b).unwrap();
            let rows_b = repo_b.list_node_runs(&run_b).unwrap();
            let container_b = rows_b
                .iter()
                .find(|row| row.node_id == "container")
                .expect("container_b attempt");
            let worker_b = rows_b
                .iter()
                .find(|row| row.node_id == "worker")
                .expect("worker_b attempt");
            let sibling_b = rows_b
                .iter()
                .find(|row| row.node_id == "sibling")
                .expect("sibling_b attempt");
            repo_b
                .bind_node_run_session(&sibling_b.id, &SessionId::new("sess-fence"), 45)
                .unwrap();
            let store_b = WorkflowDebugStore::new(pool_b.clone());
            record_scoped_dispatch(&exec_b, &store_b, &run_b, worker_b);
            repo_b
                .park_node_run(&worker_b.id, &failed_park_payload("cand-b", json!([])), 50)
                .unwrap();

            let locks_b = KeyedResourceLocks::new();
            let transitions_b = Arc::new(WorkflowRunTransitions::new(
                pool_b.clone(),
                Arc::new(NoopInvalidations),
                locks_b.clone(),
            ));
            let coord_b = WorkflowDebugCoordinator::new(
                pool_b.clone(),
                locks_b.clone(),
                Arc::new(UnprovableStop),
                engine_b.clone(),
                transitions_b.clone(),
                SystemClock,
            )
            .with_skills_root(temp_b.path().join("skills"));
            let patch_b = if is_while {
                json!([{"op": "replace", "path": "/loopConfig/maxIterations", "value": 4}])
            } else {
                json!([{"op": "replace", "path": "/iterationConfig/errorStrategy", "value": "fail"}])
            };
            let preview_b = coord_b
                .preview(
                    serde_json::from_value(json!({
                        "runId": run_b.as_ref(),
                        "nodeRunId": container_b.id.as_ref(),
                        "baseRevision": 0,
                        "patch": patch_b
                    }))
                    .unwrap(),
                )
                .unwrap();
            assert!(preview_b.impact.stop.contains(&sibling_b.id.to_string()));
            let stop_failed = coord_b
                .commit(CommitWorkflowDebugRequest {
                    run_id: run_b.as_ref().to_string(),
                    preview_id: preview_b.preview_id,
                    request_id: format!("v21-fence-{is_while}"),
                })
                .await
                .unwrap();
            assert!(matches!(
                stop_failed.phase,
                WorkflowDebugPhase::StopFailed { .. }
            ));

            // Restart after StopFailed: boot sweep does not clear the fence or dispatch work.
            let reboot_exec = RecordingExecutor::default();
            let reboot_engine = Arc::new(WorkflowRunEngine::new(
                repo_b.clone(),
                reboot_exec.clone(),
                UuidWorkflowNodeRunIdGenerator::new(),
                SystemClock,
            ));
            run_workflow_run_boot_sweep(&pool_b, &reboot_engine, &locks_b, SystemClock);
            assert!(reboot_exec.dispatches.lock().unwrap().is_empty());
            // The parked verdict keeps its position under the fence instead of being settled.
            let worker_after = repo_b.find_node_run_by_id(&worker_b.id).unwrap().unwrap();
            assert_eq!(worker_after.status, WorkflowNodeStatus::Pending);
            let run_after = SqliteWorkflowRunRepository::new(pool_b.clone())
                .find_run(&run_b)
                .unwrap()
                .unwrap();
            assert_eq!(run_after.status, WorkflowRunStatus::Running);

            let reboot_coord = WorkflowDebugCoordinator::new(
                pool_b.clone(),
                locks_b,
                Arc::new(NoSessions),
                reboot_engine,
                transitions_b,
                SystemClock,
            )
            .with_skills_root(temp_b.path().join("skills"));
            let preview_after_reboot = reboot_coord.preview(
                serde_json::from_value(json!({
                    "runId": run_b.as_ref(),
                    "nodeRunId": worker_b.id.as_ref(),
                    "baseRevision": 0,
                    "patch": [{"op": "replace", "path": "/agentConfig/failureBlock/criteria", "value": "retry"}]
                }))
                .unwrap(),
            );
            assert!(
                matches!(
                    preview_after_reboot
                        .as_ref()
                        .err()
                        .map(BackendError::public_error),
                    Some(PublicError::WorkflowDebugOperationActive(_))
                ),
                "StopFailed debug fence must stay closed after restart"
            );
        }
    });
}

/// V21 (pending `loopExit`): a while round with a parked verdict cancelled by `loopExit`
/// survives repeated boot sweeps + resumes before cleanup acknowledgement, preserving frozen exit
/// outputs and candidate file evidence until `finish_loop_exit` completes.
#[test]
fn while_parked_verdict_with_pending_loop_exit_recovers_after_restart() {
    with_trace_logging(|| {
        let mut doc: Value = serde_json::from_str(&loop_exit_graph(/*parallel*/ true)).unwrap();
        let slow_node = doc["nodes"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|node| node["id"] == "slow")
            .unwrap();
        slow_node["data"]["agentConfig"]["schemaVersion"] = json!(8);
        slow_node["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "checks pass"});

        let (temp, pool) = bootstrap();
        let (id, nodes, engine) = started_run_with(&temp, &pool, &doc.to_string(), PendingCleanup);
        let writer = nodes.iter().find(|node| node.node_id == "writer").unwrap();
        let slow = nodes.iter().find(|node| node.node_id == "slow").unwrap();
        let parent = nodes.iter().find(|node| node.node_id == "loop").unwrap();
        let repo = SqliteWorkflowRunEngineRepository::new(pool.clone());

        let evidence = json!([{"path": "slow_v21.rs", "additions": 4, "deletions": 1}]);
        repo.park_node_run(
            &slow.id,
            &failed_park_payload("cand-slow", evidence.clone()),
            50,
        )
        .unwrap();

        // `writer` reaches `loopExit` while `slow` is parked -> cancels `slow` and freezes output.
        engine
            .complete_node(&id, &writer.id, Some("done".into()), None, None, vec![])
            .unwrap();
        let scope = repo.find_active_loop_round(&parent.id).unwrap().unwrap();

        // Simulate repeated restarts via production boot sweep + reconcile before cleanup ack.
        for ts in [65, 70] {
            let cleanup_exec = RecordingPendingCleanup::default();
            let recovered = Arc::new(WorkflowRunEngine::new(
                repo.clone(),
                cleanup_exec.clone(),
                UuidWorkflowNodeRunIdGenerator::new(),
                SystemClock,
            ));
            run_workflow_run_boot_sweep(&pool, &recovered, &KeyedResourceLocks::new(), SystemClock);
            assert_eq!(
                cleanup_exec.cleanups.lock().unwrap().as_slice(),
                &[(parent.id.clone(), scope.id.clone())],
                "boot reconcile must re-request loopExit cleanup for the frozen scope"
            );

            let run = SqliteWorkflowRunRepository::new(pool.clone())
                .find_run(&id)
                .unwrap()
                .unwrap();
            assert_eq!(run.status, WorkflowRunStatus::Running);
            let slow_after = repo.find_node_run_by_id(&slow.id).unwrap().unwrap();
            assert_eq!(slow_after.status, WorkflowNodeStatus::Cancelled);
            let slow_payload: Value =
                serde_json::from_str(slow_after.payload.as_deref().unwrap()).unwrap();
            assert_eq!(slow_payload["file_changes"], evidence);
            assert!(
                repo.retry_blocked_agent(
                    &id,
                    &slow.id,
                    &WorkflowNodeRunId::new(format!("stale-{ts}")),
                    None,
                    ts + 1
                )
                .unwrap()
                .is_none()
            );
            let active_scope = repo.find_active_loop_round(&parent.id).unwrap().unwrap();
            assert_eq!(active_scope.id, scope.id);
            let round_state: LoopRoundExecutionState =
                serde_json::from_str(&active_scope.state).unwrap();
            let exit_state = round_state.exit.expect("frozen loop exit preserved");
            assert_eq!(
                exit_state.result,
                Ok(BTreeMap::from([("result".to_string(), json!("done"))]))
            );
            assert_eq!(exit_state.cleanup_result, None);
            assert!(
                !repo
                    .list_node_runs(&id)
                    .unwrap()
                    .iter()
                    .any(|node| node.node_id == "out")
            );
        }

        let final_engine = WorkflowRunEngine::new(
            repo.clone(),
            PendingCleanup,
            UuidWorkflowNodeRunIdGenerator,
            ClockAt(80),
        );
        final_engine
            .finish_loop_exit(&id, &parent.id, &scope.id, Ok(()))
            .unwrap();
        let run = SqliteWorkflowRunRepository::new(pool)
            .find_run(&id)
            .unwrap()
            .unwrap();
        assert_eq!(
            (run.status, run.output),
            (
                WorkflowRunStatus::Succeeded,
                Some(r#"{"result":"done"}"#.into())
            )
        );
        let loop_done = repo.find_node_run_by_id(&parent.id).unwrap().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(loop_done.payload.as_deref().unwrap()).unwrap()["stop_reason"],
            "loop_exit"
        );
    });
}
