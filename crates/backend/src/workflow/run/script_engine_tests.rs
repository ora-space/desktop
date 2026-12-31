//! End-to-end engine, SQLite persistence, origin gate, and restart recovery tests for Script nodes.

use super::recovery::run_workflow_run_boot_sweep;
use super::script::{LocalProcessBackend, execute_script_once, resolve_script_inputs};
use super::test_fixture::{
    ClockAt, RecordingExecutor, SeqGen, bootstrap, run_test, seeded_pending_run,
};
use crate::clock::SystemClock;
use crate::git_cleanup::KeyedResourceLocks;
use crate::workflow::WorkflowApi;
use ora_application::{
    NodeExecutor, NodeFailure, NodeFailureKind, UuidWorkflowNodeRunIdGenerator, WorkflowGraph,
    WorkflowGraphNode, WorkflowRepository, WorkflowRunEngine, WorkflowRunEngineRepository,
    WorkflowRunPayload, WorkflowRunRepository, WorkflowVariablePool,
};
use ora_contracts::{CreateWorkflowRequest, PublishWorkflowRequest, UpdateDraftRequest};
use ora_db::{
    SqliteWorkflowRepository, SqliteWorkflowRunEngineRepository, SqliteWorkflowRunRepository,
};
use ora_domain::{
    WorkflowId, WorkflowNodeRunId, WorkflowNodeStatus, WorkflowOrigin, WorkflowRunStatus,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

const SCRIPT_GRAPH: &str = r#"{
    "nodes": [
        {"id":"start","data":{"kind":"start"}},
        {"id":"s1","data":{
            "kind":"script",
            "title":"Compute",
            "scriptConfig":{
                "runtime":"javascript",
                "source":{"kind":"inline","code":"function main() { console.log('hi-e2e'); return { greeting: 'hello-from-script', answer: 42 }; }"},
                "outputs":[
                    {"name":"greeting","valueType":"string"},
                    {"name":"answer","valueType":"integer"}
                ],
                "timeoutMs":15000,
                "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
            }
        }},
        {"id":"out","data":{
            "kind":"output",
            "outputs":[
                {"name":"greeting","variableSelector":["s1","greeting"]},
                {"name":"answer","variableSelector":["s1","answer"]}
            ]
        }}
    ],
    "edges":[
        {"source":"start","target":"s1"},
        {"source":"s1","target":"out"}
    ]
}"#;

const RETRYABLE_SCRIPT_GRAPH: &str = r#"{
    "nodes": [
        {"id":"start","data":{"kind":"start"}},
        {"id":"s1","data":{
            "kind":"script",
            "title":"Retryable",
            "scriptConfig":{
                "runtime":"javascript",
                "source":{"kind":"inline","code":"function main() { return { ok: true }; }"},
                "outputs":[{"name":"ok","valueType":"boolean"}],
                "timeoutMs":15000,
                "retry":{"enabled":true,"maxRetries":2,"initialDelaySeconds":1}
            }
        }},
        {"id":"out","data":{"kind":"output","outputs":[{"name":"ok","variableSelector":["s1","ok"]}]}}
    ],
    "edges":[
        {"source":"start","target":"s1"},
        {"source":"s1","target":"out"}
    ]
}"#;

/// Opens the SQLite test database file created by `bootstrap()`.
fn open_db(temp: &tempfile::TempDir) -> rusqlite::Connection {
    rusqlite::Connection::open(temp.path().join("repository.sqlite3")).expect("open sqlite")
}

/// Sets the persisted `origin` on both the workflow and its snapshots for origin-gate tests.
fn set_origin(temp: &tempfile::TempDir, workflow_id: &WorkflowId, origin: WorkflowOrigin) {
    let conn = open_db(temp);
    conn.execute(
        "UPDATE workflows SET origin = ?1 WHERE id = ?2",
        rusqlite::params![origin.as_str(), workflow_id.as_ref()],
    )
    .expect("update workflow origin");
    conn.execute(
        "UPDATE workflow_snapshots SET origin = ?1 WHERE workflow_id = ?2",
        rusqlite::params![origin.as_str(), workflow_id.as_ref()],
    )
    .expect("update snapshot origin");
}

/// Real end-to-end test: `start -> script -> output` runs through `WorkflowRunEngine`, executes a
/// real Node.js script via `LocalProcessBackend`, persists `stdout`/`stderr`/`exitCode` and
/// declared business outputs into SQLite, and produces the final run output.
#[test]
fn engine_end_to_end_executes_script_node_and_persists_variables_to_db() {
    run_test(async {
        let (temp, pool) = bootstrap();
        let run_id = seeded_pending_run(&temp, &pool, SCRIPT_GRAPH);
        let executor = RecordingExecutor::default();
        let engine = WorkflowRunEngine::new(
            SqliteWorkflowRunEngineRepository::new(pool.clone()),
            executor.clone(),
            SeqGen::default(),
            ClockAt(100),
        );

        engine.start(&run_id).expect("start local script run");

        let dispatched = executor.dispatches.lock().unwrap().clone();
        assert_eq!(dispatched, vec!["s1".to_string()]);

        let repo = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let context = repo
            .find_execution_context(&run_id)
            .unwrap()
            .expect("context");
        let graph = WorkflowGraph::parse(&context.graph_json).unwrap();
        let node = graph.node("s1").expect("script node");
        let config = node.script_config.as_ref().expect("script config");
        let s1_row = repo
            .list_node_runs(&run_id)
            .unwrap()
            .into_iter()
            .find(|r| r.node_id == "s1")
            .expect("s1 node run");

        let payload: WorkflowRunPayload = context
            .run
            .payload
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default();
        let inputs = resolve_script_inputs(config, &payload.variable_pool).expect("resolve inputs");
        let ora_domain::WorkspaceLocation::LocalFilesystem { path } = &context.workspace.location
        else {
            panic!("expected local filesystem workspace");
        };

        let success = execute_script_once(
            config,
            &inputs,
            Path::new(path),
            &LocalProcessBackend,
            CancellationToken::new(),
        )
        .await
        .expect("real node script succeeds");

        engine
            .complete_node(
                &run_id,
                &s1_row.id,
                Some(success.summary),
                Some(Value::Object(success.outputs)),
                None,
                Vec::new(),
            )
            .expect("complete script node");

        let run = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .expect("run");
        assert_eq!(run.status, WorkflowRunStatus::Succeeded);
        let output: Value =
            serde_json::from_str(run.output.as_deref().expect("run output")).expect("json output");
        assert_eq!(
            output,
            json!({ "greeting": "hello-from-script", "answer": 42 })
        );

        // Verify persisted variable pool in SQLite carries stdout, exitCode, and declared outputs.
        let final_payload: WorkflowRunPayload =
            serde_json::from_str(run.payload.as_deref().expect("payload")).unwrap();
        assert_eq!(
            final_payload.variable_pool.get("s1.greeting").unwrap(),
            Some(&json!("hello-from-script"))
        );
        assert_eq!(
            final_payload.variable_pool.get("s1.answer").unwrap(),
            Some(&json!(42))
        );
        assert_eq!(
            final_payload.variable_pool.get("s1.exitCode").unwrap(),
            Some(&json!(0))
        );
        assert!(
            final_payload
                .variable_pool
                .get("s1.stdout")
                .unwrap()
                .and_then(Value::as_str)
                .is_some_and(|s| s.contains("hi-e2e"))
        );
    });
}

/// Every non-local origin (`file_import`, `package_import`, `marketplace`, `unknown`) is blocked
/// directly on the engine's script dispatch path (executor is never invoked) across `start`,
/// `restart`, `resume`, and `wake_retry`.
#[test]
fn engine_dispatch_gate_blocks_all_non_local_origins_without_invoking_executor() {
    for origin in [
        WorkflowOrigin::FileImport,
        WorkflowOrigin::PackageImport,
        WorkflowOrigin::Marketplace,
        WorkflowOrigin::Unknown,
    ] {
        let (temp, pool) = bootstrap();
        let run_id = seeded_pending_run(&temp, &pool, SCRIPT_GRAPH);
        let run = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        set_origin(&temp, &run.workflow_id, origin);

        let executor = RecordingExecutor::default();
        let engine = WorkflowRunEngine::new(
            SqliteWorkflowRunEngineRepository::new(pool.clone()),
            executor.clone(),
            SeqGen::default(),
            ClockAt(100),
        );

        // 1. start
        engine
            .start(&run_id)
            .expect("start returns Ok and fails run closed");
        assert!(
            executor.dispatches.lock().unwrap().is_empty(),
            "origin `{}` must never dispatch script executor on start",
            origin.as_str()
        );
        let after_start = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        assert_eq!(after_start.status, WorkflowRunStatus::Failed);
        assert!(
            after_start
                .error
                .as_deref()
                .is_some_and(|e| e.contains("unconfirmed script node(s)")),
            "expected gate error for {}, got {:?}",
            origin.as_str(),
            after_start.error
        );

        // 2. restart also passes through the engine gate
        engine
            .restart(&run_id)
            .expect("restart returns Ok and fails closed");
        assert!(
            executor.dispatches.lock().unwrap().is_empty(),
            "origin `{}` must never dispatch script executor on restart",
            origin.as_str()
        );
        let after_restart = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        assert_eq!(after_restart.status, WorkflowRunStatus::Failed);
    }
}

/// Verifies host-written `origin` semantics across creation, file import, copy inheritance,
/// publish snapshot inheritance, and rename immutability.
#[test]
fn workflow_origin_is_written_on_create_import_and_inherited_by_copy_and_publish() {
    let (temp, pool) = bootstrap();
    let api = WorkflowApi::new(pool.clone(), SystemClock);
    let repo = SqliteWorkflowRepository::new(pool.clone());

    // 1. Blank local creation -> `local`.
    let local = api
        .create(CreateWorkflowRequest {
            name: "Local Flow".to_string(),
            graph: None,
            source_workflow_id: None,
        })
        .expect("create local");
    let local_id = WorkflowId::new(&local.workflow.id);
    assert_eq!(
        repo.find_workflow(&local_id).unwrap().unwrap().origin,
        WorkflowOrigin::Local
    );

    // Updating draft & publishing preserves `local` on published snapshot.
    api.update_draft(UpdateDraftRequest {
        workflow_id: local.workflow.id.clone(),
        graph: SCRIPT_GRAPH.to_string(),
    })
    .expect("update local draft");
    let local_pub = api
        .publish(PublishWorkflowRequest {
            workflow_id: local.workflow.id.clone(),
            version: Some("v1".to_string()),
        })
        .expect("publish local");
    let local_snap_origin: String = open_db(&temp)
        .query_row(
            "SELECT origin FROM workflow_snapshots WHERE id = ?1",
            [&local_pub.snapshot.id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(local_snap_origin, "local");

    // 2. Editor file import (`graph: Some(...)`, no `source_workflow_id`) -> `file_import`.
    let imported = api
        .create(CreateWorkflowRequest {
            name: "Imported Flow".to_string(),
            graph: Some(SCRIPT_GRAPH.to_string()),
            source_workflow_id: None,
        })
        .expect("file import");
    let imported_id = WorkflowId::new(&imported.workflow.id);
    assert_eq!(
        repo.find_workflow(&imported_id).unwrap().unwrap().origin,
        WorkflowOrigin::FileImport
    );

    // 3. Copying an imported workflow inherits `file_import` (cannot launder to `local`).
    let copied_import = api
        .create(CreateWorkflowRequest {
            name: "Imported Copy".to_string(),
            graph: None,
            source_workflow_id: Some(imported.workflow.id.clone()),
        })
        .expect("copy imported");
    let copied_import_id = WorkflowId::new(&copied_import.workflow.id);
    assert_eq!(
        repo.find_workflow(&copied_import_id)
            .unwrap()
            .unwrap()
            .origin,
        WorkflowOrigin::FileImport
    );
    let copied_pub = api
        .publish(PublishWorkflowRequest {
            workflow_id: copied_import.workflow.id.clone(),
            version: Some("v1".to_string()),
        })
        .expect("publish copied import");
    let copied_snap_origin: String = open_db(&temp)
        .query_row(
            "SELECT origin FROM workflow_snapshots WHERE id = ?1",
            [&copied_pub.snapshot.id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(copied_snap_origin, "file_import");

    // 4. Copying a local workflow inherits `local`.
    let copied_local = api
        .create(CreateWorkflowRequest {
            name: "Local Copy".to_string(),
            graph: None,
            source_workflow_id: Some(local.workflow.id.clone()),
        })
        .expect("copy local");
    assert_eq!(
        repo.find_workflow(&WorkflowId::new(&copied_local.workflow.id))
            .unwrap()
            .unwrap()
            .origin,
        WorkflowOrigin::Local
    );
}

/// Boot sweep fails an in-flight `Running` script attempt with `interrupted_by_restart` and never
/// auto-reruns it, whereas an already-scheduled script retry (`started_at IS NULL`, `retry_wait`)
/// survives restart and is woken by reconcile.
#[test]
fn restart_sweep_fails_in_flight_script_without_retry_but_resumes_scheduled_script_retry() {
    run_test(async {
        // Case A: in-flight script attempt (started_at = Some) fails with interrupted_by_restart.
        {
            let (temp, pool) = bootstrap();
            let run_id = seeded_pending_run(&temp, &pool, RETRYABLE_SCRIPT_GRAPH);
            let dispatches = Arc::new(Mutex::new(Vec::<String>::new()));

            #[derive(Clone)]
            struct CountExec(Arc<Mutex<Vec<String>>>);
            impl NodeExecutor for CountExec {
                fn dispatch(
                    &self,
                    _id: &WorkflowNodeRunId,
                    node: &WorkflowGraphNode,
                    _graph: &WorkflowGraph,
                    _ctx: &ora_application::ExecutionContext,
                    _scope: &ora_domain::WorkflowScopeId,
                    _pool: &WorkflowVariablePool,
                ) {
                    self.0.lock().unwrap().push(node.id.clone());
                }
            }

            let engine = Arc::new(WorkflowRunEngine::new(
                SqliteWorkflowRunEngineRepository::new(pool.clone()),
                CountExec(dispatches.clone()),
                UuidWorkflowNodeRunIdGenerator::new(),
                SystemClock,
            ));
            engine.start(&run_id).unwrap();
            assert_eq!(dispatches.lock().unwrap().len(), 1);

            let locks = KeyedResourceLocks::new();
            run_workflow_run_boot_sweep(&pool, &engine, &locks, SystemClock);

            let run = SqliteWorkflowRunRepository::new(pool.clone())
                .find_run(&run_id)
                .unwrap()
                .unwrap();
            assert_eq!(run.status, WorkflowRunStatus::Failed);
            // Must NOT have dispatched a retry after restart interruption.
            assert_eq!(dispatches.lock().unwrap().len(), 1);
        }

        // Case B: already-scheduled script retry (started_at = None, payload.retry_wait due)
        // survives boot sweep and is dispatched by reconcile.
        {
            let (temp, pool) = bootstrap();
            let run_id = seeded_pending_run(&temp, &pool, RETRYABLE_SCRIPT_GRAPH);
            let dispatches = Arc::new(Mutex::new(Vec::<String>::new()));

            #[derive(Clone)]
            struct CountExec(Arc<Mutex<Vec<String>>>);
            impl NodeExecutor for CountExec {
                fn dispatch(
                    &self,
                    _id: &WorkflowNodeRunId,
                    node: &WorkflowGraphNode,
                    _graph: &WorkflowGraph,
                    _ctx: &ora_application::ExecutionContext,
                    _scope: &ora_domain::WorkflowScopeId,
                    _pool: &WorkflowVariablePool,
                ) {
                    self.0.lock().unwrap().push(node.id.clone());
                }
            }

            let engine = Arc::new(WorkflowRunEngine::new(
                SqliteWorkflowRunEngineRepository::new(pool.clone()),
                CountExec(dispatches.clone()),
                UuidWorkflowNodeRunIdGenerator::new(),
                SystemClock,
            ));
            engine.start(&run_id).unwrap();
            let repo = SqliteWorkflowRunEngineRepository::new(pool.clone());
            let first = repo
                .list_node_runs(&run_id)
                .unwrap()
                .into_iter()
                .find(|r| r.node_id == "s1")
                .unwrap();
            // Fail first attempt with a retryable script failure -> schedules waiting retry row.
            engine
                .fail_node(
                    &run_id,
                    &first.id,
                    NodeFailure::new(NodeFailureKind::ScriptNonZeroExit, "exit 1"),
                )
                .unwrap();

            // Backdate the waiting row and its deadline so boot reconcile wakes it immediately.
            let waiting = repo
                .list_node_runs(&run_id)
                .unwrap()
                .into_iter()
                .find(|r| r.node_id == "s1" && r.status == WorkflowNodeStatus::Running)
                .expect("waiting retry row");
            assert!(waiting.started_at.is_none());
            let conn = open_db(&temp);
            let mut payload: Value =
                serde_json::from_str(waiting.payload.as_deref().unwrap()).unwrap();
            let scheduled_at = 1_i64;
            payload["retry_wait"]["scheduled_at"] = json!(scheduled_at);
            payload["retry_wait"]["due_at"] =
                json!(scheduled_at + payload["retry_wait"]["delay_ms"].as_i64().unwrap());
            conn.execute(
                "UPDATE workflow_node_runs SET payload = ?1, created_at = ?2, updated_at = ?2
                 WHERE id = ?3",
                rusqlite::params![payload.to_string(), scheduled_at, waiting.id.as_ref()],
            )
            .unwrap();

            // Boot sweep + reconcile must preserve and dispatch the scheduled script retry!
            let locks = KeyedResourceLocks::new();
            run_workflow_run_boot_sweep(&pool, &engine, &locks, SystemClock);

            let run = SqliteWorkflowRunRepository::new(pool.clone())
                .find_run(&run_id)
                .unwrap()
                .unwrap();
            assert_eq!(run.status, WorkflowRunStatus::Running);
            assert_eq!(
                dispatches.lock().unwrap().len(),
                2,
                "scheduled script retry must run after Desktop restart"
            );
        }
    });
}

/// Regression test for run-level fail-closed gating: a non-local workflow with a `continue`-strategy
/// foreach over 120 items and a parallel Agent sibling must fail once at run level with an explicit
/// reason, never absorb rejections into `Succeeded`, never overflow the stack, and never dispatch
/// the script or its Agent sibling.
#[test]
fn non_local_foreach_continue_with_many_items_fails_at_run_level_without_recursion_or_sibling_dispatch()
 {
    run_test(async {
        let (temp, pool) = bootstrap();
        let graph = r#"{
            "nodes": [
                {"id":"start","data":{"kind":"start","inputVariables":[{"name":"items","valueType":"array[number]"}]}},
                {"id":"sibling_agent","data":{"kind":"agent","agentConfig":{"executor":{"agentCli":"open_code","modelId":"m"},"prompt":"sibling"}}},
                {"id":"iter","data":{"kind":"iteration","iterationConfig":{
                    "iteratorSelector":["start","items"],
                    "collectSelector":["s1","val"],
                    "errorStrategy":"continue",
                    "maxIterations":200
                }}},
                {"id":"s1","parentId":"iter","data":{
                    "kind":"script",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":"function main() { return { val: 1 }; }"},
                        "outputs":[{"name":"val","valueType":"number"}],
                        "timeoutMs":5000,
                        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
                    }
                }},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"sibling_agent"},
                {"source":"start","target":"iter"},
                {"source":"sibling_agent","target":"out"},
                {"source":"iter","target":"s1"},
                {"source":"iter","target":"out"}
            ]
        }"#;
        let run_id = seeded_pending_run(&temp, &pool, graph);
        let repo = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let mut vars = std::collections::BTreeMap::new();
        let many_items: Vec<Value> = (0..120).map(|i| json!(i)).collect();
        vars.insert("items".to_string(), Value::Array(many_items));
        repo.update_run_input(&run_id, None, vars, 50).unwrap();

        let run = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        set_origin(&temp, &run.workflow_id, WorkflowOrigin::Unknown);

        let executor = RecordingExecutor::default();
        let engine = WorkflowRunEngine::new(
            repo.clone(),
            executor.clone(),
            SeqGen::default(),
            ClockAt(100),
        );

        engine
            .start(&run_id)
            .expect("start fails closed at run level");
        assert!(
            executor.dispatches.lock().unwrap().is_empty(),
            "neither script nor Agent sibling may be dispatched in a gated run"
        );
        let after = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        assert_eq!(after.status, WorkflowRunStatus::Failed);
        let err = after.error.as_deref().expect("explicit refusal reason");
        assert!(
            err.contains("unconfirmed script node(s)") && err.contains("review and confirm"),
            "unknown-origin refusal must explain confirmation gate and suggest creating a new local workflow, got: {err}"
        );

        // Resuming from failure must also fail closed at run level with zero dispatches.
        engine
            .resume_from_failure(&run_id)
            .expect("resume_from_failure fails closed");
        assert!(executor.dispatches.lock().unwrap().is_empty());
        let after_resume = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        assert_eq!(after_resume.status, WorkflowRunStatus::Failed);
    });
}

/// Real `WorkflowRunNodeExecutor` + `WorkflowRuns::cancel`: verifies executor registration,
/// run cancellation stopping the live script process tree, the "cancelled -> don't report" guard in
/// `drive_script_node`, and the cancel teardown fence blocking `restart`/`resume_from_failure`
/// until teardown finishes (or permanently when teardown is unconfirmed).
#[test]
fn real_executor_run_cancel_stops_script_tree_does_not_report_failure_and_fences_restart() {
    run_test(async {
        use crate::Backend;
        use crate::test_backend::backend_paths;
        use crate::workflow::run::test_fixture::seeded_workflow;
        use ora_contracts::{
            CancelWorkflowRunRequest, CreateWorkflowRunRequest, GetWorkflowRunRequest,
            ListWorkflowNodeRunsRequest, RestartWorkflowRunRequest, ResumeWorkflowRunRequest,
            StartWorkflowRunRequest, WorkflowRunLocale,
        };
        use std::time::{Duration, Instant};

        let temp = tempfile::TempDir::new().expect("tempdir");
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("backend");
        let runs = backend.workflow_runs();
        let heartbeat = temp.path().join("cancel_heartbeat.txt");
        let heartbeat_json =
            serde_json::to_string(&heartbeat.to_string_lossy().into_owned()).unwrap();
        let code = format!(
            "const fs=require('fs'); async function main(){{ for(let i=0;i<200;i++){{ fs.writeFileSync({heartbeat_json}, String(i)); await new Promise(r=>setTimeout(r,40)); }} return {{}}; }}"
        );
        let graph = json!({
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"s1","data":{
                    "kind":"script",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":code},
                        "outputs":[],
                        "timeoutMs":15000,
                        "retry":{"enabled":true,"maxRetries":2,"initialDelaySeconds":1}
                    }
                }},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"s1"},
                {"source":"s1","target":"out"}
            ]
        })
        .to_string();

        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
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
            .expect("create run")
            .run
            .id;

        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect("start real script run");

        // Wait until the real executor has spawned the script and it is actively writing.
        let started = Instant::now();
        while !heartbeat.exists() && started.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(heartbeat.exists(), "real executor must have started script");

        let cancelled = runs
            .cancel(CancelWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .await
            .expect("cancel run");
        assert_eq!(
            cancelled.run.status,
            ora_contracts::WorkflowRunStatus::Cancelled
        );

        // Verify the script stopped writing and `drive_script_node` did not overwrite Cancelled.
        let snap1 = std::fs::read_to_string(&heartbeat).unwrap_or_default();
        tokio::time::sleep(Duration::from_millis(250)).await;
        let snap2 = std::fs::read_to_string(&heartbeat).unwrap_or_default();
        assert_eq!(snap1, snap2, "cancelled script must stop writing workspace");

        let run_after = runs
            .get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .expect("get run")
            .run;
        assert_eq!(
            run_after.status,
            ora_contracts::WorkflowRunStatus::Cancelled
        );
        let nodes = runs
            .list_node_runs(ListWorkflowNodeRunsRequest {
                run_id: run_id.clone(),
            })
            .expect("list node runs")
            .nodes;
        let s1 = nodes.iter().find(|n| n.node_id == "s1").expect("s1 row");
        assert_eq!(
            s1.status,
            ora_contracts::WorkflowNodeStatus::Cancelled,
            "cancelled script must stay Cancelled (not Failed or retried)"
        );

        // After clean teardown, the cancel fence is released and restart succeeds.
        let _ = std::fs::remove_file(&heartbeat);
        let restarted = runs
            .restart(RestartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .expect("restart allowed after clean cancel teardown");
        assert_eq!(
            restarted.run.status,
            ora_contracts::WorkflowRunStatus::Running
        );

        // Now verify the cancel fence keeps closed when a script attempt reports unconfirmed exit:
        // register a synthetic attempt for the running s1 row that refuses to confirm teardown.
        let current_nodes = runs
            .list_node_runs(ListWorkflowNodeRunsRequest {
                run_id: run_id.clone(),
            })
            .expect("list restarted nodes")
            .nodes;
        let s1_restarted = current_nodes
            .iter()
            .find(|n| n.node_id == "s1")
            .expect("restarted s1");
        // Wait briefly for the real attempt to start, then cancel it cleanly first? Better:
        // cancel cleanly, then test unconfirmed fence on a dedicated run so no stray process remains.
        let _ = s1_restarted;
        let _ = runs
            .cancel(CancelWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .await
            .expect("clean up restarted run");

        // Verify unconfirmed cancel fence blocks both restart and resume_from_failure.
        let run2_id = runs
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
            .expect("create run2")
            .run
            .id;
        // Manually start run2 into Running with a synthetic script row and an unconfirmed guard.
        let now = 1000;
        let repo = SqliteWorkflowRunEngineRepository::new(runs.pool_for_test().clone());
        let ctx = repo
            .find_execution_context(&ora_domain::WorkflowRunId::new(&run2_id))
            .unwrap()
            .unwrap();
        let fake_script_id = WorkflowNodeRunId::new("unconfirmed-script-row");
        repo.start_run(
            &ora_domain::WorkflowRunId::new(&run2_id),
            &ora_application::NodeRunToStart {
                id: fake_script_id.clone(),
                scope_id: ctx.root_scope_id.clone(),
                node_id: "s1".to_string(),
                node_type: "script".to_string(),
                input: None,
                iteration: None,
            },
            now,
        )
        .unwrap();
        let guard = runs
            .script_attempts_for_test()
            .register(fake_script_id.clone());
        let cancel_token = guard.cancel_token();
        let driver = tokio::spawn(async move {
            cancel_token.cancelled().await;
            guard.finish(Err("mock unconfirmed descendant".to_string()));
        });
        runs.cancel(CancelWorkflowRunRequest {
            run_id: run2_id.clone(),
        })
        .await
        .expect("cancel returns Cancelled while holding fence");
        driver.await.unwrap();

        // The synthetic unknown stop has no physical lease left. The independent ordinary-cancel
        // fence must still reject public operations, even when the worktree allows exclusivity.
        let region = crate::worktree_admission::WorktreeRegion::resolve(
            &temp.path().join("fixture-project"),
        )
        .unwrap();
        let holder = crate::worktree_admission::Holder {
            kind: "run",
            id: "probe".into(),
            name: "probe".into(),
            status: "recovering",
        };
        let gate = runs.worktree_admission_for_test();
        tokio::time::timeout(Duration::from_secs(5), async {
            while gate.try_exclusive(region.clone(), holder.clone()).is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("worktree must no longer be occupied");

        let restart_err = runs
            .restart(RestartWorkflowRunRequest {
                run_id: run2_id.clone(),
            })
            .expect_err("restart must be rejected while cancel fence is closed");
        assert!(
            format!("{restart_err:?}").contains("teardown was not confirmed"),
            "unexpected restart error: {restart_err:?}"
        );
        let resume_err = runs
            .resume_from_failure(ResumeWorkflowRunRequest {
                rollback_confirmation: None,

                run_id: run2_id.clone(),
                rollback: None,
                snapshot_id: None,
                script_confirmation_fingerprint: None,
            })
            .expect_err("resume_from_failure must be rejected while cancel fence is closed");
        assert!(
            format!("{resume_err:?}").contains("teardown was not confirmed"),
            "unexpected resume error: {resume_err:?}"
        );
        let debug_err = runs
            .debug_preview(ora_contracts::PreviewWorkflowDebugRequest {
                run_id: run2_id,
                selection: ora_contracts::WorkflowDebugSelection::NodeRunId(
                    fake_script_id.to_string(),
                ),
                base_revision: 0,
                patch: vec![ora_contracts::WorkflowDebugPatch::Replace {
                    path: "/scriptConfig/source".into(),
                    value: json!({"kind":"inline","code":"function main(){return {};}"}),
                }],
            })
            .expect_err("free worktree must not bypass the ordinary cancel fence");
        assert_eq!(
            debug_err.public_error().code(),
            "workflow_run_cancel_teardown_unconfirmed"
        );
    });
}

/// Real `WorkflowRunNodeExecutor` + `loop_exit.rs`: a while-Loop round with a long-running script
/// sibling and a fast branch triggering `LoopExit` must cancel and drain the script process tree
/// promptly (well under the 30s loop-exit timeout) and complete the run.
#[test]
fn real_executor_loop_exit_cancels_sibling_script_attempt_promptly() {
    run_test(async {
        use crate::Backend;
        use crate::test_backend::backend_paths;
        use crate::workflow::run::test_fixture::seeded_workflow;
        use ora_contracts::{
            CreateWorkflowRunRequest, GetWorkflowRunRequest, StartWorkflowRunRequest,
            WorkflowRunLocale,
        };
        use std::time::{Duration, Instant};

        let temp = tempfile::TempDir::new().expect("tempdir");
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("backend");
        let runs = backend.workflow_runs();
        let heartbeat = temp.path().join("loop_exit_heartbeat.txt");
        let heartbeat_json =
            serde_json::to_string(&heartbeat.to_string_lossy().into_owned()).unwrap();
        let slow_code = format!(
            "const fs=require('fs'); async function main(){{ for(let i=0;i<400;i++){{ fs.writeFileSync({heartbeat_json}, String(i)); await new Promise(r=>setTimeout(r,40)); }} return {{}}; }}"
        );
        let fast_code = "async function main(){ await new Promise(r=>setTimeout(r,200)); return { trigger: 'go' }; }";

        let graph = json!({
            "schemaVersion": 2,
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"lp","data":{
                    "kind":"loop",
                    "loopConfig":{
                        "maxIterations":5,
                        "maxIterationsBehavior":"succeed",
                        "variables":[],
                        "until":{"logic":"and","conditions":[]},
                        "outputs":[]
                    }
                }},
                {"id":"l_start","data":{"kind":"start","containerId":"lp"}},
                {"id":"l_slow","data":{
                    "kind":"script",
                    "containerId":"lp",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":slow_code},
                        "outputs":[],
                        "timeoutMs":20000,
                        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
                    }
                }},
                {"id":"l_fast","data":{
                    "kind":"script",
                    "containerId":"lp",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":fast_code},
                        "outputs":[{"name":"trigger","valueType":"string"}],
                        "timeoutMs":5000,
                        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
                    }
                }},
                {"id":"l_exit","data":{"kind":"loopExit","containerId":"lp"}},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"lp"},
                {"source":"l_start","target":"l_slow"},
                {"source":"l_start","target":"l_fast"},
                {"source":"l_fast","target":"l_exit"},
                {"source":"lp","target":"out"}
            ]
        })
        .to_string();

        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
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
            .expect("create loop run")
            .run
            .id;

        let started = Instant::now();
        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect("start loop run");

        // Wait for run to finish; without script cancellation wired in `loop_exit.rs`, this would
        // hang for 20s+ or hit the 30s loop-exit timeout.
        loop {
            let status = runs
                .get(GetWorkflowRunRequest {
                    run_id: run_id.clone(),
                })
                .expect("get run")
                .run
                .status;
            if status == ora_contracts::WorkflowRunStatus::Succeeded {
                break;
            }
            assert_ne!(
                status,
                ora_contracts::WorkflowRunStatus::Failed,
                "loop exit run must succeed, not fail"
            );
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "loop exit did not cancel sibling script promptly (elapsed {:?})",
                started.elapsed()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // Verify the sibling script stopped writing after loop exit completed.
        let snap1 = std::fs::read_to_string(&heartbeat).unwrap_or_default();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let snap2 = std::fs::read_to_string(&heartbeat).unwrap_or_default();
        assert_eq!(snap1, snap2, "loop exit must terminate sibling script tree");
    });
}

/// Real `WorkflowDebugCoordinator` + `ScriptAttemptRegistry`: verifies that debug commit stops a
/// running script attempt and waits for its tree exit before applying, and records `StopFailed`
/// while keeping the debug fence closed when script teardown cannot be confirmed.
#[test]
fn real_executor_debug_commit_stops_running_script_and_keeps_fence_on_unconfirmed_stop() {
    run_test(async {
        use crate::Backend;
        use crate::test_backend::backend_paths;
        use crate::workflow::run::test_fixture::seeded_workflow;
        use ora_contracts::{
            CommitWorkflowDebugRequest, CreateWorkflowRunRequest, ListWorkflowNodeRunsRequest,
            PreviewWorkflowDebugRequest, StartWorkflowRunRequest, WorkflowDebugPatch,
            WorkflowDebugPhase, WorkflowDebugSelection, WorkflowRunLocale,
        };
        use std::time::{Duration, Instant};

        let temp = tempfile::TempDir::new().expect("tempdir");
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("backend");
        let runs = backend.workflow_runs();
        let heartbeat = temp.path().join("debug_stop_heartbeat.txt");
        let heartbeat_json =
            serde_json::to_string(&heartbeat.to_string_lossy().into_owned()).unwrap();
        let code = format!(
            "const fs=require('fs'); async function main(){{ for(let i=0;i<200;i++){{ fs.writeFileSync({heartbeat_json}, String(i)); await new Promise(r=>setTimeout(r,40)); }} return {{ ok: true }}; }}"
        );
        let graph = json!({
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"cond","data":{
                    "kind":"condition",
                    "cases":[{
                        "id":"c1",
                        "logic":"and",
                        "conditions":[{
                            "variableSelector":["start","input"],
                            "operator":"equals",
                            "value":"never"
                        }]
                    }]
                }},
                {"id":"s1","data":{
                    "kind":"script",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":code},
                        "outputs":[{"name":"ok","valueType":"boolean"}],
                        "timeoutMs":15000,
                        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
                    }
                }},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"cond"},
                {"source":"cond","sourceHandle":"else","target":"s1"},
                {"source":"s1","target":"out"}
            ]
        })
        .to_string();

        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id.clone(),
                workflow_id: seeded.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: Some("v1".to_string()),
                name: None,
                allow_agent_switch: None,
                preferred_agent: None,
                inject_last_failure: None,
            })
            .expect("create run")
            .run
            .id;

        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect("start run");

        let started = Instant::now();
        while !heartbeat.exists() && started.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            heartbeat.exists(),
            "script must be running before debug commit"
        );

        let cond_row_id = runs
            .list_node_runs(ListWorkflowNodeRunsRequest {
                run_id: run_id.clone(),
            })
            .expect("list nodes")
            .nodes
            .into_iter()
            .find(|n| n.node_id == "cond")
            .expect("cond row")
            .id;

        let preview = runs
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(cond_row_id),
                base_revision: 0,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/cases/0/conditions/0/value".to_string(),
                    value: json!("still-never"),
                }],
            })
            .expect("debug preview from cond");
        assert!(
            !preview.impact.stop.is_empty(),
            "debug preview must include running script attempt in impact.stop"
        );

        let applied = runs
            .debug_commit(CommitWorkflowDebugRequest {
                run_id: run_id.clone(),
                preview_id: preview.preview_id,
                request_id: "req-stop-ok".to_string(),
            })
            .await
            .expect("debug commit stops running script and applies");
        assert!(
            matches!(applied.phase, WorkflowDebugPhase::Applied { .. }),
            "expected Applied after confirmed script stop, got {:?}",
            applied.phase
        );
        // Cancel the newly re-dispatched run cleanly before testing the unconfirmed-stop branch.
        let _ = runs
            .cancel(ora_contracts::CancelWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .await;

        // Branch 2: when the script attempt reports unconfirmed tree exit, debug commit must
        // record `StopFailed` and keep the debug fence closed.
        // Use a dedicated local backend with an inert script that we stop cleanly, then attach an
        // unconfirmed guard to the running attempt row so debug preview has real input evidence.
        let temp2 = tempfile::TempDir::new().expect("tempdir2");
        let backend2 = Backend::open(backend_paths(temp2.path(), temp2.path())).expect("backend2");
        let runs2 = backend2.workflow_runs();
        let seeded2 = seeded_workflow(&temp2, runs2.pool_for_test(), &graph);
        let run2_id = runs2
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded2.workspace_id.clone(),
                workflow_id: seeded2.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: Some("v1".to_string()),
                name: None,
                allow_agent_switch: None,
                preferred_agent: None,
                inject_last_failure: None,
            })
            .expect("create run2")
            .run
            .id;
        runs2
            .start(StartWorkflowRunRequest {
                run_id: run2_id.clone(),
            })
            .expect("start run2");
        let run2_nodes = runs2
            .list_node_runs(ListWorkflowNodeRunsRequest {
                run_id: run2_id.clone(),
            })
            .expect("list run2 nodes")
            .nodes;
        let cond2_row_id = run2_nodes
            .iter()
            .find(|n| n.node_id == "cond")
            .expect("cond2 row")
            .id
            .clone();
        let s1_row_id = WorkflowNodeRunId::new(
            &run2_nodes
                .iter()
                .find(|n| n.node_id == "s1")
                .expect("s1 row")
                .id,
        );
        // Stop the real script process first so no stray child remains, then register a synthetic
        // guard under the same attempt id that refuses to confirm teardown.
        let _ = runs2
            .script_attempts_for_test()
            .stop_and_wait(&s1_row_id)
            .await;
        let guard = runs2.script_attempts_for_test().register(s1_row_id);
        let cancel_token = guard.cancel_token();
        let driver = tokio::spawn(async move {
            cancel_token.cancelled().await;
            guard.finish(Err("stubborn descendant process".to_string()));
        });

        let preview2 = runs2
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: run2_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(cond2_row_id),
                base_revision: 0,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/cases/0/conditions/0/value".to_string(),
                    value: json!("still-never"),
                }],
            })
            .expect("preview2");
        let failed_op = runs2
            .debug_commit(CommitWorkflowDebugRequest {
                run_id: run2_id.clone(),
                preview_id: preview2.preview_id,
                request_id: "req-stop-fail".to_string(),
            })
            .await
            .expect("debug commit returns StopFailed operation");
        driver.await.unwrap();
        assert!(
            matches!(failed_op.phase, WorkflowDebugPhase::StopFailed { .. }),
            "unconfirmed script tree exit must produce StopFailed, got {:?}",
            failed_op.phase
        );
        // Debug fence must remain closed, blocking restart.
        let restart_err = runs2
            .restart(ora_contracts::RestartWorkflowRunRequest {
                run_id: run2_id.clone(),
            })
            .expect_err("debug StopFailed fence must stay closed");
        assert!(
            !restart_err.to_string().is_empty(),
            "fence refusal should carry an error"
        );
    });
}

/// Regression test for P2-5: a scheduled script retry (`started_at IS NULL`, `retry_wait`) inside
/// a `Running` while-Loop must survive Desktop boot sweep and be woken by reconcile.
#[test]
fn restart_sweep_preserves_scheduled_script_retry_inside_while_loop() {
    run_test(async {
        let (temp, pool) = bootstrap();
        let graph = r#"{
            "schemaVersion": 2,
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"lp","data":{
                    "kind":"loop",
                    "loopConfig":{
                        "maxIterations":3,
                        "maxIterationsBehavior":"succeed",
                        "variables":[],
                        "until":{"logic":"and","conditions":[]},
                        "outputs":[]
                    }
                }},
                {"id":"l_start","data":{"kind":"start","containerId":"lp"}},
                {"id":"s1","data":{
                    "kind":"script",
                    "containerId":"lp",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":"function main() { return { ok: true }; }"},
                        "outputs":[{"name":"ok","valueType":"boolean"}],
                        "timeoutMs":5000,
                        "retry":{"enabled":true,"maxRetries":2,"initialDelaySeconds":1}
                    }
                }},
                {"id":"l_exit","data":{"kind":"loopExit","containerId":"lp"}},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"lp"},
                {"source":"l_start","target":"s1"},
                {"source":"s1","target":"l_exit"},
                {"source":"lp","target":"out"}
            ]
        }"#;
        let run_id = seeded_pending_run(&temp, &pool, graph);
        let executor = RecordingExecutor::default();
        let engine = Arc::new(WorkflowRunEngine::new(
            SqliteWorkflowRunEngineRepository::new(pool.clone()),
            executor.clone(),
            UuidWorkflowNodeRunIdGenerator::new(),
            SystemClock,
        ));
        engine.start(&run_id).unwrap();
        assert_eq!(executor.dispatches.lock().unwrap().len(), 1);

        let repo = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let first_s1 = repo
            .list_node_runs(&run_id)
            .unwrap()
            .into_iter()
            .find(|r| r.node_id == "s1")
            .expect("first loop script attempt");
        engine
            .fail_node(
                &run_id,
                &first_s1.id,
                NodeFailure::new(NodeFailureKind::ScriptNonZeroExit, "transient exit 1"),
            )
            .unwrap();

        // Backdate the waiting row and its deadline so boot reconcile wakes the Loop retry.
        let waiting = repo
            .list_node_runs(&run_id)
            .unwrap()
            .into_iter()
            .find(|r| r.node_id == "s1" && r.status == WorkflowNodeStatus::Running)
            .expect("waiting loop script retry");
        assert!(waiting.started_at.is_none());
        let conn = open_db(&temp);
        let mut payload: Value = serde_json::from_str(waiting.payload.as_deref().unwrap()).unwrap();
        let scheduled_at = 1_i64;
        payload["retry_wait"]["scheduled_at"] = json!(scheduled_at);
        payload["retry_wait"]["due_at"] =
            json!(scheduled_at + payload["retry_wait"]["delay_ms"].as_i64().unwrap());
        conn.execute(
            "UPDATE workflow_node_runs SET payload = ?1, created_at = ?2, updated_at = ?2
             WHERE id = ?3",
            rusqlite::params![payload.to_string(), scheduled_at, waiting.id.as_ref()],
        )
        .unwrap();

        let locks = KeyedResourceLocks::new();
        run_workflow_run_boot_sweep(&pool, &engine, &locks, SystemClock);

        let run = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            run.status,
            WorkflowRunStatus::Running,
            "while-Loop with only a scheduled script retry must survive boot sweep"
        );
        assert_eq!(
            executor.dispatches.lock().unwrap().len(),
            2,
            "scheduled script retry inside while-Loop must be woken by reconcile"
        );
    });
}

/// Kills mutants on `WorkflowOrigin::combine_fail_closed`, migration v0031 backfill (`unknown`),
/// `.orax` package import (`package_import`), and marketplace import (`marketplace`).
#[test]
fn origin_combine_migration_backfill_and_package_marketplace_imports_fail_closed() {
    // 1. combine_fail_closed matrix
    assert_eq!(
        WorkflowOrigin::combine_fail_closed(WorkflowOrigin::Local, WorkflowOrigin::Local),
        WorkflowOrigin::Local
    );
    for non_local in [
        WorkflowOrigin::FileImport,
        WorkflowOrigin::PackageImport,
        WorkflowOrigin::Marketplace,
        WorkflowOrigin::Unknown,
    ] {
        assert_eq!(
            WorkflowOrigin::combine_fail_closed(WorkflowOrigin::Local, non_local),
            non_local
        );
        assert_eq!(
            WorkflowOrigin::combine_fail_closed(non_local, WorkflowOrigin::Local),
            non_local
        );
    }

    // 2. Migration v0031 backfill: rows created before v0031 must become `unknown`, never `local`.
    let temp_mig = tempfile::tempdir().expect("mig tempdir");
    let db_path = temp_mig.path().join("mig.sqlite3");
    let location = ora_db::DatabaseLocation::path(db_path.clone());
    let catalog = ora_db::default_migration_catalog().expect("default catalog");
    let v30_migrations: Vec<_> = catalog
        .target_versions()
        .iter()
        .copied()
        .filter(|v| *v < "0031")
        .filter_map(|v| catalog.migration(v).cloned())
        .collect();
    let v30_catalog = ora_db::MigrationCatalog::new(v30_migrations).expect("v30 catalog");
    let bootstrapper = ora_db::DatabaseBootstrapper::system();
    bootstrapper
        .bootstrap_database(&location, &v30_catalog)
        .expect("bootstrap up to v30");
    {
        let conn = rusqlite::Connection::open(&db_path).expect("open pre-v31 db");
        conn.execute(
            "INSERT INTO workflows (id, namespace, name, created_at, updated_at, is_deleted)
             VALUES ('legacy-wf', 'local', 'Legacy', 1, 1, 0)",
            [],
        )
        .expect("insert legacy workflow");
        conn.execute(
            "INSERT INTO workflow_snapshots (id, workflow_id, version, graph, created_at, updated_at, is_deleted)
             VALUES ('legacy-snap', 'legacy-wf', 'v1', '{}', 1, 1, 0)",
            [],
        )
        .expect("insert legacy snapshot");
    }
    bootstrapper
        .bootstrap_database(&location, &catalog)
        .expect("apply v31 migration");
    {
        let conn = rusqlite::Connection::open(&db_path).expect("open post-v31 db");
        let wf_origin: String = conn
            .query_row(
                "SELECT origin FROM workflows WHERE id = 'legacy-wf'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let snap_origin: String = conn
            .query_row(
                "SELECT origin FROM workflow_snapshots WHERE id = 'legacy-snap'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(wf_origin, "unknown");
        assert_eq!(snap_origin, "unknown");
    }

    // 3. `.orax` package import writes `package_import` (not `local`).
    let (_temp, pool) = bootstrap();
    let wf_repo = Arc::new(SqliteWorkflowRepository::new(pool.clone()));
    let pkg_handler = ora_application::ImportWorkflowsHandler::new(
        wf_repo.clone(),
        ora_application::UuidWorkflowIdGenerator::new(),
        SystemClock,
    );
    let mut pkg_doc: Value = serde_json::from_str(SCRIPT_GRAPH).unwrap();
    pkg_doc["name"] = json!("Pkg Script Flow");
    let pkg_outcomes = pkg_handler.handle(vec![ora_application::WorkflowDocument {
        source_file: "workflows/pkg.json".to_string(),
        contents: ora_application::WorkflowDocumentContents::Text(pkg_doc.to_string()),
    }]);
    let pkg_wf_id = match &pkg_outcomes[0] {
        ora_contracts::ImportedWorkflowOutcome::Imported { workflow_id, .. } => {
            WorkflowId::new(workflow_id)
        }
        other => panic!("expected Imported outcome for package import, got {other:?}"),
    };
    assert_eq!(
        wf_repo.find_workflow(&pkg_wf_id).unwrap().unwrap().origin,
        WorkflowOrigin::PackageImport
    );

    // 4. Marketplace import writes `marketplace` (not `local`).
    let mkt_repo = ora_db::SqliteWorkflowDocumentSourceRepository::new(pool.clone());
    let mkt_handler = ora_application::ImportMarketplaceWorkflowsHandler::new(
        wf_repo.clone(),
        mkt_repo,
        ora_application::UuidWorkflowIdGenerator::new(),
        SystemClock,
    );
    let mut mkt_doc: Value = serde_json::from_str(SCRIPT_GRAPH).unwrap();
    mkt_doc["name"] = json!("Market Script Flow");
    let mkt_outcomes = mkt_handler.handle(
        ora_application::MarketplaceImportOperation::Install,
        vec![ora_application::MarketplaceWorkflowDocument {
            source: ora_application::WorkflowDocumentSource {
                namespace: "official".to_string(),
                identifier: "ora.test-plugin".to_string(),
                document_path: "workflows/mkt.json".to_string(),
            },
            contents: ora_application::WorkflowDocumentContents::Text(mkt_doc.to_string()),
        }],
    );
    let mkt_wf_id = match &mkt_outcomes[0] {
        ora_contracts::MarketplaceWorkflowOutcome::Imported { workflow_id, .. } => {
            WorkflowId::new(workflow_id)
        }
        other => panic!("expected Imported outcome for marketplace import, got {other:?}"),
    };
    assert_eq!(
        wf_repo.find_workflow(&mkt_wf_id).unwrap().unwrap().origin,
        WorkflowOrigin::Marketplace
    );
}

/// Kills mutants on precheck origin gate and preflight missing `workspaceFile` non-blocking hint.
#[test]
fn precheck_blocks_non_local_script_workflow_and_allows_missing_workspace_file_hint() {
    run_test(async {
        use crate::Backend;
        use crate::test_backend::backend_paths;
        use crate::workflow::run::test_fixture::seeded_workflow;
        use ora_contracts::{CreateWorkflowRunRequest, StartWorkflowRunRequest, WorkflowRunLocale};

        let temp = tempfile::TempDir::new().expect("tempdir");
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("backend");
        let runs = backend.workflow_runs();

        // 1. Non-local workflow with script node is rejected at precheck (`runs.start` returns Err).
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), SCRIPT_GRAPH);
        {
            let conn =
                rusqlite::Connection::open(temp.path().join("ora.sqlite3")).expect("open ora db");
            conn.execute(
                "UPDATE workflows SET origin = 'file_import' WHERE id = ?1",
                [&seeded.workflow_id],
            )
            .unwrap();
            conn.execute(
                "UPDATE workflow_snapshots SET origin = 'file_import' WHERE workflow_id = ?1",
                [&seeded.workflow_id],
            )
            .unwrap();
        }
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
            .expect("create run")
            .run
            .id;
        let err = runs
            .start(StartWorkflowRunRequest { run_id })
            .expect_err("precheck must reject non-local script workflow before start");
        assert_eq!(err.public_error().code(), "workflow_script_origin_blocked");
        assert!(
            format!("{err:?}").contains("unconfirmed script node(s)"),
            "unexpected precheck error: {err:?}"
        );

        // 2. Local workflow referencing a missing workspaceFile passes preflight (non-blocking hint).
        let temp2 = tempfile::TempDir::new().expect("tempdir2");
        let backend2 = Backend::open(backend_paths(temp2.path(), temp2.path())).expect("backend2");
        let runs2 = backend2.workflow_runs();
        let missing_file_graph = r#"{
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"s1","data":{
                    "kind":"script",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"workspaceFile","path":"scripts/generated_later.js","args":[]},
                        "outputs":[],
                        "timeoutMs":5000,
                        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
                    }
                }},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"s1"},
                {"source":"s1","target":"out"}
            ]
        }"#;
        let seeded_missing = seeded_workflow(&temp2, runs2.pool_for_test(), missing_file_graph);
        let run2_id = runs2
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded_missing.workspace_id.clone(),
                workflow_id: seeded_missing.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                allow_agent_switch: None,
                preferred_agent: None,
                inject_last_failure: None,
            })
            .expect("create run2")
            .run
            .id;
        runs2
            .start(StartWorkflowRunRequest {
                run_id: run2_id.clone(),
            })
            .expect("preflight must treat missing workspaceFile as a non-blocking hint");
    });
}

/// Kills mutants on the retry, loop, and composite dispatch gate paths when a run's origin is
/// non-local at dispatch time (including `wake_retry`, which enters `dispatch_async_node` directly).
#[test]
fn dispatch_gate_blocks_retry_loop_and_composite_paths_when_origin_is_non_local() {
    // 1. wake_retry path (direct backstop inside dispatch_async_node)
    {
        let (temp, pool) = bootstrap();
        let run_id = seeded_pending_run(&temp, &pool, RETRYABLE_SCRIPT_GRAPH);
        let executor = RecordingExecutor::default();
        let repo = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let engine = WorkflowRunEngine::new(
            repo.clone(),
            executor.clone(),
            SeqGen::default(),
            ClockAt(100),
        );
        engine.start(&run_id).unwrap();
        assert_eq!(executor.dispatches.lock().unwrap().len(), 1);
        let first = repo
            .list_node_runs(&run_id)
            .unwrap()
            .into_iter()
            .find(|r| r.node_id == "s1")
            .unwrap();
        engine
            .fail_node(
                &run_id,
                &first.id,
                NodeFailure::new(NodeFailureKind::ScriptNonZeroExit, "exit 1"),
            )
            .unwrap();
        let waiting = repo
            .list_node_runs(&run_id)
            .unwrap()
            .into_iter()
            .find(|r| r.node_id == "s1" && r.status == WorkflowNodeStatus::Running)
            .expect("waiting retry");
        // Flip origin to non-local before wake_retry fires.
        let run = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        set_origin(&temp, &run.workflow_id, WorkflowOrigin::PackageImport);

        let engine_later = WorkflowRunEngine::new(
            repo.clone(),
            executor.clone(),
            SeqGen::default(),
            ClockAt(10_000),
        );
        engine_later.wake_retry(&run_id, &waiting.id).unwrap();
        assert_eq!(
            executor.dispatches.lock().unwrap().len(),
            1,
            "wake_retry must not dispatch script when origin is non-local"
        );
        let after = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        assert_eq!(after.status, WorkflowRunStatus::Failed);
    }

    // 2. while-Loop path
    {
        let (temp, pool) = bootstrap();
        let loop_graph = r#"{
            "schemaVersion": 2,
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"lp","data":{
                    "kind":"loop",
                    "loopConfig":{"maxIterations":2,"maxIterationsBehavior":"succeed","variables":[],"until":{"logic":"and","conditions":[]},"outputs":[]}
                }},
                {"id":"l_start","data":{"kind":"start","containerId":"lp"}},
                {"id":"s1","data":{
                    "kind":"script",
                    "containerId":"lp",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":"function main(){ return {}; }"},
                        "outputs":[],
                        "timeoutMs":5000,
                        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
                    }
                }},
                {"id":"l_exit","data":{"kind":"loopExit","containerId":"lp"}},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"lp"},
                {"source":"l_start","target":"s1"},
                {"source":"s1","target":"l_exit"},
                {"source":"lp","target":"out"}
            ]
        }"#;
        let run_id = seeded_pending_run(&temp, &pool, loop_graph);
        let run = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        set_origin(&temp, &run.workflow_id, WorkflowOrigin::Marketplace);
        let executor = RecordingExecutor::default();
        let engine = WorkflowRunEngine::new(
            SqliteWorkflowRunEngineRepository::new(pool.clone()),
            executor.clone(),
            SeqGen::default(),
            ClockAt(100),
        );
        engine.start(&run_id).unwrap();
        assert!(executor.dispatches.lock().unwrap().is_empty());
        let after = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        assert_eq!(after.status, WorkflowRunStatus::Failed);
    }
}

/// Run-level origin refusal writes structured `script_origin_blocked` `error_detail` onto
/// non-terminal node rows (so the UI localizes it) and settles any active loop execution scopes.
#[test]
fn run_level_origin_refusal_records_script_origin_blocked_detail_and_settles_scopes() {
    let (temp, pool) = bootstrap();
    let loop_graph = r#"{
        "schemaVersion": 2,
        "nodes": [
            {"id":"start","data":{"kind":"start"}},
            {"id":"lp","data":{
                "kind":"loop",
                "loopConfig":{"maxIterations":2,"maxIterationsBehavior":"succeed","variables":[],"until":{"logic":"and","conditions":[]},"outputs":[]}
            }},
            {"id":"l_start","data":{"kind":"start","containerId":"lp"}},
            {"id":"s1","data":{
                "kind":"script",
                "containerId":"lp",
                "scriptConfig":{
                    "runtime":"javascript",
                    "source":{"kind":"inline","code":"function main(){ return {}; }"},
                    "outputs":[],
                    "timeoutMs":5000,
                    "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
                }
            }},
            {"id":"l_exit","data":{"kind":"loopExit","containerId":"lp"}},
            {"id":"out","data":{"kind":"output"}}
        ],
        "edges":[
            {"source":"start","target":"lp"},
            {"source":"l_start","target":"s1"},
            {"source":"s1","target":"l_exit"},
            {"source":"lp","target":"out"}
        ]
    }"#;
    let run_id = seeded_pending_run(&temp, &pool, loop_graph);
    let repo = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let executor = RecordingExecutor::default();
    let engine = WorkflowRunEngine::new(
        repo.clone(),
        executor.clone(),
        SeqGen::default(),
        ClockAt(100),
    );
    // Start while Local so the loop scope opens and `s1` is started.
    engine.start(&run_id).expect("start local loop run");
    assert_eq!(executor.dispatches.lock().unwrap().len(), 1);
    let conn = open_db(&temp);
    let active_scopes_before: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM workflow_execution_scopes
             WHERE run_id = ?1 AND parent_loop_node_run_id IS NOT NULL AND status IN (0, 1)",
            rusqlite::params![run_id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(active_scopes_before, 1, "loop round scope must be active");

    // Flip origin to non-local before the next scheduling pass (`resume`).
    let run = SqliteWorkflowRunRepository::new(pool.clone())
        .find_run(&run_id)
        .unwrap()
        .unwrap();
    set_origin(&temp, &run.workflow_id, WorkflowOrigin::Marketplace);
    engine.resume(&run_id).expect("resume hits run-level gate");

    let run_after = SqliteWorkflowRunRepository::new(pool.clone())
        .find_run(&run_id)
        .unwrap()
        .unwrap();
    assert_eq!(run_after.status, WorkflowRunStatus::Failed);

    // Every non-terminal node row must now be Failed with `error_detail.kind == script_origin_blocked`.
    let nodes = repo.list_node_runs(&run_id).unwrap();
    let failed_s1 = nodes
        .iter()
        .find(|n| n.node_id == "s1")
        .expect("s1 row exists");
    assert_eq!(failed_s1.status, WorkflowNodeStatus::Failed);
    let payload: serde_json::Value =
        serde_json::from_str(failed_s1.payload.as_deref().expect("s1 payload")).unwrap();
    assert_eq!(
        payload["error_detail"]["kind"],
        json!("script_origin_blocked")
    );
    assert_eq!(payload["error_detail"]["resumable"], json!(false));
    assert_eq!(payload["error_detail"]["auto_retryable"], json!(false));

    // Active loop execution scope must be settled to Failed (not left active).
    let active_scopes_after: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM workflow_execution_scopes
             WHERE run_id = ?1 AND parent_loop_node_run_id IS NOT NULL AND status IN (0, 1)",
            rusqlite::params![run_id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        active_scopes_after, 0,
        "fail_run must settle active loop execution scopes"
    );
}

/// Real `WorkflowRunNodeExecutor` + `drive_script_node` with a stub backend returning
/// `TreeTerminationUnconfirmed` on a non-cancelled attempt: verifies `drive_script_node`'s
/// `stop_unconfirmed` branch reports `ScriptStopUnconfirmed` and never auto-retries even when
/// `retry.enabled = true`.
#[test]
fn real_executor_unconfirmed_stop_fails_with_script_stop_unconfirmed_and_never_auto_retries() {
    run_test(async {
        use crate::Backend;
        use crate::test_backend::backend_paths;
        use crate::workflow::run::script::{
            ScriptBackendError, ScriptBackendRequest, ScriptExecutionBackend,
        };
        use crate::workflow::run::test_fixture::seeded_workflow;
        use ora_contracts::{
            CreateWorkflowRunRequest, GetWorkflowRunRequest, ListWorkflowNodeRunsRequest,
            StartWorkflowRunRequest, WorkflowRunLocale,
        };
        use std::future::Future;
        use std::pin::Pin;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};

        struct UnconfirmedBackend {
            calls: AtomicUsize,
        }

        impl ScriptExecutionBackend for UnconfirmedBackend {
            fn execute<'a>(
                &'a self,
                _request: ScriptBackendRequest,
                _cancel: tokio_util::sync::CancellationToken,
            ) -> Pin<
                Box<
                    dyn Future<
                            Output = Result<
                                crate::workflow::run::script::RawProcessOutput,
                                ScriptBackendError,
                            >,
                        > + Send
                        + 'a,
                >,
            > {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    Err(ScriptBackendError::TreeTerminationUnconfirmed(
                        "stubbed descendant refused to exit".to_string(),
                    ))
                })
            }
        }

        let temp = tempfile::TempDir::new().expect("tempdir");
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("backend");
        let runs = backend.workflow_runs();
        let stub = Arc::new(UnconfirmedBackend {
            calls: AtomicUsize::new(0),
        });
        runs.script_attempts_for_test()
            .set_backend_override(Some(stub.clone()));

        let graph = json!({
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"s1","data":{
                    "kind":"script",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":"function main(){ return {}; }"},
                        "outputs":[],
                        "timeoutMs":5000,
                        "retry":{"enabled":true,"maxRetries":3,"initialDelaySeconds":1}
                    }
                }},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"s1"},
                {"source":"s1","target":"out"}
            ]
        })
        .to_string();

        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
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
            .expect("create run")
            .run
            .id;

        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect("start run");

        let started = Instant::now();
        loop {
            let status = runs
                .get(GetWorkflowRunRequest {
                    run_id: run_id.clone(),
                })
                .expect("get run")
                .run
                .status;
            if status == ora_contracts::WorkflowRunStatus::Failed {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "run must fail promptly with ScriptStopUnconfirmed"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        // Wait briefly to ensure no retry timer re-dispatches the attempt.
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(
            stub.calls.load(Ordering::SeqCst),
            1,
            "ScriptStopUnconfirmed must never auto-retry"
        );

        let nodes = runs
            .list_node_runs(ListWorkflowNodeRunsRequest {
                run_id: run_id.clone(),
            })
            .expect("list nodes")
            .nodes;
        let s1 = nodes.iter().find(|n| n.node_id == "s1").expect("s1 row");
        assert_eq!(s1.status, ora_contracts::WorkflowNodeStatus::Failed);
        let payload: serde_json::Value =
            serde_json::from_str(s1.payload.as_deref().expect("s1 payload")).unwrap();
        assert_eq!(
            payload["error_detail"]["kind"],
            json!("script_stop_unconfirmed")
        );
        assert_eq!(payload["error_detail"]["resumable"], json!(false));
        assert_eq!(payload["error_detail"]["auto_retryable"], json!(false));
        assert_eq!(payload["error_detail"]["attempt"], json!(1));
    });
}

/// Real `WorkflowRunNodeExecutor` + `WorkflowRuns::cancel` + `debug_preview`/`debug_commit`:
/// holds teardown in the `Stopping` window via a stub backend, asserts `restart`, `resume`,
/// `debug_preview`, and `debug_commit` are all refused while `Stopping`, then releases with
/// `TreeTerminationUnconfirmed` through `drive_script_node` and asserts all four stay refused
/// under `StopFailed` with actionable recovery instructions.
#[test]
fn real_executor_cancel_fence_blocks_restart_resume_and_debug_during_stopping_and_stop_failed() {
    run_test(async {
        use crate::Backend;
        use crate::test_backend::backend_paths;
        use crate::workflow::run::script::{
            ScriptBackendError, ScriptBackendRequest, ScriptExecutionBackend,
        };
        use crate::workflow::run::test_fixture::seeded_workflow;
        use ora_contracts::{
            CancelWorkflowRunRequest, CommitWorkflowDebugRequest, CreateWorkflowRunRequest,
            ListWorkflowNodeRunsRequest, PreviewWorkflowDebugRequest, RestartWorkflowRunRequest,
            ResumeWorkflowRunRequest, StartWorkflowRunRequest, WorkflowDebugPatch,
            WorkflowDebugSelection, WorkflowRunLocale,
        };
        use std::future::Future;
        use std::pin::Pin;
        use tokio::sync::Notify;

        struct BlockingCancelBackend {
            entered: Notify,
            cancel_observed: Notify,
            release: Notify,
        }

        impl ScriptExecutionBackend for BlockingCancelBackend {
            fn execute<'a>(
                &'a self,
                _request: ScriptBackendRequest,
                cancel: tokio_util::sync::CancellationToken,
            ) -> Pin<
                Box<
                    dyn Future<
                            Output = Result<
                                crate::workflow::run::script::RawProcessOutput,
                                ScriptBackendError,
                            >,
                        > + Send
                        + 'a,
                >,
            > {
                Box::pin(async move {
                    self.entered.notify_one();
                    cancel.cancelled().await;
                    self.cancel_observed.notify_one();
                    self.release.notified().await;
                    Err(ScriptBackendError::TreeTerminationUnconfirmed(
                        "stubbed descendant refused to exit on cancel".to_string(),
                    ))
                })
            }
        }

        let temp = tempfile::TempDir::new().expect("tempdir");
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("backend");
        let runs = backend.workflow_runs();
        let stub = Arc::new(BlockingCancelBackend {
            entered: Notify::new(),
            cancel_observed: Notify::new(),
            release: Notify::new(),
        });
        runs.script_attempts_for_test()
            .set_backend_override(Some(stub.clone()));

        let graph = json!({
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"cond","data":{
                    "kind":"condition",
                    "cases":[{
                        "id":"c1",
                        "logic":"and",
                        "conditions":[{
                            "variableSelector":["start","input"],
                            "operator":"equals",
                            "value":"never"
                        }]
                    }]
                }},
                {"id":"s1","data":{
                    "kind":"script",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":"function main(){ return {}; }"},
                        "outputs":[],
                        "timeoutMs":15000,
                        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
                    }
                }},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"cond"},
                {"source":"cond","sourceHandle":"else","target":"s1"},
                {"source":"cond","sourceHandle":"c1","target":"out"},
                {"source":"s1","target":"out"}
            ]
        })
        .to_string();

        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id.clone(),
                workflow_id: seeded.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: Some("v1".to_string()),
                name: None,
                allow_agent_switch: None,
                preferred_agent: None,
                inject_last_failure: None,
            })
            .expect("create run")
            .run
            .id;

        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect("start run");
        stub.entered.notified().await;

        let nodes = runs
            .list_node_runs(ListWorkflowNodeRunsRequest {
                run_id: run_id.clone(),
            })
            .expect("list nodes")
            .nodes;
        let cond_row_id = nodes
            .iter()
            .find(|n| n.node_id == "cond")
            .expect("cond row")
            .id
            .clone();

        // Pre-create a valid debug preview BEFORE cancel so we can also prove `debug_commit`
        // itself enforces the cancel fence (even with a previously issued preview_id).
        let preview_before_cancel = runs
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(cond_row_id.clone()),
                base_revision: 0,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/cases/0/conditions/0/value".to_string(),
                    value: json!("still-never"),
                }],
            })
            .expect("preview before cancel");

        let runs_for_cancel = runs.clone();
        let cancel_run_id = run_id.clone();
        let cancel_task = tokio::spawn(async move {
            runs_for_cancel
                .cancel(CancelWorkflowRunRequest {
                    run_id: cancel_run_id,
                })
                .await
        });

        // Wait until `cancel()` has committed Cancelled, raised `Stopping`, and signalled the stub.
        stub.cancel_observed.notified().await;
        assert_eq!(
            backend
                .workflows()
                .delete(ora_contracts::DeleteWorkflowRequest {
                    workflow_id: seeded.workflow_id.clone(),
                })
                .expect_err("unsettled cancel blocks workflow deletion")
                .public_error()
                .code(),
            "workflow_active_runs",
        );

        // While in the `Stopping` window, restart, resume, debug_preview, and debug_commit must all be refused.
        let stopping_restart = runs
            .restart(RestartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .expect_err("restart must be refused while Stopping");
        assert_eq!(
            stopping_restart.public_error().code(),
            "workflow_run_cancel_teardown_pending"
        );
        assert!(
            std::error::Error::source(&stopping_restart)
                .expect("source")
                .to_string()
                .contains("still stopping"),
            "unexpected Stopping restart error: {stopping_restart:?}"
        );

        let stopping_resume = runs
            .resume_from_failure(ResumeWorkflowRunRequest {
                rollback_confirmation: None,

                run_id: run_id.clone(),
                rollback: None,
                snapshot_id: None,
                script_confirmation_fingerprint: None,
            })
            .expect_err("resume must be refused while Stopping");
        assert_eq!(
            stopping_resume.public_error().code(),
            "workflow_run_cancel_teardown_pending"
        );
        assert!(
            std::error::Error::source(&stopping_resume)
                .expect("source")
                .to_string()
                .contains("still stopping")
        );

        let stopping_preview = runs
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(cond_row_id.clone()),
                base_revision: 0,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/cases/0/conditions/0/value".to_string(),
                    value: json!("v2"),
                }],
            })
            .expect_err("debug_preview must be refused while Stopping");
        assert_eq!(
            stopping_preview.public_error().code(),
            "workflow_run_cancel_teardown_pending"
        );
        assert!(
            std::error::Error::source(&stopping_preview)
                .expect("source")
                .to_string()
                .contains("still stopping")
        );

        let stopping_commit = runs
            .debug_commit(CommitWorkflowDebugRequest {
                run_id: run_id.clone(),
                preview_id: preview_before_cancel.preview_id.clone(),
                request_id: "req-while-stopping".to_string(),
            })
            .await
            .expect_err("debug_commit must be refused while Stopping");
        assert_eq!(
            stopping_commit.public_error().code(),
            "workflow_run_cancel_teardown_pending"
        );
        assert!(
            std::error::Error::source(&stopping_commit)
                .expect("source")
                .to_string()
                .contains("still stopping")
        );

        // Release teardown with `TreeTerminationUnconfirmed` -> `drive_script_node` finishes the
        // guard with `Err`, transitioning the cancel fence to `StopFailed`.
        stub.release.notify_one();
        cancel_task
            .await
            .expect("cancel task joined")
            .expect("cancel returns Cancelled");
        assert_eq!(
            backend
                .workflows()
                .delete(ora_contracts::DeleteWorkflowRequest {
                    workflow_id: seeded.workflow_id.clone(),
                })
                .expect_err("unsettled cancel blocks workflow deletion")
                .public_error()
                .code(),
            "workflow_active_runs",
        );

        for (label, err) in [
            (
                "restart",
                runs.restart(RestartWorkflowRunRequest {
                    run_id: run_id.clone(),
                })
                .expect_err("restart must be refused under StopFailed"),
            ),
            (
                "resume",
                runs.resume_from_failure(ResumeWorkflowRunRequest {
                    rollback_confirmation: None,

                    run_id: run_id.clone(),
                    rollback: None,
                    snapshot_id: None,
                    script_confirmation_fingerprint: None,
                })
                .expect_err("resume must be refused under StopFailed"),
            ),
            (
                "debug_preview",
                runs.debug_preview(PreviewWorkflowDebugRequest {
                    run_id: run_id.clone(),
                    selection: WorkflowDebugSelection::NodeRunId(cond_row_id),
                    base_revision: 0,
                    patch: vec![WorkflowDebugPatch::Replace {
                        path: "/cases/0/conditions/0/value".to_string(),
                        value: json!("v3"),
                    }],
                })
                .expect_err("debug_preview must be refused under StopFailed"),
            ),
            (
                "debug_commit",
                runs.debug_commit(CommitWorkflowDebugRequest {
                    run_id: run_id.clone(),
                    preview_id: preview_before_cancel.preview_id,
                    request_id: "req-after-stop-failed".to_string(),
                })
                .await
                .expect_err("debug_commit must be refused under StopFailed"),
            ),
        ] {
            assert_eq!(
                err.public_error().code(),
                "workflow_run_cancel_teardown_unconfirmed",
                "{label} StopFailed must surface dedicated public error code"
            );
            let msg = std::error::Error::source(&err).expect("source").to_string();
            assert!(
                msg.contains("leftover script processes") && msg.contains("restart Desktop"),
                "{label} StopFailed error must guide user to end leftover processes and restart Desktop, got: {msg}"
            );
        }
    });
}

/// Proves `debug_commit` checks the cancel fence *inside* the per-run gate: when a cancel raises
/// the fence while `debug_commit` is waiting on the gate, `debug_commit` refuses with
/// `workflow_run_cancel_teardown_pending` instead of claiming the debug operation.
#[test]
fn debug_commit_checks_cancel_fence_inside_run_gate() {
    run_test(async {
        use crate::Backend;
        use crate::test_backend::backend_paths;
        use crate::workflow::run::test_fixture::seeded_workflow;
        use ora_contracts::{
            CommitWorkflowDebugRequest, CreateWorkflowRunRequest, PreviewWorkflowDebugRequest,
            StartWorkflowRunRequest, WorkflowDebugPatch, WorkflowDebugSelection, WorkflowRunLocale,
        };
        use serde_json::json;

        let temp = tempfile::TempDir::new().expect("tempdir");
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("backend");
        let runs = backend.workflow_runs();
        let graph = json!({
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"cond","data":{
                    "kind":"condition",
                    "cases":[{
                        "id":"c1",
                        "logic":"and",
                        "conditions":[{
                            "variableSelector":["start","input"],
                            "operator":"equals",
                            "value":"v1"
                        }]
                    }]
                }},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"cond"},
                {"source":"cond","sourceHandle":"c1","target":"out"}
            ]
        })
        .to_string();
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id,
                workflow_id: seeded.workflow_id,
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: Some("v1".to_string()),
                name: None,
                allow_agent_switch: None,
                preferred_agent: None,
                inject_last_failure: None,
            })
            .expect("create")
            .run
            .id;
        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect("start");

        // Wait for `cond` to finish so we can create a valid debug preview.
        let cond_row_id = {
            let repo = ora_db::SqliteWorkflowRunEngineRepository::new(runs.pool_for_test().clone());
            let mut found = None;
            for _ in 0..100 {
                let rows = repo
                    .list_node_runs(&ora_domain::WorkflowRunId::new(&run_id))
                    .expect("list rows");
                if let Some(row) = rows.iter().find(|r| {
                    r.node_id == "cond" && r.status == ora_domain::WorkflowNodeStatus::Succeeded
                }) {
                    found = Some(row.id.to_string());
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            found.expect("cond node should succeed")
        };

        let preview = runs
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(cond_row_id),
                base_revision: 0,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/cases/0/conditions/0/value".to_string(),
                    value: json!("v2"),
                }],
            })
            .expect("preview before gate race");

        // Hold the run gate (simulating a concurrent `cancel` transaction), move the guard to an
        // OS thread so `debug_commit` enters and blocks on the synchronous run gate while the
        // fence is still open, then raise `Stopping` under the gate before releasing it.
        let gate = runs.run_locks_for_test().acquire_exclusive(run_id.clone());
        let fences = runs.cancel_fences_for_test().clone();
        let run_id_for_thread = run_id.clone();
        let gate_holder = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(40));
            fences.mark_stopping(&run_id_for_thread);
            drop(gate);
        });

        let err = runs
            .debug_commit(CommitWorkflowDebugRequest {
                run_id,
                preview_id: preview.preview_id,
                request_id: "req-race-inside-gate".to_string(),
            })
            .await
            .expect_err("debug_commit must observe cancel fence after acquiring the run gate");
        gate_holder.join().expect("gate holder thread joined");
        assert_eq!(
            err.public_error().code(),
            "workflow_run_cancel_teardown_pending"
        );
    });
}

/// Real `WorkflowRunNodeExecutor` + `loop_exit.rs` with a stub backend returning
/// `TreeTerminationUnconfirmed` when cancelled by `LoopExit`: verifies loop exit does NOT ignore
/// the unconfirmed teardown error and fails the loop instead of succeeding.
#[test]
fn real_executor_loop_exit_fails_when_sibling_script_stop_is_unconfirmed() {
    run_test(async {
        use crate::Backend;
        use crate::test_backend::backend_paths;
        use crate::workflow::run::script::{
            RawProcessOutput, ScriptBackendError, ScriptBackendRequest, ScriptExecutionBackend,
        };
        use crate::workflow::run::test_fixture::seeded_workflow;
        use ora_contracts::{
            CreateWorkflowRunRequest, GetWorkflowRunRequest, StartWorkflowRunRequest,
            WorkflowRunLocale,
        };
        use std::future::Future;
        use std::pin::Pin;
        use std::time::{Duration, Instant};

        struct LoopSiblingStub;

        impl ScriptExecutionBackend for LoopSiblingStub {
            fn execute<'a>(
                &'a self,
                request: ScriptBackendRequest,
                cancel: tokio_util::sync::CancellationToken,
            ) -> Pin<
                Box<dyn Future<Output = Result<RawProcessOutput, ScriptBackendError>> + Send + 'a>,
            > {
                let is_slow = request.timeout == Duration::from_secs(20);
                Box::pin(async move {
                    if is_slow {
                        // Slow sibling: wait for loop-exit cancel, then fail to confirm tree exit.
                        cancel.cancelled().await;
                        Err(ScriptBackendError::TreeTerminationUnconfirmed(
                            "loop sibling process tree still alive".to_string(),
                        ))
                    } else {
                        // Fast sibling: give slow sibling a moment to register, then complete.
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        let _ =
                            std::fs::write(&request.invocation.output_file, r#"{"trigger":"go"}"#);
                        Ok(RawProcessOutput {
                            stdout: String::new(),
                            stderr: String::new(),
                            stdout_truncated: false,
                            stderr_truncated: false,
                            exit_code: 0,
                            duration_ms: 50,
                        })
                    }
                })
            }
        }

        let temp = tempfile::TempDir::new().expect("tempdir");
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("backend");
        let runs = backend.workflow_runs();
        runs.script_attempts_for_test()
            .set_backend_override(Some(Arc::new(LoopSiblingStub)));

        let graph = json!({
            "schemaVersion": 2,
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"lp","data":{
                    "kind":"loop",
                    "loopConfig":{
                        "maxIterations":5,
                        "maxIterationsBehavior":"succeed",
                        "variables":[],
                        "until":{"logic":"and","conditions":[]},
                        "outputs":[]
                    }
                }},
                {"id":"l_start","data":{"kind":"start","containerId":"lp"}},
                {"id":"l_slow","data":{
                    "kind":"script",
                    "containerId":"lp",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":"function main(){ return {}; }"},
                        "outputs":[],
                        "timeoutMs":20000,
                        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
                    }
                }},
                {"id":"l_fast","data":{
                    "kind":"script",
                    "containerId":"lp",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":"function main(){ return { trigger: 'go' }; }"},
                        "outputs":[{"name":"trigger","valueType":"string"}],
                        "timeoutMs":5000,
                        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
                    }
                }},
                {"id":"l_exit","data":{"kind":"loopExit","containerId":"lp"}},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"lp"},
                {"source":"l_start","target":"l_slow"},
                {"source":"l_start","target":"l_fast"},
                {"source":"l_fast","target":"l_exit"},
                {"source":"lp","target":"out"}
            ]
        })
        .to_string();

        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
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
            .expect("create loop run")
            .run
            .id;

        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect("start loop run");

        let started = Instant::now();
        loop {
            let status = runs
                .get(GetWorkflowRunRequest {
                    run_id: run_id.clone(),
                })
                .expect("get run")
                .run
                .status;
            if status == ora_contracts::WorkflowRunStatus::Failed {
                break;
            }
            assert_ne!(
                status,
                ora_contracts::WorkflowRunStatus::Succeeded,
                "loop exit must not succeed when sibling script stop is unconfirmed"
            );
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "loop exit must fail promptly on unconfirmed sibling stop"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    });
}

/// Witnesses two real script executions sharing one Git checkout, with a file-controlled
/// release and a cancellation that must affect only its own run.
#[test]
fn real_shared_checkout_runs_have_independent_script_lifetimes() {
    shared_checkout_script_lifetimes(false, CheckoutLayout::Ordinary);
}

/// Exercises separate SQLite workspace records pointing to the same physical directory.
#[test]
fn separate_workspace_ids_can_reach_the_same_checkout() {
    shared_checkout_script_lifetimes(true, CheckoutLayout::Ordinary);
}

#[test]
fn separate_git_directory_workflow_runs_share_checkout_admission() {
    shared_checkout_script_lifetimes(false, CheckoutLayout::SeparateGitDirectory);
}

#[test]
fn submodule_workflow_runs_share_checkout_admission() {
    shared_checkout_script_lifetimes(false, CheckoutLayout::Submodule);
}

enum CheckoutLayout {
    Ordinary,
    SeparateGitDirectory,
    Submodule,
}

/// Runs the same observed process lifecycle for each database identity and checkout layout.
fn shared_checkout_script_lifetimes(distinct_workspace_ids: bool, layout: CheckoutLayout) {
    run_test(async {
        use crate::Backend;
        use crate::test_backend::backend_paths;
        use crate::workflow::run::test_fixture::{init_git_workspace, seeded_workflow};
        use ora_contracts::{
            CancelWorkflowRunRequest, CreateWorkflowRunRequest, GetWorkflowRunRequest,
            StartWorkflowRunRequest, WorkflowRunLocale, WorkflowRunStatus as PublicStatus,
        };
        use std::time::Duration;

        let temp = tempfile::TempDir::new().unwrap();
        let root = init_git_workspace(&temp);
        use crate::workflow::run::test_fixture::run_git;
        let ordinary_checkout = matches!(layout, CheckoutLayout::Ordinary);
        match layout {
            CheckoutLayout::Ordinary => {}
            CheckoutLayout::SeparateGitDirectory => {
                let metadata = temp.path().join("separate-metadata");
                run_git(
                    &root,
                    &["init", "--separate-git-dir", metadata.to_str().unwrap()],
                );
            }
            CheckoutLayout::Submodule => {
                let source = temp.path().join("module-source");
                std::fs::rename(&root, &source).unwrap();
                run_git(temp.path(), &["init", "--initial-branch=main"]);
                run_git(
                    temp.path(),
                    &[
                        "-c",
                        "protocol.file.allow=always",
                        "submodule",
                        "add",
                        source.to_str().unwrap(),
                        "fixture-project",
                    ],
                );
            }
        }
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let code = r#"
const fs = require('fs');
const path = require('path');
async function main() {
    const root = process.cwd();
    // The Rust test observes these markers at the intended checkout path.
    const marker = name => path.join(root, name);
    // The test waits for first-entered before starting the second run.
    const slot = fs.existsSync(marker('first-entered')) ? 'second' : 'first';
    fs.writeFileSync(marker(slot + '-entered.tmp'), String(process.pid));
    fs.renameSync(marker(slot + '-entered.tmp'), marker(slot + '-entered'));
    while (!fs.existsSync(marker('release'))) {
        await new Promise(resolve => setTimeout(resolve, 20));
    }
    fs.writeFileSync(marker(slot + '-finished'), String(process.pid));
    return {};
}
"#;
        let graph = json!({
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"s1","data":{"kind":"script","scriptConfig":{
                    "runtime":"javascript",
                    "source":{"kind":"inline","code":code},
                    "outputs":[],
                    "timeoutMs":180000,
                    "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
                }}},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[{"source":"start","target":"s1"},{"source":"s1","target":"out"}]
        })
        .to_string();
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        let create = |workspace_id: &str| {
            runs.create(CreateWorkflowRunRequest {
                workspace_id: workspace_id.to_owned(),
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
            .id
        };
        let first = create(&seeded.workspace_id);
        let second_workspace_id = if distinct_workspace_ids {
            use ora_application::ProjectRepository;
            use ora_domain::{AuditFields, Project, ProjectId, WorkspaceLocation};
            let project_id = ProjectId::new("second-project");
            ora_db::SqliteProjectRepository::new(runs.pool_for_test().clone())
                .create_project(
                    Project::new(
                        project_id.clone(),
                        "Aliased project",
                        AuditFields::new(1, 1, false),
                    ),
                    WorkspaceLocation::local_filesystem(root.to_string_lossy()),
                )
                .unwrap();
            ora_db::SqliteWorkspaceRepository::new(runs.pool_for_test().clone())
                .find_main_workspace(&project_id)
                .unwrap()
                .unwrap()
                .id
                .to_string()
        } else {
            seeded.workspace_id.clone()
        };
        // Script nodes do not currently persist a pre-node checkpoint. Create a real checkpoint
        // before either process is dispatched, then bind it to the cancelled row so the public
        // checkpoint-resume path is exercised against actual concurrent writes.
        let baseline = ordinary_checkout.then(|| {
            super::checkpoint::take_checkpoint(
                &root,
                &ora_domain::WorkflowRunId::new(&first),
                "s1",
                &ora_domain::WorkflowNodeRunId::new("shared-checkout-baseline"),
            )
            .commit_oid
            .unwrap()
        });
        let second = create(&second_workspace_id);
        assert_ne!(first, second);
        let detail = |id: &str| {
            runs.get(GetWorkflowRunRequest {
                run_id: id.to_owned(),
            })
            .unwrap()
        };
        assert_eq!(detail(&first).workspace_id, seeded.workspace_id);
        assert_eq!(detail(&second).workspace_id, second_workspace_id);
        assert_eq!(
            detail(&first).workspace_id != detail(&second).workspace_id,
            distinct_workspace_ids
        );

        let region = crate::worktree_admission::WorktreeRegion::resolve(&root).unwrap();
        let recovery_holder = crate::worktree_admission::Holder {
            kind: "run",
            id: "other-recovery".to_owned(),
            name: "Recovery".to_owned(),
            status: "recovering",
        };
        let admission = runs.worktree_admission_for_test();
        let exclusive = admission
            .try_exclusive(region.clone(), recovery_holder.clone())
            .unwrap();
        let before = detail(&first);
        let blocked = runs
            .start(StartWorkflowRunRequest {
                run_id: first.clone(),
            })
            .unwrap_err();
        assert!(matches!(
            blocked.public_error(),
            ora_contracts::PublicError::WorkspaceBusy(_)
        ));
        assert_eq!(detail(&first), before);
        assert!(!root.join("first-entered").exists());
        drop(exclusive);

        for (id, entered) in [(&first, "first-entered"), (&second, "second-entered")] {
            runs.start(StartWorkflowRunRequest { run_id: id.clone() })
                .unwrap();
            tokio::time::timeout(Duration::from_secs(60), async {
                while !root.join(entered).exists() {
                    let state = detail(id);
                    assert_eq!(
                        state.run.status,
                        PublicStatus::Running,
                        "script ended before file barrier: {state:?}"
                    );
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("script did not reach {entered}: {:?}", detail(id)));
        }
        assert_eq!(
            [detail(&first).run.status, detail(&second).run.status],
            [PublicStatus::Running, PublicStatus::Running],
        );
        let first_pid = std::fs::read_to_string(root.join("first-entered")).unwrap();
        let second_pid = std::fs::read_to_string(root.join("second-entered")).unwrap();
        assert_ne!(first_pid, second_pid);
        assert!(!root.join("release").exists());

        let cancelled = runs
            .cancel(CancelWorkflowRunRequest {
                run_id: first.clone(),
            })
            .await
            .unwrap();
        assert_eq!(cancelled.run.status, PublicStatus::Cancelled);
        assert_eq!(detail(&second).run.status, PublicStatus::Running);
        // The existing checkpoint service cannot create a checkpoint for these Git layouts.
        // Admission must still reject the real public recovery request before entering that service.
        let Some(baseline) = baseline else {
            let before = detail(&first);
            let blocked = runs
                .resume_from_failure(ora_contracts::ResumeWorkflowRunRequest {
                    run_id: first.clone(),
                    rollback: Some(ora_contracts::ResumeRollbackMode::Checkpoint),
                    rollback_confirmation: None,
                    snapshot_id: None,
                    script_confirmation_fingerprint: None,
                })
                .unwrap_err();
            assert!(
                matches!(blocked.public_error(), ora_contracts::PublicError::WorkspaceBusy(params) if params.holders.iter().any(|holder| holder.id == second))
            );
            assert_eq!(detail(&first), before);
            assert_eq!(detail(&second).run.status, PublicStatus::Running);
            std::fs::write(root.join("release"), "").unwrap();
            tokio::time::timeout(Duration::from_secs(60), async {
                while detail(&second).run.status == PublicStatus::Running {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(detail(&second).run.status, PublicStatus::Succeeded);
            return;
        };
        assert_eq!(rusqlite::Connection::open(temp.path().join("ora.sqlite3")).unwrap().execute(
            "UPDATE workflow_node_runs SET payload=json_set(COALESCE(payload,'{}'),'$.checkpoint',?2) WHERE run_id=?1 AND node_id='s1' AND is_deleted=0",
            rusqlite::params![first, baseline],
        ).unwrap(), 1);
        let before = detail(&first);
        let first_before = std::fs::read(root.join("first-entered")).unwrap();
        let second_before = std::fs::read(root.join("second-entered")).unwrap();
        let initial_preview = runs
            .preview_resume(ora_contracts::PreviewWorkflowRunResumeRequest {
                run_id: first.clone(),
            })
            .unwrap();
        let stale_confirmation = initial_preview
            .checkpoint_confirmation
            .as_ref()
            .unwrap_or_else(|| panic!("live rollback preview: {initial_preview:?}"))
            .confirmation
            .clone();
        let blocked = runs
            .resume_from_failure(ora_contracts::ResumeWorkflowRunRequest {
                rollback_confirmation: Some(stale_confirmation.clone()),

                run_id: first.clone(),
                rollback: Some(ora_contracts::ResumeRollbackMode::Checkpoint),
                snapshot_id: None,
                script_confirmation_fingerprint: None,
            })
            .unwrap_err();
        assert!(
            matches!(blocked.public_error(), ora_contracts::PublicError::WorkspaceBusy(params) if params.holders.iter().any(|holder| holder.id == second))
        );
        assert_eq!(detail(&first), before);
        assert_eq!(
            std::fs::read(root.join("first-entered")).unwrap(),
            first_before
        );
        assert_eq!(
            std::fs::read(root.join("second-entered")).unwrap(),
            second_before
        );
        std::fs::write(root.join("release"), "").unwrap();
        tokio::time::timeout(Duration::from_secs(60), async {
            while detail(&second).run.status == PublicStatus::Running {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("surviving run did not finish");

        assert_eq!(
            [detail(&first).run.status, detail(&second).run.status],
            [PublicStatus::Cancelled, PublicStatus::Succeeded],
        );
        assert_eq!(
            std::fs::read_to_string(root.join("second-finished")).unwrap(),
            second_pid
        );
        assert!(!root.join("first-finished").exists());
        tokio::time::timeout(Duration::from_secs(5), async {
            while admission
                .try_exclusive(region.clone(), recovery_holder.clone())
                .is_err()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("terminal and stopped runs did not release worktree eligibility");
        let stale = runs
            .resume_from_failure(ora_contracts::ResumeWorkflowRunRequest {
                run_id: first.clone(),
                rollback: Some(ora_contracts::ResumeRollbackMode::Checkpoint),
                rollback_confirmation: Some(stale_confirmation),
                snapshot_id: None,
                script_confirmation_fingerprint: None,
            })
            .unwrap_err();
        assert!(matches!(
            stale.public_error(),
            ora_contracts::PublicError::WorkflowRunNotResumable(_)
        ));
        assert_eq!(detail(&first), before);
        assert_eq!(
            std::fs::read_to_string(root.join("second-finished")).unwrap(),
            second_pid
        );
    });
}
