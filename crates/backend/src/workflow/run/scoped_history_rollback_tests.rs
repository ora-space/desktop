//! Direct behavioral evidence for scoped task-verdict history/handoff isolation (V26),
//! manual keep retry chain sharing across resume/debug (V27), and foreach retired candidate
//! Git rollback & overlap/debug guards (V28).

use super::checkpoint::take_checkpoint;
use super::debug::strategy;
use super::last_failure::{previous_failure_for_injection, previous_handoff_for_dispatch};
use super::prompt::{
    WorkflowPromptRequest, assemble_workflow_prompt, render_handoff_retry_injection,
};
use super::retry_tests::{Harness, agent, graph, retry};
use super::rollback::{apply_rollback, plan_rollback};
use super::test_fixture::{init_git_workspace, seeded_workflow};
use crate::Backend;
use crate::test_backend::backend_paths;
use agent_client_protocol_schema::v1::ContentBlock;
use ora_application::{
    FileChange, HandoffRecord, HandoffSections, HandoffStatus, HandoffStorage, NodeFailure,
    NodeFailureKind, ResumeWorkflowRunResult, WorkflowGraph, WorkflowRunEngineRepository,
    WorkflowRunPayload, retry_chain_from_payload,
};
use ora_contracts::{
    CreateWorkflowRunRequest, GetWorkflowDebugContextRequest, PreviewWorkflowDebugRequest,
    ResumeRollbackMode, ResumeWorkflowRunRequest, StartWorkflowRunRequest, WorkflowDebugSelection,
    WorkflowRunLocale,
};
use ora_db::workflow_debug::WorkflowDebugStore;
use ora_domain::{WorkflowNodeRun, WorkflowNodeRunId, WorkflowRunStatus};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

const PRE_ROLLBACK_NOW: i64 = 99_000;

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=ora-test",
            "-c",
            "user.email=ora-test@example.com",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn write_file(root: &Path, path: &str, content: &str) {
    std::fs::write(root.join(path), content).unwrap();
}

fn read_file(root: &Path, path: &str) -> String {
    std::fs::read_to_string(root.join(path)).unwrap()
}

fn seeded_workspace(h: &Harness) -> PathBuf {
    let root = init_git_workspace(&h.temp);
    git(&root, &["config", "core.autocrlf", "false"]);
    write_file(&root, "f1.txt", "f1 orig\n");
    write_file(&root, "f2.txt", "f2 orig\n");
    git(&root, &["add", "f1.txt", "f2.txt"]);
    git(&root, &["commit", "-m", "seed files"]);
    root
}

fn record_checkpoint(h: &Harness, root: &Path, attempt: &WorkflowNodeRun) -> String {
    let oid = take_checkpoint(root, &h.run_id, &attempt.node_id, &attempt.id)
        .commit_oid
        .expect("checkpoint oid");
    h.engine
        .record_node_checkpoint(&attempt.id, "snapshot-1", Some(&oid), None)
        .unwrap();
    oid
}

fn changed(path: &str) -> Vec<FileChange> {
    vec![FileChange {
        path: path.to_string(),
        additions: 1,
        deletions: 1,
    }]
}

fn session_failure(message: &str, path: &str) -> NodeFailure {
    NodeFailure::new(NodeFailureKind::Session, message).with_file_changes(changed(path))
}

fn submitted_handoff(attempt: u32, dead_end: &str, assumption: &str) -> HandoffRecord {
    HandoffRecord {
        status: HandoffStatus::Submitted,
        agent_cli: "claude".to_string(),
        attempt,
        attempt_id: format!("attempt-{attempt}"),
        storage: Some(HandoffStorage::Inline),
        chars: Some(64),
        sections: Some(HandoffSections {
            decisions: "decided".to_string(),
            verified: "checked".to_string(),
            dead_ends: dead_end.to_string(),
            assumptions: assumption.to_string(),
        }),
        spill_path: None,
        variable_value: None,
        excluded_reason: None,
    }
}

/// Assembles the exact prompt `executor/agent_node.rs` builds for the live `Running` row of
/// `node_id`, combining both `previous_failure` and `retry_handoff` from production lookup.
fn assembled_prompt_for(h: &Harness, node_id: &str) -> String {
    let live = h.running(node_id);
    let context = h
        .repository()
        .find_execution_context(&h.run_id)
        .unwrap()
        .unwrap();
    let run_payload: WorkflowRunPayload =
        serde_json::from_str(context.run.payload.as_deref().unwrap()).unwrap();
    let previous = h
        .repository()
        .find_last_failed_attempt(&h.run_id, node_id, live.iteration, &live.scope_id)
        .unwrap();
    let graph = WorkflowGraph::parse(&context.graph_json).unwrap();
    let node = graph.execution_node(node_id).unwrap().clone();
    let handoff_enabled = node.agent_config.as_ref().is_some_and(|c| c.handoff);
    let previous_failure =
        previous_failure_for_injection(run_payload.inject_last_failure, previous.as_ref());
    let previous_handoff = previous_handoff_for_dispatch(
        handoff_enabled,
        run_payload.inject_last_failure,
        previous.as_ref(),
    );
    let retry_handoff = previous_handoff
        .as_ref()
        .map(|handoff| render_handoff_retry_injection(handoff, &node, run_payload.locale));
    assemble_workflow_prompt(WorkflowPromptRequest {
        node: &node,
        graph: None,
        worktree_root: h.temp.path(),
        role_content: None,
        graph_json: &context.graph_json,
        run_input: None,
        node_runs: &[],
        node_run_history: &[],
        required_skills: &[],
        locale: run_payload.locale,
        previous_failure: previous_failure.as_ref(),
        retry_handoff: retry_handoff.as_deref(),
    })
    .into_iter()
    .filter_map(|block| match block {
        ContentBlock::Text(text) => Some(text.text),
        _ => None,
    })
    .collect::<Vec<_>>()
    .join("\n")
}

fn scoped_graph(
    is_while: bool,
    error_strategy: &str,
    with_sibling: bool,
    with_handoff: bool,
    auto_retry: bool,
) -> String {
    let worker_retry = if auto_retry {
        retry(true, 1, 5)
    } else {
        retry(false, 0, 0)
    };
    let mut worker = agent("worker", worker_retry);
    worker["parentId"] = json!("container");
    worker["data"]["agentConfig"]["schemaVersion"] = json!(8);
    worker["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "checks pass"});
    if with_handoff {
        worker["data"]["agentConfig"]["handoff"] = json!(true);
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
                "errorStrategy": error_strategy,
                "maxIterations": 10
            }}}),
        );
        edges.push(("container", "worker"));
        nodes.push(worker);
        nodes.push(json!({"id": "out", "data": {"kind": "output", "outputs": [
            {"name": "collected", "variableSelector": ["container", "output"]}
        ]}}));
        if with_sibling {
            nodes.push(agent("outer_sibling", retry(false, 0, 0)));
            edges.push(("start", "outer_sibling"));
        }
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
    with_handoff: bool,
    auto_retry: bool,
) -> Harness {
    let raw = scoped_graph(
        is_while,
        error_strategy,
        with_sibling,
        with_handoff,
        auto_retry,
    );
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

/// V26: scoped `handoff` and failure history stay strictly isolated across foreach items and
/// while rounds, manual retry and ordinary resume of an unsettled position inject the exact
/// predecessor's failure/handoff into the assembled prompt, and `continue` mode's settled item 0
/// failure never leaks into item 1 or resumed item 0 (`resumePredecessorIndex`).
#[test]
fn scoped_handoff_and_failure_history_isolate_across_positions_and_link_on_resume() {
    for is_while in [false, true] {
        let h = start_scoped(is_while, "fail", false, true, false);
        let repo = h.repository();

        // Item 0 / Round 1: park with a submitted handoff, then retry manually at the same position.
        let first = h.running("worker");
        let handoff_0 = submitted_handoff(1, "pos0-dead-end", "pos0-assumption");
        repo.park_node_run(
            &first.id,
            &json!({
                "taskVerdict": {"status": "failed", "reason": "pos0 unmet"},
                "blockedOutcome": {
                    "output": "cand-0",
                    "outputContractSatisfied": true,
                    "stopReason": "end_turn",
                    "fileChanges": []
                },
                "handoff": handoff_0
            }),
            100,
        )
        .unwrap();

        let retry_0 = repo
            .retry_blocked_agent(
                &h.run_id,
                &first.id,
                &WorkflowNodeRunId::new(format!("retry-0-{is_while}")),
                None,
                110,
            )
            .unwrap()
            .expect("manual retry created at pos 0");
        let prompt_0 = assembled_prompt_for(&h, "worker");
        assert!(prompt_0.contains("pos0-dead-end"));
        assert!(prompt_0.contains("pos0-assumption"));
        assert!(prompt_0.contains("pos0 unmet"));

        // Complete item 0 / round 1 -> item 1 / round 2 starts with clean history (no cross-leak).
        h.engine
            .dispatch_blocked_retry(&h.run_id, &retry_0)
            .unwrap();
        h.complete(&retry_0.id, "r1", 120);

        let second = h.running("worker");
        if is_while {
            assert_ne!(second.scope_id, first.scope_id);
        } else {
            assert_eq!(second.iteration, Some(1));
        }
        let prompt_1 = assembled_prompt_for(&h, "worker");
        assert!(!prompt_1.contains("pos0-dead-end"));
        assert!(!prompt_1.contains("pos0 unmet"));
        assert!(!prompt_1.contains("Previous attempt"));

        // Fail item 1 / round 2 with a distinct handoff, then resume_from_failure.
        let handoff_1 = submitted_handoff(1, "pos1-dead-end", "pos1-assumption");
        h.fail_with(
            &second.id,
            NodeFailure::new(NodeFailureKind::Session, "pos1 crashed")
                .with_handoff(Some(handoff_1)),
            130,
        );
        assert_eq!(h.run().status, WorkflowRunStatus::Failed);

        h.set_now(140);
        assert_eq!(
            h.engine.resume_from_failure(&h.run_id).unwrap(),
            ResumeWorkflowRunResult::Resumed
        );
        let resumed = h.running("worker");
        let prompt_resumed = assembled_prompt_for(&h, "worker");
        if is_while {
            // While ordinary resume restarts from round 1; round 2's failure/handoff must NOT leak.
            assert!(!prompt_resumed.contains("pos1-dead-end"));
            assert!(!prompt_resumed.contains("pos0-dead-end"));
            assert!(!prompt_resumed.contains("Previous attempt"));
        } else {
            // Foreach ordinary resume restarts from item 0 (no old failure), then unsettled item 1
            // receives item 1's failure and handoff (`pos1-dead-end`), never item 0's.
            assert_eq!(resumed.iteration, Some(0));
            assert!(!prompt_resumed.contains("pos0-dead-end"));
            assert!(!prompt_resumed.contains("pos1-dead-end"));
            assert!(!prompt_resumed.contains("Previous attempt"));
            h.complete(&resumed.id, "r1-resumed", 150);
            let resumed_1 = h.running("worker");
            assert_eq!(resumed_1.iteration, Some(1));
            let prompt_resumed_1 = assembled_prompt_for(&h, "worker");
            assert!(prompt_resumed_1.contains("pos1-dead-end"));
            assert!(prompt_resumed_1.contains("pos1-assumption"));
            assert!(!prompt_resumed_1.contains("pos0-dead-end"));
        }
    }

    // Foreach `continue` strategy: item 0 fails and settles WITHOUT an intervening success, so
    // only the `iteration` and `resumePredecessorIndex` filters prevent item 0's failure from
    // leaking into item 1 or into resumed item 0 after cancelling during item 1.
    let h_cont = start_scoped(false, "continue", false, true, false);
    let cont_repo = h_cont.repository();
    let cont_0 = h_cont.running("worker");
    cont_repo
        .park_node_run(
            &cont_0.id,
            &json!({
                "taskVerdict": {"status": "failed", "reason": "cont0 unmet"},
                "blockedOutcome": {
                    "output": "cand-cont0",
                    "outputContractSatisfied": true,
                    "stopReason": "end_turn",
                    "fileChanges": []
                },
                "handoff": submitted_handoff(1, "cont0-dead-end", "cont0-assumption")
            }),
            100,
        )
        .unwrap();
    let cont_retry = cont_repo
        .retry_blocked_agent(
            &h_cont.run_id,
            &cont_0.id,
            &WorkflowNodeRunId::new("cont-retry-0"),
            None,
            110,
        )
        .unwrap()
        .expect("continue item 0 manual retry");
    h_cont
        .engine
        .dispatch_blocked_retry(&h_cont.run_id, &cont_retry)
        .unwrap();
    h_cont.fail_with(
        &cont_retry.id,
        NodeFailure::new(NodeFailureKind::Session, "cont0-final-boom").with_handoff(Some(
            submitted_handoff(2, "cont0-retry-dead-end", "cont0-retry-assumption"),
        )),
        120,
    );

    // Item 0 settled as failed under `continue`; item 1 starts and must NOT see item 0's failure.
    let cont_1 = h_cont.running("worker");
    assert_eq!(cont_1.iteration, Some(1));
    assert!(
        cont_repo
            .find_last_failed_attempt(&h_cont.run_id, "worker", cont_1.iteration, &cont_1.scope_id)
            .unwrap()
            .is_none(),
        "settled failed item 0 must not leak into item 1"
    );
    let cont_1_prompt = assembled_prompt_for(&h_cont, "worker");
    assert!(!cont_1_prompt.contains("cont0-retry-dead-end"));
    assert!(!cont_1_prompt.contains("cont0-final-boom"));
    assert!(!cont_1_prompt.contains("Previous attempt"));

    // Cancel while item 1 is running, then resume: resumed item 0 must NOT see settled item 0's failure.
    h_cont.engine.cancel(&h_cont.run_id).unwrap();
    assert_eq!(h_cont.run().status, WorkflowRunStatus::Cancelled);
    h_cont.set_now(140);
    assert_eq!(
        h_cont.engine.resume_from_failure(&h_cont.run_id).unwrap(),
        ResumeWorkflowRunResult::Resumed
    );
    let resumed_cont_0 = h_cont.running("worker");
    assert_eq!(resumed_cont_0.iteration, Some(0));
    assert!(
        cont_repo
            .find_last_failed_attempt(
                &h_cont.run_id,
                "worker",
                resumed_cont_0.iteration,
                &resumed_cont_0.scope_id,
            )
            .unwrap()
            .is_none(),
        "resumed item 0 must not inherit settled predecessor item 0 failure"
    );
    let resumed_cont_0_prompt = assembled_prompt_for(&h_cont, "worker");
    assert!(!resumed_cont_0_prompt.contains("cont0-retry-dead-end"));
    assert!(!resumed_cont_0_prompt.contains("cont0-final-boom"));
    assert!(!resumed_cont_0_prompt.contains("Previous attempt"));
}

/// V27: manual `keep` retry preserves workspace edits, builds a shared `retry_chain` consumed by
/// both `WorkflowDebugStore` (edit context & preview evidence lookup across the retired attempt)
/// and `plan_rollback` (baseline checkpoint + union of changed files), and rolls back both edits.
#[test]
fn scoped_keep_retry_preserves_files_and_shares_retry_chain_across_resume_and_debug() {
    for is_while in [false, true] {
        let h = start_scoped(is_while, "fail", false, false, true);
        let root = seeded_workspace(&h);
        let repo = h.repository();
        let debug_store = WorkflowDebugStore::new(h.pool.clone());
        let owner = h.running("container");
        let first = h.running("worker");
        let _owner_chk = record_checkpoint(&h, &root, &owner);
        let first_chk = record_checkpoint(&h, &root, &first);
        // Record dispatch input only on `first` (retired by manual keep retry) so debug lookup on
        // the downstream retry attempt can succeed ONLY by traversing `retry_chain` back to `first`.
        let mut first_pool =
            serde_json::from_str::<WorkflowRunPayload>(h.run().payload.as_deref().unwrap())
                .unwrap()
                .variable_pool;
        first_pool.values = h
            .dispatches()
            .into_iter()
            .find(|d| d.node_run_id == first.id.as_ref())
            .expect("first dispatch recorded")
            .pool_values;
        assert!(
            debug_store
                .record_agent_dispatch(
                    h.run_id.as_ref(),
                    first.id.as_ref(),
                    &json!({"variablePool": first_pool, "prompt": "first"}),
                )
                .unwrap()
        );

        write_file(&root, "f1.txt", "candidate edit from first\n");
        repo.park_node_run(
            &first.id,
            &json!({
                "taskVerdict": {"status": "failed", "reason": "criteria unmet"},
                "blockedOutcome": {
                    "output": "cand-first",
                    "outputContractSatisfied": true,
                    "stopReason": "end_turn",
                    "fileChanges": changed("f1.txt")
                }
            }),
            100,
        )
        .unwrap();

        // Manual keep retry preserves f1.txt on disk and carries `first` in `retry_chain`.
        let replacement = repo
            .retry_blocked_agent(
                &h.run_id,
                &first.id,
                &WorkflowNodeRunId::new(format!("keep-retry-{is_while}")),
                None,
                110,
            )
            .unwrap()
            .expect("replacement attempt created");
        assert_eq!(read_file(&root, "f1.txt"), "candidate edit from first\n");
        assert_eq!(
            retry_chain_from_payload(replacement.payload.as_deref()),
            vec![first.id.to_string()]
        );

        h.engine
            .dispatch_blocked_retry(&h.run_id, &replacement)
            .unwrap();
        let _rep_chk = record_checkpoint(&h, &root, &replacement);
        write_file(&root, "f2.txt", "second edit from replacement\n");
        // First technical failure schedules an auto-retry attempt (`third`) whose `retry_chain`
        // extends `[first, replacement]` while `replacement` has no `dispatch_input`.
        h.fail_with(
            &replacement.id,
            session_failure("first technical failure", "f2.txt"),
            120,
        );
        let third = h.running("worker");
        assert_eq!(
            retry_chain_from_payload(third.payload.as_deref()),
            vec![first.id.to_string(), replacement.id.to_string()]
        );

        // Debug entrypoint (`edit_context` & `preview`) resolves `third` through `retry_chain`
        // back to the retired blocked candidate `first`'s dispatch input.
        let edit_ctx = debug_store
            .edit_context(&GetWorkflowDebugContextRequest {
                run_id: h.run_id.to_string(),
                selection: WorkflowDebugSelection::NodeRunId(third.id.to_string()),
            })
            .expect("debug edit_context must resolve retired blocked candidate via retry_chain");
        assert_eq!(edit_ctx.target.node_run_id, Some(third.id.to_string()));
        assert_eq!(
            edit_ctx.target.container_node_run_id.as_deref(),
            Some(owner.id.as_ref())
        );
        let preview_req: PreviewWorkflowDebugRequest = serde_json::from_value(json!({
            "runId": h.run_id.as_ref(),
            "nodeRunId": third.id.as_ref(),
            "baseRevision": edit_ctx.base_revision,
            "patch": [{"op": "replace", "path": "/agentConfig/prompt", "value": "debug edited"}]
        }))
        .unwrap();
        let preview = debug_store
            .preview(&preview_req, strategy::plan)
            .expect("debug preview must consume shared retry_chain evidence");
        assert_eq!(preview.target.node_run_id, Some(third.id.to_string()));

        // Exhaust auto-retry so the run fails, then verify `plan_rollback` consumes the same chain:
        // baseline checkpoint equals `first_chk` and file changes union `[f1.txt, f2.txt]`.
        h.wake(&third.id, 130);
        let _third_chk = record_checkpoint(&h, &root, &third);
        h.fail_with(
            &third.id,
            NodeFailure::new(NodeFailureKind::Session, "final technical failure"),
            140,
        );
        assert_eq!(h.run().status, WorkflowRunStatus::Failed);

        let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
        let rep_plan = plan
            .failed
            .iter()
            .find(|entry| entry.node_run_id == third.id.as_ref())
            .expect("final chain attempt present in rollback plan");
        assert_eq!(rep_plan.checkpoint.as_deref(), Some(first_chk.as_str()));
        let planned_paths: Vec<&str> = rep_plan
            .node_file_changes
            .iter()
            .map(|change| change.path.as_str())
            .collect();
        assert_eq!(planned_paths, vec!["f1.txt", "f2.txt"]);
        assert!(plan.checkpoint_available);
        apply_rollback(
            &root,
            &plan,
            ResumeRollbackMode::Checkpoint,
            &h.run_id,
            PRE_ROLLBACK_NOW,
        )
        .unwrap();
        assert_eq!(read_file(&root, "f1.txt"), "f1 orig\n");
        assert_eq!(read_file(&root, "f2.txt"), "f2 orig\n");
    }
}

/// V28: foreach retired blocked candidate supports real Git rollback when paths do not overlap,
/// safely rejects rollback when a parallel sibling overlaps a path, and blocks mutations while
/// a stopping debug guard is active.
#[test]
fn foreach_retired_candidate_rollback_handles_non_overlap_overlap_and_debug_guard() {
    // 1. Non-overlapping retired foreach candidate + replacement failure rolls back both files.
    let h_ok = start_scoped(false, "fail", false, false, false);
    let root_ok = seeded_workspace(&h_ok);
    let repo_ok = h_ok.repository();
    let owner_ok = h_ok.running("container");
    let first_ok = h_ok.running("worker");
    record_checkpoint(&h_ok, &root_ok, &owner_ok);
    record_checkpoint(&h_ok, &root_ok, &first_ok);
    write_file(&root_ok, "f1.txt", "foreach cand 0\n");
    repo_ok
        .park_node_run(
            &first_ok.id,
            &json!({
                "taskVerdict": {"status": "failed"},
                "blockedOutcome": {
                    "output": "cand-0",
                    "outputContractSatisfied": true,
                    "stopReason": "end_turn",
                    "fileChanges": changed("f1.txt")
                }
            }),
            100,
        )
        .unwrap();
    let rep_ok = repo_ok
        .retry_blocked_agent(
            &h_ok.run_id,
            &first_ok.id,
            &WorkflowNodeRunId::new("foreach-v28-ok"),
            None,
            110,
        )
        .unwrap()
        .unwrap();
    h_ok.engine
        .dispatch_blocked_retry(&h_ok.run_id, &rep_ok)
        .unwrap();
    record_checkpoint(&h_ok, &root_ok, &rep_ok);
    write_file(&root_ok, "f2.txt", "foreach retry 0\n");
    h_ok.fail_with(&rep_ok.id, session_failure("retry boom", "f2.txt"), 120);

    let plan_ok = plan_rollback(&h_ok.pool, &h_ok.run_id, Some(&root_ok)).unwrap();
    assert!(plan_ok.checkpoint_available);
    apply_rollback(
        &root_ok,
        &plan_ok,
        ResumeRollbackMode::Checkpoint,
        &h_ok.run_id,
        PRE_ROLLBACK_NOW,
    )
    .unwrap();
    assert_eq!(read_file(&root_ok, "f1.txt"), "f1 orig\n");
    assert_eq!(read_file(&root_ok, "f2.txt"), "f2 orig\n");

    // 2. Overlapping independent outer sibling rejects container checkpoint rollback without overwriting f1.txt.
    let h_ov = start_scoped(false, "fail", true, false, false);
    let root_ov = seeded_workspace(&h_ov);
    let repo_ov = h_ov.repository();
    let owner_ov = h_ov.running("container");
    let first_ov = h_ov.running("worker");
    let sibling_ov = h_ov.running("outer_sibling");
    record_checkpoint(&h_ov, &root_ov, &owner_ov);
    record_checkpoint(&h_ov, &root_ov, &first_ov);
    write_file(
        &root_ov,
        "f1.txt",
        "sibling and foreach candidate overlap\n",
    );
    h_ov.complete(&sibling_ov.id, "sib-done", owner_ov.started_at.unwrap() + 5);
    repo_ov
        .park_node_run(
            &first_ov.id,
            &json!({
                "taskVerdict": {"status": "failed"},
                "blockedOutcome": {
                    "output": "cand-ov",
                    "outputContractSatisfied": true,
                    "stopReason": "end_turn",
                    "fileChanges": changed("f1.txt")
                }
            }),
            100,
        )
        .unwrap();
    let rep_ov = repo_ov
        .retry_blocked_agent(
            &h_ov.run_id,
            &first_ov.id,
            &WorkflowNodeRunId::new("foreach-v28-ov"),
            None,
            110,
        )
        .unwrap()
        .unwrap();
    h_ov.engine
        .dispatch_blocked_retry(&h_ov.run_id, &rep_ov)
        .unwrap();
    record_checkpoint(&h_ov, &root_ov, &rep_ov);
    write_file(&root_ov, "f2.txt", "rep ov edit\n");
    h_ov.fail_with(&rep_ov.id, session_failure("ov boom", "f2.txt"), 120);

    let plan_ov = plan_rollback(&h_ov.pool, &h_ov.run_id, Some(&root_ov)).unwrap();
    assert!(!plan_ov.node_files_available());
    assert!(!plan_ov.checkpoint_available);
    assert_eq!(
        plan_ov.node_files_unavailable_reason,
        Some("composite_region")
    );
    assert_eq!(
        plan_ov.checkpoint_unavailable_reason,
        Some("siblings_ran_after_checkpoint")
    );
    for mode in [
        ResumeRollbackMode::Checkpoint,
        ResumeRollbackMode::NodeFiles,
    ] {
        assert!(apply_rollback(&root_ov, &plan_ov, mode, &h_ov.run_id, PRE_ROLLBACK_NOW).is_err());
    }
    assert_eq!(
        read_file(&root_ov, "f1.txt"),
        "sibling and foreach candidate overlap\n"
    );

    // 3. Active stopping debug fence blocks both blocked-retry admission and rollback-resume
    // without mutating worktree files.
    let h_dbg = start_scoped(false, "fail", false, false, false);
    let root_dbg = seeded_workspace(&h_dbg);
    let repo_dbg = h_dbg.repository();
    let first_dbg = h_dbg.running("worker");
    write_file(&root_dbg, "f1.txt", "debug fenced candidate\n");
    repo_dbg
        .park_node_run(
            &first_dbg.id,
            &json!({
                "taskVerdict": {"status": "failed"},
                "blockedOutcome": {
                    "output": "cand-dbg",
                    "outputContractSatisfied": true,
                    "stopReason": "end_turn",
                    "fileChanges": changed("f1.txt")
                }
            }),
            PRE_ROLLBACK_NOW,
        )
        .unwrap();
    let db = rusqlite::Connection::open(h_dbg.temp.path().join("repository.sqlite3")).unwrap();
    let root_scope: String = db
        .query_row(
            "SELECT scope_id FROM workflow_run_root_scopes WHERE run_id = ?1",
            [h_dbg.run_id.as_ref()],
            |r| r.get(0),
        )
        .unwrap();
    let snapshot_id = repo_dbg
        .find_execution_context(&h_dbg.run_id)
        .unwrap()
        .unwrap()
        .run
        .snapshot_id
        .to_string();
    db.execute(
        "INSERT INTO workflow_debug_previews(id, run_id, snapshot_id, root_scope, node_type, read_nodes, read_facts, base_revision, patch, plan)
         VALUES('dbg-guard', ?1, ?2, ?3, 'agent', '[]', '{}', 0, '[]', '{}')",
        rusqlite::params![h_dbg.run_id.as_ref(), snapshot_id, root_scope],
    )
    .unwrap();
    db.execute(
        "INSERT INTO workflow_debug_operations(run_id, request_id, preview_id, state, revision, prior_status)
         VALUES(?1, 'dbg-guard', 'dbg-guard', 'stopping', NULL, 1)",
        [h_dbg.run_id.as_ref()],
    )
    .unwrap();
    let dbg_err = repo_dbg
        .retry_blocked_agent(
            &h_dbg.run_id,
            &first_dbg.id,
            &WorkflowNodeRunId::new("foreach-v28-dbg-rejected"),
            None,
            PRE_ROLLBACK_NOW + 10,
        )
        .expect_err("stopping debug operation must reject blocked retry");
    assert!(
        matches!(
            dbg_err,
            ora_db::DatabaseError::WorkflowDebug(
                ora_db::workflow_debug::DebugRejection::OperationActive
            )
        ),
        "expected an active debug operation, got {dbg_err:?}"
    );
    assert_eq!(read_file(&root_dbg, "f1.txt"), "debug fenced candidate\n");
}

/// V28 (debug fence + rollback resume): a `stopping` debug operation refuses `resume_from_failure`
/// with `Checkpoint` rollback on a failed `foreach` run with a retired blocked candidate and real
/// Git checkpoint, leaving worktree edits untouched.
#[tokio::test]
async fn foreach_retired_candidate_rollback_resume_rejected_under_stopping_debug_fence() {
    let temp = TempDir::new().unwrap();
    let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
    let runs = backend.workflow_runs();
    let pool = ora_db::DatabaseBootstrapper::new(crate::test_clock::TestClock)
        .bootstrap_repository_pool(
            &ora_db::DatabaseLocation::path(&temp.path().join("ora.sqlite3")),
            &ora_db::default_migration_catalog().unwrap(),
        )
        .unwrap();
    let raw = scoped_graph(false, "fail", false, false, false);
    let seeded = seeded_workflow(&temp, &pool, &raw);
    let root = init_git_workspace(&temp);
    git(&root, &["config", "core.autocrlf", "false"]);
    write_file(&root, "f1.txt", "f1 orig\n");
    git(&root, &["add", "f1.txt"]);
    git(&root, &["commit", "-m", "seed f1"]);

    let run_id = runs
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
    let repo = ora_db::SqliteWorkflowRunEngineRepository::new(pool);
    let domain_run_id = ora_domain::WorkflowRunId::new(&run_id);
    repo.update_run_input(
        &domain_run_id,
        Some("kickoff".to_string()),
        BTreeMap::from([("items".to_string(), json!(["i0"]))]),
        35,
    )
    .unwrap();
    runs.start(StartWorkflowRunRequest {
        run_id: run_id.clone(),
    })
    .unwrap();
    let rows = repo.list_node_runs(&domain_run_id).unwrap();
    let owner = rows.iter().find(|r| r.node_id == "container").unwrap();
    let first = rows.iter().find(|r| r.node_id == "worker").unwrap();
    let owner_oid = take_checkpoint(&root, &domain_run_id, "container", &owner.id)
        .commit_oid
        .unwrap();
    let first_oid = take_checkpoint(&root, &domain_run_id, "worker", &first.id)
        .commit_oid
        .unwrap();
    repo.record_node_checkpoint(
        &owner.id,
        &seeded.snapshot_id,
        Some(&owner_oid),
        None,
        PRE_ROLLBACK_NOW - 2,
    )
    .unwrap();
    repo.record_node_checkpoint(
        &first.id,
        &seeded.snapshot_id,
        Some(&first_oid),
        None,
        PRE_ROLLBACK_NOW - 1,
    )
    .unwrap();

    write_file(&root, "f1.txt", "fenced retired candidate edit\n");
    repo.park_node_run(
        &first.id,
        &json!({
            "taskVerdict": {"status": "failed"},
            "blockedOutcome": {
                "output": "cand-fence",
                "outputContractSatisfied": true,
                "stopReason": "end_turn",
                "fileChanges": changed("f1.txt")
            }
        }),
        PRE_ROLLBACK_NOW,
    )
    .unwrap();
    let rep = repo
        .retry_blocked_agent(
            &domain_run_id,
            &first.id,
            &WorkflowNodeRunId::new("foreach-v28-fence-rep"),
            None,
            PRE_ROLLBACK_NOW + 1,
        )
        .unwrap()
        .unwrap();
    let rep_oid = take_checkpoint(&root, &domain_run_id, "worker", &rep.id)
        .commit_oid
        .unwrap();
    repo.record_node_checkpoint(
        &rep.id,
        &seeded.snapshot_id,
        Some(&rep_oid),
        None,
        PRE_ROLLBACK_NOW + 1,
    )
    .unwrap();
    repo.fail_node(
        &rep.id,
        session_failure("fenced boom", "f1.txt"),
        ora_application::FailurePropagation::Run,
        PRE_ROLLBACK_NOW + 2,
    )
    .unwrap();
    assert_eq!(
        repo.find_execution_context(&domain_run_id)
            .unwrap()
            .unwrap()
            .run
            .status,
        WorkflowRunStatus::Failed
    );

    let db = rusqlite::Connection::open(temp.path().join("ora.sqlite3")).unwrap();
    db.execute(
        "INSERT INTO workflow_debug_previews(id,run_id,snapshot_id,root_scope,node_type,read_nodes,read_facts,base_revision,patch,plan)
         SELECT 'fence-prev',r.id,r.snapshot_id,root.scope_id,'agent','[]','[]',0,'[]','{}'
         FROM workflow_runs r JOIN workflow_run_root_scopes root ON root.run_id=r.id WHERE r.id=?1",
        [&run_id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO workflow_debug_operations(run_id,request_id,preview_id,state,prior_status)
         VALUES(?1,'fence-req','fence-prev','stopping',1)",
        [&run_id],
    )
    .unwrap();

    let err = runs
        .resume_from_failure(ResumeWorkflowRunRequest {
            run_id: run_id.clone(),
            rollback: Some(ResumeRollbackMode::Checkpoint),
            rollback_confirmation: None,
            snapshot_id: None,
            script_confirmation_fingerprint: None,
        })
        .expect_err("stopping debug fence must refuse rollback-resume");
    assert_eq!(err.public_error().code(), "workflow_debug_operation_active");
    assert_eq!(
        read_file(&root, "f1.txt"),
        "fenced retired candidate edit\n"
    );
}
