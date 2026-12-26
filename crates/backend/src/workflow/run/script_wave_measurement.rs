//! Manual end-to-end timing of confirmed foreach scripts with a zero-delay process backend.

use super::script::{
    RawProcessOutput, ScriptBackendError, ScriptBackendRequest, ScriptExecutionBackend,
};
use super::test_fixture::{run_test, seeded_workflow};
use crate::Backend;
use crate::test_backend::backend_paths;
use ora_application::{WorkflowRunEngineRepository, WorkflowRunRepository};
use ora_contracts::{
    ConfirmWorkflowRunScriptsRequest, CreateWorkflowRunRequest,
    PreviewWorkflowRunScriptConfirmationRequest, StartWorkflowRunRequest, WorkflowRunLocale,
    WorkflowScriptNodeConfirmation,
};
use ora_db::{SqliteWorkflowRunEngineRepository, SqliteWorkflowRunRepository};
use ora_domain::{WorkflowOrigin, WorkflowRunId, WorkflowRunStatus};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// Removes child-process startup time while keeping the real adapter, confirmation and scheduler.
#[derive(Default)]
struct ImmediateScriptBackend {
    calls: AtomicUsize,
}

impl ScriptExecutionBackend for ImmediateScriptBackend {
    fn execute<'a>(
        &'a self,
        request: ScriptBackendRequest,
        _cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<RawProcessOutput, ScriptBackendError>> + Send + 'a>>
    {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::Relaxed);
            std::fs::write(request.invocation.output_file, br#"{"val":1}"#).unwrap();
            Ok(RawProcessOutput {
                stdout: String::new(),
                stderr: String::new(),
                stdout_truncated: false,
                stderr_truncated: false,
                exit_code: 0,
                duration_ms: 0,
            })
        })
    }
}

/// Times complete confirmed foreach runs, from start admission through terminal persistence.
#[test]
#[ignore = "manual end-to-end timing measurement"]
fn confirmed_foreach_end_to_end_growth() {
    run_test(async {
        for count in [30, 100, 300] {
            let temp = tempfile::TempDir::new().unwrap();
            let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
            let runs = backend.workflow_runs();
            let stub = Arc::new(ImmediateScriptBackend::default());
            runs.script_attempts_for_test()
                .set_backend_override(Some(stub.clone()));
            let graph = json!({"nodes":[
                {"id":"start","data":{"kind":"start","inputVariables":[{"name":"items","valueType":"array[number]"}]}},
                {"id":"iter","data":{"kind":"iteration","iterationConfig":{"iteratorSelector":["start","items"],"collectSelector":["script","val"],"maxIterations":400}}},
                {"id":"script","parentId":"iter","data":{"kind":"script","scriptConfig":{"runtime":"javascript","source":{"kind":"inline","code":"function main(){ return {val:1}; }"},"outputs":[{"name":"val","valueType":"number"}]}}},
                {"id":"out","data":{"kind":"output"}}],
                "edges":[{"source":"start","target":"iter"},{"source":"iter","target":"script"},{"source":"iter","target":"out"}] }).to_string();
            let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
            let db = rusqlite::Connection::open(temp.path().join("ora.sqlite3")).unwrap();
            db.execute(
                "UPDATE workflows SET origin=?1 WHERE id=?2",
                rusqlite::params![WorkflowOrigin::FileImport.as_str(), seeded.workflow_id],
            )
            .unwrap();
            db.execute(
                "UPDATE workflow_snapshots SET origin=?1 WHERE workflow_id=?2",
                rusqlite::params![WorkflowOrigin::FileImport.as_str(), seeded.workflow_id],
            )
            .unwrap();
            let run_id = runs
                .create(CreateWorkflowRunRequest {
                    workspace_id: seeded.workspace_id,
                    workflow_id: seeded.workflow_id,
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
            let engine_repo = SqliteWorkflowRunEngineRepository::new(runs.pool_for_test().clone());
            let id = WorkflowRunId::new(&run_id);
            assert_eq!(
                engine_repo
                    .find_execution_context(&id)
                    .unwrap()
                    .unwrap()
                    .workflow_origin,
                WorkflowOrigin::FileImport
            );
            let items = Value::Array((0..count).map(|item| json!(item)).collect());
            engine_repo
                .update_run_input(
                    &id,
                    /*input*/ None,
                    [("items".to_owned(), items)].into(),
                    ora_logging::clock::now_millis(),
                )
                .unwrap();
            let preview = runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    run_id: run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: None,
                    rollback: None,
                })
                .unwrap();
            assert_eq!(preview.scripts.len(), 1);
            assert!(!preview.scripts[0].confirmed);
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
                rollback: None,
                resume_plan_fingerprint: None,
                confirmations: preview
                    .scripts
                    .into_iter()
                    .map(|script| WorkflowScriptNodeConfirmation {
                        node_id: script.node_id,
                        fingerprint: script.fingerprint.unwrap(),
                    })
                    .collect(),
            })
            .unwrap();
            let repo = SqliteWorkflowRunRepository::new(runs.pool_for_test().clone());
            let start = Instant::now();
            runs.start(StartWorkflowRunRequest { run_id }).unwrap();
            loop {
                let run = repo.find_run(&id).unwrap().unwrap();
                if run.status != WorkflowRunStatus::Running {
                    assert_eq!(
                        run.status,
                        WorkflowRunStatus::Succeeded,
                        "error: {:?}",
                        run.error
                    );
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(120),
                    "timed out after {count} items"
                );
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert_eq!(stub.calls.load(Ordering::Relaxed), count);
            println!("{count:4} confirmed foreach items: {:?}", start.elapsed());
        }
    });
}
