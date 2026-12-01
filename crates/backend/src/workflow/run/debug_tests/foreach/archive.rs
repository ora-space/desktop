use super::*;
use crate::workflow::run::debug::strategy;
use ora_application::{
    NodeFailure, NodeFailureKind, NodeRetryToSchedule, ScheduleNodeRetryResult,
    WorkflowRetryRepository,
};
use ora_db::{DatabaseBootstrapper, DatabaseLocation, MigrationCatalog, default_migration_catalog};
use pretty_assertions::assert_eq;

/// Reopens the fixture through the bootstrap entry point with the catalog shipped in that build.
fn open_at(dir: &tempfile::TempDir, version: &str) -> RepositoryPool {
    let all = default_migration_catalog().unwrap();
    let catalog = MigrationCatalog::new(
        all.target_versions()
            .iter()
            .copied()
            .take_while(|v| *v <= version)
            .map(|v| all.migration(v).unwrap().clone())
            .collect(),
    )
    .unwrap();
    DatabaseBootstrapper::system()
        .bootstrap_repository_pool(
            &DatabaseLocation::path(dir.path().join("repository.sqlite3")),
            &catalog,
        )
        .unwrap()
}

/// Leaves a real applied receipt before the downgrade. Foreach starts only after the gate completes.
fn archived_run(items: &[&str]) -> (tempfile::TempDir, WorkflowRunId, WorkflowNodeRunId) {
    let agent = json!({"kind":"agent","agentConfig":{"executor":{"agentCli":"c","modelId":"m"},"prompt":"old"}});
    let graph = json!({"nodes":[
        {"id":"start","data":{"kind":"start","inputVariables":[{"name":"items","valueType":"array[string]"}]}},
        {"id":"s","data":agent},{"id":"iter","data":{"kind":"iteration","iterationConfig":{
            "iteratorSelector":["start","items"],"collectSelector":["member","output"],"errorStrategy":"fail"}}},
        {"id":"member","parentId":"iter","data":agent}],
        "edges":[{"source":"start","target":"s"},{"source":"s","target":"iter"},{"source":"iter","target":"member"}]
    });
    let f = Fixture::with_inputs(
        Arc::new(NoSessions),
        &graph.to_string(),
        [("items".into(), json!(items))].into(),
    );
    let gate = f.row("s").id;
    let preview = f.preview(gate.as_ref(), 0);
    f.store
        .claim(&f.commit_request(&preview, "archived"))
        .unwrap();
    f.store
        .apply_after_stop(f.run_id.as_ref(), "archived", 50, |_, _| Ok(()))
        .unwrap();
    (f._temp, f.run_id, gate)
}

/// A confirmed container or member must replay its frozen input through the real Foreach strategy.
#[test]
fn first_intermediate_foreach_confirmation_replays_after_restore() {
    run_test(async {
        for (node, resume_at, switched) in [
            ("iter", "0030", false),
            ("member", "0030", false),
            ("member", "0028", false),
            ("member", "0030", true),
        ] {
            let (dir, run, gate) = archived_run(&["one"]);
            drop(open_at(&dir, "0025"));
            if switched {
                let db = rusqlite::Connection::open(dir.path().join("repository.sqlite3")).unwrap();
                db.execute(
                    "INSERT INTO workflow_snapshots(id,workflow_id,version,graph,created_at)
                    SELECT 'snapshot-two',s.workflow_id,'2',s.graph,40 FROM workflow_snapshots s
                    JOIN workflow_runs r ON r.snapshot_id=s.id WHERE r.id=?1",
                    [run.as_ref()],
                )
                .unwrap();
                db.execute(
                    "UPDATE workflow_runs SET snapshot_id='snapshot-two' WHERE id=?1",
                    [run.as_ref()],
                )
                .unwrap();
            }
            let legacy = open_at(&dir, "0028");
            let store = WorkflowDebugStore::new(legacy.clone());
            let executor = RecordingExecutor::default();
            let engine = WorkflowRunEngine::new(
                SqliteWorkflowRunEngineRepository::new(legacy.clone()),
                executor.clone(),
                UuidWorkflowNodeRunIdGenerator::new(),
                SystemClock,
            );
            engine
                .complete_node(&run, &gate, Some("gate".into()), None, None, vec![])
                .unwrap();
            let member = executor
                .records()
                .into_iter()
                .find(|r| r.node_id == "member")
                .unwrap();
            store
                .record_agent_dispatch(
                    run.as_ref(),
                    &member.node_run_id,
                    &json!({"variablePool":member.variable_pool}),
                )
                .unwrap();
            engine
                .complete_node(
                    &run,
                    &WorkflowNodeRunId::new(member.node_run_id),
                    Some("first".into()),
                    None,
                    None,
                    vec![],
                )
                .unwrap();
            let target = node_runs(&legacy, &run)
                .into_iter()
                .find(|r| r.node_id == node)
                .unwrap();
            let selected = ora_contracts::GetWorkflowDebugAttemptRequest {
                run_id: run.to_string(),
                node_run_id: target.id.to_string(),
            };
            let recorded = store.attempt(&selected).unwrap().configuration;
            let (field, value) = if node == "iter" {
                ("/iterationConfig/errorStrategy", "continue")
            } else {
                ("/agentConfig/prompt", "replayed")
            };
            let request = serde_json::from_value(json!({
                "runId": run.as_ref(),
                "nodeRunId": target.id.as_ref(),
                "baseRevision": 0,
                "patch": [{"op":"replace", "path":field, "value":value}]
            }))
            .unwrap();
            let preview = store.preview(&request, strategy::plan).unwrap();
            assert!(preview.impact.stop.is_empty());
            store
                .claim(&CommitWorkflowDebugRequest {
                    run_id: run.to_string(),
                    request_id: "first".into(),
                    preview_id: preview.preview_id,
                })
                .unwrap();
            drop((engine, store, legacy));
            drop(open_at(&dir, "0030"));
            let resumed = open_at(&dir, resume_at);
            let store = WorkflowDebugStore::new(resumed.clone());
            store
                .recover_stopping(run.as_ref(), 60, |tx, preview| {
                    strategy::settle(tx, run.as_ref(), 60, preview)
                })
                .unwrap();
            assert_eq!(
                store
                    .history(run.as_ref())
                    .unwrap()
                    .last()
                    .unwrap()
                    .operation
                    .phase,
                WorkflowDebugPhase::Applied { revision: 3 }
            );
            assert_eq!(
                SqliteWorkflowRunRepository::new(resumed.clone())
                    .find_run(&run)
                    .unwrap()
                    .unwrap()
                    .status,
                WorkflowRunStatus::Running
            );
            assert_eq!(store.attempt(&selected).unwrap().configuration, recorded);
            assert!(!node_runs(&resumed, &run).iter().any(|r| r.id == target.id));
            assert!(store.dispatch_fence(run.as_ref()).unwrap().is_none());
        }
    });
}

/// The waiting retry needs its own input source, and the completed prefix remains selectable.
#[test]
fn intermediate_foreach_retry_preserves_the_input_source_and_selectable_prefix() {
    run_test(async {
        let (dir, run, gate) = archived_run(&["one", "two"]);
        drop(open_at(&dir, "0025"));
        let legacy = open_at(&dir, "0028");
        let store = WorkflowDebugStore::new(legacy.clone());
        let repository = SqliteWorkflowRunEngineRepository::new(legacy.clone());
        let executor = RecordingExecutor::default();
        let engine = WorkflowRunEngine::new(
            repository.clone(),
            executor.clone(),
            UuidWorkflowNodeRunIdGenerator::new(),
            SystemClock,
        );
        engine
            .complete_node(
                &run,
                &gate,
                Some("gate".into()),
                /*structured_output*/ None,
                /*stop_reason*/ None,
                vec![],
            )
            .unwrap();

        let record_member = || {
            let member = executor
                .records()
                .into_iter()
                .rfind(|record| record.node_id == "member")
                .unwrap();
            assert!(
                store
                    .record_agent_dispatch(
                        run.as_ref(),
                        &member.node_run_id,
                        &json!({"variablePool":member.variable_pool}),
                    )
                    .unwrap()
            );
            WorkflowNodeRunId::new(member.node_run_id)
        };
        let prefix = record_member();
        engine
            .complete_node(
                &run,
                &prefix,
                Some("kept result".into()),
                /*structured_output*/ None,
                /*stop_reason*/ None,
                vec![],
            )
            .unwrap();
        let source = record_member();
        let waiting = WorkflowNodeRunId::new("waiting");
        assert_eq!(
            repository
                .schedule_node_retry(
                    &source,
                    &NodeFailure::new(NodeFailureKind::Session, "retry second item"),
                    &NodeRetryToSchedule {
                        node_run_id: waiting.clone(),
                        retry: 1,
                        max_retries: 1,
                        delay_ms: 20,
                        due_at: 30,
                    },
                    /*now*/ 10,
                )
                .unwrap(),
            ScheduleNodeRetryResult::Scheduled
        );
        let preview_request = |node_run_id: &WorkflowNodeRunId, base_revision, prompt| {
            serde_json::from_value(json!({
                "runId": run.as_ref(),
                "nodeRunId": node_run_id.as_ref(),
                "baseRevision": base_revision,
                "patch": [{"op":"replace", "path":"/agentConfig/prompt", "value":prompt}]
            }))
            .unwrap()
        };
        let preview = store
            .preview(&preview_request(&waiting, 0, "retry edit"), strategy::plan)
            .unwrap();
        assert_ne!(waiting, source);
        assert_eq!(
            preview.input_source_node_run_id.as_deref(),
            Some(source.as_ref())
        );
        store
            .claim(&CommitWorkflowDebugRequest {
                run_id: run.to_string(),
                request_id: "edit-waiting".into(),
                preview_id: preview.preview_id,
            })
            .unwrap();
        drop((engine, repository, store, legacy));

        let resumed = open_at(&dir, "0030");
        let store = WorkflowDebugStore::new(resumed.clone());
        store
            .recover_stopping(run.as_ref(), /*now*/ 60, |tx, confirmed| {
                strategy::settle(tx, run.as_ref(), 60, confirmed)
            })
            .unwrap();
        assert_eq!(
            store.history(run.as_ref()).unwrap()[1].operation.phase,
            WorkflowDebugPhase::Applied { revision: 3 }
        );
        let first = node_runs(&resumed, &run)
            .into_iter()
            .find(|row| row.id == prefix)
            .unwrap();
        assert_eq!(first.status, WorkflowNodeStatus::Succeeded);
        let next = store
            .preview(&preview_request(&prefix, 3, "prefix edit"), strategy::plan)
            .unwrap();
        assert_eq!(
            (next.target.node_run_id.as_deref(), next.target.index),
            (Some(prefix.as_ref()), Some(0))
        );
    });
}
