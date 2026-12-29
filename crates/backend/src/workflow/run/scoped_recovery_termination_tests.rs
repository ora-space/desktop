//! Direct behavioral evidence for scoped task-verdict recovery gaps (V17, V18, V22)
//! and owner termination / incomplete evidence / late-report safety (V24, V25).

use super::engine::reconcile_running_workflow_runs;
use super::loop_exit_tests::PendingCleanup;
use super::recovery::sweep_one_run;
use super::retry_tests::{DispatchLog, Harness, agent, graph, retry};
use super::test_fixture::{bootstrap, locks, started_run_with};
use ora_application::{
    AdvanceWorkflowRunResult, NodeFailure, NodeFailureKind, SessionRepository,
    UuidWorkflowNodeRunIdGenerator, WorkflowRunEngine, WorkflowRunEngineRepository,
};
use ora_db::{RepositoryPool, SqliteSessionRepository, SqliteWorkflowRunEngineRepository};
use ora_domain::{
    AgentRef, AuditFields, HistoryState, Session, SessionHostCapabilities, SessionId,
    SessionMcpSelection, SessionStatus, WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunStatus,
    WorkflowScopeId,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Runs the production startup reconcile entrypoint against `pool` and returns recorded dispatches.
fn run_startup_reconcile(
    pool: &RepositoryPool,
    times: usize,
) -> Vec<(String, String, WorkflowScopeId)> {
    let log = DispatchLog::default();
    let engine = Arc::new(WorkflowRunEngine::new(
        SqliteWorkflowRunEngineRepository::new(pool.clone()),
        log.clone(),
        UuidWorkflowNodeRunIdGenerator::new(),
        crate::clock::SystemClock,
    ));
    let run_locks = locks().0;
    for _ in 0..times {
        reconcile_running_workflow_runs(&engine, &run_locks, pool);
    }
    log.0
        .lock()
        .unwrap()
        .iter()
        .map(|d| (d.node_id.clone(), d.node_run_id.clone(), d.scope_id.clone()))
        .collect()
}

/// Builds a failed task-verdict park payload with candidate output and file changes.
fn park_payload(output: &str, file_changes: Value) -> Value {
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

/// Builds a foreach or while graph with verdict-blocked `worker`, optional `sibling`, and optional `outer`.
fn scoped_graph(
    is_while: bool,
    error_strategy: &str,
    with_sibling: bool,
    with_outer: bool,
) -> String {
    let mut worker = agent("worker", retry(false, 0, 0));
    worker["parentId"] = json!("container");
    worker["data"]["agentConfig"]["schemaVersion"] = json!(8);
    worker["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "checks pass"});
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
                "errorStrategy": error_strategy,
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
            {"name": "collected", "variableSelector": ["container", "output"]},
            {"name": "failedCount", "variableSelector": ["container", "failed_count"]}
        ]}}));
    }
    if with_outer {
        nodes.push(agent("outer", retry(false, 0, 0)));
        edges.push(("start", "outer"));
    }
    let mut doc: Value = serde_json::from_str(&graph(nodes, &edges)).unwrap();
    if is_while {
        doc["schemaVersion"] = json!(2);
    }
    doc.to_string()
}

fn start_scoped(
    is_while: bool,
    error_strategy: &str,
    with_sibling: bool,
    with_outer: bool,
) -> Harness {
    let raw = scoped_graph(is_while, error_strategy, with_sibling, with_outer);
    if is_while {
        return Harness::start(&raw);
    }
    let h = Harness::pending(&raw);
    h.repository()
        .update_run_input(
            &h.run_id,
            Some("kickoff".to_string()),
            BTreeMap::from([("items".to_string(), json!(["i0", "i1"]))]),
            35,
        )
        .unwrap();
    h.engine.start(&h.run_id).unwrap();
    h
}

/// V17 gap: root-level interactive wait survives boot recovery while an independent ready
/// root branch is dispatched without re-dispatching the parked interactive attempt.
#[test]
fn root_interactive_wait_boot_recovery_dispatches_ready_independent_branch() {
    let mut interactive = agent("interactive", retry(false, 0, 0));
    interactive["data"]["agentConfig"]["interactive"] = json!(true);
    let gate = agent("gate", retry(false, 0, 0));
    let indep = agent("indep", retry(false, 0, 0));
    let raw = graph(
        vec![
            json!({"id": "start", "data": {"kind": "start"}}),
            interactive,
            gate,
            indep,
            json!({"id": "out", "data": {"kind": "output", "outputs": []}}),
        ],
        &[
            ("start", "interactive"),
            ("interactive", "out"),
            ("start", "gate"),
            ("gate", "indep"),
            ("indep", "out"),
        ],
    );
    let h = Harness::start(&raw);
    let repo = h.repository();
    let parked = h.running("interactive");
    let gate_row = h.running("gate");

    // Bind a visible session and park the root interactive node.
    let workspace_id = repo
        .find_execution_context(&h.run_id)
        .unwrap()
        .unwrap()
        .workspace
        .id;
    let session_id = SessionId::new("sess-root-interactive-v17");
    SqliteSessionRepository::new(h.pool.clone())
        .create_session(Session {
            id: session_id.clone(),
            workspace_id,
            agent_ref: AgentRef::parse("claude").unwrap(),
            agent_session_id: "sess-root-interactive-v17".to_string(),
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
    repo.bind_node_run_session(&parked.id, &session_id, 100)
        .unwrap();
    repo.park_node_run(&parked.id, &json!({}), 110).unwrap();

    // Simulate crash right after `gate` succeeded before `indep` was dispatched.
    let db = rusqlite::Connection::open(h.temp.path().join("repository.sqlite3")).unwrap();
    db.execute(
        "UPDATE workflow_node_runs SET status = 2, output = 'ok', finished_at = 115 WHERE id = ?1",
        [gate_row.id.as_ref()],
    )
    .unwrap();

    let interactive_dispatches = h.dispatched("interactive");
    assert_eq!(h.dispatched("indep").len(), 0);

    // Repeated boot sweeps before resume must keep `interactive` Pending without re-dispatching.
    for ts in [120, 125] {
        sweep_one_run(&repo, &h.run_id, ts).unwrap();
        assert_eq!(h.dispatched("interactive"), interactive_dispatches);
        assert_eq!(
            repo.find_node_run_by_id(&parked.id)
                .unwrap()
                .unwrap()
                .status,
            WorkflowNodeStatus::Pending
        );
    }
    // Startup reconcile dispatches only the independent ready branch (`indep`), not `interactive`.
    let reconciled = run_startup_reconcile(&h.pool, 2);
    assert!(
        !reconciled
            .iter()
            .any(|(node_id, _, _)| node_id == "interactive")
    );
    assert_eq!(
        reconciled
            .iter()
            .filter(|(node_id, _, _)| node_id == "indep")
            .count(),
        1
    );
    assert_eq!(
        repo.find_node_run_by_id(&parked.id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Pending
    );
    let indep_row = h.running("indep");
    h.complete(&indep_row.id, "done-indep", 140);
    assert_eq!(h.run().status, WorkflowRunStatus::Running);
    assert_eq!(h.dispatched("out").len(), 0);
}

/// V18 gap: while round 2 parks `worker`, an independent ready branch inside the same active
/// round is dispatched on boot recovery while `worker` stays parked at the same scope and can
/// later retry to completion.
#[test]
fn while_active_round_ready_independent_branch_dispatches_on_recovery() {
    let mut worker = agent("worker", retry(false, 0, 0));
    worker["parentId"] = json!("container");
    worker["data"]["containerId"] = json!("container");
    worker["data"]["agentConfig"]["schemaVersion"] = json!(8);
    worker["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "checks pass"});
    let mut prep = agent("prep", retry(false, 0, 0));
    prep["parentId"] = json!("container");
    prep["data"]["containerId"] = json!("container");
    let mut indep = agent("indep", retry(false, 0, 0));
    indep["parentId"] = json!("container");
    indep["data"]["containerId"] = json!("container");

    let mut doc: Value = serde_json::from_str(&graph(
        vec![
            json!({"id": "start", "data": {"kind": "start"}}),
            json!({"id": "container", "data": {"kind": "loop", "loopConfig": {
                "maxIterations": 3,
                "maxIterationsBehavior": "fail",
                "variables": [{"name": "draft", "valueType": "string",
                    "initial": {"kind": "constant", "value": "seed"}, "feedback": ["worker", "output"]}],
                "until": {"logic": "and", "conditions": [
                    {"variableSelector": ["worker", "output"], "operator": "equals", "value": "done"}
                ]},
                "outputs": [{"name": "result", "variableSelector": ["worker", "output"]}]
            }}}),
            json!({"id": "entry", "parentId": "container", "data": {"kind": "start", "containerId": "container"}}),
            worker,
            prep,
            indep,
            json!({"id": "out", "data": {"kind": "output", "outputs": [
                {"name": "result", "variableSelector": ["container", "result"]}
            ]}}),
        ],
        &[
            ("start", "container"),
            ("container", "out"),
            ("entry", "worker"),
            ("entry", "prep"),
            ("prep", "indep"),
        ],
    ))
    .unwrap();
    doc["schemaVersion"] = json!(2);

    let h = Harness::start(&doc.to_string());
    let repo = h.repository();

    // Complete round 1.
    let w1 = h.running("worker");
    let p1 = h.running("prep");
    h.complete(&p1.id, "p1", 100);
    let i1 = h.running("indep");
    h.complete(&i1.id, "i1", 101);
    h.complete(&w1.id, "r1", 102);

    // Round 2 starts: park `worker` and mark `prep` succeeded without advancing (simulating crash
    // before `indep` is dispatched in round 2).
    let w2 = h.running("worker");
    let p2 = h.running("prep");
    assert_ne!(w2.scope_id, w1.scope_id);
    assert_eq!(w2.scope_id, p2.scope_id);
    repo.park_node_run(&w2.id, &park_payload("cand-r2", json!([])), 110)
        .unwrap();
    let db = rusqlite::Connection::open(h.temp.path().join("repository.sqlite3")).unwrap();
    db.execute(
        "UPDATE workflow_node_runs SET status = 2, output = 'p2', finished_at = 115 WHERE id = ?1",
        [p2.id.as_ref()],
    )
    .unwrap();

    let worker_dispatches = h.dispatched("worker");
    assert_eq!(h.dispatched("indep").len(), 1);

    // Repeated boot sweeps before resume keep round 2 `worker` Pending without re-dispatching.
    for ts in [120, 125] {
        sweep_one_run(&repo, &h.run_id, ts).unwrap();
        assert_eq!(h.dispatched("worker"), worker_dispatches);
        assert_eq!(
            repo.find_node_run_by_id(&w2.id).unwrap().unwrap().status,
            WorkflowNodeStatus::Pending
        );
    }
    // Startup reconcile dispatches the independent ready node inside the active round scope.
    let reconciled = run_startup_reconcile(&h.pool, 2);
    assert!(!reconciled.iter().any(|(node_id, _, _)| node_id == "worker"));
    assert_eq!(
        repo.find_node_run_by_id(&w2.id).unwrap().unwrap().status,
        WorkflowNodeStatus::Pending
    );

    // Independent ready node inside round 2 was dispatched in the exact active scope.
    let indep_reconciled: Vec<_> = reconciled
        .iter()
        .filter(|(node_id, _, _)| node_id == "indep")
        .collect();
    assert_eq!(indep_reconciled.len(), 1);
    assert_eq!(indep_reconciled[0].2, w2.scope_id);
    let i2 = h.running("indep");
    assert_eq!(i2.scope_id, w2.scope_id);
    h.complete(&i2.id, "i2", 140);

    // Manual retry of round 2 `worker` dispatches in the same scope and finishes the run.
    let replacement = repo
        .retry_blocked_agent(
            &h.run_id,
            &w2.id,
            &WorkflowNodeRunId::new("replacement-w2"),
            None,
            150,
        )
        .unwrap()
        .expect("replacement attempt created");
    assert_eq!(replacement.scope_id, w2.scope_id);
    h.set_now(150);
    h.engine
        .dispatch_blocked_retry(&h.run_id, &replacement)
        .unwrap();
    let dispatches = h.dispatches();
    let retried = dispatches.last().unwrap();
    assert_eq!(retried.node_run_id, replacement.id.to_string());
    assert_eq!(retried.scope_id, w2.scope_id);
    h.complete(&replacement.id, "done", 160);
    assert_eq!(h.run().status, WorkflowRunStatus::Succeeded);
    let output: Value = serde_json::from_str(h.run().output.as_deref().unwrap()).unwrap();
    assert_eq!(output["result"], "done");
}

/// V22 gap: misowned Pending rows (belonging to an already-settled foreach item or an inactive
/// historical while round scope) fail closed idempotently on repeated boot sweeps.
#[test]
fn scoped_misowned_pending_fails_closed_on_repeated_boot_sweep() {
    for is_while in [false, true] {
        let h = start_scoped(is_while, "continue", false, false);
        let repo = h.repository();
        let first = h.running("worker");
        h.complete(&first.id, "r1", 100);

        let second = h.running("worker");
        repo.park_node_run(&second.id, &park_payload("cand-2", json!([])), 110)
            .unwrap();

        // Corrupt ownership so a Pending row no longer belongs to a live execution position:
        // for `while`, keep round 2 legally parked while leaving a stale Pending row in the
        // already-closed round 1 scope; for `foreach`, point `second` at already-settled item 0
        // (soft-deleting the old item 0 row to satisfy the unique index).
        let db = rusqlite::Connection::open(h.temp.path().join("repository.sqlite3")).unwrap();
        let misowned_id = if is_while {
            db.execute(
                "UPDATE workflow_node_runs SET status = 0, output = NULL, finished_at = NULL, payload = ?2 WHERE id = ?1",
                [
                    first.id.to_string(),
                    park_payload("stale", json!([])).to_string(),
                ],
            )
            .unwrap();
            first.id.clone()
        } else {
            db.execute(
                "UPDATE workflow_node_runs SET is_deleted = 1 WHERE id = ?1",
                [first.id.as_ref()],
            )
            .unwrap();
            db.execute(
                "UPDATE workflow_node_runs SET iteration = 0 WHERE id = ?1",
                [second.id.as_ref()],
            )
            .unwrap();
            second.id.clone()
        };

        let dispatches_before = h.dispatched("worker");
        sweep_one_run(&repo, &h.run_id, 120).unwrap();
        let failed = h.run();
        assert_eq!(failed.status, WorkflowRunStatus::Failed);
        let row = repo.find_node_run_by_id(&misowned_id).unwrap().unwrap();
        assert_eq!(row.status, WorkflowNodeStatus::Failed);
        assert!(
            row.error.as_deref().is_some_and(|msg| !msg.is_empty()),
            "misowned Pending must record non-empty failure reason"
        );
        assert_eq!(h.dispatched("worker"), dispatches_before);
        assert_eq!(h.dispatched("out").len(), 0);

        sweep_one_run(&repo, &h.run_id, 130).unwrap();
        assert_eq!(h.run(), failed);
        assert_eq!(
            repo.find_node_run_by_id(&misowned_id).unwrap().unwrap(),
            row
        );
        assert_eq!(h.dispatched("worker"), dispatches_before);
        assert_eq!(h.dispatched("out").len(), 0);
    }
}

/// V24: while same-round sibling fatal failure and `loopExit` cleanup failure both fail closed,
/// preserve top-level candidate `file_changes` evidence, do not publish frozen exit outputs,
/// reject stale retries, and stay idempotent on repeated completion callbacks.
#[test]
fn while_sibling_fatal_failure_and_loop_exit_cleanup_failure_fail_closed() {
    // 1. Same-round sibling fatal failure cancels parked worker and preserves top-level evidence.
    let evidence = json!([{"path": "draft.rs", "additions": 3, "deletions": 1}]);
    let h = start_scoped(true, "fail", true, false);
    let repo = h.repository();
    let worker = h.running("worker");
    let sibling = h.running("sibling");
    repo.park_node_run(&worker.id, &park_payload("cand-v24", evidence.clone()), 110)
        .unwrap();

    h.engine
        .fail_node(
            &h.run_id,
            &sibling.id,
            NodeFailure::new(NodeFailureKind::Session, "sibling crashed"),
        )
        .unwrap();
    assert_eq!(h.run().status, WorkflowRunStatus::Failed);
    let cancelled = repo.find_node_run_by_id(&worker.id).unwrap().unwrap();
    assert_eq!(cancelled.status, WorkflowNodeStatus::Cancelled);
    let payload: Value = serde_json::from_str(cancelled.payload.as_deref().unwrap()).unwrap();
    assert_eq!(payload["file_changes"], evidence);
    assert!(
        repo.retry_blocked_agent(
            &h.run_id,
            &worker.id,
            &WorkflowNodeRunId::new("stale-retry-v24-sibling"),
            None,
            120,
        )
        .unwrap()
        .is_none(),
        "stale retry must be rejected after same-round fatal failure"
    );
    assert_eq!(h.dispatched("out").len(), 0);

    // 2. `loopExit` cleanup failure fails closed without publishing frozen exit output.
    let mut exit_worker = agent("worker", retry(false, 0, 0));
    exit_worker["parentId"] = json!("container");
    exit_worker["data"]["containerId"] = json!("container");
    exit_worker["data"]["agentConfig"]["schemaVersion"] = json!(8);
    exit_worker["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "checks pass"});
    let mut decider = agent("decider", retry(false, 0, 0));
    decider["parentId"] = json!("container");
    decider["data"]["containerId"] = json!("container");

    let mut exit_doc: Value = serde_json::from_str(&graph(
        vec![
            json!({"id": "start", "data": {"kind": "start"}}),
            json!({"id": "container", "data": {"kind": "loop", "loopConfig": {
                "maxIterations": 3,
                "maxIterationsBehavior": "fail",
                "variables": [{"name": "draft", "valueType": "string",
                    "initial": {"kind": "constant", "value": "seed"}, "feedback": ["worker", "output"]}],
                "until": {"logic": "and", "conditions": [
                    {"variableSelector": ["worker", "output"], "operator": "equals", "value": "done"}
                ]},
                "outputs": [{"name": "result", "variableSelector": ["decider", "output"]}]
            }}}),
            json!({"id": "entry", "parentId": "container", "data": {"kind": "start", "containerId": "container"}}),
            exit_worker,
            decider,
            json!({"id": "exit", "parentId": "container", "data": {"kind": "loopExit", "containerId": "container"}}),
            json!({"id": "out", "data": {"kind": "output", "outputs": [
                {"name": "result", "variableSelector": ["container", "result"]}
            ]}}),
        ],
        &[
            ("start", "container"),
            ("container", "out"),
            ("entry", "worker"),
            ("entry", "decider"),
            ("decider", "exit"),
        ],
    ))
    .unwrap();
    exit_doc["schemaVersion"] = json!(2);

    let (temp, pool) = bootstrap();
    let (exit_run_id, nodes, exit_engine) =
        started_run_with(&temp, &pool, &exit_doc.to_string(), PendingCleanup);
    let exit_repo = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let loop_owner = nodes.iter().find(|n| n.node_id == "container").unwrap();
    let w_exit = nodes.iter().find(|n| n.node_id == "worker").unwrap();
    let d_exit = nodes.iter().find(|n| n.node_id == "decider").unwrap();
    let exit_evidence = json!([{"path": "exit_cand.rs", "additions": 2, "deletions": 0}]);
    exit_repo
        .park_node_run(
            &w_exit.id,
            &park_payload("cand-exit", exit_evidence.clone()),
            200,
        )
        .unwrap();

    // Completing `decider` triggers `loopExit` -> cancels `worker`, freezes exit output, enters pending cleanup.
    exit_engine
        .complete_node(
            &exit_run_id,
            &d_exit.id,
            Some("early-value".into()),
            None,
            None,
            vec![],
        )
        .unwrap();
    let round_scope = exit_repo
        .find_active_loop_round(&loop_owner.id)
        .unwrap()
        .expect("active loop round during pending cleanup");
    assert_eq!(
        exit_repo
            .find_execution_context(&exit_run_id)
            .unwrap()
            .unwrap()
            .run
            .status,
        WorkflowRunStatus::Running
    );
    assert!(
        !exit_repo
            .list_node_runs(&exit_run_id)
            .unwrap()
            .iter()
            .any(|row| row.node_id == "out")
    );

    // Cleanup fails -> run fails closed, frozen exit output is NOT published, evidence preserved.
    exit_engine
        .finish_loop_exit(
            &exit_run_id,
            &loop_owner.id,
            &round_scope.id,
            Err("session stop timed out".to_string()),
        )
        .unwrap();
    let failed_run = exit_repo
        .find_execution_context(&exit_run_id)
        .unwrap()
        .unwrap()
        .run;
    assert_eq!(failed_run.status, WorkflowRunStatus::Failed);
    assert_eq!(failed_run.error.as_deref(), Some("session stop timed out"));
    assert!(failed_run.output.is_none());
    let failed_payload: ora_application::WorkflowRunPayload =
        serde_json::from_str(failed_run.payload.as_deref().unwrap()).unwrap();
    assert!(
        !failed_payload
            .variable_pool
            .values
            .contains_key("container.result")
    );
    let failed_owner = exit_repo
        .find_node_run_by_id(&loop_owner.id)
        .unwrap()
        .unwrap();
    assert!(failed_owner.output.is_none());
    assert!(
        !exit_repo
            .list_node_runs(&exit_run_id)
            .unwrap()
            .iter()
            .any(|row| row.node_id == "out")
    );
    let cancelled_exit_worker = exit_repo.find_node_run_by_id(&w_exit.id).unwrap().unwrap();
    assert_eq!(cancelled_exit_worker.status, WorkflowNodeStatus::Cancelled);
    let exit_payload: Value =
        serde_json::from_str(cancelled_exit_worker.payload.as_deref().unwrap()).unwrap();
    assert_eq!(exit_payload["file_changes"], exit_evidence);
    assert!(
        exit_repo
            .retry_blocked_agent(
                &exit_run_id,
                &w_exit.id,
                &WorkflowNodeRunId::new("stale-retry-v24-exit"),
                None,
                220,
            )
            .unwrap()
            .is_none()
    );

    // Repeated cleanup callback (even Ok) cannot revive the failed run or publish outputs.
    let _ = exit_engine.finish_loop_exit(&exit_run_id, &loop_owner.id, &round_scope.id, Ok(()));
    let still_failed = exit_repo
        .find_execution_context(&exit_run_id)
        .unwrap()
        .unwrap()
        .run;
    assert_eq!(still_failed.status, WorkflowRunStatus::Failed);
    assert!(still_failed.output.is_none());
    assert!(
        !exit_repo
            .list_node_runs(&exit_run_id)
            .unwrap()
            .iter()
            .any(|row| row.node_id == "out")
    );
}

/// V25: incomplete candidate file-change status (`unavailable`) is never promoted to `recorded`
/// on cancellation or external failure, and a late park/report after termination preserves
/// checkpoint & evidence via `WorkflowRunTransitions` without promoting status, reopening
/// `Pending`, writing output, emitting blocked attention, or broadcasting duplicate invalidations.
#[test]
fn scoped_incomplete_evidence_status_and_checkpoint_late_report_settle_safely() {
    for is_while in [false, true] {
        for fail_externally in [false, true] {
            let expected_run_status = if fail_externally {
                WorkflowRunStatus::Failed
            } else {
                WorkflowRunStatus::Cancelled
            };

            // 1. Parked candidate with `file_changes_status = "unavailable"` + checkpoint preserves
            // both across cancellation / external failure without promoting to `"recorded"`.
            let h = start_scoped(is_while, "fail", false, true);
            let repo = h.repository();
            let worker = h.running("worker");
            let outer = h.running("outer");
            let evidence = json!([{"path": "partial.rs", "additions": 1, "deletions": 0}]);
            let mut payload = park_payload("cand-incomplete", evidence.clone());
            payload["checkpoint"] = json!("chk-v25-abc123");
            payload["file_changes_status"] = json!("unavailable");
            repo.park_node_run(&worker.id, &payload, 110).unwrap();

            if fail_externally {
                h.fail(&outer.id, NodeFailureKind::Session, 120);
            } else {
                h.engine.cancel(&h.run_id).unwrap();
            }
            let expected_node_status = if fail_externally {
                WorkflowNodeStatus::Failed
            } else {
                WorkflowNodeStatus::Cancelled
            };
            assert_eq!(h.run().status, expected_run_status);
            let settled = repo.find_node_run_by_id(&worker.id).unwrap().unwrap();
            assert_eq!(settled.status, expected_node_status);
            let settled_payload: Value =
                serde_json::from_str(settled.payload.as_deref().unwrap()).unwrap();
            assert_eq!(settled_payload["file_changes"], evidence);
            assert_eq!(settled_payload["checkpoint"], "chk-v25-abc123");
            assert_eq!(
                settled_payload["file_changes_status"], "unavailable",
                "incomplete file_changes_status must never be promoted to recorded"
            );
            assert!(h.run().output.is_none());
            assert_eq!(h.dispatched("out").len(), 0);
            if fail_externally {
                assert_eq!(settled.output.as_deref(), Some("cand-incomplete"));
            } else {
                assert!(settled.output.is_none());
            }

            // 2. Run terminates while worker has only a recorded checkpoint (production Running row
            // does not pre-populate `file_changes_status`); late park carries `unavailable` through
            // `WorkflowRunTransitions`, settles safely on first delivery, is idempotent on replay,
            // publishes one invalidation, and emits no blocked attention.
            let h_late = start_scoped(is_while, "fail", false, true);
            let late_repo = h_late.repository();
            let late_worker = h_late.running("worker");
            let late_outer = h_late.running("outer");
            let db =
                rusqlite::Connection::open(h_late.temp.path().join("repository.sqlite3")).unwrap();
            db.execute(
                "UPDATE workflow_node_runs SET payload = ?1 WHERE id = ?2",
                [
                    json!({"checkpoint": "chk-late-999"}).to_string(),
                    late_worker.id.to_string(),
                ],
            )
            .unwrap();

            if fail_externally {
                h_late.fail(&late_outer.id, NodeFailureKind::Session, 120);
            } else {
                h_late.engine.cancel(&h_late.run_id).unwrap();
            }
            assert_eq!(h_late.run().status, expected_run_status);

            let late_evidence = json!([{"path": "late.rs", "additions": 4, "deletions": 0}]);
            let mut report = park_payload("late-cand", late_evidence.clone());
            report["file_changes_status"] = json!("unavailable");
            let invalidations = Arc::new(super::test_fixture::RecordingInvalidations::default());
            let attention = Arc::new(super::test_fixture::RecordingAttention::default());
            let transitions = super::transitions::WorkflowRunTransitions::new(
                h_late.pool.clone(),
                invalidations.clone(),
                crate::git_cleanup::KeyedResourceLocks::new(),
            )
            .with_attention(attention.clone());
            let park = || {
                transitions
                    .park_node_run(
                        &h_late.run_id,
                        &late_worker.id,
                        &report,
                        super::attention::ParkAttention::Publish,
                    )
                    .unwrap()
                    .result
            };
            assert_eq!(park(), AdvanceWorkflowRunResult::Advanced);
            assert_eq!(park(), AdvanceWorkflowRunResult::NotRunning);
            assert_eq!(
                *invalidations.published.lock().unwrap(),
                vec![h_late.run_id.to_string()]
            );
            assert!(attention.published.lock().unwrap().is_empty());

            let after_late = late_repo
                .find_node_run_by_id(&WorkflowNodeRunId::new(late_worker.id.as_ref()))
                .unwrap()
                .unwrap();
            let expected_late_node_status = if fail_externally {
                WorkflowNodeStatus::Failed
            } else {
                WorkflowNodeStatus::Cancelled
            };
            assert_eq!(after_late.status, expected_late_node_status);
            assert!(h_late.run().output.is_none());
            if fail_externally {
                assert_eq!(after_late.output.as_deref(), Some("late-cand"));
            } else {
                assert!(after_late.output.is_none());
            }
            let after_payload: Value =
                serde_json::from_str(after_late.payload.as_deref().unwrap()).unwrap();
            assert_eq!(after_payload["checkpoint"], "chk-late-999");
            assert_eq!(after_payload["file_changes"], late_evidence);
            assert_eq!(after_payload["file_changes_status"], "unavailable");
            assert_eq!(h_late.dispatched("out").len(), 0);
        }
    }
}
