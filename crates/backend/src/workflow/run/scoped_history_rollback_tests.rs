//! Direct behavioral evidence for scoped task-verdict history/handoff isolation (V26),
//! manual keep retry chain sharing across resume/debug (V27), and foreach retired candidate
//! Git rollback & overlap/debug guards (V28).

use super::checkpoint::take_checkpoint;
use super::last_failure::previous_handoff_for_dispatch;
use super::retry_tests::{Harness, agent, graph, retry};
use super::rollback::{apply_rollback, plan_rollback};
use super::test_fixture::init_git_workspace;
use ora_application::{
    FileChange, HandoffRecord, HandoffSections, HandoffStatus, HandoffStorage, NodeFailure,
    NodeFailureKind, ResumeWorkflowRunResult, WorkflowRunEngineRepository,
    retry_chain_from_payload,
};
use ora_contracts::ResumeRollbackMode;
use ora_domain::{WorkflowNodeRun, WorkflowNodeRunId, WorkflowRunStatus};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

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

fn scoped_graph(is_while: bool, with_sibling: bool, with_handoff: bool) -> String {
    let mut worker = agent("worker", retry(false, 0, 0));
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
                "errorStrategy": "fail",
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

fn start_scoped(is_while: bool, with_sibling: bool, with_handoff: bool) -> Harness {
    let raw = scoped_graph(is_while, with_sibling, with_handoff);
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
/// while rounds, while manual retry at the same position and ordinary resume of an unsettled
/// position inject the exact predecessor's handoff.
#[test]
fn scoped_handoff_and_failure_history_isolate_across_positions_and_link_on_resume() {
    for is_while in [false, true] {
        let h = start_scoped(is_while, false, true);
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
        let prev_0 = repo
            .find_last_failed_attempt(&h.run_id, "worker", retry_0.iteration, &retry_0.scope_id)
            .unwrap();
        let injected_0 = previous_handoff_for_dispatch(true, true, prev_0.as_ref())
            .expect("same-position manual retry must receive pos0 handoff");
        assert_eq!(injected_0.sections.dead_ends, "pos0-dead-end");
        assert_eq!(injected_0.sections.assumptions, "pos0-assumption");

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
        let prev_1_initial = repo
            .find_last_failed_attempt(&h.run_id, "worker", second.iteration, &second.scope_id)
            .unwrap();
        assert!(
            prev_1_initial.is_none(),
            "settled item 0 / round 1 failure must not leak into item 1 / round 2"
        );
        assert!(previous_handoff_for_dispatch(true, true, prev_1_initial.as_ref()).is_none());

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
        let prev_after_resume = repo
            .find_last_failed_attempt(&h.run_id, "worker", resumed.iteration, &resumed.scope_id)
            .unwrap();
        if is_while {
            // While ordinary resume restarts from round 1; round 1 succeeded in the prior owner,
            // so round 2's failure/handoff must NOT leak into resumed round 1.
            assert!(
                prev_after_resume.is_none(),
                "while round 2 failure/handoff must not leak into resumed round 1"
            );
            assert!(
                previous_handoff_for_dispatch(true, true, prev_after_resume.as_ref()).is_none()
            );
        } else {
            // Foreach ordinary resume restarts the container from item 0 (which succeeded in the
            // prior owner, so item 0 gets NO failure/handoff), then item 1 (the unsettled failed
            // item in the prior owner) links to item 1's handoff (`pos1-dead-end`), not item 0's.
            assert_eq!(resumed.iteration, Some(0));
            assert!(
                prev_after_resume.is_none(),
                "resumed foreach item 0 succeeded previously and must not receive old failures"
            );
            assert!(
                previous_handoff_for_dispatch(true, true, prev_after_resume.as_ref()).is_none()
            );
            h.complete(&resumed.id, "r1-resumed", 150);
            let resumed_1 = h.running("worker");
            assert_eq!(resumed_1.iteration, Some(1));
            let prev_resumed_1 = repo
                .find_last_failed_attempt(
                    &h.run_id,
                    "worker",
                    resumed_1.iteration,
                    &resumed_1.scope_id,
                )
                .unwrap();
            let injected_resume =
                previous_handoff_for_dispatch(true, true, prev_resumed_1.as_ref())
                    .expect("foreach resumed item 1 must receive item 1 handoff");
            assert_eq!(injected_resume.sections.dead_ends, "pos1-dead-end");
            assert_ne!(injected_resume.sections.dead_ends, "pos0-dead-end");
        }
    }
}

/// V27: manual `keep` retry preserves workspace edits, builds a shared `retry_chain` visible
/// to both `resume` rollback planning and `workflow_debug_attempts`, and rolls back the union
/// of files when a later technical failure occurs.
#[test]
fn scoped_keep_retry_preserves_files_and_shares_retry_chain_across_resume_and_debug() {
    for is_while in [false, true] {
        let h = start_scoped(is_while, false, false);
        let root = seeded_workspace(&h);
        let repo = h.repository();
        let owner = h.running("container");
        let first = h.running("worker");
        let _owner_chk = record_checkpoint(&h, &root, &owner);
        let first_chk = record_checkpoint(&h, &root, &first);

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
        let chain = retry_chain_from_payload(replacement.payload.as_deref());
        assert_eq!(chain, vec![first.id.to_string()]);
        let db = rusqlite::Connection::open(h.temp.path().join("repository.sqlite3")).unwrap();
        let retired_raw: String = db
            .query_row(
                "SELECT payload FROM workflow_node_runs WHERE id = ?1",
                [first.id.as_ref()],
                |r| r.get(0),
            )
            .unwrap();
        let retired_payload: Value = serde_json::from_str(&retired_raw).unwrap();
        assert_eq!(retired_payload["checkpoint"], first_chk);

        h.engine
            .dispatch_blocked_retry(&h.run_id, &replacement)
            .unwrap();
        let _rep_chk = record_checkpoint(&h, &root, &replacement);
        write_file(&root, "f2.txt", "second edit from replacement\n");
        h.fail_with(
            &replacement.id,
            session_failure("later technical failure", "f2.txt"),
            120,
        );
        assert_eq!(h.run().status, WorkflowRunStatus::Failed);

        // Debug attempt provenance records the replacement under the same container owner.
        let debug_container: String = db
            .query_row(
                "SELECT container_attempt FROM workflow_debug_attempts WHERE node_run_id = ?1",
                [replacement.id.as_ref()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(debug_container, owner.id.as_ref());

        // Resume rollback plan rewinds the composite region via checkpoint across both attempts' edits.
        let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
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
    let h_ok = start_scoped(false, false, false);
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
    let h_ov = start_scoped(false, true, false);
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
        read_file(&root_ov, "f1.txt"),
        "sibling and foreach candidate overlap\n"
    );

    // 3. Active stopping debug fence blocks blocked-retry admission without mutating worktree.
    let h_dbg = start_scoped(false, false, false);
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
        matches!(dbg_err, ora_db::DatabaseError::WorkflowDebug(_)),
        "expected WorkflowDebug error, got {dbg_err:?}"
    );
    assert_eq!(read_file(&root_dbg, "f1.txt"), "debug fenced candidate\n");
}
