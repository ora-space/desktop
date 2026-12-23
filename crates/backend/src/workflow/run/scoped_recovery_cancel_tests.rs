//! Scoped task-verdict boot recovery, corrupted pending cleanup, and cancel/external failure
//! ordering evidence (V17, V18, V19, V20, V22, V23).

use super::recovery::sweep_one_run;
use super::retry_tests::{Harness, agent, graph, retry};
use ora_application::{
    NodeFailure, NodeFailureKind, ResumeWorkflowRunResult, WorkflowRunEngineRepository,
    WorkflowRunPayload,
};
use ora_domain::{WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunStatus};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::collections::BTreeMap;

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

/// Builds a foreach or while graph with `worker` (verdict-blocked), optional in-scope `sibling`,
/// and optional external root `outer`.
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

/// Starts a scoped harness run (2 items for foreach).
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

/// V17 + V18: repeated boot sweeps preserve a durably parked foreach item (with ledger) and
/// while round 2 (with active scope) and allow manual retry to finish cleanly.
#[test]
fn scoped_repeated_boot_sweep_preserves_position_and_allows_retry() {
    for is_while in [false, true] {
        let h = start_scoped(is_while, "continue", false, false);
        let repo = h.repository();
        // Complete item 0 / round 1 first.
        let first = h.running("worker");
        h.complete(&first.id, "r1", 100);

        // Park item 1 / round 2.
        let second = h.running("worker");
        if is_while {
            assert_ne!(second.scope_id, first.scope_id);
        } else {
            assert_eq!(second.iteration, Some(1));
        }
        repo.park_node_run(&second.id, &park_payload("cand-2", json!([])), 110)
            .unwrap();

        // Capture the active loop round before repeated sweeps so we can prove it stays intact.
        let active_round = is_while.then(|| {
            let owner = h.running("container");
            let round = repo.find_active_loop_round(&owner.id).unwrap().unwrap();
            (owner.id, round)
        });

        // Repeated boot sweeps + production startup reconcile must keep the parked row Pending
        // at the same position without advancing or duplicating attempts.
        let worker_dispatches = h.dispatched("worker");
        for ts in [120, 130] {
            sweep_one_run(&repo, &h.run_id, ts).unwrap();
            h.engine.resume(&h.run_id).unwrap();
            assert_eq!(h.dispatched("worker"), worker_dispatches);
            assert_eq!(h.run().status, WorkflowRunStatus::Running);
            let row = repo.find_node_run_by_id(&second.id).unwrap().unwrap();
            assert_eq!(row.status, WorkflowNodeStatus::Pending);
            assert_eq!(
                (&row.scope_id, row.iteration),
                (&second.scope_id, second.iteration)
            );
            assert_eq!(
                repo.list_node_runs(&h.run_id)
                    .unwrap()
                    .iter()
                    .filter(|r| r.node_id == "worker")
                    .count(),
                2
            );
            if let Some((owner_id, round)) = &active_round {
                assert_eq!(
                    repo.find_active_loop_round(owner_id).unwrap().as_ref(),
                    Some(round)
                );
            } else {
                let payload: WorkflowRunPayload =
                    serde_json::from_str(h.run().payload.as_deref().unwrap()).unwrap();
                assert_eq!(
                    payload.iteration_ledger("container"),
                    Some(&BTreeMap::from([(
                        0,
                        ora_application::RoundOutcome::Succeeded {
                            item: json!("i0"),
                            output: json!("r1"),
                        },
                    )]))
                );
            }
        }

        // Manual retry after repeated restarts succeeds in-place.
        let retry_id = WorkflowNodeRunId::new(format!("retry-after-boot-{is_while}"));
        let replacement = repo
            .retry_blocked_agent(&h.run_id, &second.id, &retry_id, None, 140)
            .unwrap()
            .unwrap();
        assert_eq!(
            (&replacement.scope_id, replacement.iteration),
            (&second.scope_id, second.iteration)
        );
        h.engine
            .dispatch_blocked_retry(&h.run_id, &replacement)
            .unwrap();
        h.complete(&replacement.id, "done", 150);
        assert_eq!(h.run().status, WorkflowRunStatus::Succeeded);
    }
}

/// V19: boot interruption of an ordinary Running foreach sibling atomically cancels the parked
/// verdict attempt while preserving candidate evidence, and settles the item once under both
/// `fail` and `continue` without requiring human release.
#[test]
fn foreach_boot_interruption_cancels_parked_candidate_and_settles_once() {
    for strategy in ["fail", "continue"] {
        let h = start_scoped(
            /*is_while*/ false, strategy, /*with_sibling*/ true, false,
        );
        let repo = h.repository();
        let w0 = h.running("worker");
        let s0 = h.running("sibling");
        let evidence = json!([{"path": "boot.rs", "additions": 4, "deletions": 0}]);
        repo.park_node_run(&w0.id, &park_payload("cand-boot", evidence.clone()), 100)
            .unwrap();

        sweep_one_run(&repo, &h.run_id, 200).unwrap();
        let s0_after = repo.find_node_run_by_id(&s0.id).unwrap().unwrap();
        assert_eq!(s0_after.status, WorkflowNodeStatus::Failed);
        let w0_after = repo.find_node_run_by_id(&w0.id).unwrap().unwrap();
        assert!(matches!(
            w0_after.status,
            WorkflowNodeStatus::Cancelled | WorkflowNodeStatus::Failed
        ));
        let w0_payload: Value = serde_json::from_str(w0_after.payload.as_deref().unwrap()).unwrap();
        assert_eq!(w0_payload["blockedOutcome"]["fileChanges"], evidence);
        assert_eq!(w0_payload["file_changes"], evidence);
        assert!(
            repo.retry_blocked_agent(
                &h.run_id,
                &w0.id,
                &WorkflowNodeRunId::new("stale-boot"),
                None,
                210
            )
            .unwrap()
            .is_none()
        );

        h.engine.resume(&h.run_id).unwrap();
        if strategy == "fail" {
            assert_eq!(h.run().status, WorkflowRunStatus::Failed);
            assert!(
                !repo
                    .list_node_runs(&h.run_id)
                    .unwrap()
                    .iter()
                    .any(|row| row.iteration == Some(1))
            );
        } else {
            let w1 = h.running("worker");
            let s1 = h.running("sibling");
            assert_eq!(w1.iteration, Some(1));
            h.complete(&w1.id, "ok-1", 220);
            h.complete(&s1.id, "s1", 221);
            assert_eq!(h.run().status, WorkflowRunStatus::Succeeded);
            let output: Value = serde_json::from_str(h.run().output.as_deref().unwrap()).unwrap();
            assert_eq!(output["failedCount"], json!(1));
            assert_eq!(output["collected"], json!(["ok-1"]));
        }
    }
}

/// V20: boot interruption of an ordinary Running while sibling fails the run while preserving
/// parked candidate evidence, and explicit `resume_from_failure` restarts cleanly from round 1.
#[test]
fn while_boot_interruption_preserves_evidence_and_resume_restarts_from_round_one() {
    let h = start_scoped(
        /*is_while*/ true, "fail", /*with_sibling*/ true, false,
    );
    let repo = h.repository();
    // Complete round 1.
    let w1 = h.running("worker");
    let s1 = h.running("sibling");
    h.complete(&w1.id, "r1", 100);
    h.complete(&s1.id, "s1", 101);

    // Round 2: park `worker`, leave `sibling` Running for boot interruption.
    let w2 = h.running("worker");
    let s2 = h.running("sibling");
    assert_ne!(w2.scope_id, w1.scope_id);
    let evidence = json!([{"path": "round2.rs", "additions": 2, "deletions": 1}]);
    repo.park_node_run(&w2.id, &park_payload("cand-r2", evidence.clone()), 110)
        .unwrap();

    sweep_one_run(&repo, &h.run_id, 200).unwrap();
    assert_eq!(h.run().status, WorkflowRunStatus::Failed);
    let w2_after = repo.find_node_run_by_id(&w2.id).unwrap().unwrap();
    assert_eq!(w2_after.status, WorkflowNodeStatus::Failed);
    let w2_payload: Value = serde_json::from_str(w2_after.payload.as_deref().unwrap()).unwrap();
    assert_eq!(w2_payload["blockedOutcome"]["fileChanges"], evidence);
    assert_eq!(w2_payload["file_changes"], evidence);
    assert_eq!(
        repo.find_node_run_by_id(&s2.id).unwrap().unwrap().status,
        WorkflowNodeStatus::Failed
    );

    // Explicit resume restarts the loop cleanly from round 1.
    h.set_now(300);
    assert_eq!(
        h.engine.resume_from_failure(&h.run_id).unwrap(),
        ResumeWorkflowRunResult::Resumed
    );
    let resumed_w = h.running("worker");
    let resumed_s = h.running("sibling");
    assert_ne!(resumed_w.scope_id, w1.scope_id);
    assert_ne!(resumed_w.scope_id, w2.scope_id);
    let owner = h.running("container");
    let round = repo.find_active_loop_round(&owner.id).unwrap().unwrap();
    assert_eq!((&round.id, round.round_index), (&resumed_w.scope_id, 1));
    assert_eq!(resumed_s.scope_id, round.id);
    h.complete(&resumed_w.id, "done", 310);
    h.complete(&resumed_s.id, "s-done", 311);
    assert_eq!(h.run().status, WorkflowRunStatus::Succeeded);
    assert_eq!(h.run().output.as_deref(), Some(r#"{"result":"done"}"#));
}

/// V22: a corrupted scoped Pending row (missing valid verdict/candidate payload) fails closed
/// on boot sweep and remains idempotent across repeated sweeps.
#[test]
fn scoped_corrupted_pending_fails_closed_on_repeated_boot_sweep() {
    for is_while in [false, true] {
        let h = start_scoped(is_while, "fail", false, false);
        let repo = h.repository();
        let row = h.running("worker");
        repo.transition_node_run_status(
            &row.id,
            WorkflowNodeStatus::Running,
            WorkflowNodeStatus::Pending,
            100,
        )
        .unwrap();

        for ts in [200, 210] {
            sweep_one_run(&repo, &h.run_id, ts).unwrap();
            assert_eq!(h.run().status, WorkflowRunStatus::Failed);
            let failed_row = repo.find_node_run_by_id(&row.id).unwrap().unwrap();
            assert_eq!(failed_row.status, WorkflowNodeStatus::Failed);
            assert!(
                failed_row
                    .error
                    .as_deref()
                    .is_some_and(|msg| !msg.is_empty()),
                "corrupted pending cleanup must record an explicit failure reason"
            );
            let all_rows = repo.list_node_runs(&h.run_id).unwrap();
            assert_eq!(all_rows.iter().filter(|r| r.node_id == "worker").count(), 1);
            assert!(!all_rows.iter().any(|r| r.node_id == "out"));
        }
    }
}

/// V23: whole-run cancel and external root branch failure in both orders (after park and before
/// park) settle the scoped attempt, preserve candidate evidence, and reject late park/retry.
#[test]
fn scoped_cancel_and_external_failure_in_both_orders_preserve_evidence() {
    for is_while in [false, true] {
        let evidence = json!([{"path": "cancel.rs", "additions": 1, "deletions": 0}]);

        // Order A: park scoped worker, then cancel whole run.
        let h = start_scoped(is_while, "continue", false, true);
        let repo = h.repository();
        let w = h.running("worker");
        repo.park_node_run(&w.id, &park_payload("cand-a", evidence.clone()), 100)
            .unwrap();
        h.engine.cancel(&h.run_id).unwrap();
        assert_eq!(h.run().status, WorkflowRunStatus::Cancelled);
        let w_after = repo.find_node_run_by_id(&w.id).unwrap().unwrap();
        assert_eq!(w_after.status, WorkflowNodeStatus::Cancelled);
        let payload: Value = serde_json::from_str(w_after.payload.as_deref().unwrap()).unwrap();
        assert_eq!(payload["blockedOutcome"]["fileChanges"], evidence);
        assert_eq!(payload["file_changes"], evidence);
        assert!(
            repo.retry_blocked_agent(
                &h.run_id,
                &w.id,
                &WorkflowNodeRunId::new("stale-a"),
                None,
                110
            )
            .unwrap()
            .is_none()
        );

        // Order B: park scoped worker, then external root sibling fails unhandled.
        let h = start_scoped(is_while, "continue", false, true);
        let repo = h.repository();
        let w = h.running("worker");
        let outer = h.running("outer");
        repo.park_node_run(&w.id, &park_payload("cand-b", evidence.clone()), 100)
            .unwrap();
        h.fail_with(
            &outer.id,
            NodeFailure::new(NodeFailureKind::Session, "outer boom"),
            110,
        );
        assert_eq!(h.run().status, WorkflowRunStatus::Failed);
        let w_after = repo.find_node_run_by_id(&w.id).unwrap().unwrap();
        assert!(matches!(
            w_after.status,
            WorkflowNodeStatus::Cancelled | WorkflowNodeStatus::Failed
        ));
        let payload: Value = serde_json::from_str(w_after.payload.as_deref().unwrap()).unwrap();
        assert_eq!(payload["blockedOutcome"]["fileChanges"], evidence);
        assert_eq!(payload["file_changes"], evidence);
        assert!(
            repo.retry_blocked_agent(
                &h.run_id,
                &w.id,
                &WorkflowNodeRunId::new("stale-b"),
                None,
                120
            )
            .unwrap()
            .is_none()
        );

        // Orders C and D: an external failure or cancellation precedes the late verdict.
        for cancel_first in [false, true] {
            let h = start_scoped(is_while, "continue", false, true);
            let repo = h.repository();
            let w = h.running("worker");
            let (run_status, node_status) = if cancel_first {
                h.set_now(100);
                h.engine.cancel(&h.run_id).unwrap();
                (WorkflowRunStatus::Cancelled, WorkflowNodeStatus::Cancelled)
            } else {
                let outer = h.running("outer");
                h.fail_with(
                    &outer.id,
                    NodeFailure::new(NodeFailureKind::Session, "outer boom first"),
                    100,
                );
                (WorkflowRunStatus::Failed, WorkflowNodeStatus::Failed)
            };
            assert_eq!(h.run().status, run_status);
            assert_eq!(
                repo.park_node_run(&w.id, &park_payload("late-cand", evidence.clone()), 110)
                    .unwrap(),
                ora_application::AdvanceWorkflowRunResult::Advanced
            );
            let w_after = repo.find_node_run_by_id(&w.id).unwrap().unwrap();
            assert_eq!(w_after.status, node_status);
            assert_eq!(h.run().status, run_status);
            let payload: Value = serde_json::from_str(w_after.payload.as_deref().unwrap()).unwrap();
            assert_eq!(payload["file_changes"], evidence);
        }
    }
}
