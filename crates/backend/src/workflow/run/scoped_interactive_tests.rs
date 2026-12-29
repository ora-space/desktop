//! Scoped interactive Agent position guard, stale-park compensation, sibling failure cleanup,
//! stop admission, and boot recovery evidence (V05–V08, V15–V16, V19–V23).

use super::completion_snapshot::{
    CompletionMeta, CompletionPolicy, CompletionSnapshot, TurnKey, TurnOrigin,
    completion_payload_with_meta,
};
use super::interactive::{CompletionApproval, prepare_completion};
use super::recovery::{stable_waiting_nodes, sweep_one_run};
use super::retry_tests::{Harness, agent, graph, retry};
use crate::git_cleanup::KeyedResourceLocks;
use ora_application::{
    FileChange, HandoffRecord, HandoffSections, HandoffStatus, NodeFailure, NodeFailureKind,
    SessionRepository, WorkflowGraph, WorkflowRunEngineRepository,
};
use ora_db::SqliteSessionRepository;
use ora_domain::{
    AgentRef, AuditFields, HistoryState, Session, SessionHostCapabilities, SessionId,
    SessionMcpSelection, SessionStatus, WorkflowNodeStatus, WorkflowRunStatus,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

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
        lineage: None,
        entry_id: None,
        edited_from_id: None,
        branch_number: None,
        edit_accepted: None,
        manual_title: None,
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
        output_digest: Some("abc".to_string()),
        provisional: false,
    };
    let meta = CompletionMeta {
        policy: CompletionPolicy::Agent,
        ..CompletionMeta::default()
    };
    completion_payload_with_meta(&snapshot, &meta)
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

    // Sibling fails while item1_worker is still Running: M2 allows stopping item1_worker via
    // admit_human_stop, and parking item1_worker compensates it to Cancelled instead of leaving an
    // orphan Pending.
    h.engine
        .fail_node(
            &h.run_id,
            &item1_sibling.id,
            NodeFailure::new(NodeFailureKind::Session, "boom-2"),
        )
        .unwrap();
    assert!(!repo.active_interactive_position(&item1_worker.id).unwrap());
    assert!(repo.active_stop_position(&item1_worker.id).unwrap());
    let run_locks = Arc::new(KeyedResourceLocks::new());
    assert!(
        super::interactive::admit_human_stop(
            &h.pool,
            &run_locks,
            "sess-foreach-2",
            Some("stale-node-run-id"),
        )
        .is_err(),
        "stop targeting a different node_run_id must be rejected"
    );
    assert!(
        super::interactive::admit_human_stop(
            &h.pool,
            &run_locks,
            "non-workflow-session",
            Some(item1_worker.id.as_ref()),
        )
        .is_err(),
        "workflow-targeted stop against an unbound session must be rejected"
    );
    super::interactive::admit_human_stop(&h.pool, &run_locks, "non-workflow-session", None)
        .expect("ordinary non-workflow session stop remains admitted");
    super::interactive::admit_human_stop(
        &h.pool,
        &run_locks,
        "sess-foreach-2",
        Some(item1_worker.id.as_ref()),
    )
    .expect("in-flight interactive attempt in failed foreach item stays stoppable");
    repo.park_node_run(&item1_worker.id, &interactive_park_snapshot(), 300)
        .unwrap();
    let settled = repo.find_node_run_by_id(&item1_worker.id).unwrap().unwrap();
    assert_eq!(settled.status, WorkflowNodeStatus::Cancelled);
    assert!(
        super::interactive::admit_human_stop(
            &h.pool,
            &run_locks,
            "sess-foreach-2",
            Some(item1_worker.id.as_ref()),
        )
        .is_err(),
        "cancelled attempt must no longer admit human stop"
    );
}

/// V19 (#2497): an unparseable frozen graph fails the run closed during an online sibling
/// failure, leaving no Running container or Pending interactive member behind.
#[test]
fn corrupt_frozen_graph_sibling_failure_fails_closed_online() {
    let h = start_scoped_interactive(false, true, true);
    let repo = h.repository();
    let worker = h.running("worker");
    let sibling = h.running("sibling");
    let container = h.running("container");
    bind_session(
        &h,
        &worker.id,
        "sess-foreach-corrupt-online",
        SessionHostCapabilities::WorkflowCompletion
            .union(SessionHostCapabilities::WorkflowTaskVerdict),
    );
    let worker_handoff = HandoffRecord {
        status: HandoffStatus::Submitted,
        agent_cli: "c".into(),
        attempt: 1,
        attempt_id: "worker-attempt".into(),
        storage: None,
        chars: None,
        sections: Some(HandoffSections {
            decisions: "worker-decisions".into(),
            verified: "worker-verified".into(),
            dead_ends: "worker-dead-ends".into(),
            assumptions: "worker-assumptions".into(),
        }),
        spill_path: None,
        variable_value: Some("worker-handoff".into()),
        excluded_reason: None,
    };
    let worker_file_changes = json!([{"path": "worker.rs", "additions": 2, "deletions": 0}]);
    let worker_output = json!({"worker": "output"}).to_string();
    let mut park = interactive_park_snapshot();
    park["handoff"] = serde_json::to_value(&worker_handoff).unwrap();
    park["file_changes"] = worker_file_changes.clone();
    repo.park_node_run(&worker.id, &park, 200).unwrap();
    let snapshot_id = repo
        .find_execution_context(&h.run_id)
        .unwrap()
        .unwrap()
        .run
        .snapshot_id
        .to_string();
    let db = rusqlite::Connection::open(h.temp.path().join("repository.sqlite3")).unwrap();
    db.execute(
        "UPDATE workflow_node_runs SET output = ?1 WHERE id = ?2",
        rusqlite::params![worker_output, worker.id.as_ref()],
    )
    .unwrap();
    db.execute(
        "UPDATE workflow_snapshots SET graph = '{not-valid-json' WHERE id = ?1",
        rusqlite::params![snapshot_id],
    )
    .unwrap();

    let sibling_handoff = HandoffRecord {
        status: HandoffStatus::Submitted,
        agent_cli: "c".into(),
        attempt: 1,
        attempt_id: "sibling-attempt".into(),
        storage: None,
        chars: None,
        sections: Some(HandoffSections {
            decisions: "sibling-decisions".into(),
            verified: "sibling-verified".into(),
            dead_ends: "sibling-dead-ends".into(),
            assumptions: "sibling-assumptions".into(),
        }),
        spill_path: None,
        variable_value: Some("sibling-handoff".into()),
        excluded_reason: None,
    };
    let sibling_output = json!({"sibling": "output"}).to_string();
    let mut failure = NodeFailure::new(NodeFailureKind::Session, "boom");
    failure.output = Some(sibling_output.clone());
    failure.file_changes = vec![FileChange {
        path: "sibling.rs".into(),
        additions: 3,
        deletions: 1,
    }];
    failure.file_changes_status = Some("recorded".into());
    failure.handoff = Some(sibling_handoff.clone());
    h.engine.fail_node(&h.run_id, &sibling.id, failure).unwrap();

    assert_eq!(
        repo.find_execution_context(&h.run_id)
            .unwrap()
            .unwrap()
            .run
            .status,
        WorkflowRunStatus::Failed
    );
    let rows = repo.list_node_runs(&h.run_id).unwrap();
    assert!(
        !rows.iter().any(|row| matches!(
            row.status,
            WorkflowNodeStatus::Pending | WorkflowNodeStatus::Running
        )),
        "corrupt frozen graph online failure must leave no Running/Pending rows: {rows:?}"
    );
    assert_eq!(
        repo.find_node_run_by_id(&container.id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Failed
    );
    let worker_after = repo.find_node_run_by_id(&worker.id).unwrap().unwrap();
    assert_eq!(worker_after.status, WorkflowNodeStatus::Failed);
    let worker_payload: Value =
        serde_json::from_str(worker_after.payload.as_deref().unwrap()).unwrap();
    assert_eq!(worker_payload["completion"].is_object(), true);
    assert_eq!(worker_payload["handoff"]["status"], "submitted");
    assert_eq!(worker_payload["handoff"]["attemptId"], "worker-attempt");
    assert_eq!(
        worker_payload["handoff"]["sections"]["decisions"],
        "worker-decisions"
    );
    assert_eq!(worker_payload["handoff"]["variableValue"], "worker-handoff");
    assert_eq!(worker_payload["file_changes"], worker_file_changes);
    assert_eq!(worker_after.output.as_deref(), Some(worker_output.as_str()));

    let sibling_after = repo.find_node_run_by_id(&sibling.id).unwrap().unwrap();
    assert_eq!(sibling_after.status, WorkflowNodeStatus::Failed);
    let sibling_payload: Value =
        serde_json::from_str(sibling_after.payload.as_deref().unwrap()).unwrap();
    assert_eq!(
        sibling_payload["handoff"],
        serde_json::to_value(&sibling_handoff).unwrap()
    );
    assert_eq!(
        sibling_payload["file_changes"],
        json!([{"path": "sibling.rs", "additions": 3, "deletions": 1}])
    );
    assert_eq!(
        sibling_after.output.as_deref(),
        Some(sibling_output.as_str())
    );
}

/// V19 (#2497): corrupt frozen graph late failure callbacks keep existing Running guards and
/// never rewrite an already-terminal run.
#[test]
fn corrupt_frozen_graph_late_failure_keeps_running_guards() {
    // P2-1: a late failure callback for an already-succeeded member must be ignored.
    let h = start_scoped_interactive(false, true, true);
    let repo = h.repository();
    let worker = h.running("worker");
    let sibling = h.running("sibling");
    bind_session(
        &h,
        &worker.id,
        "sess-foreach-late-guard",
        SessionHostCapabilities::WorkflowCompletion
            .union(SessionHostCapabilities::WorkflowTaskVerdict),
    );
    repo.park_node_run(&worker.id, &interactive_park_snapshot(), 200)
        .unwrap();
    let snapshot_id = repo
        .find_execution_context(&h.run_id)
        .unwrap()
        .unwrap()
        .run
        .snapshot_id
        .to_string();
    let db = rusqlite::Connection::open(h.temp.path().join("repository.sqlite3")).unwrap();
    db.execute(
        "UPDATE workflow_node_runs SET status = ?1 WHERE id = ?2",
        rusqlite::params![
            WorkflowNodeStatus::Succeeded.database_value(),
            sibling.id.as_ref()
        ],
    )
    .unwrap();
    db.execute(
        "UPDATE workflow_snapshots SET graph = '{not-valid-json' WHERE id = ?1",
        rusqlite::params![snapshot_id],
    )
    .unwrap();
    h.engine
        .fail_node(
            &h.run_id,
            &sibling.id,
            NodeFailure::new(NodeFailureKind::Session, "late"),
        )
        .unwrap();
    assert_eq!(
        repo.find_execution_context(&h.run_id)
            .unwrap()
            .unwrap()
            .run
            .status,
        WorkflowRunStatus::Running,
        "late failure for a non-Running attempt must not end the run"
    );
    assert_eq!(
        repo.find_node_run_by_id(&sibling.id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Succeeded
    );
    assert_eq!(
        repo.find_node_run_by_id(&worker.id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Pending
    );

    // P2-2: when the run already ended elsewhere, closing from an unreadable graph still settles
    // the triggering Running node without rewriting the run's existing terminal reason.
    let h_failed = start_scoped_interactive(false, true, true);
    let repo_failed = h_failed.repository();
    let worker_failed = h_failed.running("worker");
    let sibling_failed = h_failed.running("sibling");
    bind_session(
        &h_failed,
        &worker_failed.id,
        "sess-foreach-already-failed",
        SessionHostCapabilities::WorkflowCompletion
            .union(SessionHostCapabilities::WorkflowTaskVerdict),
    );
    repo_failed
        .park_node_run(&worker_failed.id, &interactive_park_snapshot(), 200)
        .unwrap();
    let snapshot_id = repo_failed
        .find_execution_context(&h_failed.run_id)
        .unwrap()
        .unwrap()
        .run
        .snapshot_id
        .to_string();
    let db = rusqlite::Connection::open(h_failed.temp.path().join("repository.sqlite3")).unwrap();
    db.execute(
        "UPDATE workflow_runs SET run_status = ?1, error = ?2, finished_at = 150 WHERE id = ?3",
        rusqlite::params![
            WorkflowRunStatus::Failed.database_value(),
            "root-failed",
            h_failed.run_id.as_ref()
        ],
    )
    .unwrap();
    db.execute(
        "UPDATE workflow_snapshots SET graph = '{not-valid-json' WHERE id = ?1",
        rusqlite::params![snapshot_id],
    )
    .unwrap();
    h_failed
        .engine
        .fail_node(
            &h_failed.run_id,
            &sibling_failed.id,
            NodeFailure::new(NodeFailureKind::Session, "late"),
        )
        .unwrap();
    let run_after = repo_failed
        .find_execution_context(&h_failed.run_id)
        .unwrap()
        .unwrap()
        .run;
    assert_eq!(run_after.status, WorkflowRunStatus::Failed);
    assert_eq!(run_after.error.as_deref(), Some("root-failed"));
    assert_eq!(
        repo_failed
            .find_node_run_by_id(&sibling_failed.id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Failed,
        "the triggering Running node must still settle when the run already ended"
    );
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
        repo.find_execution_context(&h.run_id)
            .unwrap()
            .unwrap()
            .run
            .status,
        WorkflowRunStatus::Running
    );
    assert_eq!(
        repo.find_node_run_by_id(&worker.id)
            .unwrap()
            .unwrap()
            .status,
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

    // 4. Corrupt payload.completion (e.g. empty object / missing warnings & provisional) fails
    // closed in both reconcile (`stable_waiting_nodes`) and boot sweep (`sweep_one_run`) (V23).
    for corrupt_payload in [
        json!({ "completion": {} }),
        json!({
            "completion": {
                "turnKey": { "userSeq": 1, "endedSeq": 2 },
                "blockers": []
            }
        }),
        json!({
            "completion": {
                "userSeq": "not-a-number",
                "turnKey": null,
                "stopReason": "end_turn",
                "blockers": [],
                "warnings": [],
                "outputDigest": null,
                "provisional": false
            }
        }),
    ] {
        let corrupt = start_scoped_interactive(true, false, false);
        let corrupt_repo = corrupt.repository();
        let corrupt_worker = corrupt.running("worker");
        bind_session(
            &corrupt,
            &corrupt_worker.id,
            "sess-while-corrupt",
            SessionHostCapabilities::WorkflowCompletion,
        );
        corrupt_repo
            .park_node_run(&corrupt_worker.id, &corrupt_payload, 200)
            .unwrap();
        assert!(
            !corrupt_repo
                .active_interactive_waiting(&corrupt_worker.id)
                .unwrap()
        );

        let ctx = corrupt_repo
            .find_execution_context(&corrupt.run_id)
            .unwrap()
            .unwrap();
        let parsed = WorkflowGraph::parse(&ctx.graph_json).unwrap();
        let nodes = corrupt_repo.list_node_runs(&corrupt.run_id).unwrap();
        let waiting = stable_waiting_nodes(&corrupt_repo, &parsed, &nodes).unwrap();
        assert!(
            !waiting.contains(&corrupt_worker.id),
            "reconcile must not retain corrupt completion snapshot {corrupt_payload}"
        );

        sweep_one_run(&corrupt_repo, &corrupt.run_id, 300).unwrap();
        assert_eq!(
            corrupt_repo
                .find_execution_context(&corrupt.run_id)
                .unwrap()
                .unwrap()
                .run
                .status,
            WorkflowRunStatus::Failed
        );
    }

    // 5. Missing/deleted session row fails closed on boot sweep (V23).
    let missing_sess = start_scoped_interactive(true, false, false);
    let missing_repo = missing_sess.repository();
    let missing_worker = missing_sess.running("worker");
    bind_session(
        &missing_sess,
        &missing_worker.id,
        "sess-while-deleted",
        SessionHostCapabilities::WorkflowCompletion,
    );
    missing_repo
        .park_node_run(&missing_worker.id, &interactive_park_snapshot(), 200)
        .unwrap();
    let db =
        rusqlite::Connection::open(missing_sess.temp.path().join("repository.sqlite3")).unwrap();
    db.execute(
        "UPDATE sessions SET is_deleted = 1 WHERE id = 'sess-while-deleted'",
        [],
    )
    .unwrap();
    assert!(
        !missing_repo
            .active_interactive_waiting(&missing_worker.id)
            .unwrap()
    );
    sweep_one_run(&missing_repo, &missing_sess.run_id, 300).unwrap();
    assert_eq!(
        missing_repo
            .find_execution_context(&missing_sess.run_id)
            .unwrap()
            .unwrap()
            .run
            .status,
        WorkflowRunStatus::Failed
    );
}

/// V07 / V26: `prepare_completion` re-verifies `active_interactive_position` and resolves the
/// effective debug-revised graph (instead of only the frozen snapshot graph).
#[test]
fn prepare_completion_enforces_active_position_and_uses_revised_graph() {
    // 1. Frozen graph has `failureBlock.criteria = "checks pass"`, while a local debug revision
    // updates `/agentConfig/failureBlock/criteria` to `"revised checks pass"`. Verify
    // `revised_graph` resolves the revised criteria and `prepare_completion` completes against
    // that effective graph (V26).
    let h = start_scoped_interactive(true, true, false);
    let repo = h.repository();
    let worker = h.running("worker");
    bind_session(
        &h,
        &worker.id,
        "sess-revised-prepare",
        SessionHostCapabilities::WorkflowCompletion
            .union(SessionHostCapabilities::WorkflowTaskVerdict),
    );

    let snapshot_id = repo
        .find_execution_context(&h.run_id)
        .unwrap()
        .unwrap()
        .run
        .snapshot_id
        .to_string();
    let loop_owner = repo
        .list_node_runs(&h.run_id)
        .unwrap()
        .into_iter()
        .find(|row| row.node_id == "container")
        .unwrap();
    let db = rusqlite::Connection::open(h.temp.path().join("repository.sqlite3")).unwrap();
    let root_scope: String = db
        .query_row(
            "SELECT scope_id FROM workflow_run_root_scopes WHERE run_id = ?1",
            [h.run_id.as_ref()],
            |r| r.get(0),
        )
        .unwrap();
    let plan = json!({
        "target": {
            "nodeId": "worker",
            "scopeId": worker.scope_id.as_ref(),
            "containerNodeRunId": loop_owner.id.as_ref(),
            "round": 0
        },
        "fenceNodes": ["worker"],
        "potentialDispatchNodes": ["worker"]
    });
    let patch = json!([
        { "op": "replace", "path": "/agentConfig/failureBlock/criteria", "value": "revised checks pass" }
    ]);
    db.execute(
        "INSERT INTO workflow_debug_previews(id, run_id, snapshot_id, root_scope, node_type, read_nodes, read_facts, base_revision, patch, plan)
         VALUES('rev-1', ?1, ?2, ?3, 'agent', '[]', '{}', 0, ?4, ?5)",
        rusqlite::params![
            h.run_id.as_ref(),
            snapshot_id,
            root_scope,
            patch.to_string(),
            plan.to_string()
        ],
    )
    .unwrap();
    db.execute(
        "INSERT INTO workflow_debug_operations(run_id, request_id, preview_id, state, revision, prior_status)
         VALUES(?1, 'rev-1', 'rev-1', 'applied', 1, 1)",
        [h.run_id.as_ref()],
    )
    .unwrap();
    let updated = db
        .execute(
            "UPDATE workflow_debug_attempts SET revision = 1 WHERE node_run_id = ?1",
            [worker.id.as_ref()],
        )
        .unwrap();
    assert_eq!(
        updated, 1,
        "worker attempt must have workflow_debug_attempts row"
    );

    let revised = repo
        .revised_graph(&h.run_id, &worker.id)
        .unwrap()
        .expect("debug revision must resolve for worker attempt");
    assert_eq!(
        revised
            .execution_node("worker")
            .and_then(|n| n.agent_config.as_ref())
            .and_then(|c| c.failure_block_criteria.as_deref()),
        Some("revised checks pass")
    );

    // Write minimal durable session history matching TurnKey(0, 2) with assistant output "done".
    let sessions_root = h.temp.path().join("sessions");
    let baselines_root = h.temp.path().join("baselines");
    let worktree_root = h.temp.path().join("worktree");
    std::fs::create_dir_all(&baselines_root).unwrap();
    std::fs::create_dir_all(&worktree_root).unwrap();
    let history_path = ora_history::history_path(&sessions_root, "sess-revised-prepare").unwrap();
    std::fs::create_dir_all(history_path.parent().unwrap()).unwrap();
    let user_line = ora_history::HistoryLine::new(
        "2026-12-23T10:00:00+08:00",
        0,
        ora_history::HistoryRecord::Update {
            update: Box::new(
                agent_client_protocol_schema::v1::SessionUpdate::UserMessageChunk(
                    agent_client_protocol_schema::v1::ContentChunk::new(
                        agent_client_protocol_schema::v1::ContentBlock::Text(
                            agent_client_protocol_schema::v1::TextContent::new("continue"),
                        ),
                    ),
                ),
            ),
            tool_timing: None,
        },
    );
    let assistant_line = ora_history::HistoryLine::new(
        "2026-12-23T10:00:01+08:00",
        1,
        ora_history::HistoryRecord::Update {
            update: Box::new(
                agent_client_protocol_schema::v1::SessionUpdate::AgentMessageChunk(
                    agent_client_protocol_schema::v1::ContentChunk::new(
                        agent_client_protocol_schema::v1::ContentBlock::Text(
                            agent_client_protocol_schema::v1::TextContent::new("done"),
                        ),
                    ),
                ),
            ),
            tool_timing: None,
        },
    );
    let ended_line = ora_history::HistoryLine::new(
        "2026-12-23T10:00:02+08:00",
        2,
        ora_history::HistoryRecord::TurnEnded {
            stop_reason: agent_client_protocol_schema::v1::StopReason::EndTurn,
            ended_by: None,
            failure: None,
        },
    );
    let content = format!(
        "{}\n{}\n{}\n",
        serde_json::to_string(&user_line).unwrap(),
        serde_json::to_string(&assistant_line).unwrap(),
        serde_json::to_string(&ended_line).unwrap(),
    );
    std::fs::write(&history_path, content).unwrap();

    // Park worker with a valid snapshot and force-complete against the revised graph.
    let matching_snapshot = CompletionSnapshot {
        user_seq: Some(0),
        turn_key: Some(TurnKey {
            user_seq: 0,
            ended_seq: 2,
        }),
        stop_reason: Some("end_turn".to_string()),
        turn_origin: Some(TurnOrigin::Human),
        stop_cause: None,
        park_kind: None,
        blockers: Vec::new(),
        warnings: Vec::new(),
        output_digest: Some(format!("sha256:{}", ora_utils::hash::sha256_hex(b"done"))),
        provisional: false,
    };
    let mut matching_payload = completion_payload_with_meta(
        &matching_snapshot,
        &CompletionMeta {
            policy: CompletionPolicy::Agent,
            agent_signal: Some(super::completion_snapshot::AgentSignal {
                signal_id: "sig-revised".to_string(),
                requested_at: 190,
                turn_key: TurnKey {
                    user_seq: 0,
                    ended_seq: 2,
                },
            }),
            confirmation: Some(super::completion_snapshot::CompletionConfirmation {
                by: super::completion_snapshot::ConfirmationBy::Human,
                at: 195,
            }),
            auto_accept: false,
        },
    );
    // Attach a passed task verdict matching the *revised* criteria ("revised checks pass", NOT
    // the frozen criteria "checks pass"). Non-force `prepare_completion` only succeeds if it
    // reads the revised graph; reverting to the frozen graph fails with TaskVerdictExpired.
    matching_payload["completion"]["taskVerdict"] = json!({
        "status": "passed",
        "criteriaSnapshot": "revised checks pass",
        "reason": "revised checks ok",
        "unmetCriteria": [],
        "evaluatedAt": 195,
        "turnKey": { "userSeq": 0, "endedSeq": 2 },
        "outputDigest": matching_snapshot.output_digest,
        "declaredFiles": []
    });
    repo.park_node_run(&worker.id, &matching_payload, 200)
        .unwrap();

    let prepared = prepare_completion(
        &h.pool,
        &sessions_root,
        &baselines_root,
        &worktree_root,
        &h.run_id,
        ("worker", &worker.id),
        CompletionApproval::PLAIN,
    )
    .expect("non-force prepare_completion must accept verdict matching revised criteria");
    assert_eq!(prepared.output.as_deref(), Some("done"));

    // 2. If active_interactive_position becomes false (e.g., parent loop is no longer Running),
    // prepare_completion must fail closed with WorkflowNodeNotAwaitingInput even if the child row
    // is still Pending (V07).
    db.execute(
        "UPDATE workflow_node_runs SET status = 4 WHERE id = ?1",
        [loop_owner.id.as_ref()],
    )
    .unwrap();
    let err = prepare_completion(
        &h.pool,
        &sessions_root,
        &baselines_root,
        &worktree_root,
        &h.run_id,
        ("worker", &worker.id),
        CompletionApproval::PLAIN,
    )
    .expect_err("prepare_completion must reject inactive execution position");
    assert!(
        err.to_string().contains("not awaiting input")
            || err.to_string().contains("WorkflowNodeNotAwaitingInput"),
        "unexpected error: {err:?}"
    );
}

/// Blocking #1 & #2: when the last in-flight interactive turn in a failed `foreach` (`continue`)
/// item ends on a default interactive node (`autoAcceptAgentCompletion: false`) — either via the
/// real human-turn cleanup (`settle_ended_workflow_turn` -> `end_human_turn_with_signal`) or via
/// `restore_admitted_turn` after a failed turn start — it compensates to `Cancelled` (never leaving
/// an orphan `Pending`), settles item 0 once in the ledger, and automatically dispatches item 1
/// without any manual `engine.resume`.
#[tokio::test]
async fn foreach_failed_item_last_interactive_turn_and_restore_advance_next_item() {
    use super::interactive::{
        AgentSignalStore, CompletingNodeRuns, begin_human_turn, restore_admitted_turn,
        settle_ended_workflow_turn,
    };
    use super::test_fixture::{NoopExecutor, seeded_workflow};
    use super::transitions::WorkflowRunTransitions;
    use crate::Backend;
    use crate::test_backend::backend_paths;
    use ora_application::{UuidWorkflowNodeRunIdGenerator, WorkflowRunEngine, WorkflowRunPayload};
    use ora_contracts::{CreateWorkflowRunRequest, WorkflowRunLocale};
    use ora_db::{
        DatabaseBootstrapper, DatabaseLocation, SqliteWorkflowRunEngineRepository,
        default_migration_catalog,
    };
    use ora_domain::{SessionId, WorkflowRunId};
    use std::collections::BTreeMap;
    use tempfile::TempDir;

    let setup_backend_foreach = |session_tag: &str| {
        let temp = TempDir::new().unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let pool = DatabaseBootstrapper::new(crate::test_clock::TestClock)
            .bootstrap_repository_pool(
                &DatabaseLocation::path(&temp.path().join("ora.sqlite3")),
                &default_migration_catalog().unwrap(),
            )
            .unwrap();
        // Default interactive node: `autoAcceptAgentCompletion` is omitted (`false`).
        let raw = scoped_interactive_graph(false, false, true);
        assert!(!raw.contains("autoAcceptAgentCompletion"));
        let seeded = seeded_workflow(&temp, &pool, &raw);
        let run_id_str = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id.clone(),
                workflow_id: seeded.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                allow_agent_switch: None,
                preferred_agent: None,
                inject_last_failure: None,
            })
            .unwrap()
            .run
            .id;
        let run_id = WorkflowRunId::new(&run_id_str);
        let repo = SqliteWorkflowRunEngineRepository::new(pool.clone());
        repo.update_run_input(
            &run_id,
            Some("kickoff".to_string()),
            BTreeMap::from([("items".to_string(), json!(["i0", "i1"]))]),
            35,
        )
        .unwrap();
        // Start item 0 with `NoopExecutor` so no real ACP process races the test before cleanup;
        // the compensated-park advance still runs through the real `Backend`'s `WorkflowRuns`.
        WorkflowRunEngine::new(
            repo.clone(),
            NoopExecutor,
            UuidWorkflowNodeRunIdGenerator::new(),
            crate::clock::SystemClock,
        )
        .start(&run_id)
        .unwrap();
        let rows = repo.list_node_runs(&run_id).unwrap();
        let worker = rows
            .iter()
            .find(|r| r.node_id == "worker" && r.iteration == Some(0))
            .unwrap()
            .clone();
        let sibling = rows
            .iter()
            .find(|r| r.node_id == "sibling" && r.iteration == Some(0))
            .unwrap()
            .clone();
        let session_id = SessionId::new(session_tag);
        let workspace_id = repo
            .find_execution_context(&run_id)
            .unwrap()
            .unwrap()
            .workspace
            .id;
        SqliteSessionRepository::new(pool.clone())
            .create_session(Session {
                id: session_id.clone(),
                workspace_id,
                agent_ref: AgentRef::parse("claude").unwrap(),
                agent_session_id: session_tag.to_string(),
                title: None,
                status: SessionStatus::Running,
                history_state: HistoryState::Writable,
                mcp_selection: SessionMcpSelection::Automatic,
                host_capabilities: SessionHostCapabilities::WorkflowCompletion,
                lineage: None,
                entry_id: None,
                edited_from_id: None,
                branch_number: None,
                edit_accepted: None,
                manual_title: None,
                audit_fields: AuditFields::new(100, 100, false),
            })
            .unwrap();
        repo.bind_node_run_session(&worker.id, &session_id, 100)
            .unwrap();
        (temp, backend, runs, pool, repo, run_id, worker, sibling)
    };

    // Part A: in-flight interactive worker (auto_accept = false) in failed item 0 ends via
    // `settle_ended_workflow_turn` (production cleanup path -> `end_human_turn_with_signal`).
    let (temp_a, _backend_a, runs_a, pool_a, repo_a, run_id_a, worker_a, sibling_a) =
        setup_backend_foreach("sess-foreach-drain-a");
    repo_a
        .fail_node(
            &sibling_a.id,
            NodeFailure::new(NodeFailureKind::Session, "sibling boom"),
            ora_application::FailurePropagation::Composite,
            150,
        )
        .unwrap();
    let transitions_a = Arc::new(WorkflowRunTransitions::new(
        pool_a.clone(),
        Arc::new(ora_application::NoRunInvalidations),
        KeyedResourceLocks::new(),
    ));
    let signals_a = Arc::new(AgentSignalStore::default());
    settle_ended_workflow_turn(
        &pool_a,
        &temp_a.path().join("sessions"),
        &temp_a.path().join("baselines"),
        &transitions_a,
        &worker_a.id,
        None,
        CompletionPolicy::EndTurn,
        /*auto_accept*/ false,
        Some(signals_a),
        None,
        None,
        None,
        Some(Arc::downgrade(&runs_a)),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        repo_a
            .find_node_run_by_id(&worker_a.id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Cancelled
    );
    let payload_a: WorkflowRunPayload = serde_json::from_str(
        repo_a
            .find_execution_context(&run_id_a)
            .unwrap()
            .unwrap()
            .run
            .payload
            .as_deref()
            .unwrap(),
    )
    .unwrap();
    let ledger_a = payload_a
        .iteration_ledger("container")
        .expect("iteration ledger recorded after item 0 drained");
    assert_eq!(ledger_a.len(), 1);
    assert!(matches!(
        ledger_a.get(&0),
        Some(ora_application::RoundOutcome::Failed { .. })
    ));
    let item1_worker_a = repo_a
        .list_node_runs(&run_id_a)
        .unwrap()
        .into_iter()
        .find(|row| row.node_id == "worker" && row.iteration == Some(1))
        .expect("item 1 worker must start automatically after compensated park");
    assert_eq!(item1_worker_a.status, WorkflowNodeStatus::Running);

    // Part B: failed turn start in failed item 0 rolls back via `restore_admitted_turn`
    // (production restore path) and automatically settles item 0 once and dispatches item 1.
    let (_temp_b, _backend_b, runs_b, pool_b, repo_b, run_id_b, worker_b, sibling_b) =
        setup_backend_foreach("sess-foreach-drain-b");
    repo_b
        .park_node_run(&worker_b.id, &interactive_park_snapshot(), 200)
        .unwrap();
    let transitions_b = Arc::new(WorkflowRunTransitions::new(
        pool_b.clone(),
        Arc::new(ora_application::NoRunInvalidations),
        KeyedResourceLocks::new(),
    ));
    let admission_b = begin_human_turn(
        &pool_b,
        &KeyedResourceLocks::new(),
        &Arc::new(CompletingNodeRuns::default()),
        &transitions_b,
        "sess-foreach-drain-b",
    )
    .await
    .unwrap();
    repo_b
        .fail_node(
            &sibling_b.id,
            NodeFailure::new(NodeFailureKind::Session, "sibling boom during start"),
            ora_application::FailurePropagation::Composite,
            215,
        )
        .unwrap();
    let signals_b = AgentSignalStore::default();
    let weak_b = Arc::downgrade(&runs_b);
    restore_admitted_turn(
        &pool_b,
        &transitions_b,
        &admission_b,
        None,
        &signals_b,
        None,
        Some(&weak_b),
    )
    .await
    .unwrap();
    assert_eq!(
        repo_b
            .find_node_run_by_id(&worker_b.id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Cancelled
    );
    let payload_b: WorkflowRunPayload = serde_json::from_str(
        repo_b
            .find_execution_context(&run_id_b)
            .unwrap()
            .unwrap()
            .run
            .payload
            .as_deref()
            .unwrap(),
    )
    .unwrap();
    let ledger_b = payload_b
        .iteration_ledger("container")
        .expect("iteration ledger recorded after restore_admitted_turn");
    assert_eq!(ledger_b.len(), 1);
    assert!(matches!(
        ledger_b.get(&0),
        Some(ora_application::RoundOutcome::Failed { .. })
    ));
    let item1_worker_b = repo_b
        .list_node_runs(&run_id_b)
        .unwrap()
        .into_iter()
        .find(|row| row.node_id == "worker" && row.iteration == Some(1))
        .expect("item 1 worker must start automatically after restore_admitted_turn");
    assert_eq!(item1_worker_b.status, WorkflowNodeStatus::Running);
}

/// Blocking #3: root-level interactive Pending wait survives boot sweep even when another root
/// branch has already failed the run (preserving pre-upgrade resume reconnection semantics).
#[test]
fn root_interactive_wait_survives_boot_sweep_on_failed_run() {
    let mut interactive = agent("interactive", retry(false, 0, 0));
    interactive["data"]["agentConfig"]["interactive"] = json!(true);
    let other = agent("other", retry(false, 0, 0));
    let raw = graph(
        vec![
            json!({"id": "start", "data": {"kind": "start"}}),
            interactive,
            other,
            json!({"id": "out", "data": {"kind": "output", "outputs": []}}),
        ],
        &[
            ("start", "interactive"),
            ("interactive", "out"),
            ("start", "other"),
            ("other", "out"),
        ],
    );
    let h = Harness::start(&raw);
    let repo = h.repository();
    let parked = h.running("interactive");
    let failing = h.running("other");
    bind_session(
        &h,
        &parked.id,
        "sess-root-failed-run",
        SessionHostCapabilities::WorkflowCompletion,
    );
    repo.park_node_run(&parked.id, &json!({}), 110).unwrap();
    h.engine
        .fail_node(
            &h.run_id,
            &failing.id,
            NodeFailure::new(NodeFailureKind::Session, "other branch failed"),
        )
        .unwrap();
    assert_eq!(
        repo.find_execution_context(&h.run_id)
            .unwrap()
            .unwrap()
            .run
            .status,
        WorkflowRunStatus::Failed
    );
    sweep_one_run(&repo, &h.run_id, 120).unwrap();
    sweep_one_run(&repo, &h.run_id, 130).unwrap();
    assert_eq!(
        repo.find_node_run_by_id(&parked.id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Pending
    );
}
