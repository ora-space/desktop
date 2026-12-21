use super::checkpoint::take_checkpoint;
use super::retry_tests::{Harness, siblings};
use super::rollback::{apply_rollback, plan_rollback, preview};
use super::test_fixture::init_git_workspace;
use ora_application::{CancelWorkflowRunResult, WorkflowRunEngineRepository};
use ora_contracts::ResumeRollbackMode;
use ora_domain::WorkflowNodeRun;
use pretty_assertions::assert_eq;
use std::path::Path;
use std::process::Command;

const ORIGINAL: &[u8] = b"seed\n";
const INTERMEDIATE: &[u8] = b"intermediate\n";
const FINAL: &[u8] = b"final\n";
const PRE_ROLLBACK_NOW: i64 = 99_000;

/// Both parked candidates claim the same file, so source ordering matters.
fn blocked_siblings() -> Harness {
    let config = serde_json::json!({"schemaVersion":5,"failureBlock":{"criteria":"checks pass"}});
    Harness::start(&siblings(config.clone(), config))
}

/// Records a real Git checkpoint in SQLite, using the executor's normal capture entry.
fn capture(h: &Harness, root: &Path, row: &WorkflowNodeRun) -> String {
    let oid = take_checkpoint(root, &h.run_id, &row.node_id, &row.id)
        .commit_oid
        .expect("checkpoint oid");
    record(h, row, &oid);
    oid
}

/// Records a checkpoint OID independently of its current Git object availability.
fn record(h: &Harness, row: &WorkflowNodeRun, oid: &str) {
    h.engine
        .record_node_checkpoint(
            &row.id,
            "snapshot-1",
            Some(oid),
            /*checkpoint_error*/ None,
        )
        .unwrap();
}

/// Cancels through the engine after both same-file candidates have parked.
fn settle(h: &Harness, a: &WorkflowNodeRun, b: &WorkflowNodeRun) {
    for row in [a, b] {
        h.repository()
            .park_node_run(
                &row.id,
                &serde_json::json!({
                    "taskVerdict":{"status":"failed"},
                    "blockedOutcome":{"outputContractSatisfied":true,"stopReason":"end_turn",
                        "fileChanges":[{"path":"README.md","additions":1,"deletions":1}]}
                }),
                50,
            )
            .unwrap();
    }
    h.set_now(60);
    assert_eq!(
        h.engine.cancel(&h.run_id).unwrap(),
        CancelWorkflowRunResult::Cancelled
    );
}

/// The fixture clock dispatches both nodes at 40ms; persist a nonoverlapping second attempt.
fn set_later_start(h: &Harness, row: &WorkflowNodeRun, start: i64) {
    let connection = rusqlite::Connection::open(h.temp.path().join("repository.sqlite3")).unwrap();
    assert_eq!(
        connection
            .execute(
                "UPDATE workflow_node_runs SET started_at = ?2, finished_at = 90 WHERE id = ?1",
                rusqlite::params![row.id.as_ref(), start],
            )
            .unwrap(),
        1
    );
}

/// Queries Git without changing real refs or the index.
fn git_output(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}

/// Captures all visible refs and staged entries for mutation checks.
fn git_state(root: &Path) -> [Vec<u8>; 2] {
    [["show-ref", "--head"], ["ls-files", "--stage"]].map(|args| {
        let output = git_output(root, &args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        output.stdout
    })
}

/// Reads the immutable tree from a real Git checkpoint, not an OID-only comparison.
fn tree(root: &Path, oid: &str) -> std::process::Output {
    git_output(root, &["rev-parse", "--verify", &format!("{oid}^{{tree}}")])
}

/// An unavailable candidate tree cannot prove equivalence; a preceding selected snapshot can
/// nevertheless establish safety strictly by its completion time.
#[test]
fn whole_rollback_tree_lookup_failure_requires_proven_order() {
    let h = blocked_siblings();
    let root = init_git_workspace(&h.temp);
    let a = h.running("a");
    let b = h.running("b");
    let original = capture(&h, &root, &a);
    // Create a real checkpoint in a separate repository; its committed OID remains in SQLite,
    // but the corresponding Git object cannot be read from this run's worktree.
    let unavailable_repo = tempfile::TempDir::new().unwrap();
    let other = init_git_workspace(&unavailable_repo);
    let unavailable = capture(&h, &other, &b);
    assert_ne!(original, unavailable);
    let other_tree = tree(&other, &unavailable);
    assert!(other_tree.status.success());
    assert_eq!(tree(&root, &original).stdout, other_tree.stdout);
    assert!(!tree(&root, &unavailable).status.success());

    std::fs::write(root.join("README.md"), INTERMEDIATE).unwrap();
    super::test_fixture::run_git(&root, &["add", "README.md"]);
    std::fs::write(root.join("README.md"), FINAL).unwrap();
    settle(&h, &a, &b);
    set_later_start(&h, &b, /*start*/ 45);
    let repository = h.repository();
    let before_rows = repository.list_node_runs(&h.run_id).unwrap();
    let before_run = h.run();
    let refs_index = git_state(&root);
    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    assert_eq!(plan.checkpoint_oid.as_deref(), Some(original.as_str()));
    assert!(!plan.checkpoint_available);
    let response = preview(&h.pool, &root, &h.run_id).unwrap();
    assert!(response.resumable);
    assert!(!response.checkpoint_available);
    assert_eq!(
        response.checkpoint_unavailable_reason.as_deref(),
        Some("ambiguous_checkpoint_order")
    );
    assert!(response.checkpoint_confirmation.is_none());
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
    assert_eq!(std::fs::read(root.join("README.md")).unwrap(), FINAL);
    assert_eq!(git_state(&root), refs_index);
    assert_eq!(repository.list_node_runs(&h.run_id).unwrap(), before_rows);
    assert_eq!(h.run(), before_run);

    // The same inaccessible OID must not prevent a provably earlier valid snapshot.
    set_later_start(&h, &b, /*start*/ 80);
    let response = preview(&h.pool, &root, &h.run_id).unwrap();
    assert!(response.checkpoint_available, "{response:?}");
    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    apply_rollback(
        &root,
        &plan,
        ResumeRollbackMode::Checkpoint,
        &h.run_id,
        PRE_ROLLBACK_NOW,
    )
    .unwrap();
    assert_eq!(std::fs::read(root.join("README.md")).unwrap(), ORIGINAL);
}

/// Identical checkpoint identities and strictly sequential candidates both support safe node-local
/// rollback even when the candidates claim the same path.
#[test]
fn node_files_rollback_accepts_identical_oid_or_strict_order() {
    for same_oid in [true, false] {
        let h = blocked_siblings();
        let root = init_git_workspace(&h.temp);
        let a = h.running("a");
        let b = h.running("b");
        let original = capture(&h, &root, &a);
        std::fs::write(root.join("README.md"), INTERMEDIATE).unwrap();
        if same_oid {
            record(&h, &b, &original);
        } else {
            let later = capture(&h, &root, &b);
            assert_ne!(original, later);
        }
        std::fs::write(root.join("README.md"), FINAL).unwrap();
        settle(&h, &a, &b);
        if !same_oid {
            set_later_start(&h, &b, /*start*/ 80);
        }
        let response = preview(&h.pool, &root, &h.run_id).unwrap();
        assert!(response.node_files_available, "{response:?}");
        assert!(response.node_files_confirmation.is_some());
        let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
        assert!(plan.node_files_available());
        apply_rollback(
            &root,
            &plan,
            ResumeRollbackMode::NodeFiles,
            &h.run_id,
            PRE_ROLLBACK_NOW,
        )
        .unwrap();
        assert_eq!(std::fs::read(root.join("README.md")).unwrap(), ORIGINAL);
    }
}

/// Equal tree content does not relax the existing conservative node-local shared-path gate.
#[test]
fn node_files_rollback_refuses_distinct_oids_with_equal_trees() {
    let h = blocked_siblings();
    let root = init_git_workspace(&h.temp);
    let a = h.running("a");
    let b = h.running("b");
    let first = capture(&h, &root, &a);
    let second = capture(&h, &root, &b);
    assert_ne!(first, second);
    let first_tree = tree(&root, &first);
    let second_tree = tree(&root, &second);
    assert!(first_tree.status.success() && second_tree.status.success());
    assert_eq!(first_tree.stdout, second_tree.stdout);
    std::fs::write(root.join("README.md"), INTERMEDIATE).unwrap();
    super::test_fixture::run_git(&root, &["add", "README.md"]);
    std::fs::write(root.join("README.md"), FINAL).unwrap();
    settle(&h, &a, &b);
    let first_finished_at = h.rows_of(&a.node_id)[0].finished_at.unwrap();
    set_later_start(&h, &b, first_finished_at);
    let response = preview(&h.pool, &root, &h.run_id).unwrap();
    assert!(!response.node_files_available);
    assert_eq!(
        response.node_files_unavailable_reason.as_deref(),
        Some("ambiguous_parallel_file_changes")
    );
    assert!(response.checkpoint_available, "{response:?}");
    let plan = plan_rollback(&h.pool, &h.run_id, Some(&root)).unwrap();
    let before_rows = h.repository().list_node_runs(&h.run_id).unwrap();
    let before_run = h.run();
    let refs_index = git_state(&root);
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
    assert_eq!(std::fs::read(root.join("README.md")).unwrap(), FINAL);
    assert_eq!(git_state(&root), refs_index);
    assert_eq!(
        h.repository().list_node_runs(&h.run_id).unwrap(),
        before_rows
    );
    assert_eq!(h.run(), before_run);
    apply_rollback(
        &root,
        &plan,
        ResumeRollbackMode::Checkpoint,
        &h.run_id,
        PRE_ROLLBACK_NOW,
    )
    .unwrap();
    assert_eq!(std::fs::read(root.join("README.md")).unwrap(), ORIGINAL);
}
