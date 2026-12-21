//! Public resume entry regression for ambiguous whole-worktree checkpoint order.

use super::checkpoint::take_checkpoint;
use super::executor::take_test_dispatch_count;
use super::retry_tests::siblings;
use super::test_fixture::{
    RecordingExecutor, init_git_workspace, run_git, run_test, started_run_with,
};
use crate::Backend;
use crate::test_backend::backend_paths;
use ora_application::WorkflowRunEngineRepository;
use ora_contracts::{
    GetWorkflowRunRequest, PreviewWorkflowRunResumeRequest, ResumeRollbackMode,
    ResumeWorkflowRunRequest,
};
use ora_db::SqliteWorkflowRunEngineRepository;
use ora_domain::WorkflowNodeRun;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::path::Path;
use std::process::Command;

/// Inspects Git state without modifying the fixture.
fn git(root: &Path, args: &[&str]) -> Vec<u8> {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

/// Reads every attempt, including deleted history, without filtering by live status.
fn attempt_history(db: &rusqlite::Connection, run: &str) -> Vec<Vec<rusqlite::types::Value>> {
    let mut statement = db
        .prepare("SELECT * FROM workflow_node_runs WHERE run_id=?1 ORDER BY id")
        .unwrap();
    let columns = statement.column_count();
    statement
        .query_map([run], |row| {
            (0..columns).map(|index| row.get(index)).collect()
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

/// Includes every persisted run column, even those omitted by the public projection.
fn persisted_run(db: &rusqlite::Connection, run: &str) -> Vec<rusqlite::types::Value> {
    let mut statement = db
        .prepare("SELECT * FROM workflow_runs WHERE id=?1")
        .unwrap();
    let columns = statement.column_count();
    statement
        .query_row([run], |row| {
            (0..columns).map(|index| row.get(index)).collect()
        })
        .unwrap()
}

/// The public entry must reject whole rollback for both overlapping and disjoint file changes.
#[test]
fn unordered_parallel_checkpoints_refuse_public_whole_rollback() {
    for (disjoint, staggered, missing_checkpoint) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (false, true, true),
    ] {
        run_test(async {
            let temp = tempfile::TempDir::new().unwrap();
            let root = init_git_workspace(&temp);
            git(&root, &["config", "core.autocrlf", "false"]);
            std::fs::write(root.join("other.txt"), b"other original\n").unwrap();
            git(&root, &["add", "other.txt"]);
            run_git(&root, &["commit", "-m", "other tracked file"]);
            git(&root, &["tag", "rollback-evidence-tag", "HEAD"]);
            let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
            let runs = backend.workflow_runs();
            let pool = runs.pool_for_test();
            let config = json!({"schemaVersion":5,"failureBlock":{"criteria":"checks pass"}});
            let mut graph: serde_json::Value =
                serde_json::from_str(&siblings(config.clone(), config)).unwrap();
            let mut interrupted = graph["nodes"][1].clone();
            interrupted["id"] = json!("interrupted");
            interrupted["data"]["agentConfig"]
                .as_object_mut()
                .unwrap()
                .remove("failureBlock");
            graph["nodes"].as_array_mut().unwrap().push(interrupted);
            graph["edges"]
                .as_array_mut()
                .unwrap()
                .push(json!({"source":"start","target":"interrupted"}));
            let (run, prior_rows, engine) = started_run_with(
                &temp,
                pool,
                &graph.to_string(),
                RecordingExecutor::default(),
            );
            let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
            // A real restart archives the original execution before producing the live candidates.
            assert_eq!(
                engine.cancel(&run).unwrap(),
                ora_application::CancelWorkflowRunResult::Cancelled
            );
            assert_eq!(
                engine.restart(&run).unwrap(),
                ora_application::RestartWorkflowRunResult::Restarted
            );
            let rows = repository.list_node_runs(&run).unwrap();
            let blocked: Vec<_> = rows
                .iter()
                .filter(|row| row.node_id == "a" || row.node_id == "b")
                .collect();
            assert_eq!(blocked.len(), 2);
            assert_eq!(blocked[0].started_at, blocked[1].started_at);
            let checkpoint = |row: &WorkflowNodeRun| {
                let oid = take_checkpoint(&root, &run, &row.node_id, &row.id)
                    .commit_oid
                    .unwrap();
                engine
                    .record_node_checkpoint(
                        &row.id,
                        "snapshot-1",
                        Some(&oid),
                        /*checkpoint_error*/ None,
                    )
                    .unwrap();
                oid
            };
            let earliest = checkpoint(blocked[1]);
            // Actual Git snapshot capture is deliberately opposite to persisted row order.
            std::fs::write(root.join("README.md"), b"intermediate\n").unwrap();
            let later = checkpoint(blocked[0]);
            assert_ne!(earliest, later);
            let interrupted = rows
                .iter()
                .find(|row| row.node_id == "interrupted")
                .unwrap();
            engine
                .record_node_checkpoint(
                    &interrupted.id,
                    "snapshot-1",
                    (!missing_checkpoint).then_some(earliest.as_str()),
                    missing_checkpoint.then_some("injected checkpoint failure"),
                )
                .unwrap();
            if staggered {
                let db = rusqlite::Connection::open(temp.path().join("ora.sqlite3")).unwrap();
                assert_eq!(
                    db.execute(
                        "UPDATE workflow_node_runs SET started_at=60 WHERE id=?1",
                        [blocked[0].id.as_ref()]
                    )
                    .unwrap(),
                    1
                );
            }
            let path = if disjoint { "other.txt" } else { "README.md" };
            std::fs::write(root.join(path), b"final\n").unwrap();
            if missing_checkpoint {
                std::fs::write(root.join("other.txt"), b"unsnapshotted writer\n").unwrap();
            }
            for (row, path) in [(blocked[1], "README.md"), (blocked[0], path)] {
                repository.park_node_run(&row.id, &json!({
                    "taskVerdict":{"status":"failed","evaluatedAt":70},
                    "blockedOutcome":{"output":"candidate","outputContractSatisfied":true,"stopReason":"end_turn","fileChanges":[{"path":path,"additions":1,"deletions":1}]}
                }), 70).unwrap();
            }
            super::recovery::sweep_one_run(&repository, &run, 80).unwrap();
            // A previously confirmed restore must be rejected if only its ordering proof is lost.
            // The selected earliest checkpoint and worktree bytes remain identical in the staggered case.
            let db = rusqlite::Connection::open(temp.path().join("ora.sqlite3")).unwrap();
            let archived: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM workflow_node_runs WHERE run_id=?1 AND is_deleted=1",
                    [run.as_ref()],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(!prior_rows.is_empty());
            assert_eq!(usize::try_from(archived).unwrap(), prior_rows.len());
            let settled = repository.list_node_runs(&run).unwrap();
            let later_start = settled
                .iter()
                .find(|row| row.id == blocked[0].id)
                .unwrap()
                .started_at;
            let early_end = settled
                .iter()
                .find(|row| row.id == blocked[1].id)
                .unwrap()
                .finished_at;
            db.execute(
                "UPDATE workflow_node_runs SET started_at=60 WHERE id=?1",
                [blocked[0].id.as_ref()],
            )
            .unwrap();
            db.execute(
                "UPDATE workflow_node_runs SET finished_at=50 WHERE id=?1",
                [blocked[1].id.as_ref()],
            )
            .unwrap();
            if missing_checkpoint {
                db.execute(
                    "UPDATE workflow_node_runs SET started_at=60 WHERE id=?1",
                    [interrupted.id.as_ref()],
                )
                .unwrap();
            }
            let confirmed = runs
                .preview_resume(PreviewWorkflowRunResumeRequest {
                    run_id: run.to_string(),
                })
                .unwrap();
            assert!(confirmed.checkpoint_available, "{confirmed:?}");
            let confirmation = confirmed.checkpoint_confirmation.unwrap().confirmation;
            let node_files_confirmation = confirmed
                .node_files_confirmation
                .map(|value| value.confirmation);
            if !missing_checkpoint && !disjoint {
                assert!(node_files_confirmation.is_some());
            }
            if missing_checkpoint {
                // Revoke only the missing candidate's order proof. The two recorded
                // checkpoints remain strictly ordered, so they cannot cause refusal.
                db.execute(
                    "UPDATE workflow_node_runs SET started_at=?2 WHERE id=?1",
                    rusqlite::params![interrupted.id.as_ref(), interrupted.started_at],
                )
                .unwrap();
            } else {
                db.execute(
                    "UPDATE workflow_node_runs SET started_at=?2 WHERE id=?1",
                    rusqlite::params![blocked[0].id.as_ref(), later_start],
                )
                .unwrap();
                db.execute(
                    "UPDATE workflow_node_runs SET finished_at=?2 WHERE id=?1",
                    rusqlite::params![blocked[1].id.as_ref(), early_end],
                )
                .unwrap();
            }
            let preview = runs
                .preview_resume(PreviewWorkflowRunResumeRequest {
                    run_id: run.to_string(),
                })
                .unwrap();
            assert!(preview.resumable);
            assert_eq!(
                preview.node_files_available,
                disjoint && !missing_checkpoint
            );
            assert!(!preview.checkpoint_available);
            assert!(preview.checkpoint_confirmation.is_none());
            assert_eq!(
                preview.checkpoint_unavailable_reason.as_deref(),
                Some("ambiguous_checkpoint_order")
            );

            let request = GetWorkflowRunRequest {
                run_id: run.to_string(),
            };
            let before = runs.get(request.clone()).unwrap();
            let before_run_row = persisted_run(&db, run.as_ref());
            let before_rows = repository.list_node_runs(&run).unwrap();
            let history = attempt_history(&db, run.as_ref());
            let refs = git(&root, &["for-each-ref"]);
            assert!(String::from_utf8_lossy(&refs).contains("refs/tags/rollback-evidence-tag"));
            let index = git(&root, &["ls-files", "--stage"]);
            let before_files =
                ["README.md", "other.txt"].map(|path| std::fs::read(root.join(path)).unwrap());
            assert_eq!(take_test_dispatch_count(), 0);
            let error = runs
                .resume_from_failure(ResumeWorkflowRunRequest {
                    rollback_confirmation: Some(confirmation),
                    run_id: run.to_string(),
                    rollback: Some(ResumeRollbackMode::Checkpoint),
                    snapshot_id: None,
                    script_confirmation_fingerprint: None,
                })
                .unwrap_err();
            assert_eq!(error.public_error().code(), "workflow_run_not_resumable");
            assert_eq!(take_test_dispatch_count(), 0);
            if !missing_checkpoint && !disjoint {
                assert_eq!(
                    preview.node_files_unavailable_reason.as_deref(),
                    Some("ambiguous_parallel_file_changes")
                );
                let error = runs
                    .resume_from_failure(ResumeWorkflowRunRequest {
                        rollback_confirmation: node_files_confirmation,
                        run_id: run.to_string(),
                        rollback: Some(ResumeRollbackMode::NodeFiles),
                        snapshot_id: None,
                        script_confirmation_fingerprint: None,
                    })
                    .unwrap_err();
                assert_eq!(error.public_error().code(), "workflow_run_not_resumable");
                assert_eq!(take_test_dispatch_count(), 0);
            }
            assert_eq!(runs.get(request).unwrap(), before);
            assert_eq!(persisted_run(&db, run.as_ref()), before_run_row);
            assert_eq!(repository.list_node_runs(&run).unwrap(), before_rows);
            assert_eq!(attempt_history(&db, run.as_ref()), history);
            assert_eq!(git(&root, &["for-each-ref"]), refs);
            assert_eq!(git(&root, &["ls-files", "--stage"]), index);
            assert_eq!(
                ["README.md", "other.txt"].map(|path| std::fs::read(root.join(path)).unwrap()),
                before_files
            );
        });
    }
}

/// A valid public recovery is observed at the real executor and restores the tracked bytes.
#[test]
fn confirmed_public_rollback_reaches_real_dispatcher() {
    run_test(async {
        let temp = tempfile::TempDir::new().unwrap();
        let root = init_git_workspace(&temp);
        let original = std::fs::read(root.join("README.md")).unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let pool = runs.pool_for_test();
        let graph = json!({"nodes":[{"id":"start","data":{"kind":"start"}},{"id":"script","data":{"kind":"script","scriptConfig":{"runtime":"javascript","source":{"kind":"inline","code":"function main(){return {}; }"},"outputs":[],"timeoutMs":15000,"retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}}}}],"edges":[{"source":"start","target":"script"}]});
        let (run, rows, engine) = started_run_with(
            &temp,
            pool,
            &graph.to_string(),
            RecordingExecutor::default(),
        );
        let script = rows.iter().find(|row| row.node_id == "script").unwrap();
        let checkpoint = take_checkpoint(&root, &run, &script.node_id, &script.id)
            .commit_oid
            .unwrap();
        engine
            .record_node_checkpoint(
                &script.id,
                "snapshot-1",
                Some(&checkpoint),
                /*checkpoint_error*/ None,
            )
            .unwrap();
        std::fs::write(root.join("README.md"), b"changed\n").unwrap();
        engine
            .fail_node(
                &run,
                &script.id,
                ora_application::NodeFailure::new(
                    ora_application::NodeFailureKind::Session,
                    "fixture failure",
                ),
            )
            .unwrap();
        let preview = runs
            .preview_resume(PreviewWorkflowRunResumeRequest {
                run_id: run.to_string(),
            })
            .unwrap();
        assert!(preview.checkpoint_available, "{preview:?}");
        assert_eq!(take_test_dispatch_count(), 0);
        runs.resume_from_failure(ResumeWorkflowRunRequest {
            rollback_confirmation: Some(preview.checkpoint_confirmation.unwrap().confirmation),
            run_id: run.to_string(),
            rollback: Some(ResumeRollbackMode::Checkpoint),
            snapshot_id: None,
            script_confirmation_fingerprint: None,
        })
        .unwrap();
        assert_eq!(take_test_dispatch_count(), 1);
        assert_eq!(std::fs::read(root.join("README.md")).unwrap(), original);
    });
}
