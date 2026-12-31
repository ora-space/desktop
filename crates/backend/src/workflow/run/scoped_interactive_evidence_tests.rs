//! Direct combination evidence for scoped interactive Agent obligations
//! (V05–V08, V15–V17, V19–V20, V22–V23).

use super::completion_snapshot::{
    CompletionMeta, CompletionPolicy, CompletionSnapshot, TurnKey, TurnOrigin,
    completion_payload_with_meta,
};
use super::interactive::{CompletionApproval, admit_human_stop, prepare_completion};
use super::loop_exit_tests::{PendingCleanup, graph as loop_exit_graph};
use super::recovery::{stable_waiting_nodes, sweep_one_run};
use super::retry_tests::{Harness, agent, graph, retry};
use super::test_fixture::{ClockAt, bootstrap, started_run_with};
use crate::git_cleanup::KeyedResourceLocks;
use ora_application::{
    LoopRoundExecutionState, NodeFailure, NodeFailureKind, SessionRepository,
    UuidWorkflowNodeRunIdGenerator, WorkflowGraph, WorkflowRunEngine, WorkflowRunEngineRepository,
    WorkflowRunPayload, WorkflowRunRepository,
};
use ora_db::{
    RepositoryPool, SqliteSessionRepository, SqliteWorkflowRunEngineRepository,
    SqliteWorkflowRunRepository,
};
use ora_domain::{
    AgentRef, AuditFields, HistoryState, Session, SessionHostCapabilities, SessionId,
    SessionMcpSelection, SessionStatus, WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRun,
    WorkflowRunId, WorkflowRunStatus,
};
use ora_logging::with_trace_logging;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Opens a direct SQLite connection to a harness database for fault-injection assertions.
fn open_db(h: &Harness) -> rusqlite::Connection {
    rusqlite::Connection::open(h.temp.path().join("repository.sqlite3")).unwrap()
}

/// Reads the current persisted `WorkflowRun` row for a harness.
fn current_run(h: &Harness) -> WorkflowRun {
    SqliteWorkflowRunRepository::new(h.pool.clone())
        .find_run(&h.run_id)
        .unwrap()
        .unwrap()
}

/// Builds a v9 `foreach` interactive graph (`prep -> worker` or `worker` + optional `sibling`).
fn foreach_interactive_graph(error_strategy: &str, with_prep: bool, with_sibling: bool) -> String {
    let mut worker = agent("worker", retry(false, 0, 0));
    worker["parentId"] = json!("container");
    worker["data"]["agentConfig"]["schemaVersion"] = json!(9);
    worker["data"]["agentConfig"]["interactive"] = json!(true);
    worker["data"]["agentConfig"]["completionSignal"] = json!("agent");
    worker["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "checks pass"});

    let mut nodes = vec![
        json!({"id": "start", "data": {"kind": "start", "inputVariables": [
            {"name": "items", "valueType": "array[string]"}
        ]}}),
        json!({"id": "container", "data": {"kind": "iteration", "iterationConfig": {
            "iteratorSelector": ["start", "items"],
            "collectSelector": ["worker", "output"],
            "errorStrategy": error_strategy,
            "maxIterations": 10
        }}}),
    ];
    let mut edges = vec![("start", "container"), ("container", "out")];
    if with_prep {
        let mut prep = agent("prep", retry(false, 0, 0));
        prep["parentId"] = json!("container");
        nodes.push(prep);
        edges.push(("container", "prep"));
        edges.push(("prep", "worker"));
    } else {
        edges.push(("container", "worker"));
    }
    if with_sibling {
        let mut sibling = agent("sibling", retry(false, 0, 0));
        sibling["parentId"] = json!("container");
        nodes.push(sibling);
        edges.push(("container", "sibling"));
    }
    nodes.push(worker);
    nodes.push(json!({"id": "out", "data": {"kind": "output", "outputs": [
        {"name": "collected", "variableSelector": ["container", "output"]}
    ]}}));
    graph(nodes, &edges)
}

/// Builds a v9 `while` interactive graph with `feedback`, `until`, `outputs`, and optional sibling.
fn while_interactive_graph(with_sibling: bool) -> String {
    let mut worker = agent("worker", retry(false, 0, 0));
    worker["parentId"] = json!("container");
    worker["data"]["containerId"] = json!("container");
    worker["data"]["agentConfig"]["schemaVersion"] = json!(9);
    worker["data"]["agentConfig"]["interactive"] = json!(true);
    worker["data"]["agentConfig"]["completionSignal"] = json!("agent");
    worker["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "checks pass"});

    let mut nodes = vec![
        json!({"id": "start", "data": {"kind": "start"}}),
        json!({"id": "container", "data": {"kind": "loop", "loopConfig": {
            "maxIterations": 3,
            "maxIterationsBehavior": "fail",
            "variables": [{
                "name": "draft",
                "valueType": "string",
                "initial": {"kind": "constant", "value": "seed"},
                "feedback": ["worker", "output"]
            }],
            "until": {"logic": "and", "conditions": [
                {"variableSelector": ["worker", "output"], "operator": "equals", "value": "done"}
            ]},
            "outputs": [{"name": "result", "variableSelector": ["worker", "output"]}]
        }}}),
        json!({"id": "entry", "parentId": "container", "data": {"kind": "start", "containerId": "container"}}),
    ];
    let mut edges = vec![
        ("start", "container"),
        ("container", "out"),
        ("entry", "worker"),
    ];
    if with_sibling {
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
    let mut doc: Value = serde_json::from_str(&graph(nodes, &edges)).unwrap();
    doc["schemaVersion"] = json!(2);
    doc.to_string()
}

/// Starts a `foreach` harness with the provided string items.
fn start_foreach(graph_json: &str, items: &[&str]) -> Harness {
    let h = Harness::pending(graph_json);
    h.repository()
        .update_run_input(
            &h.run_id,
            Some("kickoff".to_string()),
            BTreeMap::from([("items".to_string(), json!(items))]),
            35,
        )
        .unwrap();
    h.engine.start(&h.run_id).unwrap();
    h
}

/// Creates a live session with completion + verdict capabilities and binds it to `node_run_id`.
fn bind_session(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
    node_run_id: &WorkflowNodeRunId,
    session_id: &str,
) {
    let repo = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let workspace_id = repo
        .find_execution_context(run_id)
        .unwrap()
        .unwrap()
        .workspace
        .id;
    let caps = SessionHostCapabilities::WorkflowCompletion
        .union(SessionHostCapabilities::WorkflowTaskVerdict);
    let session = Session {
        id: SessionId::new(session_id),
        workspace_id,
        agent_ref: AgentRef::parse("claude").unwrap(),
        agent_session_id: session_id.to_owned(),
        title: None,
        status: SessionStatus::Running,
        history_state: HistoryState::Writable,
        mcp_selection: SessionMcpSelection::Automatic,
        host_capabilities: caps,
        lineage: None,
        entry_id: None,
        edited_from_id: None,
        branch_number: None,
        edit_accepted: None,
        manual_title: None,
        audit_fields: AuditFields::new(100, 100, false),
    };
    SqliteSessionRepository::new(pool.clone())
        .create_session(session)
        .unwrap();
    repo.bind_node_run_session(node_run_id, &SessionId::new(session_id), 100)
        .unwrap();
}

/// Builds a valid parked interactive completion snapshot (with optional `file_changes`).
fn park_snapshot(file_changes: Option<Value>) -> Value {
    let snapshot = CompletionSnapshot {
        user_seq: Some(1),
        turn_key: Some(TurnKey {
            user_seq: 1,
            ended_seq: 2,
        }),
        stop_reason: Some("end_turn".to_string()),
        turn_origin: Some(TurnOrigin::Human),
        stop_cause: None,
        park_kind: None,
        blockers: Vec::new(),
        warnings: Vec::new(),
        output_digest: Some("digest-1".to_string()),
        provisional: false,
    };
    let meta = CompletionMeta {
        policy: CompletionPolicy::Agent,
        ..CompletionMeta::default()
    };
    let mut payload = completion_payload_with_meta(&snapshot, &meta);
    if let Some(changes) = file_changes {
        payload["file_changes"] = changes;
    }
    payload
}

/// V05, V07, V08: `foreach` multi-item interactive completion keeps independent sessions per item,
/// preserves completed item prefixes, does not prematurely settle the ledger or downstream while
/// waiting, rejects stale completed-item actions, and collects all outputs once.
#[test]
fn foreach_multi_item_interactive_completion_isolates_sessions_and_collects_once() {
    let raw = foreach_interactive_graph("continue", true, false);
    let h = start_foreach(&raw, &["item-a", "item-b"]);
    let repo = h.repository();
    let run_locks = Arc::new(KeyedResourceLocks::new());

    // Item 0: prep succeeds -> worker dispatches and parks Pending.
    let prep0 = h.running("prep");
    assert_eq!(prep0.iteration, Some(0));
    h.engine
        .complete_node(
            &h.run_id,
            &prep0.id,
            Some("prep-0".into()),
            None,
            None,
            vec![],
        )
        .unwrap();
    let worker0 = h.running("worker");
    assert_eq!(worker0.iteration, Some(0));
    bind_session(&h.pool, &h.run_id, &worker0.id, "sess-foreach-item-0");
    repo.park_node_run(&worker0.id, &park_snapshot(None), 110)
        .unwrap();

    // While item 0 is parked, container stays Running, ledger is empty, and `out` is not dispatched.
    let run_waiting = current_run(&h);
    assert_eq!(run_waiting.status, WorkflowRunStatus::Running);
    assert!(repo.active_interactive_position(&worker0.id).unwrap());
    let payload_waiting: WorkflowRunPayload =
        serde_json::from_str(run_waiting.payload.as_deref().unwrap()).unwrap();
    assert!(payload_waiting.iteration_ledger("container").is_none());
    assert!(
        !repo
            .list_node_runs(&h.run_id)
            .unwrap()
            .iter()
            .any(|node| node.node_id == "out")
    );

    // Complete item 0 -> ledger records item 0 once, item 1 prep dispatches.
    h.engine
        .complete_node(
            &h.run_id,
            &worker0.id,
            Some("res-0".into()),
            None,
            None,
            vec![],
        )
        .unwrap();
    let prep1 = h.running("prep");
    assert_eq!(prep1.iteration, Some(1));
    h.engine
        .complete_node(
            &h.run_id,
            &prep1.id,
            Some("prep-1".into()),
            None,
            None,
            vec![],
        )
        .unwrap();
    let worker1 = h.running("worker");
    assert_eq!(worker1.iteration, Some(1));
    assert_ne!(worker0.id, worker1.id);
    bind_session(&h.pool, &h.run_id, &worker1.id, "sess-foreach-item-1");

    // Stale item 0 is rejected by every position guard, prepare_completion, and stop admission.
    assert!(!repo.active_execution_position(&worker0.id).unwrap());
    assert!(!repo.active_interactive_position(&worker0.id).unwrap());
    assert!(!repo.active_stop_position(&worker0.id).unwrap());
    assert!(
        prepare_completion(
            &h.pool,
            h.temp.path(),
            h.temp.path(),
            h.temp.path(),
            &h.run_id,
            ("worker", &worker0.id),
            CompletionApproval::PLAIN,
        )
        .is_err()
    );
    assert!(
        admit_human_stop(
            &h.pool,
            &run_locks,
            "sess-foreach-item-0",
            Some(worker0.id.as_ref())
        )
        .is_err()
    );

    // Complete item 1 -> container settles and collects both outputs once.
    repo.park_node_run(&worker1.id, &park_snapshot(None), 120)
        .unwrap();
    h.engine
        .complete_node(
            &h.run_id,
            &worker1.id,
            Some("res-1".into()),
            None,
            None,
            vec![],
        )
        .unwrap();
    let run = current_run(&h);
    assert_eq!(run.status, WorkflowRunStatus::Succeeded);
    assert_eq!(
        run.output.as_deref(),
        Some(r#"{"collected":["res-0","res-1"]}"#)
    );
    let final_payload: WorkflowRunPayload =
        serde_json::from_str(run.payload.as_deref().unwrap()).unwrap();
    assert_eq!(
        final_payload.iteration_ledger("container").unwrap().len(),
        2
    );
}

/// V06, V07, V08: `while` multi-round interactive completion keeps per-round `scope_id` and
/// `Session` isolated, propagates `feedback` only after round settlement, rejects stale round-0
/// operations, and publishes `outputs` when `until` matches.
#[test]
fn while_multi_round_interactive_completion_isolates_rounds_and_propagates_feedback() {
    let raw = while_interactive_graph(false);
    let h = Harness::start(&raw);
    let repo = h.repository();
    let run_locks = Arc::new(KeyedResourceLocks::new());

    let worker0 = h.running("worker");
    let scope0 = worker0.scope_id.clone();
    bind_session(&h.pool, &h.run_id, &worker0.id, "sess-while-r0");
    repo.park_node_run(&worker0.id, &park_snapshot(None), 110)
        .unwrap();

    // Waiting in round 0 keeps the round Running without spawning round 1 or publishing outputs.
    assert!(repo.active_interactive_position(&worker0.id).unwrap());
    let detail0 = SqliteWorkflowRunRepository::new(h.pool.clone())
        .get_run_detail(&h.run_id)
        .unwrap()
        .unwrap();
    assert_eq!(detail0.scopes.len(), 1);
    let round0_scope = detail0
        .scopes
        .iter()
        .find(|scope| scope.id == scope0)
        .unwrap();
    let round0_state: LoopRoundExecutionState = serde_json::from_str(&round0_scope.state).unwrap();
    assert_eq!(
        round0_state.variable_pool.values.get("container.draft"),
        Some(&json!("seed")),
        "round 0 variable pool must stay unchanged while parked"
    );
    assert!(
        !repo
            .list_node_runs(&h.run_id)
            .unwrap()
            .iter()
            .any(|node| node.node_id == "out")
    );

    // Complete round 0 with "retry-draft" (`until` false) -> round 1 opens with updated feedback.
    h.engine
        .complete_node(
            &h.run_id,
            &worker0.id,
            Some("retry-draft".into()),
            None,
            None,
            vec![],
        )
        .unwrap();
    let worker1 = h.running("worker");
    assert_ne!(worker0.id, worker1.id);
    assert_ne!(scope0, worker1.scope_id);
    bind_session(&h.pool, &h.run_id, &worker1.id, "sess-while-r1");

    // Round 1's scope state carries feedback "retry-draft", and stale round 0 is rejected.
    let scopes = SqliteWorkflowRunRepository::new(h.pool.clone())
        .get_run_detail(&h.run_id)
        .unwrap()
        .unwrap()
        .scopes;
    assert_eq!(scopes.len(), 2);
    let round1_scope = scopes
        .iter()
        .find(|scope| scope.id == worker1.scope_id)
        .unwrap();
    let round1_state: LoopRoundExecutionState = serde_json::from_str(&round1_scope.state).unwrap();
    assert_eq!(
        round1_state.variable_pool.values.get("container.draft"),
        Some(&json!("retry-draft"))
    );
    assert!(!repo.active_execution_position(&worker0.id).unwrap());
    assert!(!repo.active_interactive_position(&worker0.id).unwrap());
    assert!(!repo.active_stop_position(&worker0.id).unwrap());
    assert!(
        prepare_completion(
            &h.pool,
            h.temp.path(),
            h.temp.path(),
            h.temp.path(),
            &h.run_id,
            ("worker", &worker0.id),
            CompletionApproval::PLAIN,
        )
        .is_err()
    );
    assert!(
        admit_human_stop(
            &h.pool,
            &run_locks,
            "sess-while-r0",
            Some(worker0.id.as_ref())
        )
        .is_err()
    );

    // Complete round 1 with "done" -> `until` matches and publishes `outputs.result`.
    repo.park_node_run(&worker1.id, &park_snapshot(None), 120)
        .unwrap();
    h.engine
        .complete_node(
            &h.run_id,
            &worker1.id,
            Some("done".into()),
            None,
            None,
            vec![],
        )
        .unwrap();
    let run = current_run(&h);
    assert_eq!(run.status, WorkflowRunStatus::Succeeded);
    assert_eq!(run.output.as_deref(), Some(r#"{"result":"done"}"#));
}

/// V07, V08: soft-deleting a workflow archives its runs read-only and rejects scoped interactive
/// position admission, `prepare_completion`, and `admit_human_stop` for both `foreach` and `while`.
#[test]
fn archived_workflow_rejects_scoped_interactive_prepare_and_stop() {
    for is_while in [false, true] {
        let h = if is_while {
            Harness::start(&while_interactive_graph(false))
        } else {
            start_foreach(&foreach_interactive_graph("continue", false, false), &["a"])
        };
        let repo = h.repository();
        let run_locks = Arc::new(KeyedResourceLocks::new());
        let worker = h.running("worker");
        let sess_id = if is_while {
            "sess-archived-while"
        } else {
            "sess-archived-foreach"
        };
        bind_session(&h.pool, &h.run_id, &worker.id, sess_id);
        let workflow_id = current_run(&h).workflow_id.to_string();
        // Marks the owning workflow deleted, which puts its runs in read-only archive mode.
        let set_archived = |archived: bool| {
            open_db(&h)
                .execute(
                    "UPDATE workflows SET is_deleted = ?2 WHERE id = ?1",
                    rusqlite::params![workflow_id, archived],
                )
                .unwrap();
        };

        // Only a `Running` turn can be stopped, so the archive guard is proven on one that a live
        // workflow does admit.
        admit_human_stop(&h.pool, &run_locks, sess_id, Some(worker.id.as_ref())).unwrap();
        set_archived(true);
        assert!(!repo.active_stop_position(&worker.id).unwrap());
        assert!(admit_human_stop(&h.pool, &run_locks, sess_id, Some(worker.id.as_ref())).is_err());
        set_archived(false);

        repo.park_node_run(&worker.id, &park_snapshot(None), 110)
            .unwrap();
        assert!(repo.active_interactive_position(&worker.id).unwrap());
        set_archived(true);
        assert!(!repo.active_execution_position(&worker.id).unwrap());
        assert!(!repo.active_interactive_position(&worker.id).unwrap());
        // This fixture has no session history, so a live workflow also fails here, but with
        // `WorkflowNodeTurnChanged`; only the position guard answers `WorkflowNodeNotAwaitingInput`.
        let rejected = prepare_completion(
            &h.pool,
            h.temp.path(),
            h.temp.path(),
            h.temp.path(),
            &h.run_id,
            ("worker", &worker.id),
            CompletionApproval::PLAIN,
        )
        .unwrap_err();
        assert!(
            matches!(
                rejected.public_error(),
                ora_contracts::PublicError::WorkflowNodeNotAwaitingInput(_)
            ),
            "unexpected error: {rejected:?}"
        );
    }
}

/// V15, V17: `while` `loopExit` cancels a parked interactive sibling while preserving evidence,
/// refuses late park revival, gates frozen output on async cleanup success, and fails closed on
/// cleanup failure.
#[test]
fn while_loop_exit_cancels_parked_interactive_forbids_revival_and_gates_output() {
    with_trace_logging(|| {
        let build_doc = || {
            let mut doc: Value = serde_json::from_str(&loop_exit_graph(/*parallel*/ true)).unwrap();
            let slow_node = doc["nodes"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|node| node["id"] == "slow")
                .unwrap();
            slow_node["data"]["agentConfig"]["schemaVersion"] = json!(9);
            slow_node["data"]["agentConfig"]["interactive"] = json!(true);
            slow_node["data"]["agentConfig"]["completionSignal"] = json!("agent");
            slow_node["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "checks pass"});
            doc.to_string()
        };

        // 1. Cleanup succeeds -> frozen output published and late park cannot revive Cancelled row.
        let (temp, pool) = bootstrap();
        let (id, nodes, engine) = started_run_with(&temp, &pool, &build_doc(), PendingCleanup);
        let writer = nodes.iter().find(|node| node.node_id == "writer").unwrap();
        let slow = nodes.iter().find(|node| node.node_id == "slow").unwrap();
        let parent = nodes.iter().find(|node| node.node_id == "loop").unwrap();
        let repo = SqliteWorkflowRunEngineRepository::new(pool.clone());

        let evidence = json!([{"path": "interactive.rs", "additions": 3, "deletions": 0}]);
        bind_session(&pool, &id, &slow.id, "sess-loop-exit-ok");
        repo.park_node_run(&slow.id, &park_snapshot(Some(evidence.clone())), 50)
            .unwrap();

        engine
            .complete_node(&id, &writer.id, Some("done".into()), None, None, vec![])
            .unwrap();

        let slow_after = repo.find_node_run_by_id(&slow.id).unwrap().unwrap();
        assert_eq!(slow_after.status, WorkflowNodeStatus::Cancelled);
        let slow_payload: Value =
            serde_json::from_str(slow_after.payload.as_deref().unwrap()).unwrap();
        assert_eq!(slow_payload["file_changes"], evidence);

        // A late turn-end park must not revive the already-Cancelled row back to Pending.
        assert_eq!(
            repo.park_node_run(&slow.id, &park_snapshot(None), 55)
                .unwrap(),
            ora_application::AdvanceWorkflowRunResult::NotRunning
        );
        assert_eq!(
            repo.find_node_run_by_id(&slow.id).unwrap().unwrap(),
            slow_after
        );
        // Output is still frozen until cleanup finishes.
        assert!(
            !repo
                .list_node_runs(&id)
                .unwrap()
                .iter()
                .any(|n| n.node_id == "out")
        );

        let scope = repo.find_active_loop_round(&parent.id).unwrap().unwrap();
        let recovered = WorkflowRunEngine::new(
            repo.clone(),
            PendingCleanup,
            UuidWorkflowNodeRunIdGenerator,
            ClockAt(70),
        );
        recovered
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

        // 2. Cleanup fails -> run fails closed without publishing frozen output.
        let (temp2, pool2) = bootstrap();
        let (id2, nodes2, engine2) = started_run_with(&temp2, &pool2, &build_doc(), PendingCleanup);
        let writer2 = nodes2.iter().find(|node| node.node_id == "writer").unwrap();
        let slow2 = nodes2.iter().find(|node| node.node_id == "slow").unwrap();
        let parent2 = nodes2.iter().find(|node| node.node_id == "loop").unwrap();
        let repo2 = SqliteWorkflowRunEngineRepository::new(pool2.clone());
        bind_session(&pool2, &id2, &slow2.id, "sess-loop-exit-fail");
        repo2
            .park_node_run(&slow2.id, &park_snapshot(None), 50)
            .unwrap();
        engine2
            .complete_node(&id2, &writer2.id, Some("done".into()), None, None, vec![])
            .unwrap();
        let scope2 = repo2.find_active_loop_round(&parent2.id).unwrap().unwrap();
        let recovered2 = WorkflowRunEngine::new(
            repo2.clone(),
            PendingCleanup,
            UuidWorkflowNodeRunIdGenerator,
            ClockAt(70),
        );
        recovered2
            .finish_loop_exit(
                &id2,
                &parent2.id,
                &scope2.id,
                Err("session stop timed out".into()),
            )
            .unwrap();
        let run2 = SqliteWorkflowRunRepository::new(pool2)
            .find_run(&id2)
            .unwrap()
            .unwrap();
        assert_eq!(run2.status, WorkflowRunStatus::Failed);
        assert!(run2.output.is_none());
    });
}

/// V16, V17: `foreach` with `errorStrategy: fail` drains an in-flight interactive sibling via
/// stale-park compensation and fails the run once without starting item 1; `while` fatal sibling
/// failure cancels parked interactive siblings and fails closed.
#[test]
fn foreach_fail_strategy_and_while_fatal_sibling_cancel_interactive_cleanly() {
    // 1. foreach errorStrategy: fail
    let raw = foreach_interactive_graph("fail", false, true);
    let h = start_foreach(&raw, &["a", "b"]);
    let repo = h.repository();
    let worker = h.running("worker");
    let sibling = h.running("sibling");
    bind_session(&h.pool, &h.run_id, &worker.id, "sess-foreach-fail-strat");

    h.engine
        .fail_node(
            &h.run_id,
            &sibling.id,
            NodeFailure::new(NodeFailureKind::Session, "sibling boom"),
        )
        .unwrap();
    // In-flight worker parks -> compensated to Cancelled, and foreach drains to Failed.
    repo.park_node_run(&worker.id, &park_snapshot(None), 120)
        .unwrap();
    assert_eq!(
        repo.find_node_run_by_id(&worker.id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Cancelled
    );
    h.engine.resume(&h.run_id).unwrap();
    assert_eq!(current_run(&h).status, WorkflowRunStatus::Failed);
    assert!(
        !repo
            .list_node_runs(&h.run_id)
            .unwrap()
            .iter()
            .any(|node| node.iteration == Some(1)),
        "item 1 must never start under errorStrategy: fail"
    );

    // 2. while fatal sibling failure cancels parked interactive worker and leaves no orphan Pending.
    let hw = Harness::start(&while_interactive_graph(true));
    let repow = hw.repository();
    let w_worker = hw.running("worker");
    let w_sibling = hw.running("sibling");
    bind_session(&hw.pool, &hw.run_id, &w_worker.id, "sess-while-fatal");
    let w_evidence = json!([{"path": "while_kept.rs", "additions": 2, "deletions": 0}]);
    assert_eq!(
        repow
            .park_node_run(&w_worker.id, &park_snapshot(Some(w_evidence.clone())), 120)
            .unwrap(),
        ora_application::AdvanceWorkflowRunResult::Advanced
    );
    hw.engine
        .fail_node(
            &hw.run_id,
            &w_sibling.id,
            NodeFailure::new(NodeFailureKind::Session, "fatal sibling"),
        )
        .unwrap();
    assert_eq!(current_run(&hw).status, WorkflowRunStatus::Failed);
    let w_worker_after = repow.find_node_run_by_id(&w_worker.id).unwrap().unwrap();
    assert_eq!(w_worker_after.status, WorkflowNodeStatus::Cancelled);
    let w_payload: Value =
        serde_json::from_str(w_worker_after.payload.as_deref().unwrap()).unwrap();
    assert_eq!(w_payload["file_changes"], w_evidence);
    assert!(
        !repow
            .list_node_runs(&hw.run_id)
            .unwrap()
            .iter()
            .any(|node| node.status == WorkflowNodeStatus::Pending),
        "while fatal sibling failure must leave no orphan Pending interactive rows"
    );
}

/// V19: an unparseable frozen graph fails closed to `Failed` during boot sweep without leaving
/// `Running` or `Pending` rows behind.
#[test]
fn corrupted_frozen_graph_fails_closed_without_leaving_waiting_rows() {
    let raw = foreach_interactive_graph("continue", false, false);
    let h = start_foreach(&raw, &["a"]);
    let repo = h.repository();
    let worker = h.running("worker");
    bind_session(&h.pool, &h.run_id, &worker.id, "sess-corrupt-graph");
    repo.park_node_run(&worker.id, &park_snapshot(None), 120)
        .unwrap();

    let snapshot_id = current_run(&h).snapshot_id.to_string();
    open_db(&h)
        .execute(
            "UPDATE workflow_snapshots SET graph = '{not-valid-json' WHERE id = ?1",
            rusqlite::params![snapshot_id],
        )
        .unwrap();

    sweep_one_run(&repo, &h.run_id, 200).unwrap();
    assert_eq!(current_run(&h).status, WorkflowRunStatus::Failed);
    assert!(
        !repo.list_node_runs(&h.run_id).unwrap().iter().any(|node| {
            matches!(
                node.status,
                WorkflowNodeStatus::Pending | WorkflowNodeStatus::Running
            )
        }),
        "corrupted frozen graph must fail closed with no lingering Running/Pending rows"
    );
}

/// V20, V22, V23: `foreach` valid interactive wait survives repeated boot sweeps; interrupted
/// `Running` sibling in `foreach` absorbs as item failure & cancels parked interactive sibling
/// preserving evidence; `while` interrupted `Running` sibling leaves zero orphan `Pending`;
/// corrupt snapshot or deleted session in `foreach` fails closed without creating a new session.
#[test]
fn foreach_and_while_boot_recovery_preserve_valid_wait_and_fail_closed_on_invalid() {
    // 1. V20: valid foreach interactive Pending survives repeated boot sweeps.
    let h_valid = start_foreach(
        &foreach_interactive_graph("continue", false, false),
        &["a", "b"],
    );
    let repo_valid = h_valid.repository();
    let worker_valid = h_valid.running("worker");
    bind_session(
        &h_valid.pool,
        &h_valid.run_id,
        &worker_valid.id,
        "sess-v20-foreach",
    );
    repo_valid
        .park_node_run(&worker_valid.id, &park_snapshot(None), 110)
        .unwrap();
    let parked = repo_valid
        .find_node_run_by_id(&worker_valid.id)
        .unwrap()
        .unwrap();
    assert_eq!(parked.status, WorkflowNodeStatus::Pending);
    for now in [200, 210] {
        sweep_one_run(&repo_valid, &h_valid.run_id, now).unwrap();
        assert_eq!(current_run(&h_valid).status, WorkflowRunStatus::Running);
        assert_eq!(
            repo_valid.find_node_run_by_id(&worker_valid.id).unwrap(),
            Some(parked.clone())
        );
        assert!(
            repo_valid
                .active_interactive_waiting(&worker_valid.id)
                .unwrap()
        );
    }

    // 2. V22 (foreach): Running sibling interrupted on boot cancels Pending interactive sibling
    // preserving file_changes evidence and advances to item 1 under `continue`.
    let h_f_sib = start_foreach(
        &foreach_interactive_graph("continue", false, true),
        &["a", "b"],
    );
    let repo_f_sib = h_f_sib.repository();
    let f_worker = h_f_sib.running("worker");
    let evidence = json!([{"path": "kept.rs", "additions": 1, "deletions": 0}]);
    bind_session(
        &h_f_sib.pool,
        &h_f_sib.run_id,
        &f_worker.id,
        "sess-v22-foreach",
    );
    repo_f_sib
        .park_node_run(&f_worker.id, &park_snapshot(Some(evidence.clone())), 110)
        .unwrap();
    sweep_one_run(&repo_f_sib, &h_f_sib.run_id, 200).unwrap();
    h_f_sib.engine.resume(&h_f_sib.run_id).unwrap();
    let f_worker_after = repo_f_sib
        .find_node_run_by_id(&f_worker.id)
        .unwrap()
        .unwrap();
    assert_eq!(f_worker_after.status, WorkflowNodeStatus::Cancelled);
    let f_payload: Value =
        serde_json::from_str(f_worker_after.payload.as_deref().unwrap()).unwrap();
    assert_eq!(f_payload["file_changes"], evidence);
    assert_eq!(current_run(&h_f_sib).status, WorkflowRunStatus::Running);
    let f_run_after = current_run(&h_f_sib);
    let f_run_payload: WorkflowRunPayload =
        serde_json::from_str(f_run_after.payload.as_deref().unwrap()).unwrap();
    let f_ledger = f_run_payload.iteration_ledger("container").unwrap();
    assert!(
        matches!(
            f_ledger.get(&0),
            Some(ora_application::RoundOutcome::Failed { .. })
        ),
        "foreach continue must record item 0 as failed in the ledger"
    );
    assert!(
        repo_f_sib
            .list_node_runs(&h_f_sib.run_id)
            .unwrap()
            .iter()
            .any(|n| n.iteration == Some(1)),
        "foreach continue must advance to item 1 after absorbing interrupted sibling"
    );

    // 3. V22 (while): Running sibling interrupted on boot fails run and leaves zero orphan Pending.
    let h_w_sib = Harness::start(&while_interactive_graph(true));
    let repo_w_sib = h_w_sib.repository();
    let w_worker = h_w_sib.running("worker");
    bind_session(
        &h_w_sib.pool,
        &h_w_sib.run_id,
        &w_worker.id,
        "sess-v22-while",
    );
    repo_w_sib
        .park_node_run(&w_worker.id, &park_snapshot(None), 110)
        .unwrap();
    sweep_one_run(&repo_w_sib, &h_w_sib.run_id, 200).unwrap();
    assert_eq!(current_run(&h_w_sib).status, WorkflowRunStatus::Failed);
    assert!(
        !repo_w_sib
            .list_node_runs(&h_w_sib.run_id)
            .unwrap()
            .iter()
            .any(|node| node.status == WorkflowNodeStatus::Pending),
        "while interrupted sibling must not leave orphan Pending interactive rows"
    );

    // 4. V23 (foreach): corrupt completion snapshot and deleted session both fail closed on boot
    // sweep and are excluded from `stable_waiting_nodes` without creating any new session.
    for corrupt_session in [false, true] {
        let h_bad = start_foreach(&foreach_interactive_graph("continue", false, false), &["a"]);
        let repo_bad = h_bad.repository();
        let bad_worker = h_bad.running("worker");
        let sess_id = if corrupt_session {
            "sess-v23-deleted"
        } else {
            "sess-v23-corrupt"
        };
        bind_session(&h_bad.pool, &h_bad.run_id, &bad_worker.id, sess_id);
        let payload = if corrupt_session {
            park_snapshot(None)
        } else {
            json!({"completion": "not-a-valid-snapshot"})
        };
        repo_bad
            .park_node_run(&bad_worker.id, &payload, 110)
            .unwrap();
        if corrupt_session {
            open_db(&h_bad)
                .execute(
                    "UPDATE sessions SET is_deleted = 1 WHERE id = ?1",
                    rusqlite::params![sess_id],
                )
                .unwrap();
        }
        let ctx = repo_bad
            .find_execution_context(&h_bad.run_id)
            .unwrap()
            .unwrap();
        let parsed = WorkflowGraph::parse(&ctx.graph_json).unwrap();
        let nodes = repo_bad.list_node_runs(&h_bad.run_id).unwrap();
        assert!(
            stable_waiting_nodes(&repo_bad, &parsed, &nodes)
                .unwrap()
                .is_empty()
        );
        let session_count_before: i64 = open_db(&h_bad)
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .unwrap();
        sweep_one_run(&repo_bad, &h_bad.run_id, 200).unwrap();
        assert_eq!(current_run(&h_bad).status, WorkflowRunStatus::Failed);
        let session_count_after: i64 = open_db(&h_bad)
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            session_count_before, session_count_after,
            "boot sweep must not silently create a replacement session"
        );
    }
}
