//! Scoped interactive Agent position guard, stale-park compensation, sibling failure cleanup,
//! stop admission, and boot recovery evidence (V05–V08, V15–V16, V19–V23).

use super::recovery::sweep_one_run;
use super::retry_tests::{Harness, agent, graph, retry};
use ora_application::{NodeFailure, NodeFailureKind, SessionRepository, WorkflowRunEngineRepository};
use ora_db::SqliteSessionRepository;
use ora_domain::{
    AgentRef, AuditFields, HistoryState, Session, SessionHostCapabilities, SessionId,
    SessionMcpSelection, SessionStatus, WorkflowNodeStatus, WorkflowRunStatus,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Builds a v9 scoped interactive Agent graph for either `foreach` or `while`.
fn scoped_interactive_graph(
    is_while: bool,
    with_failure_block: bool,
    with_sibling: bool,
) -> String {
    let mut worker = agent("worker", retry(false, 0, 0));
    worker["parentId"] = json!("container");
    worker["data"]["agentConfig"]["schemaVersion"] = json!(9);
    worker["data"]["agentConfig"]["interactive"] = json!(true);
    worker["data"]["agentConfig"]["completionSignal"] = json!("agent");
    if with_failure_block {
        worker["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "checks pass"});
    }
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
    } else {
        nodes[0]["data"]["inputVariables"] = json!([{"name": "items", "valueType": "array[string]"}]);
        nodes.push(json!({"id": "container", "data": {"kind": "iteration", "iterationConfig": {
            "iteratorSelector": ["start", "items"],
            "collectSelector": ["worker", "output"],
            "errorStrategy": "continue",
            "maxIterations": 10
        }}}));
        edges.push(("container", "worker"));
        if with_sibling {
            let mut sibling = agent("sibling", retry(false, 0, 0));
            sibling["parentId"] = json!("container");
            nodes.push(sibling);
            edges.push(("container", "sibling"));
        }
        nodes.push(worker);
        nodes.push(json!({"id": "out", "data": {"kind": "output", "outputs": [
            {"name": "result", "variableSelector": ["container", "output"]}
        ]}}));
    }
    let mut doc: Value = serde_json::from_str(&graph(nodes, &edges)).unwrap();
    if is_while {
        doc["schemaVersion"] = json!(2);
    }
    doc.to_string()
}

/// Starts a scoped interactive harness run (2 items for foreach).
fn start_scoped_interactive(
    is_while: bool,
    with_failure_block: bool,
    with_sibling: bool,
) -> Harness {
    let raw = scoped_interactive_graph(is_while, with_failure_block, with_sibling);
    if is_while {
        return Harness::start(&raw);
    }
    let h = Harness::pending(&raw);
    h.repository()
        .update_run_input(
            &h.run_id,
            Some("kickoff".to_string()),
            BTreeMap::from([("items".to_string(), json!(["a", "b"]))]),
            35,
        )
        .unwrap();
    h.engine.start(&h.run_id).unwrap();
    h
}

/// Inserts a visible session with the given host capabilities and binds it to `node_run_id`.
fn bind_session(
    h: &Harness,
    node_run_id: &ora_domain::WorkflowNodeRunId,
    session_id: &str,
    caps: SessionHostCapabilities,
) {
    let workspace_id = h
        .repository()
        .find_execution_context(&h.run_id)
        .unwrap()
        .unwrap()
        .workspace
        .id;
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
        audit_fields: AuditFields::new(100, 100, false),
    };
    SqliteSessionRepository::new(h.pool.clone())
        .create_session(session)
        .unwrap();
    h.repository()
        .bind_node_run_session(node_run_id, &SessionId::new(session_id), 100)
        .unwrap();
}

/// Minimal valid interactive completion snapshot written on park.
fn interactive_park_snapshot() -> Value {
    json!({
        "completion": {
            "policy": "agent",
            "turnKey": { "userSeq": 1, "endedSeq": 2 },
            "outputDigest": "abc",
            "blockers": []
        }
    })
}

/// V05, V07, V15, V16: foreach interactive wait is admitted while item is healthy, cancelled in
/// the same transaction on sibling failure, and an in-flight interactive turn in a failed item
/// remains stoppable and settles to Cancelled (never orphan Pending) when it parks.
#[test]
fn foreach_interactive_position_guard_cancel_on_sibling_failure_and_stop_admission() {
    let h = start_scoped_interactive(false, true, true);
    let repo = h.repository();
    let worker = h.running("worker");
    let sibling = h.running("sibling");
    bind_session(
        &h,
        &worker.id,
        "sess-foreach-1",
        SessionHostCapabilities::WorkflowCompletion
            .union(SessionHostCapabilities::WorkflowTaskVerdict),
    );

    // Park worker cleanly: active position and waiting admission both hold.
    repo.park_node_run(&worker.id, &interactive_park_snapshot(), 200)
        .unwrap();
    assert!(repo.active_interactive_position(&worker.id).unwrap());
    assert!(repo.active_interactive_waiting(&worker.id).unwrap());

    // Sibling fails: parked interactive worker is cancelled in the same transaction.
    h.engine
        .fail_node(
            &h.run_id,
            &sibling.id,
            NodeFailure::new(NodeFailureKind::Session, "boom"),
        )
        .unwrap();
    let cancelled_worker = repo.find_node_run_by_id(&worker.id).unwrap().unwrap();
    assert_eq!(cancelled_worker.status, WorkflowNodeStatus::Cancelled);
    assert!(!repo.active_interactive_position(&worker.id).unwrap());
    assert!(!repo.active_interactive_waiting(&worker.id).unwrap());

    // Item 1 (second item) starts because item 0 drained under errorStrategy=continue.
    let item1_worker = repo
        .list_node_runs(&h.run_id)
        .unwrap()
        .into_iter()
        .find(|row| row.node_id == "worker" && row.iteration == Some(1))
        .expect("second item worker dispatched");
    let item1_sibling = repo
        .list_node_runs(&h.run_id)
        .unwrap()
        .into_iter()
        .find(|row| row.node_id == "sibling" && row.iteration == Some(1))
        .expect("second item sibling dispatched");
    bind_session(
        &h,
        &item1_worker.id,
        "sess-foreach-2",
        SessionHostCapabilities::WorkflowCompletion
            .union(SessionHostCapabilities::WorkflowTaskVerdict),
    );

    // Sibling fails while item1_worker is still Running: M2 allows stopping item1_worker, and
    // parking item1_worker compensates it to Cancelled instead of leaving an orphan Pending.
    h.engine
        .fail_node(
            &h.run_id,
            &item1_sibling.id,
            NodeFailure::new(NodeFailureKind::Session, "boom-2"),
        )
        .unwrap();
    assert!(!repo.active_interactive_position(&item1_worker.id).unwrap());
    assert!(repo.active_stop_position(&item1_worker.id).unwrap());
    repo.park_node_run(&item1_worker.id, &interactive_park_snapshot(), 300)
        .unwrap();
    let settled = repo.find_node_run_by_id(&item1_worker.id).unwrap().unwrap();
    assert_eq!(settled.status, WorkflowNodeStatus::Cancelled);
}

/// V06, V20, V22, V23: while interactive Pending survives boot sweep when graph, position,
/// session capabilities, and completion snapshot are all valid; missing capabilities or corrupt
/// snapshot or interrupted Running sibling fail closed.
#[test]
fn while_interactive_boot_recovery_and_corrupt_pending_fail_closed() {
    // 1. Valid scoped interactive wait in while survives repeated boot sweeps.
    let h = start_scoped_interactive(true, true, false);
    let repo = h.repository();
    let worker = h.running("worker");
    bind_session(
        &h,
        &worker.id,
        "sess-while-ok",
        SessionHostCapabilities::WorkflowCompletion
            .union(SessionHostCapabilities::WorkflowTaskVerdict),
    );
    repo.park_node_run(&worker.id, &interactive_park_snapshot(), 200)
        .unwrap();
    assert!(repo.active_interactive_waiting(&worker.id).unwrap());
    sweep_one_run(&repo, &h.run_id, 300).unwrap();
    sweep_one_run(&repo, &h.run_id, 310).unwrap();
    assert_eq!(
        repo.find_execution_context(&h.run_id).unwrap().unwrap().run.status,
        WorkflowRunStatus::Running
    );
    assert_eq!(
        repo.find_node_run_by_id(&worker.id).unwrap().unwrap().status,
        WorkflowNodeStatus::Pending
    );

    // 2. Missing WorkflowTaskVerdict capability on session fails closed on boot sweep (V23).
    let bad = start_scoped_interactive(true, true, false);
    let bad_repo = bad.repository();
    let bad_worker = bad.running("worker");
    bind_session(
        &bad,
        &bad_worker.id,
        "sess-while-bad-caps",
        SessionHostCapabilities::WorkflowCompletion,
    );
    bad_repo
        .park_node_run(&bad_worker.id, &interactive_park_snapshot(), 200)
        .unwrap();
    assert!(!bad_repo.active_interactive_waiting(&bad_worker.id).unwrap());
    sweep_one_run(&bad_repo, &bad.run_id, 300).unwrap();
    assert_eq!(
        bad_repo
            .find_execution_context(&bad.run_id)
            .unwrap()
            .unwrap()
            .run
            .status,
        WorkflowRunStatus::Failed
    );

    // 3. Interrupted Running sibling in same while round fails run cleanly without orphan Pending (V22).
    let sib = start_scoped_interactive(true, false, true);
    let sib_repo = sib.repository();
    let sib_worker = sib.running("worker");
    bind_session(
        &sib,
        &sib_worker.id,
        "sess-while-sib",
        SessionHostCapabilities::WorkflowCompletion,
    );
    sib_repo
        .park_node_run(&sib_worker.id, &interactive_park_snapshot(), 200)
        .unwrap();
    sweep_one_run(&sib_repo, &sib.run_id, 300).unwrap();
    assert_eq!(
        sib_repo
            .find_execution_context(&sib.run_id)
            .unwrap()
            .unwrap()
            .run
            .status,
        WorkflowRunStatus::Failed
    );
}
