//! Regression for non-writing control candidates in whole-worktree rollback ordering.

use super::checkpoint::take_checkpoint;
use super::iteration_tests::{iteration_graph, seeded_iteration_run};
use super::retry_tests::{agent, retry};
use super::rollback::{apply_rollback, plan_rollback};
use super::test_fixture::{
    ClockAt, NoopExecutor, RecordingExecutor, SeqGen, init_git_workspace, run_test,
    started_run_with,
};
use crate::Backend;
use crate::test_backend::backend_paths;
use ora_application::{
    NodeFailure, NodeFailureKind, WorkflowRunEngine, WorkflowRunEngineRepository,
};
use ora_contracts::{PreviewWorkflowRunResumeRequest, ResumeRollbackMode};
use ora_db::SqliteWorkflowRunEngineRepository;
use ora_domain::WorkflowNodeStatus;
use pretty_assertions::assert_eq;
use serde_json::json;

/// A failed control node without a checkpoint cannot invalidate a parallel Agent's snapshot.
#[test]
fn failed_condition_without_checkpoint_allows_parallel_agent_checkpoint_rollback() {
    run_test(async {
        let temp = tempfile::TempDir::new().unwrap();
        let root = init_git_workspace(&temp);
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let pool = runs.pool_for_test();
        let graph = json!({
            "nodes": [
                {"id":"start","data":{"kind":"start","inputVariables":[{"name":"facts","valueType":"object"}]}},
                agent("a", retry(false, 0, 0)),
                {"id":"check","data":{"kind":"condition","cases":[
                    {"id":"yes","logic":"and","conditions":[
                        {"variableSelector":["start","facts","missing"],"operator":"equals","value":"x"}
                    ]}
                ]}},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges": [
                {"source":"start","target":"a"},
                {"source":"start","target":"check"},
                {"source":"check","sourceHandle":"yes","target":"out"}
            ]
        });
        let (run_id, rows, engine) = started_run_with(
            &temp,
            pool,
            &graph.to_string(),
            RecordingExecutor::default(),
        );
        let a = rows.iter().find(|row| row.node_id == "a").unwrap();
        let control = rows.iter().find(|row| row.node_id == "check").unwrap();
        assert_eq!(control.status, WorkflowNodeStatus::Failed);
        assert_eq!(a.status, WorkflowNodeStatus::Running);
        assert_eq!(a.started_at, control.started_at);
        let oid = take_checkpoint(&root, &run_id, "a", &a.id)
            .commit_oid
            .unwrap();
        engine
            .record_node_checkpoint(
                &a.id,
                "snapshot-1",
                Some(&oid),
                /*checkpoint_error*/ None,
            )
            .unwrap();
        std::fs::write(root.join("README.md"), b"agent edit\n").unwrap();
        engine
            .fail_node(
                &run_id,
                &a.id,
                NodeFailure::new(NodeFailureKind::Session, "agent failed"),
            )
            .unwrap();

        // Keep the real failed Condition row for the public preview. Also exercise persisted
        // control/writer/unknown classifications with the same timestamp and missing checkpoint.
        let request = PreviewWorkflowRunResumeRequest {
            run_id: run_id.to_string(),
        };
        let preview = runs.preview_resume(request.clone()).unwrap();
        assert_eq!(preview.failed_nodes.len(), 2);
        assert!(preview.checkpoint_available, "{preview:?}");
        let db = rusqlite::Connection::open(temp.path().join("ora.sqlite3")).unwrap();
        for kind in ["start", "output", "script", "agent", "unknown"] {
            db.execute(
                "UPDATE workflow_node_runs SET node_type=?2 WHERE id=?1",
                rusqlite::params![control.id.as_ref(), kind],
            )
            .unwrap();
            let plan = plan_rollback(pool, &run_id, Some(&root)).unwrap();
            let expected = matches!(kind, "start" | "output");
            assert_eq!(plan.checkpoint_available, expected, "{kind}");
            if !expected {
                assert_eq!(
                    plan.checkpoint_unavailable_reason,
                    Some("ambiguous_checkpoint_order")
                );
                assert!(
                    apply_rollback(
                        &root,
                        &plan,
                        ResumeRollbackMode::Checkpoint,
                        &run_id,
                        99_000
                    )
                    .is_err()
                );
                assert_eq!(
                    std::fs::read(root.join("README.md")).unwrap(),
                    b"agent edit\n"
                );
            }
        }
        db.execute(
            "UPDATE workflow_node_runs SET node_type='condition' WHERE id=?1",
            [control.id.as_ref()],
        )
        .unwrap();
        let plan = plan_rollback(pool, &run_id, Some(&root)).unwrap();
        assert!(plan.checkpoint_available);
        apply_rollback(
            &root,
            &plan,
            ResumeRollbackMode::Checkpoint,
            &run_id,
            99_000,
        )
        .unwrap();
        assert_eq!(std::fs::read(root.join("README.md")).unwrap(), b"seed\n");
    });
}

/// A failed control member can require restarting a composite whose other members wrote files.
#[test]
fn missing_composite_checkpoint_keeps_control_member_in_whole_rollback_order() {
    run_test(async {
        let temp = tempfile::TempDir::new().unwrap();
        let root = init_git_workspace(&temp);
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let pool = runs.pool_for_test();
        let mut graph: serde_json::Value =
            serde_json::from_str(&iteration_graph("condition", "continue", 10)).unwrap();
        graph["nodes"]
            .as_array_mut()
            .unwrap()
            .push(agent("sibling", retry(false, 0, 0)));
        graph["edges"]
            .as_array_mut()
            .unwrap()
            .push(json!({"source":"start","target":"sibling"}));
        let run_id = seeded_iteration_run(
            &temp,
            pool,
            &graph.to_string(),
            json!([{"id":2}, {"missing":true}]),
        );
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let engine = WorkflowRunEngine::new(
            repository.clone(),
            NoopExecutor,
            SeqGen::default(),
            ClockAt(40),
        );
        engine.start(&run_id).unwrap();
        let rows = repository.list_node_runs(&run_id).unwrap();
        let first = rows
            .iter()
            .find(|row| row.node_id == "fix" && row.status == WorkflowNodeStatus::Running)
            .unwrap();
        let sibling = rows
            .iter()
            .find(|row| row.node_id == "sibling" && row.status == WorkflowNodeStatus::Running)
            .unwrap();
        // The container's snapshot is absent. Its first round wrote data before the sibling captured a checkpoint.
        std::fs::write(root.join("README.md"), b"first round write\n").unwrap();
        engine
            .complete_node(
                &run_id,
                &first.id,
                Some("first round".into()),
                /*structured_output*/ None,
                /*stop_reason*/ None,
                Vec::new(),
            )
            .unwrap();
        let rows = repository.list_node_runs(&run_id).unwrap();
        let failed_control = rows
            .iter()
            .find(|row| row.node_id == "gate" && row.status == WorkflowNodeStatus::Failed)
            .unwrap();
        assert!(failed_control.error.as_deref().unwrap().contains("item.id"));
        let oid = take_checkpoint(&root, &run_id, "sibling", &sibling.id)
            .commit_oid
            .unwrap();
        engine
            .record_node_checkpoint(
                &sibling.id,
                "snapshot-1",
                Some(&oid),
                /*checkpoint_error*/ None,
            )
            .unwrap();
        std::fs::write(root.join("README.md"), b"final bytes\n").unwrap();
        engine
            .fail_node(
                &run_id,
                &sibling.id,
                NodeFailure::new(NodeFailureKind::Session, "sibling failed"),
            )
            .unwrap();

        let plan = plan_rollback(pool, &run_id, Some(&root)).unwrap();
        assert!(plan.failed.iter().any(|row| row.node_id == "gate"
            && row.resume_unit_node_id.as_deref() == Some("iter")
            && row.checkpoint.is_none()));
        assert_eq!(plan.checkpoint_oid.as_deref(), Some(oid.as_str()));
        let preview = runs
            .preview_resume(PreviewWorkflowRunResumeRequest {
                run_id: run_id.to_string(),
            })
            .unwrap();
        assert_eq!(
            preview.checkpoint_unavailable_reason.as_deref(),
            Some("ambiguous_checkpoint_order")
        );
        assert!(
            apply_rollback(
                &root,
                &plan,
                ResumeRollbackMode::Checkpoint,
                &run_id,
                99_000
            )
            .is_err()
        );
        assert_eq!(
            std::fs::read(root.join("README.md")).unwrap(),
            b"final bytes\n"
        );
    });
}
