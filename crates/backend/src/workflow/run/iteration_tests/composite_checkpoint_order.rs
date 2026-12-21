use super::{iteration_graph, seeded_iteration_run};
use crate::workflow::run::{
    checkpoint::take_checkpoint,
    rollback::{apply_rollback, plan_rollback, preview},
    test_fixture::{ClockAt, NoopExecutor, SeqGen, init_git_workspace, run_test},
};
use crate::{Backend, test_backend::backend_paths};
use ora_application::{CancelWorkflowRunResult, WorkflowRunEngine, WorkflowRunEngineRepository};
use ora_contracts::{
    PreviewWorkflowRunResumeRequest, ResumeRollbackMode, ResumeWorkflowRunRequest,
};
use ora_db::SqliteWorkflowRunEngineRepository;
use ora_domain::WorkflowNodeStatus;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::{path::Path, process::Command};

/// Reads the actual Git state before and after a refusal.
fn git(root: &Path, args: &[&str]) -> Vec<u8> {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {:?}", output.stderr);
    output.stdout
}

#[derive(Debug, Clone, Copy)]
enum Case {
    OwnerEquivalent,
    OwnerAmbiguous,
    RunningOwnerEquivalent,
    RunningOwnerAmbiguous,
    MissingOwnerStrictlyEarlierSibling,
    MissingOwnerAmbiguous,
}

/// A parallel ordinary Agent and an iteration with either a cancelled or parked Running owner
/// exercise the owner's checkpoint rather than the child snapshot. Missing owner snapshots
/// fall back to the child's baseline.
#[test]
fn composite_and_ordinary_checkpoint_order_controls_whole_restore() {
    for case in [
        Case::OwnerEquivalent,
        Case::OwnerAmbiguous,
        Case::RunningOwnerEquivalent,
        Case::RunningOwnerAmbiguous,
        Case::MissingOwnerStrictlyEarlierSibling,
        Case::MissingOwnerAmbiguous,
    ] {
        run_test(async {
            let temp = tempfile::TempDir::new().unwrap();
            let root = init_git_workspace(&temp);
            git(&root, &["config", "core.autocrlf", "false"]);
            let original = std::fs::read(root.join("README.md")).unwrap();
            let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
            let runs = backend.workflow_runs();
            let pool = runs.pool_for_test();
            let mut graph: Value =
                serde_json::from_str(&iteration_graph("agent", "fail", 10)).unwrap();
            let mut sibling = graph["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|node| node["id"] == "fix")
                .unwrap()
                .clone();
            sibling["id"] = json!("sibling");
            sibling.as_object_mut().unwrap().remove("parentId");
            sibling["data"]["agentConfig"]["prompt"] = json!("ordinary");
            graph["nodes"].as_array_mut().unwrap().push(sibling);
            graph["edges"]
                .as_array_mut()
                .unwrap()
                .push(json!({"source":"start","target":"sibling"}));
            let run = seeded_iteration_run(&temp, pool, &graph.to_string(), json!([{"id":1}]));
            let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
            let engine = WorkflowRunEngine::new(
                repository.clone(),
                NoopExecutor,
                SeqGen::default(),
                ClockAt(40),
            );
            engine.start(&run).unwrap();
            let rows = repository.list_node_runs(&run).unwrap();
            let find = |id: &str| rows.iter().find(|row| row.node_id == id).unwrap();
            let owner = find("iter");
            let child = find("fix");
            let sibling = find("sibling");
            for row in [owner, child, sibling] {
                assert_eq!(row.status, WorkflowNodeStatus::Running);
            }
            let snapshot = |row: &ora_domain::WorkflowNodeRun| {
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
            let equivalent = matches!(case, Case::OwnerEquivalent | Case::RunningOwnerEquivalent);
            let different = matches!(case, Case::OwnerAmbiguous | Case::RunningOwnerAmbiguous);
            let owner_oid = (equivalent || different).then(|| snapshot(owner));
            if different {
                std::fs::write(root.join("README.md"), b"intermediate\n").unwrap();
            }
            let sibling_oid = snapshot(sibling);
            std::fs::write(root.join("README.md"), b"child baseline\n").unwrap();
            let child_oid = snapshot(child);
            assert_ne!(child_oid, sibling_oid);
            if let Some(oid) = owner_oid.as_deref() {
                let tree = |oid: &str| git(&root, &["rev-parse", &format!("{oid}^{{tree}}")]);
                assert_ne!(oid, child_oid);
                assert_ne!(tree(oid), tree(&child_oid));
                assert_eq!(tree(oid) == tree(&sibling_oid), equivalent);
            }
            std::fs::write(root.join("README.md"), b"final worktree\n").unwrap();
            assert_eq!(
                engine.cancel(&run).unwrap(),
                CancelWorkflowRunResult::Cancelled
            );

            // Fix strict bounds in the persisted fixture independently of the fixture's fixed clock.
            let db = rusqlite::Connection::open(temp.path().join("ora.sqlite3")).unwrap();
            let times = |row: &ora_domain::WorkflowNodeRun, start: i64, end: i64| {
                assert_eq!(
                    db.execute(
                        "UPDATE workflow_node_runs SET started_at=?2, finished_at=?3 WHERE id=?1",
                        rusqlite::params![row.id.as_ref(), start, end]
                    )
                    .unwrap(),
                    1
                );
            };
            let strict = matches!(case, Case::MissingOwnerStrictlyEarlierSibling);
            times(
                sibling,
                if strict { 50 } else { 65 },
                if strict { 55 } else { 90 },
            );
            times(owner, 60, 100);
            times(child, 61, 100);
            let available = equivalent || strict;
            // A terminal run can retain a parked Running composite. Keeping the owner out of
            // the failed candidates proves its checkpoint is found through the failed child.
            let parked = matches!(
                case,
                Case::MissingOwnerAmbiguous
                    | Case::RunningOwnerEquivalent
                    | Case::RunningOwnerAmbiguous
            );
            if parked {
                assert_eq!(
                    db.execute(
                        "UPDATE workflow_node_runs SET status=?2, finished_at=NULL WHERE id=?1",
                        rusqlite::params![
                            owner.id.as_ref(),
                            WorkflowNodeStatus::Running.database_value()
                        ],
                    )
                    .unwrap(),
                    1
                );
            }
            let confirmation = if available {
                None
            } else if matches!(case, Case::RunningOwnerAmbiguous) {
                // The parked owner has no end time. Temporarily persist an equivalent earlier
                // snapshot for the sibling to obtain a valid confirmation, then restore the
                // actual conflicting capture without changing the selected owner snapshot.
                let set_sibling_checkpoint = |oid: &str| {
                    assert_eq!(db.execute(
                        "UPDATE workflow_node_runs SET payload=json_set(payload,'$.checkpoint',?2) WHERE id=?1",
                        rusqlite::params![sibling.id.as_ref(), oid],
                    ).unwrap(), 1);
                };
                set_sibling_checkpoint(owner_oid.as_deref().unwrap());
                let confirmed = runs
                    .preview_resume(PreviewWorkflowRunResumeRequest {
                        run_id: run.to_string(),
                    })
                    .unwrap();
                assert!(confirmed.checkpoint_available, "{case:?}: {confirmed:?}");
                set_sibling_checkpoint(&sibling_oid);
                Some(confirmed.checkpoint_confirmation.unwrap().confirmation)
            } else {
                times(sibling, 101, 110);
                let ordered = runs
                    .preview_resume(PreviewWorkflowRunResumeRequest {
                        run_id: run.to_string(),
                    })
                    .unwrap();
                assert!(ordered.checkpoint_available, "{case:?}: {ordered:?}");
                times(
                    sibling,
                    if matches!(case, Case::MissingOwnerAmbiguous) {
                        100
                    } else {
                        65
                    },
                    110,
                );
                Some(ordered.checkpoint_confirmation.unwrap().confirmation)
            };
            let plan = plan_rollback(pool, &run, Some(&root)).unwrap();
            if parked {
                assert!(plan.failed.iter().all(|row| row.node_id != "iter"));
                let persisted_owner = repository
                    .list_node_runs(&run)
                    .unwrap()
                    .into_iter()
                    .find(|row| row.id == owner.id)
                    .unwrap();
                assert_eq!(persisted_owner.status, WorkflowNodeStatus::Running);
            }
            assert!(
                plan.failed.iter().any(|row| row.node_id == "fix"
                    && row.resume_unit_node_id.as_deref() == Some("iter")),
                "{case:?}"
            );
            assert!(
                plan.failed
                    .iter()
                    .any(|row| row.node_id == "sibling" && row.resume_unit_node_id.is_none()),
                "{case:?}"
            );
            let selected =
                owner_oid
                    .as_deref()
                    .unwrap_or(if strict { &sibling_oid } else { &child_oid });
            assert_eq!(plan.checkpoint_oid.as_deref(), Some(selected), "{case:?}");
            let direct = preview(pool, &root, &run).unwrap();
            let public = runs
                .preview_resume(PreviewWorkflowRunResumeRequest {
                    run_id: run.to_string(),
                })
                .unwrap();
            assert_eq!(
                direct.checkpoint_available, available,
                "{case:?}: {direct:?}"
            );
            assert_eq!(
                public.checkpoint_available, available,
                "{case:?}: {public:?}"
            );
            assert_eq!(
                public.node_files_unavailable_reason.as_deref(),
                Some("composite_region")
            );

            let before_rows = repository.list_node_runs(&run).unwrap();
            let before_run = repository
                .find_execution_context(&run)
                .unwrap()
                .unwrap()
                .run;
            let refs = git(&root, &["for-each-ref", "refs/ora/checkpoints/"]);
            let index = git(&root, &["ls-files", "--stage"]);
            let result = apply_rollback(&root, &plan, ResumeRollbackMode::Checkpoint, &run, 9_000);
            if available {
                result.unwrap();
                assert_eq!(std::fs::read(root.join("README.md")).unwrap(), original);
            } else {
                assert_eq!(
                    public.checkpoint_unavailable_reason.as_deref(),
                    Some("ambiguous_checkpoint_order"),
                    "{case:?}"
                );
                assert!(result.is_err());
                let error = runs
                    .resume_from_failure(ResumeWorkflowRunRequest {
                        rollback_confirmation: confirmation,
                        run_id: run.to_string(),
                        rollback: Some(ResumeRollbackMode::Checkpoint),
                        snapshot_id: None,
                        script_confirmation_fingerprint: None,
                    })
                    .unwrap_err();
                assert_eq!(error.public_error().code(), "workflow_run_not_resumable");
                assert_eq!(
                    std::fs::read(root.join("README.md")).unwrap(),
                    b"final worktree\n"
                );
                assert_eq!(git(&root, &["for-each-ref", "refs/ora/checkpoints/"]), refs);
                assert_eq!(git(&root, &["ls-files", "--stage"]), index);
                assert_eq!(repository.list_node_runs(&run).unwrap(), before_rows);
                assert_eq!(
                    repository
                        .find_execution_context(&run)
                        .unwrap()
                        .unwrap()
                        .run,
                    before_run
                );
            }
        });
    }
}
