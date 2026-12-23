//! Scoped task-verdict foreach ledger/collection and while round/limit/exit evidence (V11–V16).

use super::loop_exit_tests::{PendingCleanup, graph as loop_exit_graph};
use super::retry_tests::{Harness, agent, graph, retry};
use super::test_fixture::{ClockAt, bootstrap, started_run_with};
use ora_application::{
    LoopRoundExecutionState, NodeFailure, NodeFailureKind, UuidWorkflowNodeRunIdGenerator,
    WorkflowRunEngine, WorkflowRunEngineRepository, WorkflowRunPayload, WorkflowRunRepository,
};
use ora_db::{SqliteWorkflowRunEngineRepository, SqliteWorkflowRunRepository};
use ora_domain::{WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunStatus};
use ora_logging::with_trace_logging;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Builds a `blockedOutcome` + `taskVerdict: failed` park payload for tests.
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

/// Builds a foreach graph with `prep -> cond (go) -> worker` (verdict-blocked) and downstream `out`.
fn foreach_prep_worker_graph(error_strategy: &str) -> String {
    let mut prep = agent("prep", retry(false, 0, 0));
    prep["parentId"] = json!("iter");
    let mut worker = agent("worker", retry(false, 0, 0));
    worker["parentId"] = json!("iter");
    worker["data"]["agentConfig"]["schemaVersion"] = json!(8);
    worker["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "checks pass"});
    let mut doc: Value = serde_json::from_str(&graph(
        vec![
            json!({"id": "start", "data": {"kind": "start", "inputVariables": [
                {"name": "items", "valueType": "array[string]"}
            ]}}),
            json!({"id": "iter", "data": {"kind": "iteration", "iterationConfig": {
                "iteratorSelector": ["start", "items"],
                "collectSelector": ["worker", "output"],
                "errorStrategy": error_strategy,
                "maxIterations": 10
            }}}),
            prep,
            json!({"id": "cond", "parentId": "iter", "data": {
                "kind": "condition",
                "cases": [{"id": "go", "logic": "and", "conditions": [
                    {"variableSelector": ["prep", "output"], "operator": "equals", "value": "go"}
                ]}]
            }}),
            worker,
            json!({"id": "out", "data": {"kind": "output", "outputs": [
                {"name": "collected", "variableSelector": ["iter", "output"]},
                {"name": "failedCount", "variableSelector": ["iter", "failed_count"]}
            ]}}),
        ],
        &[
            ("start", "iter"),
            ("iter", "prep"),
            ("prep", "cond"),
            ("iter", "out"),
        ],
    ))
    .unwrap();
    doc["edges"]
        .as_array_mut()
        .unwrap()
        .push(json!({"source": "cond", "sourceHandle": "go", "target": "worker"}));
    doc.to_string()
}

/// Starts a foreach harness with the provided string items.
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

/// Reads the parsed run payload for inspecting iteration ledgers and branch decisions.
fn run_payload(h: &Harness) -> WorkflowRunPayload {
    h.run()
        .payload
        .as_deref()
        .and_then(|raw| serde_json::from_str::<WorkflowRunPayload>(raw).ok())
        .unwrap_or_default()
}

/// Reads the booked iteration indices for `iter` from the run payload.
fn iter_ledger_keys(h: &Harness) -> Vec<u32> {
    run_payload(h)
        .iteration_ledger("iter")
        .map(|ledger| ledger.keys().copied().collect())
        .unwrap_or_default()
}

/// V11 + V12: under both `fail` and `continue`, parking item 1 leaves item 1 unbooked and
/// preserves item 0 plus item 1's succeeded predecessor; retrying collects exact outputs once
/// and ignores duplicate or stale completions.
#[test]
fn foreach_fail_and_continue_ledger_exact_collection_and_duplicate_isolation() {
    for strategy in ["fail", "continue"] {
        let h = start_foreach(&foreach_prep_worker_graph(strategy), &["i0", "i1", "i2"]);
        let repo = h.repository();

        // Item 0 completes cleanly.
        let p0 = h.running("prep");
        assert_eq!(p0.iteration, Some(0));
        h.complete(&p0.id, "go", 100);
        let w0 = h.running("worker");
        assert_eq!(w0.iteration, Some(0));
        h.complete(&w0.id, "w0", 110);
        assert_eq!(iter_ledger_keys(&h), vec![0]);

        // Item 1: predecessor `prep` selects branch `go`, `worker` parks with candidate output.
        let p1 = h.running("prep");
        assert_eq!(p1.iteration, Some(1));
        h.complete(&p1.id, "go", 120);
        let w1_parked = h.running("worker");
        assert_eq!(w1_parked.iteration, Some(1));
        repo.park_node_run(
            &w1_parked.id,
            &failed_park_payload("cand-1", json!([])),
            130,
        )
        .unwrap();
        // Run the same scheduling pass production triggers after parking a task verdict.
        h.engine.resume(&h.run_id).unwrap();

        // V11: item 1 is not booked in the ledger, item 2 has not started, item 0, p1 & branch kept.
        assert_eq!(h.run().status, WorkflowRunStatus::Running);
        assert_eq!(iter_ledger_keys(&h), vec![0]);
        assert_eq!(
            run_payload(&h).iteration_round_decisions(1),
            BTreeMap::from([("cond".to_string(), "go".to_string())])
        );
        let nodes = repo.list_node_runs(&h.run_id).unwrap();
        assert!(!nodes.iter().any(|row| row.iteration == Some(2)));
        assert!(nodes.iter().any(|row| {
            row.id == p1.id
                && row.status == WorkflowNodeStatus::Succeeded
                && row.output.as_deref() == Some("go")
        }));

        // Release item 1 via manual retry, then send duplicate + stale completions.
        let w1_retry_id = WorkflowNodeRunId::new(format!("retry-{strategy}"));
        let w1_retry = repo
            .retry_blocked_agent(&h.run_id, &w1_parked.id, &w1_retry_id, None, 140)
            .unwrap()
            .unwrap();
        assert_eq!(w1_retry.iteration, Some(1));
        h.engine
            .dispatch_blocked_retry(&h.run_id, &w1_retry)
            .unwrap();
        h.complete(&w1_retry.id, "w1", 150);
        // Duplicate completion on the settled replacement and stale completion on the retired park.
        h.complete(&w1_retry.id, "dup-w1", 155);
        h.complete(&w1_parked.id, "stale-w1", 156);

        // Item 2 completes cleanly.
        let p2 = h.running("prep");
        assert_eq!(p2.iteration, Some(2));
        h.complete(&p2.id, "go", 160);
        let w2 = h.running("worker");
        assert_eq!(w2.iteration, Some(2));
        h.complete(&w2.id, "w2", 170);

        // V12: run succeeded with exact outputs ["w0", "w1", "w2"] and item 0 never re-ran.
        assert_eq!(h.run().status, WorkflowRunStatus::Succeeded);
        let output: Value = serde_json::from_str(h.run().output.as_deref().unwrap()).unwrap();
        assert_eq!(output["collected"], json!(["w0", "w1", "w2"]));
        assert_eq!(output["failedCount"], json!(0));
        let final_nodes = repo.list_node_runs(&h.run_id).unwrap();
        assert_eq!(
            final_nodes
                .iter()
                .filter(|row| row.node_id == "prep" && row.iteration == Some(0))
                .count(),
            1
        );
    }
}

/// V13: unhandled sibling failure inside the same foreach item atomically cancels a parked
/// verdict attempt while preserving its candidate evidence, waits for an ordinary Running
/// sibling to drain, and then settles the item once under both `fail` and `continue`
/// (including when the collect target is a downstream node that never ran).
#[test]
fn foreach_sibling_failure_cancels_parked_candidate_and_drains_running_sibling() {
    for downstream_collector in [false, true] {
        for strategy in ["fail", "continue"] {
            let mut worker = agent("worker", retry(false, 0, 0));
            worker["parentId"] = json!("iter");
            worker["data"]["agentConfig"]["schemaVersion"] = json!(8);
            worker["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "checks pass"});
            let mut failing = agent("failing", retry(false, 0, 0));
            failing["parentId"] = json!("iter");
            let mut draining = agent("draining", retry(false, 0, 0));
            draining["parentId"] = json!("iter");
            let collect_node = if downstream_collector {
                "collector"
            } else {
                "worker"
            };
            let mut nodes = vec![
                json!({"id": "start", "data": {"kind": "start", "inputVariables": [
                    {"name": "items", "valueType": "array[string]"}
                ]}}),
                json!({"id": "iter", "data": {"kind": "iteration", "iterationConfig": {
                    "iteratorSelector": ["start", "items"],
                    "collectSelector": [collect_node, "output"],
                    "errorStrategy": strategy,
                    "maxIterations": 10
                }}}),
                worker,
                failing,
                draining,
                json!({"id": "out", "data": {"kind": "output", "outputs": [
                    {"name": "collected", "variableSelector": ["iter", "output"]},
                    {"name": "failedCount", "variableSelector": ["iter", "failed_count"]}
                ]}}),
            ];
            let mut edges = vec![
                ("start", "iter"),
                ("iter", "worker"),
                ("iter", "failing"),
                ("iter", "draining"),
                ("iter", "out"),
            ];
            if downstream_collector {
                let mut collector = agent("collector", retry(false, 0, 0));
                collector["parentId"] = json!("iter");
                nodes.push(collector);
                edges.push(("worker", "collector"));
            }
            let raw = graph(nodes, &edges);
            let h = start_foreach(&raw, &["i0", "i1"]);
            let repo = h.repository();
            let w0 = h.running("worker");
            let f0 = h.running("failing");
            let d0 = h.running("draining");
            let evidence = json!([{"path": "cand.rs", "additions": 3, "deletions": 1}]);
            repo.park_node_run(
                &w0.id,
                &failed_park_payload("cand-0", evidence.clone()),
                100,
            )
            .unwrap();

            // Sibling `failing` fails unhandled; `worker` is cancelled while `draining` stays Running.
            h.fail_with(
                &f0.id,
                NodeFailure::new(NodeFailureKind::Session, "boom"),
                110,
            );
            // Under both `fail` and `continue`, the run stays Running until `draining` drains.
            assert_eq!(h.run().status, WorkflowRunStatus::Running);
            let w0_after = repo.find_node_run_by_id(&w0.id).unwrap().unwrap();
            assert_eq!(w0_after.status, WorkflowNodeStatus::Cancelled);
            let w0_payload: Value =
                serde_json::from_str(w0_after.payload.as_deref().unwrap()).unwrap();
            assert_eq!(w0_payload["blockedOutcome"]["output"], json!("cand-0"));
            assert_eq!(w0_payload["blockedOutcome"]["fileChanges"], evidence);
            assert_eq!(w0_payload["file_changes"], evidence);
            assert_eq!(
                repo.find_node_run_by_id(&d0.id).unwrap().unwrap().status,
                WorkflowNodeStatus::Running
            );
            if downstream_collector {
                assert!(h.rows_of("collector").is_empty());
            }
            assert!(
                repo.retry_blocked_agent(
                    &h.run_id,
                    &w0.id,
                    &WorkflowNodeRunId::new("stale"),
                    None,
                    115
                )
                .unwrap()
                .is_none()
            );
            assert!(iter_ledger_keys(&h).is_empty());

            // Draining sibling finishes -> item 0 settles once according to `strategy`.
            h.complete(&d0.id, "drained", 120);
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
                assert_eq!(h.run().status, WorkflowRunStatus::Running);
                assert_eq!(iter_ledger_keys(&h), vec![0]);
                let w1 = h.running("worker");
                let f1 = h.running("failing");
                let d1 = h.running("draining");
                assert_eq!(w1.iteration, Some(1));
                h.complete(&w1.id, "ok-1", 130);
                h.complete(&f1.id, "f1", 131);
                h.complete(&d1.id, "d1", 132);
                if downstream_collector {
                    let c1 = h.running("collector");
                    assert_eq!(c1.iteration, Some(1));
                    h.complete(&c1.id, "collected-1", 133);
                }
                assert_eq!(h.run().status, WorkflowRunStatus::Succeeded);
                let output: Value =
                    serde_json::from_str(h.run().output.as_deref().unwrap()).unwrap();
                assert_eq!(output["failedCount"], json!(1));
                let expected_collected = if downstream_collector {
                    json!(["collected-1"])
                } else {
                    json!(["ok-1"])
                };
                assert_eq!(output["collected"], expected_collected);
            }
        }
    }
}

/// V14: retrying a parked verdict in round 2 of a while loop with a Condition branch preserves
/// round 2's active scope, branch facts, carried feedback, and publishes the named output once.
#[test]
fn while_second_round_retry_preserves_carried_feedback_branch_and_outputs() {
    let mut branch_src = agent("branch_src", retry(false, 0, 0));
    branch_src["parentId"] = json!("loop");
    branch_src["data"]["containerId"] = json!("loop");
    let mut worker = agent("worker", retry(false, 0, 0));
    worker["parentId"] = json!("loop");
    worker["data"]["containerId"] = json!("loop");
    worker["data"]["agentConfig"]["schemaVersion"] = json!(8);
    worker["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "checks pass"});
    let mut doc: Value = serde_json::from_str(&graph(
        vec![
            json!({"id": "start", "data": {"kind": "start"}}),
            json!({"id": "loop", "data": {"kind": "loop", "loopConfig": {
                "maxIterations": 3,
                "maxIterationsBehavior": "fail",
                "variables": [{"name": "draft", "valueType": "string",
                    "initial": {"kind": "constant", "value": "seed"}, "feedback": ["worker", "output"]}],
                "until": {"logic": "and", "conditions": [
                    {"variableSelector": ["worker", "output"], "operator": "equals", "value": "done"}
                ]},
                "outputs": [{"name": "final_draft", "variableSelector": ["worker", "output"]}]
            }}}),
            json!({"id": "entry", "parentId": "loop", "data": {"kind": "start", "containerId": "loop"}}),
            branch_src,
            json!({"id": "cond", "parentId": "loop", "data": {
                "kind": "condition",
                "containerId": "loop",
                "cases": [{"id": "go", "logic": "and", "conditions": [
                    {"variableSelector": ["branch_src", "output"], "operator": "equals", "value": "go"}
                ]}]
            }}),
            worker,
            json!({"id": "out", "data": {"kind": "output", "outputs": [
                {"name": "final_draft", "variableSelector": ["loop", "final_draft"]}
            ]}}),
        ],
        &[("start", "loop"), ("loop", "out"), ("entry", "branch_src"), ("branch_src", "cond")],
    ))
    .unwrap();
    doc["edges"]
        .as_array_mut()
        .unwrap()
        .push(json!({"source": "cond", "sourceHandle": "go", "target": "worker"}));
    doc["schemaVersion"] = json!(2);

    let h = Harness::start(&doc.to_string());
    let repo = h.repository();
    // Round 1 completes with carried value "round-1".
    let b1 = h.running("branch_src");
    h.complete(&b1.id, "go", 100);
    let w1 = h.running("worker");
    h.complete(&w1.id, "round-1", 110);

    // Round 2 takes the branch and parks `worker`.
    let b2 = h.running("branch_src");
    assert_ne!(b2.scope_id, b1.scope_id);
    h.complete(&b2.id, "go", 120);
    let w2 = h.running("worker");
    assert_eq!(w2.scope_id, b2.scope_id);
    repo.park_node_run(&w2.id, &failed_park_payload("bad-round-2", json!([])), 130)
        .unwrap();
    h.engine.resume(&h.run_id).unwrap();

    let loop_row = repo
        .list_node_runs(&h.run_id)
        .unwrap()
        .into_iter()
        .find(|row| row.node_id == "loop")
        .unwrap();
    let scope = repo.find_active_loop_round(&loop_row.id).unwrap().unwrap();
    assert_eq!(scope.id, w2.scope_id);
    assert_eq!(scope.round_index, 2);
    let state_before: LoopRoundExecutionState = serde_json::from_str(&scope.state).unwrap();
    assert_eq!(
        state_before.variable_pool.values.get("loop.draft"),
        Some(&json!("round-1"))
    );
    assert_eq!(
        state_before.condition_decisions,
        BTreeMap::from([("cond".to_string(), "go".to_string())])
    );

    // Retry round 2 in-place -> preserves structured round state and passes carried feedback.
    let retry_id = WorkflowNodeRunId::new("round2-retry");
    let w2_retry = repo
        .retry_blocked_agent(&h.run_id, &w2.id, &retry_id, None, 140)
        .unwrap()
        .unwrap();
    assert_eq!(w2_retry.scope_id, w2.scope_id);
    h.engine
        .dispatch_blocked_retry(&h.run_id, &w2_retry)
        .unwrap();
    let scope_after = repo.find_active_loop_round(&loop_row.id).unwrap().unwrap();
    assert_eq!(scope_after.id, scope.id);
    let state_after: LoopRoundExecutionState = serde_json::from_str(&scope_after.state).unwrap();
    assert_eq!(state_after, state_before);
    let retry_dispatch = h
        .dispatches()
        .into_iter()
        .find(|dispatch| dispatch.node_run_id == w2_retry.id.to_string())
        .expect("replacement attempt dispatched");
    assert_eq!(
        retry_dispatch.pool_values.get("loop.draft"),
        Some(&json!("round-1"))
    );
    h.complete(&w2_retry.id, "done", 150);

    assert_eq!(h.run().status, WorkflowRunStatus::Succeeded);
    assert_eq!(h.run().output.as_deref(), Some(r#"{"final_draft":"done"}"#));
    assert_eq!(
        repo.list_node_runs(&h.run_id)
            .unwrap()
            .iter()
            .filter(|row| row.node_id == "branch_src")
            .count(),
        2
    );
}

/// V15: parking on the last round of a while loop does not prematurely trigger `maxIterations`;
/// forcing completion then applies `fail` or `succeed` once and ignores duplicate completions.
#[test]
fn while_last_round_parked_respects_fail_and_succeed_policies_and_ignores_duplicates() {
    for (policy, expected_status) in [
        ("fail", WorkflowRunStatus::Failed),
        ("succeed", WorkflowRunStatus::Succeeded),
    ] {
        let mut worker = agent("worker", retry(false, 0, 0));
        worker["parentId"] = json!("loop");
        worker["data"]["containerId"] = json!("loop");
        worker["data"]["agentConfig"]["schemaVersion"] = json!(8);
        worker["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "checks pass"});
        let mut doc: Value = serde_json::from_str(&graph(
            vec![
                json!({"id": "start", "data": {"kind": "start"}}),
                json!({"id": "loop", "data": {"kind": "loop", "loopConfig": {
                    "maxIterations": 2,
                    "maxIterationsBehavior": policy,
                    "variables": [{"name": "draft", "valueType": "string",
                        "initial": {"kind": "constant", "value": "seed"}, "feedback": ["worker", "output"]}],
                    "until": {"logic": "and", "conditions": [
                        {"variableSelector": ["worker", "output"], "operator": "equals", "value": "done"}
                    ]},
                    "outputs": [{"name": "result", "variableSelector": ["worker", "output"]}]
                }}}),
                json!({"id": "entry", "parentId": "loop", "data": {"kind": "start", "containerId": "loop"}}),
                worker,
                json!({"id": "out", "data": {"kind": "output", "outputs": [
                    {"name": "result", "variableSelector": ["loop", "result"]}
                ]}}),
            ],
            &[("start", "loop"), ("loop", "out"), ("entry", "worker")],
        ))
        .unwrap();
        doc["schemaVersion"] = json!(2);

        let h = Harness::start(&doc.to_string());
        let repo = h.repository();
        let w1 = h.running("worker");
        h.complete(&w1.id, "r1", 100);
        let w2 = h.running("worker");
        repo.park_node_run(&w2.id, &failed_park_payload("not-done", json!([])), 110)
            .unwrap();
        // Run the same scheduling pass production triggers after parking a task verdict.
        h.engine.resume(&h.run_id).unwrap();
        // Still waiting on the last round -> attempt stays Pending and limit has NOT fired yet.
        assert_eq!(
            repo.find_node_run_by_id(&w2.id).unwrap().unwrap().status,
            WorkflowNodeStatus::Pending
        );
        assert_eq!(h.run().status, WorkflowRunStatus::Running);

        // Force-complete round 2 with "not-done", then send a duplicate completion.
        let force_patch = json!({"completion_forced": {"by": "human", "blockers": [{"kind": "task_verdict_failed"}], "output_source": "blocked_outcome"}});
        h.engine
            .complete_node_with_payload_patch(
                &h.run_id,
                &w2.id,
                Some("not-done".into()),
                None,
                None,
                vec![],
                Some(force_patch),
            )
            .unwrap();
        let after_settle = h.run();
        assert_eq!(after_settle.status, expected_status);
        h.complete(&w2.id, "late-dup", 130);
        assert_eq!(h.run(), after_settle);
        if expected_status == WorkflowRunStatus::Succeeded {
            assert_eq!(h.run().output.as_deref(), Some(r#"{"result":"not-done"}"#));
            assert_eq!(
                repo.list_node_runs(&h.run_id)
                    .unwrap()
                    .iter()
                    .filter(
                        |row| row.node_id == "out" && row.status == WorkflowNodeStatus::Succeeded
                    )
                    .count(),
                1
            );
        }
    }
}

/// V16: a sibling `loopExit` cancels a parked verdict attempt while preserving its candidate
/// evidence, freezes the valid exit output, and publishes it once cleanup completes.
#[test]
fn while_loop_exit_cancels_parked_verdict_freezes_output_and_completes_cleanup() {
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

        let evidence = json!([{"path": "slow.rs", "additions": 2, "deletions": 0}]);
        repo.park_node_run(
            &slow.id,
            &failed_park_payload("cand-slow", evidence.clone()),
            50,
        )
        .unwrap();

        // `writer` completes "done" -> reaches `loopExit` while `slow` is parked.
        engine
            .complete_node(&id, &writer.id, Some("done".into()), None, None, vec![])
            .unwrap();

        let slow_after = repo.find_node_run_by_id(&slow.id).unwrap().unwrap();
        assert_eq!(slow_after.status, WorkflowNodeStatus::Cancelled);
        let slow_payload: Value =
            serde_json::from_str(slow_after.payload.as_deref().unwrap()).unwrap();
        assert_eq!(slow_payload["blockedOutcome"]["output"], json!("cand-slow"));
        assert_eq!(slow_payload["blockedOutcome"]["fileChanges"], evidence);
        assert_eq!(slow_payload["file_changes"], evidence);
        assert!(
            repo.retry_blocked_agent(
                &id,
                &slow.id,
                &WorkflowNodeRunId::new("stale-after-exit"),
                None,
                60
            )
            .unwrap()
            .is_none()
        );
        let scope = repo.find_active_loop_round(&parent.id).unwrap().unwrap();
        let round_state: LoopRoundExecutionState = serde_json::from_str(&scope.state).unwrap();
        let exit_state = round_state.exit.expect("loop exit state frozen");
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
        let loop_done = repo.find_node_run_by_id(&parent.id).unwrap().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(loop_done.payload.as_deref().unwrap()).unwrap()["stop_reason"],
            "loop_exit"
        );
    });
}
