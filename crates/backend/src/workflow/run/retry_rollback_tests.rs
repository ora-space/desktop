//! Resume rollback after automatic retries, against a real git worktree.
//!
//! Automatic retries do not roll files back, so an exhausted chain of attempts is rolled back as
//! one unit on a manual resume: `checkpoint` restores the worktree from before the chain's first
//! attempt, `node_files` restores the union of every attempt's files, and the sibling check
//! starts at the first attempt. A row with no chain behaves exactly as before (the #581 rollback
//! suites cover that path unchanged).

use super::checkpoint::take_checkpoint;
use super::retry_tests::{Harness, linear, retry, siblings};
use super::rollback::{apply_rollback, plan_rollback, preview};
use super::test_fixture::init_git_workspace;
use ora_application::{
    FileChange, NodeFailure, NodeFailureKind, ResumeWorkflowRunResult, WorkflowRunEngineRepository,
    retry_chain_from_payload,
};
use ora_contracts::{PreviewWorkflowRunResumeResponse, ResumeRollbackMode};
use ora_domain::{WorkflowNodeRun, WorkflowRunStatus};
use pretty_assertions::assert_eq;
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

/// Turns the harness workspace into a git repository with `f1.txt` and `f2.txt` committed.
fn seeded_workspace(h: &Harness) -> PathBuf {
    let root = init_git_workspace(&h.temp);
    git(&root, &["config", "core.autocrlf", "false"]);
    write(&root, "f1.txt", "f1 orig\n");
    write(&root, "f2.txt", "f2 orig\n");
    git(&root, &["add", "f1.txt", "f2.txt"]);
    git(&root, &["commit", "-m", "seed files"]);
    root
}

fn write(root: &Path, path: &str, content: &str) {
    std::fs::write(root.join(path), content).unwrap();
}

fn read(root: &Path, path: &str) -> String {
    std::fs::read_to_string(root.join(path)).unwrap()
}

/// Takes and records the pre-node checkpoint of `attempt`, as the executor does before it runs.
fn checkpoint(h: &Harness, root: &Path, attempt: &WorkflowNodeRun) -> String {
    let oid = take_checkpoint(root, &h.run_id, &attempt.node_id, &attempt.id)
        .commit_oid
        .expect("checkpoint oid");
    h.engine
        .record_node_checkpoint(
            &attempt.id,
            "snapshot-1",
            Some(&oid),
            /*checkpoint_error*/ None,
        )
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

/// Boot settlement retains every parked candidate's files in its node-local rollback chain.
#[test]
fn orphan_restart_preserves_blocked_agent_candidate_files_for_rollback() {
    let config = serde_json::json!({"schemaVersion":5,"failureBlock":{"criteria":"checks pass"}});
    let mut graph: serde_json::Value =
        serde_json::from_str(&siblings(config.clone(), config)).unwrap();
    let mut interrupted = graph["nodes"][1].clone();
    interrupted["id"] = serde_json::json!("interrupted");
    interrupted["data"]["agentConfig"]
        .as_object_mut()
        .unwrap()
        .remove("failureBlock");
    graph["nodes"].as_array_mut().unwrap().push(interrupted);
    graph["edges"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"source":"start","target":"interrupted"}));
    let h = Harness::start(&graph.to_string());
    let root = seeded_workspace(&h);
    let a = h.running("a");
    let b = h.running("b");
    let interrupted = h.running("interrupted");
    for attempt in [&a, &b, &interrupted] {
        checkpoint(&h, &root, attempt);
    }
    write(&root, "f1.txt", "changed\n");
    write(&root, "added.txt", "new\n");
    std::fs::remove_file(root.join("f2.txt")).unwrap();
    let a_changes = serde_json::json!([
        {"path":"f1.txt","additions":1,"deletions":1},
        {"path":"added.txt","additions":1,"deletions":0}
    ]);
    let b_changes = serde_json::json!([{"path":"f2.txt","additions":0,"deletions":1}]);
    let repository = ora_db::SqliteWorkflowRunEngineRepository::new(h.pool.clone());
    for (attempt, verdict, changes) in [(&a, "failed", &a_changes), (&b, "missing", &b_changes)] {
        repository.park_node_run(&attempt.id, &serde_json::json!({
            "taskVerdict":{"status":verdict},
            "blockedOutcome":{"output":"candidate","outputContractSatisfied":true,"stopReason":"end_turn","fileChanges":changes}
        }), 50).unwrap();
    }
    super::recovery::sweep_one_run(&repository, &h.run_id, 60).unwrap();
    let first_rows = repository.list_node_runs(&h.run_id).unwrap();
    let first_run = h.run();
    super::recovery::sweep_one_run(&repository, &h.run_id, 70).unwrap();
    assert_eq!(repository.list_node_runs(&h.run_id).unwrap(), first_rows);
    assert_eq!(h.run(), first_run);
    assert_eq!(h.run().status, WorkflowRunStatus::Failed);
    for (node, changes) in [("a", a_changes), ("b", b_changes)] {
        let row = h.rows_of(node).pop().unwrap();
        assert_eq!(row.status, ora_domain::WorkflowNodeStatus::Failed);
        let payload: serde_json::Value =
            serde_json::from_str(row.payload.as_deref().unwrap()).unwrap();
        assert_eq!(payload["error_detail"]["kind"], "interrupted_by_restart");
        assert_eq!(payload["file_changes"], changes);
        assert_eq!(payload["blockedOutcome"]["fileChanges"], changes);
        assert!(payload["checkpoint"].as_str().is_some());
    }
    let interrupted = h.rows_of("interrupted").pop().unwrap();
    assert_eq!(interrupted.status, ora_domain::WorkflowNodeStatus::Failed);
    assert_eq!(
        Harness::error_detail(&interrupted)["kind"],
        "interrupted_by_restart"
    );
    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    apply_rollback(
        &root,
        &plan,
        ResumeRollbackMode::NodeFiles,
        &h.run_id,
        PRE_ROLLBACK_NOW,
    )
    .unwrap();
    assert_eq!(
        (
            read(&root, "f1.txt"),
            read(&root, "f2.txt"),
            root.join("added.txt").exists()
        ),
        ("f1 orig\n".to_string(), "f2 orig\n".to_string(), false)
    );
}

/// A manually replaced verdict attempt remains part of the later technical failure's rollback
/// unit. Its shared diff must still use the conservative same-tick sibling ownership guard.
#[test]
fn retired_blocked_candidate_keeps_shared_rollback_guard_after_technical_failure() {
    let mut config = retry(false, 0, 0);
    config["schemaVersion"] = serde_json::json!(5);
    config["failureBlock"] = serde_json::json!({"criteria":"checks pass"});
    let h = Harness::start(&siblings(config, serde_json::json!({})));
    let root = seeded_workspace(&h);
    let first = h.running("a");
    let sibling = h.running("b");
    checkpoint(&h, &root, &first);
    write(&root, "f1.txt", "sibling and candidate share this path\n");
    h.complete(&sibling.id, "done", first.started_at.unwrap());
    let repository = h.repository();
    repository
        .park_node_run(
            &first.id,
            &serde_json::json!({
                "taskVerdict":{"status":"failed"},
                "blockedOutcome":{"output":"candidate","outputContractSatisfied":true,
                    "stopReason":"end_turn","fileChanges":changed("f1.txt")}
            }),
            50,
        )
        .unwrap();
    let replacement = repository
        .retry_blocked_agent(
            &h.run_id,
            &first.id,
            &ora_domain::WorkflowNodeRunId::new("manual-retry"),
            /*additional_prompt*/ None,
            60,
        )
        .unwrap()
        .unwrap();
    h.engine
        .dispatch_blocked_retry(&h.run_id, &replacement)
        .unwrap();
    checkpoint(&h, &root, &replacement);
    h.fail_with(
        &replacement.id,
        session_failure("later technical failure", "f2.txt"),
        70,
    );
    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    assert!(!plan.node_files_available());
    assert!(!plan.checkpoint_available);
    assert_eq!(
        read(&root, "f1.txt"),
        "sibling and candidate share this path\n"
    );
}

/// A composite restart rewinds the entire owning region, including a successful task-block retry.
/// That retry's retired candidate activates the shared-worktree checkpoint guard even when a
/// different member, rather than the replacement, produced the terminal failure.
#[test]
fn successful_scoped_task_retry_guards_checkpoint_when_another_member_fails() {
    use ora_application::WorkflowRunRepository;
    let mut graph: serde_json::Value =
        serde_json::from_str(super::loop_resume_tests::LOOP_GRAPH).unwrap();
    graph["nodes"][3]["data"]["agentConfig"]["schemaVersion"] = serde_json::json!(8);
    graph["nodes"][3]["data"]["agentConfig"]["failureBlock"] =
        serde_json::json!({"criteria":"checks pass"});
    let mut checker = graph["nodes"][3].clone();
    checker["id"] = serde_json::json!("checker");
    checker["data"]["agentConfig"]
        .as_object_mut()
        .unwrap()
        .remove("failureBlock");
    graph["nodes"].as_array_mut().unwrap().push(checker);
    graph["edges"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"source":"writer","target":"checker"}));
    let h = Harness::start(&graph.to_string());
    let root = seeded_workspace(&h);
    let owner = h.running("loop");
    let writer = h.running("writer");
    checkpoint(&h, &root, &owner);
    checkpoint(&h, &root, &writer);
    let repository = h.repository();
    repository
        .park_node_run(
            &writer.id,
            &serde_json::json!({
                "taskVerdict":{"status":"failed"},
                "blockedOutcome":{"output":"draft","outputContractSatisfied":true,
                    "stopReason":"end_turn","fileChanges":changed("f1.txt")}
            }),
            50,
        )
        .unwrap();
    write(&root, "f1.txt", "first blocked attempt\n");
    let replacement = repository
        .retry_blocked_agent(
            &h.run_id,
            &writer.id,
            &ora_domain::WorkflowNodeRunId::new("scoped-retry"),
            /*additional_prompt*/ None,
            60,
        )
        .unwrap()
        .unwrap();
    h.engine
        .dispatch_blocked_retry(&h.run_id, &replacement)
        .unwrap();
    checkpoint(&h, &root, &replacement);
    h.complete(&replacement.id, "done", 70);
    let checker = h.running("checker");
    checkpoint(&h, &root, &checker);
    h.fail_with(&checker.id, session_failure("checker failed", "f2.txt"), 80);
    assert_eq!(h.run().status, WorkflowRunStatus::Failed);
    assert_eq!(
        h.rows_of("writer").last().unwrap().status,
        ora_domain::WorkflowNodeStatus::Succeeded
    );
    assert_eq!(
        retry_chain_from_payload(h.rows_of("writer").last().unwrap().payload.as_deref()),
        vec![writer.id.to_string()],
    );

    let before_other = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    assert!(
        before_other.checkpoint_available,
        "{:?}",
        before_other.checkpoint_unavailable_reason
    );
    // A confirmed earlier preview must be refreshed before applying, so a recently successful
    // independent run is still protected even if its live rows are later deleted.
    let repo = ora_db::SqliteWorkflowRunRepository::new(h.pool.clone());
    let mut other = h.run();
    other.id = ora_domain::WorkflowRunId::new("other-composite-run");
    other.status = WorkflowRunStatus::Pending;
    other.started_at = None;
    other.finished_at = None;
    other.state = Some(r#"{"current_nodes":[]}"#.into());
    repo.create_run(other.clone()).unwrap();
    h.set_now(85);
    h.engine.start(&other.id).unwrap();
    write(&root, "other-run.txt", "another run's output\n");
    for node_id in ["writer", "checker"] {
        let attempt = repository
            .list_node_runs(&other.id)
            .unwrap()
            .into_iter()
            .find(|row| {
                row.node_id == node_id && row.status == ora_domain::WorkflowNodeStatus::Running
            })
            .unwrap();
        h.set_now(90);
        h.engine
            .complete_node(
                &other.id,
                &attempt.id,
                Some("done".into()),
                /*structured_output*/ None,
                /*stop_reason*/ None,
                Vec::new(),
            )
            .unwrap();
    }
    assert_eq!(
        repo.find_run(&other.id).unwrap().unwrap().status,
        WorkflowRunStatus::Succeeded
    );
    for deleted in [false, true] {
        if deleted {
            // Even soft-deleted run history retains on-disk ownership.
            repo.soft_delete_run(&other.id, 95).unwrap();
            assert!(repo.find_run(&other.id).unwrap().is_none());
        }
        let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
        assert_eq!(
            plan.checkpoint_unavailable_reason,
            Some("siblings_ran_after_checkpoint")
        );
        assert!(!plan.checkpoint_available);
        assert!(
            apply_rollback(
                &root,
                &plan,
                ResumeRollbackMode::Checkpoint,
                &h.run_id,
                PRE_ROLLBACK_NOW
            )
            .is_err()
        );
        assert_eq!(read(&root, "other-run.txt"), "another run's output\n");
    }
}
/// Equal dispatch timestamps cannot order asynchronously captured checkpoints for a shared path.
#[test]
fn overlapping_blocked_checkpoints_refuse_ambiguous_node_file_rollback() {
    for (overlap, distinct_start) in [(true, false), (false, false), (true, true)] {
        let config =
            serde_json::json!({"schemaVersion": 5, "failureBlock": {"criteria": "checks pass"}});
        let mut graph: serde_json::Value =
            serde_json::from_str(&siblings(config.clone(), config)).unwrap();
        let mut interrupted = graph["nodes"][1].clone();
        interrupted["id"] = serde_json::json!("interrupted");
        interrupted["data"]["agentConfig"]
            .as_object_mut()
            .unwrap()
            .remove("failureBlock");
        graph["nodes"].as_array_mut().unwrap().push(interrupted);
        graph["edges"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"source": "start", "target": "interrupted"}));
        let h = Harness::start(&graph.to_string());
        let root = seeded_workspace(&h);
        let repository = h.repository();
        let rows = repository.list_node_runs(&h.run_id).unwrap();
        let blocked: Vec<_> = rows
            .iter()
            .filter(|row| row.node_id == "a" || row.node_id == "b")
            .collect();
        assert_eq!(blocked.len(), 2);
        assert_eq!(blocked[0].started_at, blocked[1].started_at);
        checkpoint(&h, &root, &h.running("interrupted"));
        // Capture in reverse persisted-row order so an arbitrary timestamp tie break would
        // leave the intermediate bytes rather than the original file.
        let earliest = checkpoint(&h, &root, blocked[1]);
        write(&root, "f1.txt", "intermediate\n");
        let later = checkpoint(&h, &root, blocked[0]);
        assert_ne!(earliest, later);
        let later_path = if overlap { "f1.txt" } else { "f2.txt" };
        write(&root, later_path, "final\n");
        for (row, path) in [(blocked[1], "f1.txt"), (blocked[0], later_path)] {
            repository.park_node_run(&row.id, &serde_json::json!({
                "taskVerdict": {"status": "failed"},
                "blockedOutcome": {"outputContractSatisfied": true, "stopReason": "end_turn",
                    "fileChanges": [{"path": path, "additions": 1, "deletions": 1}]}
            }), 50).unwrap();
        }
        super::recovery::sweep_one_run(&repository, &h.run_id, 60).unwrap();
        if distinct_start {
            let connection =
                rusqlite::Connection::open(h.temp.path().join("repository.sqlite3")).unwrap();
            connection
                .execute(
                    "UPDATE workflow_node_runs SET started_at = 45 WHERE id = ?1",
                    [blocked[1].id.as_ref()],
                )
                .unwrap();
        }
        let before_rows = repository.list_node_runs(&h.run_id).unwrap();
        let before_run = h.run();
        let before_dispatches = h.dispatches();
        let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
        let preview = preview(&h.pool, &root, &h.run_id).unwrap();
        assert_eq!(plan.node_files_available(), !overlap);
        assert_eq!(preview.node_files_available, !overlap);
        let git_state = || {
            [vec!["show-ref"], vec!["ls-files", "--stage"]].map(|args| {
                let output = Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .output()
                    .unwrap();
                assert!(output.status.success());
                output.stdout
            })
        };
        let before_git = git_state();
        let before_files = (read(&root, "f1.txt"), read(&root, "f2.txt"));
        assert_eq!(
            preview.checkpoint_unavailable_reason.as_deref(),
            Some("ambiguous_checkpoint_order")
        );
        assert!(!preview.checkpoint_available);
        assert!(
            apply_rollback(
                &root,
                &plan,
                ResumeRollbackMode::Checkpoint,
                &h.run_id,
                PRE_ROLLBACK_NOW
            )
            .is_err()
        );
        assert_eq!((read(&root, "f1.txt"), read(&root, "f2.txt")), before_files);
        assert_eq!(git_state(), before_git);
        assert_eq!(repository.list_node_runs(&h.run_id).unwrap(), before_rows);
        assert_eq!(h.run(), before_run);
        assert_eq!(h.dispatches(), before_dispatches);
        let result = apply_rollback(
            &root,
            &plan,
            ResumeRollbackMode::NodeFiles,
            &h.run_id,
            PRE_ROLLBACK_NOW,
        );
        if overlap {
            assert_eq!(
                preview.node_files_unavailable_reason.as_deref(),
                Some("ambiguous_parallel_file_changes")
            );
            assert!(result.is_err());
            assert_eq!(read(&root, "f1.txt"), "final\n");
            assert_eq!(read(&root, "f2.txt"), "f2 orig\n");
        } else {
            result.unwrap();
            assert_eq!(read(&root, "f1.txt"), "f1 orig\n");
            assert_eq!(read(&root, "f2.txt"), "f2 orig\n");
        }
        assert_eq!(repository.list_node_runs(&h.run_id).unwrap(), before_rows);
        assert_eq!(h.run(), before_run);
        assert_eq!(h.dispatches(), before_dispatches);
    }
}

/// A shared snapshot or a strictly preceding snapshot remains a valid whole-worktree baseline.
#[test]
fn whole_checkpoint_accepts_shared_or_provably_earliest_snapshot() {
    for shared in [true, false] {
        let config =
            serde_json::json!({"schemaVersion":5,"failureBlock":{"criteria":"checks pass"}});
        let h = Harness::start(&siblings(config.clone(), config));
        let root = seeded_workspace(&h);
        let a = h.running("a");
        let b = h.running("b");
        let original = checkpoint(&h, &root, &a);
        write(&root, "f1.txt", "intermediate\n");
        if shared {
            h.engine
                .record_node_checkpoint(
                    &b.id,
                    "snapshot-1",
                    Some(&original),
                    /*checkpoint_error*/ None,
                )
                .unwrap();
        } else {
            let later = checkpoint(&h, &root, &b);
            assert_ne!(original, later);
        }
        write(&root, "f1.txt", "final\n");
        for row in [&a, &b] {
            h.repository()
                .park_node_run(
                    &row.id,
                    &serde_json::json!({
                        "taskVerdict":{"status":"failed"},
                        "blockedOutcome":{"outputContractSatisfied":true,"stopReason":"end_turn",
                            "fileChanges":[{"path":"f1.txt","additions":1,"deletions":1}]}
                    }),
                    50,
                )
                .unwrap();
        }
        h.set_now(60);
        assert_eq!(
            h.engine.cancel(&h.run_id).unwrap(),
            ora_application::CancelWorkflowRunResult::Cancelled
        );
        if !shared {
            let connection =
                rusqlite::Connection::open(h.temp.path().join("repository.sqlite3")).unwrap();
            connection
                .execute(
                    "UPDATE workflow_node_runs SET started_at = 80, finished_at = 90 WHERE id = ?1",
                    [b.id.as_ref()],
                )
                .unwrap();
        }
        let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
        assert_eq!(plan.failed.len(), 2);
        assert_eq!(plan.checkpoint_oid.as_deref(), Some(original.as_str()));
        assert!(
            preview(&h.pool, &root, &h.run_id)
                .unwrap()
                .checkpoint_available
        );
        apply_rollback(
            &root,
            &plan,
            ResumeRollbackMode::Checkpoint,
            &h.run_id,
            PRE_ROLLBACK_NOW,
        )
        .unwrap();
        assert_eq!(read(&root, "f1.txt"), "f1 orig\n");
    }
}

/// Separate real captures with identical tree contents must allow whole rollback.
#[test]
fn whole_checkpoint_accepts_distinct_commits_with_identical_trees() {
    for blocked in [false, true] {
        let mut config = retry(false, 0, 0);
        if blocked {
            config["schemaVersion"] = serde_json::json!(5);
            config["failureBlock"] = serde_json::json!({"criteria":"checks pass"});
        }
        let h = Harness::start(&siblings(config.clone(), config));
        let root = seeded_workspace(&h);
        let a = h.running("a");
        let b = h.running("b");
        let a_oid = checkpoint(&h, &root, &a);
        let b_oid = checkpoint(&h, &root, &b);
        assert_ne!(a_oid, b_oid);
        let tree = |oid: &str| {
            let output = Command::new("git")
                .current_dir(&root)
                .args(["rev-parse", &format!("{oid}^{{tree}}")])
                .output()
                .unwrap();
            assert!(output.status.success());
            output.stdout
        };
        assert_eq!(tree(&a_oid), tree(&b_oid));
        write(&root, "f1.txt", "changed\n");
        write(&root, "f2.txt", "also changed\n");
        if blocked {
            for row in [&a, &b] {
                h.repository().park_node_run(&row.id, &serde_json::json!({
                    "taskVerdict":{"status":"failed"},
                    "blockedOutcome":{"outputContractSatisfied":true,"stopReason":"end_turn",
                        "fileChanges":[{"path":"f1.txt","additions":1,"deletions":1}]}
                }), 50).unwrap();
            }
        }
        h.set_now(60);
        assert_eq!(
            h.engine.cancel(&h.run_id).unwrap(),
            ora_application::CancelWorkflowRunResult::Cancelled
        );
        let preview = preview(&h.pool, &root, &h.run_id).unwrap();
        assert!(preview.checkpoint_available, "{preview:?}");
        let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
        assert_eq!(plan.failed.len(), 2);
        apply_rollback(
            &root,
            &plan,
            ResumeRollbackMode::Checkpoint,
            &h.run_id,
            PRE_ROLLBACK_NOW,
        )
        .unwrap();
        assert_eq!(
            (read(&root, "f1.txt"), read(&root, "f2.txt")),
            ("f1 orig\n".to_string(), "f2 orig\n".to_string())
        );
    }
}

/// A started candidate without a snapshot may have changed files before the chosen checkpoint.
#[test]
fn whole_checkpoint_refuses_unordered_started_candidate_without_checkpoint() {
    let h = Harness::start(&siblings(retry(false, 0, 0), retry(false, 0, 0)));
    let root = seeded_workspace(&h);
    let a = h.running("a");
    let b = h.running("b");
    h.engine
        .record_node_checkpoint(
            &a.id,
            "snapshot-1",
            /*checkpoint*/ None,
            Some("capture failed"),
        )
        .unwrap();
    write(&root, "f1.txt", "intermediate\n");
    checkpoint(&h, &root, &b);
    write(&root, "f1.txt", "final\n");
    h.set_now(60);
    assert_eq!(
        h.engine.cancel(&h.run_id).unwrap(),
        ora_application::CancelWorkflowRunResult::Cancelled
    );
    let response = preview(&h.pool, &root, &h.run_id).unwrap();
    assert_eq!(
        response.checkpoint_unavailable_reason.as_deref(),
        Some("ambiguous_checkpoint_order")
    );
    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    assert!(
        apply_rollback(
            &root,
            &plan,
            ResumeRollbackMode::Checkpoint,
            &h.run_id,
            PRE_ROLLBACK_NOW
        )
        .is_err()
    );
    assert_eq!(read(&root, "f1.txt"), "final\n");
}

/// A later overlapping retry cannot change when its original checkpoint was captured.
#[test]
fn whole_checkpoint_uses_the_first_attempt_end_to_prove_order() {
    let h = Harness::start(&siblings(retry(true, 1, 0), retry(false, 0, 0)));
    let root = seeded_workspace(&h);
    let first = h.running("a");
    let b = h.running("b");
    let original = checkpoint(&h, &root, &first);
    write(&root, "f1.txt", "first attempt\n");
    h.fail_with(
        &first.id,
        session_failure("first attempt failed", "f1.txt"),
        1_000,
    );
    let second = h.running("a");
    h.wake(&second.id, 1_000);
    checkpoint(&h, &root, &second);
    let later = checkpoint(&h, &root, &b);
    assert_ne!(original, later);
    write(&root, "f2.txt", "overlapping retry\n");
    h.set_now(2_000);
    assert_eq!(
        h.engine.cancel(&h.run_id).unwrap(),
        ora_application::CancelWorkflowRunResult::Cancelled
    );
    let connection = rusqlite::Connection::open(h.temp.path().join("repository.sqlite3")).unwrap();
    connection
        .execute(
            "UPDATE workflow_node_runs SET started_at=1500 WHERE id=?1",
            [b.id.as_ref()],
        )
        .unwrap();
    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    assert_eq!(plan.failed.len(), 2);
    assert_eq!(plan.checkpoint_oid.as_deref(), Some(original.as_str()));
    assert!(
        preview(&h.pool, &root, &h.run_id)
            .unwrap()
            .checkpoint_available
    );
    apply_rollback(
        &root,
        &plan,
        ResumeRollbackMode::Checkpoint,
        &h.run_id,
        PRE_ROLLBACK_NOW,
    )
    .unwrap();
    assert_eq!(
        (read(&root, "f1.txt"), read(&root, "f2.txt")),
        ("f1 orig\n".to_string(), "f2 orig\n".to_string())
    );
}

/// A run with only a parked task is still user-owned after restart; no false failure is created.
#[test]
fn orphan_restart_keeps_blocked_agent_without_interrupted_work() {
    let config = serde_json::json!({"schemaVersion":5,"failureBlock":{"criteria":"checks pass"}});
    let h = Harness::start(&linear(config));
    let attempt = h.running("a");
    let repository = h.repository();
    repository.park_node_run(&attempt.id, &serde_json::json!({
        "taskVerdict":{"status":"missing"},
        "blockedOutcome":{"outputContractSatisfied":true,"stopReason":"end_turn","fileChanges":[{"path":"candidate.txt","additions":1,"deletions":0}]}
    }), 50).unwrap();
    let before_rows = repository.list_node_runs(&h.run_id).unwrap();
    let before_run = h.run();
    super::recovery::sweep_one_run(&repository, &h.run_id, 60).unwrap();
    assert_eq!(repository.list_node_runs(&h.run_id).unwrap(), before_rows);
    assert_eq!(h.run(), before_run);
    assert_eq!(
        h.rows_of("a").pop().unwrap().status,
        ora_domain::WorkflowNodeStatus::Pending
    );
}

/// Restart settlement retains the candidate but must not roll back a successful sibling's files.
#[test]
fn orphan_restart_cannot_roll_back_successful_sibling_files() {
    assert_settled_blocked_agent_keeps_sibling(|h, interrupted| {
        super::recovery::sweep_one_run(&h.repository(), &h.run_id, 70).unwrap();
        assert_eq!(
            Harness::error_detail(&h.rows_of(&interrupted.node_id).pop().unwrap())["kind"],
            "interrupted_by_restart"
        );
    });
}

/// Ordinary parallel failure settlement has the same shared candidate ownership ambiguity.
#[test]
fn parallel_failure_cannot_roll_back_successful_sibling_files() {
    assert_settled_blocked_agent_keeps_sibling(|h, interrupted| {
        h.fail(&interrupted.id, NodeFailureKind::Session, 70);
        assert_eq!(
            Harness::error_detail(&h.rows_of("a").pop().unwrap())["kind"],
            "task_verdict_failed"
        );
    });
}

/// A parked candidate may contain a kept sibling's file, whose ownership is ambiguous.
fn assert_settled_blocked_agent_keeps_sibling(settle: impl FnOnce(&Harness, &WorkflowNodeRun)) {
    let config = serde_json::json!({"schemaVersion":5,"failureBlock":{"criteria":"checks pass"}});
    let mut graph: serde_json::Value =
        serde_json::from_str(&siblings(config, retry(false, 0, 0))).unwrap();
    let mut interrupted = graph["nodes"][2].clone();
    interrupted["id"] = serde_json::json!("interrupted");
    graph["nodes"].as_array_mut().unwrap().push(interrupted);
    graph["edges"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"source":"start","target":"interrupted"}));
    let h = Harness::start(&graph.to_string());
    let root = seeded_workspace(&h);
    let blocked = h.running("a");
    let interrupted = h.running("interrupted");
    checkpoint(&h, &root, &blocked);
    checkpoint(&h, &root, &interrupted);
    write(&root, "sibling.txt", "successful sibling\n");
    // A sibling can finish at the same millisecond as the parked attempt's checkpoint.
    h.complete(&h.running("b").id, "done", 40);
    write(&root, "f1.txt", "blocked candidate\n");
    let repository = h.repository();
    repository.park_node_run(&blocked.id, &serde_json::json!({
        "taskVerdict":{"status":"failed"},
        "blockedOutcome":{"output":"candidate","outputContractSatisfied":true,"stopReason":"end_turn", "fileChanges":[
            {"path":"f1.txt","additions":1,"deletions":1},
            {"path":"sibling.txt","additions":1,"deletions":0}
        ]}
    }), 60).unwrap();
    settle(&h, &interrupted);
    assert_eq!(h.run().status, WorkflowRunStatus::Failed);

    let preview = preview(&h.pool, &root, &h.run_id).unwrap();
    assert_eq!(
        (
            preview.resumable,
            preview.node_files_available,
            preview.node_files_unavailable_reason.as_deref(),
            preview.checkpoint_available
        ),
        (true, false, Some("ambiguous_parallel_file_changes"), false)
    );
    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    for mode in [
        ResumeRollbackMode::NodeFiles,
        ResumeRollbackMode::Checkpoint,
    ] {
        assert!(apply_rollback(&root, &plan, mode, &h.run_id, PRE_ROLLBACK_NOW).is_err());
    }
    assert_eq!(read(&root, "sibling.txt"), "successful sibling\n");
    assert_eq!(read(&root, "f1.txt"), "blocked candidate\n");
    assert_eq!(
        h.rows_of("b").pop().unwrap().status,
        ora_domain::WorkflowNodeStatus::Succeeded
    );
}

/// A different successful run sharing this workspace may also contribute candidate paths.
#[test]
fn orphan_restart_cannot_roll_back_another_run_in_shared_workspace() {
    use ora_application::WorkflowRunRepository;
    let config = serde_json::json!({"schemaVersion":5,"failureBlock":{"criteria":"checks pass"}});
    let h = Harness::start(&siblings(config, retry(false, 0, 0)));
    let root = seeded_workspace(&h);
    let blocked = h.running("a");
    let interrupted = h.running("b");
    checkpoint(&h, &root, &blocked);
    checkpoint(&h, &root, &interrupted);
    let repo = ora_db::SqliteWorkflowRunRepository::new(h.pool.clone());
    let engine_repo = h.repository();
    let mut other = h.run();
    other.id = ora_domain::WorkflowRunId::new("other-run");
    other.status = WorkflowRunStatus::Pending;
    other.started_at = None;
    other.finished_at = None;
    other.state = Some("{\"current_nodes\":[]}".into());
    repo.create_run(other.clone()).unwrap();
    h.set_now(50);
    h.engine.start(&other.id).unwrap();
    let other_attempts = engine_repo.list_node_runs(&other.id).unwrap();
    write(&root, "other-run.txt", "other run succeeded\n");
    h.set_now(60);
    for attempt in other_attempts
        .iter()
        .filter(|row| row.node_id == "a" || row.node_id == "b")
    {
        h.engine
            .complete_node(
                &other.id,
                &attempt.id,
                Some("done".into()),
                /*structured_output*/ None,
                /*stop_reason*/ None,
                vec![],
            )
            .unwrap();
    }
    assert_eq!(
        repo.find_run(&other.id).unwrap().unwrap().status,
        WorkflowRunStatus::Succeeded
    );
    engine_repo.park_node_run(&blocked.id, &serde_json::json!({
        "taskVerdict":{"status":"failed"},
        "blockedOutcome":{"outputContractSatisfied":true,"stopReason":"end_turn","fileChanges":[{"path":"other-run.txt","additions":1,"deletions":0}]}
    }), 70).unwrap();
    super::recovery::sweep_one_run(&engine_repo, &h.run_id, 80).unwrap();
    let before_delete = preview(&h.pool, &root, &h.run_id).unwrap();
    assert_eq!(
        (
            before_delete.resumable,
            before_delete.node_files_available,
            before_delete.node_files_unavailable_reason.as_deref(),
            before_delete.checkpoint_available
        ),
        (true, false, Some("ambiguous_parallel_file_changes"), false)
    );
    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    for mode in [
        ResumeRollbackMode::NodeFiles,
        ResumeRollbackMode::Checkpoint,
    ] {
        assert!(apply_rollback(&root, &plan, mode, &h.run_id, PRE_ROLLBACK_NOW).is_err());
    }
    assert_eq!(read(&root, "other-run.txt"), "other run succeeded\n");
    assert_eq!(
        repo.find_run(&other.id).unwrap().unwrap().status,
        WorkflowRunStatus::Succeeded
    );
    // Removing history must not remove the other run's on-disk ownership restrictions.
    repo.soft_delete_run(&other.id, 90).unwrap();
    assert!(repo.find_run(&other.id).unwrap().is_none());
    let after_delete = preview(&h.pool, &root, &h.run_id).unwrap();
    assert_eq!(
        (
            after_delete.resumable,
            after_delete.node_files_available,
            after_delete.node_files_unavailable_reason.as_deref(),
            after_delete.checkpoint_available
        ),
        (true, false, Some("ambiguous_parallel_file_changes"), false)
    );
    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    for mode in [
        ResumeRollbackMode::NodeFiles,
        ResumeRollbackMode::Checkpoint,
    ] {
        assert!(apply_rollback(&root, &plan, mode, &h.run_id, PRE_ROLLBACK_NOW).is_err());
    }
    assert_eq!(read(&root, "other-run.txt"), "other run succeeded\n");
}

/// `(node_id, started_at, checkpoint, node_file_changes paths)` of every failed node.
fn failed_nodes(
    preview: &PreviewWorkflowRunResumeResponse,
) -> Vec<(String, Option<i64>, Option<String>, Vec<String>)> {
    preview
        .failed_nodes
        .iter()
        .map(|node| {
            (
                node.node_id.clone(),
                node.started_at,
                node.checkpoint.clone(),
                node.node_file_changes
                    .iter()
                    .map(|change| change.path.clone())
                    .collect(),
            )
        })
        .collect()
}

/// Node `a` (one retry, no wait) changes `f1.txt` in attempt 1 and `f2.txt` in attempt 2 and
/// fails both times, which fails the run. Returns the worktree and attempt 1's checkpoint.
fn exhausted_chain(h: &Harness) -> (PathBuf, String) {
    let root = seeded_workspace(h);
    let first = h.running("a");
    assert_eq!(first.started_at, Some(40));
    let first_checkpoint = checkpoint(h, &root, &first);
    write(&root, "f1.txt", "attempt 1\n");
    h.fail_with(
        &first.id,
        session_failure("attempt 1 failed", "f1.txt"),
        1_000,
    );
    let second = h.running("a");
    h.wake(&second.id, 1_000);
    checkpoint(h, &root, &second);
    write(&root, "f2.txt", "attempt 2\n");
    h.fail_with(
        &second.id,
        session_failure("attempt 2 failed", "f2.txt"),
        2_000,
    );
    assert_eq!(h.run().status, WorkflowRunStatus::Failed);
    (root, first_checkpoint)
}

/// `node_files` after an exhausted chain restores the files of every attempt from the
/// checkpoint taken before the first one, and the preview lists the chain as one node.
#[test]
fn node_files_rollback_after_exhausted_retries_restores_the_files_of_every_attempt() {
    let h = Harness::start(&linear(retry(true, 1, 0)));
    let (root, first_checkpoint) = exhausted_chain(&h);

    let preview = preview(&h.pool, &root, &h.run_id).unwrap();
    assert_eq!(
        failed_nodes(&preview),
        vec![(
            "a".to_string(),
            Some(40),
            Some(first_checkpoint),
            vec!["f1.txt".to_string(), "f2.txt".to_string()]
        )]
    );
    assert!(preview.node_files_available, "{preview:?}");
    let mut since: Vec<String> = preview.failed_nodes[0]
        .changed_since_checkpoint
        .iter()
        .map(|change| change.path.clone())
        .collect();
    since.sort();
    assert_eq!(since, vec!["f1.txt".to_string(), "f2.txt".to_string()]);

    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    apply_rollback(
        &root,
        &plan,
        ResumeRollbackMode::NodeFiles,
        &h.run_id,
        PRE_ROLLBACK_NOW,
    )
    .unwrap();
    assert_eq!(
        (read(&root, "f1.txt"), read(&root, "f2.txt")),
        ("f1 orig\n".to_string(), "f2 orig\n".to_string())
    );
    assert_eq!(
        h.engine.resume_from_failure(&h.run_id).unwrap(),
        ResumeWorkflowRunResult::Resumed
    );
}

/// `checkpoint` after an exhausted chain restores the worktree from before the first attempt,
/// not from before the last one (which already contains attempt 1's edits).
#[test]
fn checkpoint_rollback_after_exhausted_retries_restores_the_worktree_before_the_first_attempt() {
    let h = Harness::start(&linear(retry(true, 1, 0)));
    let (root, first_checkpoint) = exhausted_chain(&h);
    write(&root, "late.txt", "written after the chain\n");

    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    assert_eq!(
        (plan.checkpoint_available, plan.checkpoint_oid.as_deref()),
        (true, Some(first_checkpoint.as_str()))
    );
    apply_rollback(
        &root,
        &plan,
        ResumeRollbackMode::Checkpoint,
        &h.run_id,
        PRE_ROLLBACK_NOW,
    )
    .unwrap();
    assert_eq!(
        (
            read(&root, "f1.txt"),
            read(&root, "f2.txt"),
            root.join("late.txt").exists()
        ),
        ("f1 orig\n".to_string(), "f2 orig\n".to_string(), false)
    );
}

/// A sibling that finished after the chain's first attempt started, but before its last attempt
/// did, would lose its files to a whole-worktree restore, so checkpoint rollback is refused.
#[test]
fn a_sibling_active_after_the_first_attempt_blocks_checkpoint_rollback_of_the_chain() {
    let h = Harness::start(&siblings(retry(true, 1, 0), retry(false, 0, 0)));
    let root = seeded_workspace(&h);
    let first = h.running("a");
    checkpoint(&h, &root, &first);
    h.complete(&h.running("b").id, "b done", 500);
    h.fail_with(
        &first.id,
        session_failure("attempt 1 failed", "f1.txt"),
        1_000,
    );
    let second = h.running("a");
    h.wake(&second.id, 1_000);
    checkpoint(&h, &root, &second);
    h.fail_with(
        &second.id,
        session_failure("attempt 2 failed", "f2.txt"),
        2_000,
    );
    assert_eq!(h.run().status, WorkflowRunStatus::Failed);

    let preview = preview(&h.pool, &root, &h.run_id).unwrap();
    assert_eq!(
        (
            preview.resumable,
            preview.checkpoint_available,
            preview.checkpoint_unavailable_reason.as_deref(),
            preview.node_files_available
        ),
        (true, false, Some("siblings_ran_after_checkpoint"), true)
    );
    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    assert!(
        apply_rollback(
            &root,
            &plan,
            ResumeRollbackMode::Checkpoint,
            &h.run_id,
            PRE_ROLLBACK_NOW,
        )
        .is_err()
    );
}

/// A wait the run abandoned never ran, so it needs no checkpoint of its own: its rollback is the
/// attempt it replaced, and `node_files` restores that attempt's files next to the sibling's.
#[test]
fn an_abandoned_wait_rolls_back_the_attempt_it_replaced() {
    let h = Harness::start(&siblings(retry(true, 1, 30), retry(false, 0, 0)));
    let root = seeded_workspace(&h);
    let a_first = h.running("a");
    let a_checkpoint = checkpoint(&h, &root, &a_first);
    let b = h.running("b");
    let b_checkpoint = checkpoint(&h, &root, &b);
    write(&root, "f1.txt", "a attempt 1\n");
    h.fail_with(&a_first.id, session_failure("a failed", "f1.txt"), 1_000);
    write(&root, "f2.txt", "b attempt 1\n");
    h.fail_with(&b.id, session_failure("b failed", "f2.txt"), 2_000);
    let abandoned = h.rows_of("a").pop().unwrap();
    assert_eq!(
        (abandoned.started_at, abandoned.error.as_deref()),
        (None, Some(r#"{"reason":"retry_abandoned"}"#))
    );

    let preview = preview(&h.pool, &root, &h.run_id).unwrap();
    let mut nodes = failed_nodes(&preview);
    nodes.sort();
    assert_eq!(
        nodes,
        vec![
            (
                "a".to_string(),
                Some(40),
                Some(a_checkpoint),
                vec!["f1.txt".to_string()]
            ),
            (
                "b".to_string(),
                Some(40),
                Some(b_checkpoint),
                vec!["f2.txt".to_string()]
            ),
        ]
    );
    assert!(preview.node_files_available, "{preview:?}");
    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    apply_rollback(
        &root,
        &plan,
        ResumeRollbackMode::NodeFiles,
        &h.run_id,
        PRE_ROLLBACK_NOW,
    )
    .unwrap();
    assert_eq!(
        (read(&root, "f1.txt"), read(&root, "f2.txt")),
        ("f1 orig\n".to_string(), "f2 orig\n".to_string())
    );
}

/// An attempt of the chain that ran without a checkpoint leaves its changes unknown: `node_files`
/// is refused, while `checkpoint` still restores from before the first attempt.
#[test]
fn a_chain_attempt_without_a_checkpoint_refuses_node_files_but_keeps_checkpoint_rollback() {
    let h = Harness::start(&linear(retry(true, 1, 0)));
    let root = seeded_workspace(&h);
    let first = h.running("a");
    let first_checkpoint = checkpoint(&h, &root, &first);
    h.fail_with(
        &first.id,
        session_failure("attempt 1 failed", "f1.txt"),
        1_000,
    );
    let second = h.running("a");
    h.wake(&second.id, 1_000);
    h.engine
        .record_node_checkpoint(
            &second.id,
            "snapshot-1",
            /*checkpoint*/ None,
            Some("git snapshot failed"),
        )
        .unwrap();
    h.fail(&second.id, NodeFailureKind::Session, 2_000);

    let preview = preview(&h.pool, &root, &h.run_id).unwrap();
    assert_eq!(
        (
            preview.node_files_available,
            preview.node_files_unavailable_reason.as_deref(),
            preview.checkpoint_available,
            preview.failed_nodes[0].checkpoint.as_deref(),
            preview.failed_nodes[0].checkpoint_error.as_deref()
        ),
        (
            false,
            Some("no_file_changes"),
            true,
            Some(first_checkpoint.as_str()),
            Some("git snapshot failed")
        )
    );
}

/// A manual resume ends the chain: the attempts after it form a new chain whose baseline is the
/// first attempt after the resume, and a failure that is not retried is a chain of one that
/// rolls back exactly its own files from its own checkpoint.
#[test]
fn a_resume_starts_a_new_chain_and_an_unretried_failure_is_a_chain_of_one() {
    let h = Harness::start(&linear(retry(true, 1, 0)));
    let (root, _) = exhausted_chain(&h);
    h.set_now(3_000);
    assert_eq!(
        h.engine.resume_from_failure(&h.run_id).unwrap(),
        ResumeWorkflowRunResult::Resumed
    );
    let third = h.running("a");
    assert_eq!(third.started_at, Some(3_000));
    let third_checkpoint = checkpoint(&h, &root, &third);
    write(&root, "f2.txt", "attempt 3\n");
    h.fail_with(
        &third.id,
        NodeFailure::new(NodeFailureKind::PromptTemplate, "bad template")
            .with_file_changes(changed("f2.txt")),
        4_000,
    );
    assert_eq!(h.run().status, WorkflowRunStatus::Failed);

    let preview = preview(&h.pool, &root, &h.run_id).unwrap();
    assert_eq!(
        failed_nodes(&preview),
        vec![(
            "a".to_string(),
            Some(3_000),
            Some(third_checkpoint.clone()),
            vec!["f2.txt".to_string()]
        )]
    );
    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    assert_eq!(plan.checkpoint_oid, Some(third_checkpoint));
    apply_rollback(
        &root,
        &plan,
        ResumeRollbackMode::NodeFiles,
        &h.run_id,
        PRE_ROLLBACK_NOW,
    )
    .unwrap();
    // Attempt 3's checkpoint already held the earlier chain's edits; only its own file reverts.
    assert_eq!(
        (read(&root, "f1.txt"), read(&root, "f2.txt")),
        ("attempt 1\n".to_string(), "attempt 2\n".to_string())
    );
}

/// A cancel during the wait leaves a cancelled row that never ran; both rollback modes still
/// work from the attempt it replaced instead of being refused for a missing checkpoint.
#[test]
fn a_cancel_during_the_wait_keeps_both_rollback_modes_for_the_replaced_attempt() {
    for mode in [
        ResumeRollbackMode::NodeFiles,
        ResumeRollbackMode::Checkpoint,
    ] {
        let h = Harness::start(&linear(retry(true, 2, 30)));
        let root = seeded_workspace(&h);
        let first = h.running("a");
        let first_checkpoint = checkpoint(&h, &root, &first);
        write(&root, "f1.txt", "attempt 1\n");
        write(&root, "added.txt", "new\n");
        h.fail_with(
            &first.id,
            NodeFailure::new(NodeFailureKind::Session, "attempt 1 failed").with_file_changes(
                ["f1.txt", "added.txt"]
                    .into_iter()
                    .flat_map(changed)
                    .collect(),
            ),
            1_000,
        );
        h.set_now(2_000);
        assert_eq!(
            h.engine.cancel(&h.run_id).unwrap(),
            ora_application::CancelWorkflowRunResult::Cancelled
        );

        let preview = preview(&h.pool, &root, &h.run_id).unwrap();
        assert_eq!(
            (
                failed_nodes(&preview),
                preview.node_files_available,
                preview.checkpoint_available
            ),
            (
                vec![(
                    "a".to_string(),
                    Some(40),
                    Some(first_checkpoint.clone()),
                    vec!["f1.txt".to_string(), "added.txt".to_string()]
                )],
                true,
                true
            ),
            "{mode:?}"
        );
        let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
        apply_rollback(&root, &plan, mode, &h.run_id, PRE_ROLLBACK_NOW).unwrap();
        assert_eq!(
            (read(&root, "f1.txt"), root.join("added.txt").exists()),
            ("f1 orig\n".to_string(), false),
            "{mode:?}"
        );
    }
}

/// Cancelling a parked task verdict must carry its candidate changes into node-files rollback.
#[test]
fn cancelling_blocked_agent_preserves_candidate_files_for_rollback() {
    let mut graph: serde_json::Value = serde_json::from_str(&linear(retry(false, 0, 0))).unwrap();
    let config = &mut graph["nodes"][1]["data"]["agentConfig"];
    config["schemaVersion"] = serde_json::json!(5);
    config["failureBlock"] = serde_json::json!({"criteria": "checks pass"});
    let h = Harness::start(&graph.to_string());
    let root = seeded_workspace(&h);
    let attempt = h.running("a");
    checkpoint(&h, &root, &attempt);
    write(&root, "f1.txt", "changed\n");
    write(&root, "added.txt", "new\n");
    std::fs::remove_file(root.join("f2.txt")).unwrap();
    let file_changes = serde_json::json!([
        {"path": "f1.txt", "additions": 1, "deletions": 1},
        {"path": "added.txt", "additions": 1, "deletions": 0},
        {"path": "f2.txt", "additions": 0, "deletions": 1}
    ]);
    ora_db::SqliteWorkflowRunEngineRepository::new(h.pool.clone())
        .park_node_run(
            &attempt.id,
            &serde_json::json!({
                "taskVerdict": {"status": "failed", "reason": "checks failed"},
                "blockedOutcome": {"output": "candidate", "outputContractSatisfied": true,
                    "stopReason": "end_turn", "fileChanges": file_changes}
            }),
            50,
        )
        .unwrap();
    h.set_now(60);
    assert_eq!(
        h.engine.cancel(&h.run_id).unwrap(),
        ora_application::CancelWorkflowRunResult::Cancelled
    );
    let row = h.rows_of("a").pop().unwrap();
    assert_eq!(row.status, ora_domain::WorkflowNodeStatus::Cancelled);
    let payload: serde_json::Value = serde_json::from_str(row.payload.as_deref().unwrap()).unwrap();
    assert_eq!(payload["file_changes"], file_changes);
    assert_eq!(
        h.engine.cancel(&h.run_id).unwrap(),
        ora_application::CancelWorkflowRunResult::NotActive
    );

    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    apply_rollback(
        &root,
        &plan,
        ResumeRollbackMode::NodeFiles,
        &h.run_id,
        PRE_ROLLBACK_NOW,
    )
    .unwrap();
    assert_eq!(
        (
            read(&root, "f1.txt"),
            read(&root, "f2.txt"),
            root.join("added.txt").exists()
        ),
        ("f1 orig\n".to_string(), "f2 orig\n".to_string(), false)
    );
}

/// Cancellation preserves each independent parked attempt's own file history.
#[test]
fn cancelling_multiple_blocked_agents_preserves_each_attempt() {
    let config =
        serde_json::json!({"schemaVersion": 5, "failureBlock": {"criteria": "checks pass"}});
    let h = Harness::start(&siblings(config.clone(), config));
    let repository = ora_db::SqliteWorkflowRunEngineRepository::new(h.pool.clone());
    for (node_id, path) in [("a", "a.txt"), ("b", "b.txt")] {
        let node = h.running(node_id);
        repository
            .park_node_run(
                &node.id,
                &serde_json::json!({
                    "taskVerdict": {"status": "missing"},
                    "blockedOutcome": {"outputContractSatisfied": true, "stopReason": "end_turn",
                        "fileChanges": [{"path": path, "additions": 1, "deletions": 0}]}
                }),
                50,
            )
            .unwrap();
    }
    h.set_now(60);
    assert_eq!(
        h.engine.cancel(&h.run_id).unwrap(),
        ora_application::CancelWorkflowRunResult::Cancelled
    );
    for (node_id, path) in [("a", "a.txt"), ("b", "b.txt")] {
        let row = h.rows_of(node_id).pop().unwrap();
        assert_eq!(row.status, ora_domain::WorkflowNodeStatus::Cancelled);
        let payload: serde_json::Value =
            serde_json::from_str(row.payload.as_deref().unwrap()).unwrap();
        assert_eq!(
            payload["file_changes"],
            serde_json::json!([{"path": path, "additions": 1, "deletions": 0}])
        );
    }
}

/// A parked candidate may contain files written by a successful sibling in the shared worktree.
#[test]
fn cancelled_blocked_agent_cannot_roll_back_successful_sibling_files() {
    let config =
        serde_json::json!({"schemaVersion": 5, "failureBlock": {"criteria": "checks pass"}});
    let h = Harness::start(&siblings(config, retry(false, 0, 0)));
    let root = seeded_workspace(&h);
    let attempt = h.running("a");
    checkpoint(&h, &root, &attempt);
    write(&root, "sibling.txt", "successful sibling\n");
    h.complete(&h.running("b").id, "done", 50);
    write(&root, "f1.txt", "blocked candidate\n");
    ora_db::SqliteWorkflowRunEngineRepository::new(h.pool.clone())
        .park_node_run(
            &attempt.id,
            &serde_json::json!({
                "taskVerdict": {"status": "failed", "reason": "checks failed"},
                "blockedOutcome": {"outputContractSatisfied": true, "stopReason": "end_turn",
                    "fileChanges": [{"path": "f1.txt", "additions": 1, "deletions": 1},
                                    {"path": "sibling.txt", "additions": 1, "deletions": 0}]}
            }),
            60,
        )
        .unwrap();
    h.set_now(70);
    assert_eq!(
        h.engine.cancel(&h.run_id).unwrap(),
        ora_application::CancelWorkflowRunResult::Cancelled
    );
    let preview = preview(&h.pool, &root, &h.run_id).unwrap();
    assert_eq!(
        (
            preview.resumable,
            preview.node_files_available,
            preview.node_files_unavailable_reason.as_deref(),
            preview.checkpoint_available
        ),
        (true, false, Some("ambiguous_parallel_file_changes"), false)
    );
    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    assert!(
        apply_rollback(
            &root,
            &plan,
            ResumeRollbackMode::NodeFiles,
            &h.run_id,
            PRE_ROLLBACK_NOW
        )
        .is_err()
    );
    assert_eq!(read(&root, "sibling.txt"), "successful sibling\n");
    assert_eq!(
        h.rows_of("b").pop().unwrap().status,
        ora_domain::WorkflowNodeStatus::Succeeded
    );
}

/// Another run may already be successful while this run's parked diff includes its work.
#[test]
fn cancelled_blocked_agent_cannot_roll_back_another_run_in_shared_workspace() {
    use ora_application::{WorkflowRunEngineRepository, WorkflowRunRepository};
    let config =
        serde_json::json!({"schemaVersion": 5, "failureBlock": {"criteria": "checks pass"}});
    let h = Harness::start(&linear(config));
    let root = seeded_workspace(&h);
    let attempt = h.running("a");
    checkpoint(&h, &root, &attempt);
    let repo = ora_db::SqliteWorkflowRunRepository::new(h.pool.clone());
    let engine_repo = ora_db::SqliteWorkflowRunEngineRepository::new(h.pool.clone());
    let mut other = h.run();
    other.id = ora_domain::WorkflowRunId::new("other-run");
    other.status = WorkflowRunStatus::Pending;
    other.started_at = None;
    other.finished_at = None;
    other.state = Some("{\"current_nodes\":[]}".into());
    repo.create_run(other.clone()).unwrap();
    h.set_now(50);
    h.engine.start(&other.id).unwrap();
    let other_attempt = engine_repo
        .list_node_runs(&other.id)
        .unwrap()
        .into_iter()
        .find(|row| row.node_id == "a")
        .unwrap();
    write(&root, "other-run.txt", "other run succeeded\n");
    h.set_now(60);
    h.engine
        .complete_node(
            &other.id,
            &other_attempt.id,
            Some("done".into()),
            /*structured_output*/ None,
            /*stop_reason*/ None,
            vec![],
        )
        .unwrap();
    assert_eq!(
        repo.find_run(&other.id).unwrap().unwrap().status,
        WorkflowRunStatus::Succeeded
    );
    engine_repo
        .park_node_run(
            &attempt.id,
            &serde_json::json!({
                "taskVerdict": {"status": "failed", "reason": "checks failed"},
                "blockedOutcome": {"outputContractSatisfied": true, "stopReason": "end_turn",
                    "fileChanges": [{"path": "other-run.txt", "additions": 1, "deletions": 0}]}
            }),
            70,
        )
        .unwrap();
    h.set_now(80);
    assert_eq!(
        h.engine.cancel(&h.run_id).unwrap(),
        ora_application::CancelWorkflowRunResult::Cancelled
    );
    let preview = preview(&h.pool, &root, &h.run_id).unwrap();
    assert_eq!(
        (
            preview.resumable,
            preview.node_files_available,
            preview.node_files_unavailable_reason.as_deref(),
            preview.checkpoint_available
        ),
        (true, false, Some("ambiguous_parallel_file_changes"), false)
    );
    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    for mode in [
        ResumeRollbackMode::NodeFiles,
        ResumeRollbackMode::Checkpoint,
    ] {
        assert!(apply_rollback(&root, &plan, mode, &h.run_id, PRE_ROLLBACK_NOW).is_err());
    }
    assert_eq!(read(&root, "other-run.txt"), "other run succeeded\n");
    assert_eq!(
        repo.find_run(&other.id).unwrap().unwrap().status,
        WorkflowRunStatus::Succeeded
    );
    // Removing the other run from the UI does not remove the files it wrote.
    assert_eq!(
        repo.soft_delete_run(&other.id, 90).unwrap(),
        ora_application::DeleteWorkflowRunResult::Deleted
    );
    assert!(repo.find_run(&other.id).unwrap().is_none());
    let refreshed = super::rollback::preview(&h.pool, &root, &h.run_id).unwrap();
    assert_eq!(
        (
            refreshed.node_files_available,
            refreshed.node_files_unavailable_reason.as_deref(),
            refreshed.checkpoint_available
        ),
        (false, Some("ambiguous_parallel_file_changes"), false)
    );
    let refreshed_plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    for mode in [
        ResumeRollbackMode::NodeFiles,
        ResumeRollbackMode::Checkpoint,
    ] {
        assert!(apply_rollback(&root, &refreshed_plan, mode, &h.run_id, PRE_ROLLBACK_NOW).is_err());
    }
    assert_eq!(read(&root, "other-run.txt"), "other run succeeded\n");
}

/// Every retry appends the attempt it replaces to `payload.retry_chain`, oldest first, and the
/// chain survives the attempt's own failure; a manual resume starts an empty chain.
#[test]
fn the_retry_chain_lists_every_replaced_attempt_until_a_manual_resume() {
    let h = Harness::start(&linear(retry(true, 2, 0)));
    let chain_of = |row: &WorkflowNodeRun| retry_chain_from_payload(row.payload.as_deref());
    let first = h.running("a");
    assert_eq!(chain_of(&first), Vec::<String>::new());
    h.fail(&first.id, NodeFailureKind::Session, 1_000);
    let second = h.running("a");
    assert_eq!(chain_of(&second), vec![first.id.to_string()]);
    h.wake(&second.id, 1_000);
    h.fail(&second.id, NodeFailureKind::Session, 2_000);
    let third = h.running("a");
    assert_eq!(
        chain_of(&third),
        vec![first.id.to_string(), second.id.to_string()]
    );
    h.wake(&third.id, 2_000);
    h.fail(&third.id, NodeFailureKind::Session, 3_000);
    let exhausted = h.rows_of("a").pop().unwrap();
    assert_eq!(
        (exhausted.id.clone(), chain_of(&exhausted)),
        (
            third.id.clone(),
            vec![first.id.to_string(), second.id.to_string()]
        )
    );

    h.set_now(4_000);
    assert_eq!(
        h.engine.resume_from_failure(&h.run_id).unwrap(),
        ResumeWorkflowRunResult::Resumed
    );
    let fourth = h.running("a");
    assert_eq!(chain_of(&fourth), Vec::<String>::new());
    h.fail(&fourth.id, NodeFailureKind::Session, 5_000);
    assert_eq!(chain_of(&h.running("a")), vec![fourth.id.to_string()]);
}
