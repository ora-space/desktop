//! End-to-end tests for interactive script confirmation, cryptographic fingerprint binding,
//! invalidation across content/config mutations, restart persistence, and non-script external
//! workflow passthrough (ADR `20261208-script-execution-node.md` D4 / Invariant 3, #1869).

mod resume;

use super::script::{
    ConfirmedScriptExecutionGate, RawProcessOutput, ScriptBackendError, ScriptBackendRequest,
    ScriptExecutionBackend, prepare_confirmed_script,
};
use super::test_fixture::{run_test, seeded_workflow};
use crate::Backend;
use crate::test_backend::backend_paths;
use ora_application::{
    NodeFailureKind, ScriptExecutionGate, WorkflowGraph, WorkflowRunEngineRepository,
};
use ora_contracts::{
    ConfirmWorkflowRunScriptsRequest, CreateWorkflowRequest, CreateWorkflowRunRequest,
    DeleteWorkflowRequest, DeleteWorkflowRunRequest, GetWorkflowRunRequest,
    PreviewWorkflowRunScriptConfirmationRequest, PublicError, PublishWorkflowRequest,
    RestartWorkflowRunRequest, ResumeWorkflowRunRequest, ScriptInvalidConfigParams,
    StartWorkflowRunRequest, UpdateDraftRequest, WorkflowRunLocale,
    WorkflowRunScriptConfirmationIntent, WorkflowRunStatus, WorkflowScriptNodeConfirmation,
};
use ora_db::{SqliteWorkflowRunEngineRepository, SqliteWorkflowScriptConfirmationRepository};
use ora_domain::{WorkflowId, WorkflowOrigin, WorkflowRunId};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use std::{future::Future, path::PathBuf, pin::Pin, sync::Arc};
use tokio_util::sync::CancellationToken;

fn inline_script_graph(
    runtime: &str,
    code: &str,
    working_dir: Option<&str>,
    env: Value,
    timeout_ms: u64,
    retry_enabled: bool,
) -> String {
    let mut script_config = json!({
        "runtime": runtime,
        "source": { "kind": "inline", "code": code },
        "outputs": [{ "name": "answer", "valueType": "integer" }],
        "timeoutMs": timeout_ms,
        "env": env,
        "retry": { "enabled": retry_enabled, "maxRetries": 1, "initialDelaySeconds": 1 }
    });
    if let Some(dir) = working_dir {
        script_config["workingDir"] = json!(dir);
    }
    json!({
        "nodes": [
            { "id": "start", "data": { "kind": "start" } },
            { "id": "s1", "data": { "kind": "script", "title": "Compute", "scriptConfig": script_config } },
            { "id": "out", "data": { "kind": "output", "outputs": [{ "name": "answer", "variableSelector": ["s1", "answer"] }] } }
        ],
        "edges": [
            { "source": "start", "target": "s1" },
            { "source": "s1", "target": "out" }
        ]
    })
    .to_string()
}

fn workspace_file_script_graph(path: &str, args: &[&str]) -> String {
    json!({
        "nodes": [
            { "id": "start", "data": { "kind": "start" } },
            { "id": "s1", "data": {
                "kind": "script",
                "title": "Workspace Script",
                "scriptConfig": {
                    "runtime": "javascript",
                    "source": { "kind": "workspaceFile", "path": path, "args": args },
                    "outputs": [{ "name": "val", "valueType": "string" }],
                    "timeoutMs": 15000,
                    "retry": { "enabled": false, "maxRetries": 0, "initialDelaySeconds": 1 }
                }
            } },
            { "id": "out", "data": { "kind": "output", "outputs": [{ "name": "val", "variableSelector": ["s1", "val"] }] } }
        ],
        "edges": [
            { "source": "start", "target": "s1" },
            { "source": "s1", "target": "out" }
        ]
    })
    .to_string()
}

fn no_script_graph() -> String {
    json!({
        "nodes": [
            { "id": "start", "data": { "kind": "start" } },
            { "id": "out", "data": { "kind": "output" } }
        ],
        "edges": [
            { "source": "start", "target": "out" }
        ]
    })
    .to_string()
}

fn set_workflow_origin(temp: &tempfile::TempDir, workflow_id: &str, origin: WorkflowOrigin) {
    let conn = rusqlite::Connection::open(temp.path().join("ora.sqlite3")).expect("open sqlite");
    conn.execute(
        "UPDATE workflows SET origin = ?1 WHERE id = ?2",
        rusqlite::params![origin.as_str(), workflow_id],
    )
    .expect("update workflow origin");
    conn.execute(
        "UPDATE workflow_snapshots SET origin = ?1 WHERE workflow_id = ?2",
        rusqlite::params![origin.as_str(), workflow_id],
    )
    .expect("update snapshot origin");
}

async fn wait_for_run_terminal(backend: &Backend, run_id: &str) -> WorkflowRunStatus {
    let runs = backend.workflow_runs();
    let started = Instant::now();
    loop {
        let status = runs
            .get(GetWorkflowRunRequest {
                run_id: run_id.to_string(),
            })
            .expect("get run")
            .run
            .status;
        if matches!(
            status,
            WorkflowRunStatus::Succeeded | WorkflowRunStatus::Failed | WorkflowRunStatus::Cancelled
        ) {
            return status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "timed out waiting for run {run_id} to reach terminal status"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// External imported (`file_import`, `package_import`, `marketplace`) and `unknown` workflows
/// containing script nodes with an empty env are blocked until confirmed, persist confirmation across Desktop
/// restart, and execute end-to-end once confirmed.
#[test]
fn external_and_unknown_script_workflows_confirm_persist_across_restart_and_execute() {
    run_test(async {
        for origin in [
            WorkflowOrigin::FileImport,
            WorkflowOrigin::PackageImport,
            WorkflowOrigin::Marketplace,
            WorkflowOrigin::Unknown,
        ] {
            let temp = tempfile::TempDir::new().expect("tempdir");
            let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("backend");
            let runs = backend.workflow_runs();
            let graph = inline_script_graph(
                "javascript",
                "function main() { return { answer: 42 }; }",
                None,
                json!({}),
                15_000,
                false,
            );
            let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
            set_workflow_origin(&temp, &seeded.workflow_id, origin);

            let run_id = runs
                .create(CreateWorkflowRunRequest {
                    workspace_id: seeded.workspace_id.clone(),
                    workflow_id: seeded.workflow_id.clone(),
                    locale: WorkflowRunLocale::EnUs,
                    snapshot_id: None,
                    kickoff_input: None,
                    name: None,
                    inject_last_failure: None,
                })
                .expect("create run")
                .run
                .id;

            // Blocked before confirmation.
            let blocked = runs
                .start(StartWorkflowRunRequest {
                    run_id: run_id.clone(),
                })
                .expect_err("unconfirmed non-local script run must be blocked");
            assert_eq!(
                blocked.public_error().code(),
                "workflow_script_origin_blocked"
            );

            // Preview exposes full script content, config, and unconfirmed fingerprint.
            let preview = runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    rollback: None,

                    run_id: run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: None,
                })
                .expect("preview script confirmation");
            assert!(preview.requires_confirmation);
            assert_eq!(preview.workflow_origin, origin.as_str());
            assert_eq!(preview.scripts.len(), 1);
            let item = &preview.scripts[0];
            assert_eq!(item.node_id, "s1");
            assert_eq!(item.runtime, "javascript");
            assert_eq!(item.source_kind, "inline");
            assert!(!item.confirmed);
            let fp = item.fingerprint.clone().expect("fingerprint present");

            // Confirm with exact reviewed fingerprint.
            let confirmed = runs
                .confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                    rollback: None,
                    resume_plan_fingerprint: None,

                    run_id: run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: None,
                    confirmations: vec![WorkflowScriptNodeConfirmation {
                        node_id: "s1".to_string(),
                        fingerprint: fp,
                    }],
                })
                .expect("confirm scripts");
            assert_eq!(confirmed.confirmed_count, 1);

            // Simulate Desktop restart by re-opening Backend on the same SQLite database.
            drop(backend);
            let backend2 =
                Backend::open(backend_paths(temp.path(), temp.path())).expect("reopen backend");
            let runs2 = backend2.workflow_runs();
            let preview_after = runs2
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    rollback: None,

                    run_id: run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: None,
                })
                .expect("preview after restart");
            assert!(!preview_after.requires_confirmation);
            assert!(preview_after.scripts[0].confirmed);

            runs2
                .start(StartWorkflowRunRequest {
                    run_id: run_id.clone(),
                })
                .expect("confirmed run must start");
            let status = wait_for_run_terminal(&backend2, &run_id).await;
            assert_eq!(
                status,
                WorkflowRunStatus::Succeeded,
                "confirmed run for origin {origin:?} must succeed"
            );
        }
    });
}

/// Any change to inline script code or execution configuration (`runtime`, `workingDir`,
/// `timeoutMs`, `retry`) invalidates prior confirmation; stale fingerprints are rejected;
/// unchanged published snapshots retain confirmation; duplicated workflows require new
/// confirmation.
#[test]
fn confirmation_invalidates_on_any_code_or_config_mutation_and_does_not_leak_to_copies() {
    run_test(async {
        let temp = tempfile::TempDir::new().expect("tempdir");
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("backend");
        let runs = backend.workflow_runs();
        let workflows = backend.workflows();

        let base_graph = inline_script_graph(
            "javascript",
            "function main() { return { answer: 1 }; }",
            None,
            json!({}),
            15_000,
            false,
        );
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &base_graph);
        set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::FileImport);

        let base_run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id.clone(),
                workflow_id: seeded.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
            })
            .expect("create base run")
            .run
            .id;

        let base_preview = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,

                run_id: base_run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
            })
            .expect("base preview");
        let base_fp = base_preview.scripts[0]
            .fingerprint
            .clone()
            .expect("base fingerprint");

        runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
            rollback: None,
            resume_plan_fingerprint: None,

            run_id: base_run_id.clone(),
            intent: None,
            snapshot_id: None,
            preview_id: None,
            confirmations: vec![WorkflowScriptNodeConfirmation {
                node_id: "s1".to_string(),
                fingerprint: base_fp.clone(),
            }],
        })
        .expect("confirm base");

        // Publish a new snapshot with the exact same script node -> remains confirmed.
        workflows
            .update_draft(UpdateDraftRequest {
                workflow_id: seeded.workflow_id.clone(),
                graph: base_graph.clone(),
            })
            .expect("update unchanged draft");
        let unchanged_pub = workflows
            .publish(PublishWorkflowRequest {
                workflow_id: seeded.workflow_id.clone(),
                version: None,
            })
            .expect("publish unchanged");
        let unchanged_run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id.clone(),
                workflow_id: seeded.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: Some(unchanged_pub.snapshot.id),
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
            })
            .expect("create unchanged run")
            .run
            .id;
        let unchanged_preview = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,

                run_id: unchanged_run_id,
                intent: None,
                snapshot_id: None,
                preview_id: None,
            })
            .expect("preview unchanged");
        assert!(!unchanged_preview.requires_confirmation);

        let with_config = |key: &str, value: Value| {
            let mut graph: Value = serde_json::from_str(&base_graph).unwrap();
            graph["nodes"][1]["data"]["scriptConfig"][key] = value;
            graph.to_string()
        };

        // Every mutation must invalidate the prior confirmation and reject the stale fingerprint.
        let mutations = [
            (
                "inputs",
                with_config(
                    "inputs",
                    json!([
                        {"name": "value", "variableSelector": ["start", "input"]}
                    ]),
                ),
            ),
            (
                "retry.maxRetries",
                with_config(
                    "retry",
                    json!({
                        "enabled": false, "maxRetries": 2, "initialDelaySeconds": 1
                    }),
                ),
            ),
            (
                "executionProfile",
                with_config("executionProfile", json!({"carrier": "local"})),
            ),
            (
                "inline_code",
                inline_script_graph(
                    "javascript",
                    "function main() { return { answer: 2 }; }",
                    None,
                    json!({}),
                    15_000,
                    false,
                ),
            ),
            (
                "runtime",
                inline_script_graph(
                    "python",
                    "function main() { return { answer: 1 }; }",
                    None,
                    json!({}),
                    15_000,
                    false,
                ),
            ),
            (
                "working_dir",
                inline_script_graph(
                    "javascript",
                    "function main() { return { answer: 1 }; }",
                    Some("subdir"),
                    json!({}),
                    15_000,
                    false,
                ),
            ),
            (
                "timeout_ms",
                inline_script_graph(
                    "javascript",
                    "function main() { return { answer: 1 }; }",
                    None,
                    json!({}),
                    30_000,
                    false,
                ),
            ),
            (
                "retry",
                inline_script_graph(
                    "javascript",
                    "function main() { return { answer: 1 }; }",
                    None,
                    json!({}),
                    15_000,
                    true,
                ),
            ),
        ];

        for (label, mutated_graph) in mutations {
            workflows
                .update_draft(UpdateDraftRequest {
                    workflow_id: seeded.workflow_id.clone(),
                    graph: mutated_graph,
                })
                .expect("update draft");
            let published = workflows
                .publish(PublishWorkflowRequest {
                    workflow_id: seeded.workflow_id.clone(),
                    version: None,
                })
                .expect("publish mutated");
            let run_id = runs
                .create(CreateWorkflowRunRequest {
                    workspace_id: seeded.workspace_id.clone(),
                    workflow_id: seeded.workflow_id.clone(),
                    locale: WorkflowRunLocale::EnUs,
                    snapshot_id: Some(published.snapshot.id),
                    kickoff_input: None,
                    name: None,
                    inject_last_failure: None,
                })
                .expect("create mutated run")
                .run
                .id;

            let preview = runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    rollback: None,

                    run_id: run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: None,
                })
                .expect("preview mutated");
            assert!(
                preview.requires_confirmation,
                "mutation `{label}` must invalidate prior confirmation"
            );
            assert!(!preview.scripts[0].confirmed);

            let start_err = runs
                .start(StartWorkflowRunRequest {
                    run_id: run_id.clone(),
                })
                .expect_err("mutated run must be blocked");
            assert_eq!(
                start_err.public_error().code(),
                "workflow_script_origin_blocked"
            );

            // Submitting the old stale fingerprint must be rejected.
            let stale_err = runs
                .confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                    rollback: None,
                    resume_plan_fingerprint: None,

                    run_id,
                    intent: None,
                    snapshot_id: None,
                    preview_id: None,
                    confirmations: vec![WorkflowScriptNodeConfirmation {
                        node_id: "s1".to_string(),
                        fingerprint: base_fp.clone(),
                    }],
                })
                .expect_err("stale fingerprint must be rejected");
            assert_eq!(
                stale_err.public_error().code(),
                "workflow_script_origin_blocked"
            );
        }
        // Copy using the definition API, then publish the unchanged source draft for the copy.
        workflows
            .update_draft(UpdateDraftRequest {
                workflow_id: seeded.workflow_id.clone(),
                graph: base_graph,
            })
            .expect("restore source draft");
        let copy = workflows
            .create(CreateWorkflowRequest {
                name: "Imported copy".to_string(),
                source_workflow_id: Some(seeded.workflow_id.clone()),
                graph: None,
            })
            .expect("copy workflow")
            .workflow;
        let snapshot = workflows
            .publish(PublishWorkflowRequest {
                workflow_id: copy.id.clone(),
                version: None,
            })
            .expect("publish copy")
            .snapshot;
        let copy_run = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id.clone(),
                workflow_id: copy.id,
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: Some(snapshot.id),
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
            })
            .expect("create run from copy")
            .run;
        let preview = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,

                run_id: copy_run.id,
                intent: None,
                snapshot_id: None,
                preview_id: None,
            })
            .expect("preview copied workflow");
        assert_eq!(
            preview.scripts[0].fingerprint.as_deref(),
            Some(base_fp.as_str())
        );
        assert_eq!(preview.workflow_origin, "file_import");
        assert!(
            preview.requires_confirmation,
            "the source workflow's confirmation cannot authorize its copy"
        );
        let repo = SqliteWorkflowScriptConfirmationRepository::new(runs.pool_for_test().clone());
        assert!(
            !repo
                .is_confirmed(&WorkflowId::new(&seeded.workflow_id), "other", &base_fp)
                .unwrap()
        );

        let ctx = SqliteWorkflowRunEngineRepository::new(runs.pool_for_test().clone())
            .find_execution_context(&WorkflowRunId::new(&base_run_id))
            .unwrap()
            .unwrap();
        let graph = WorkflowGraph::parse(&ctx.graph_json).unwrap();
        let node = graph.node("s1").unwrap();
        rusqlite::Connection::open(temp.path().join("ora.sqlite3"))
            .unwrap()
            .execute("DROP TABLE workflow_script_confirmations", [])
            .unwrap();
        let error = prepare_confirmed_script(
            runs.pool_for_test(),
            &ctx,
            node,
            node.script_config.as_ref().unwrap(),
            temp.path(),
        )
        .err()
        .expect("storage error must fail closed");
        assert_eq!(error.kind, NodeFailureKind::ScriptOriginBlocked);
        assert!(
            error
                .message
                .contains("failed to verify script confirmation")
        );
    });
}

/// Confirms the backend receives the verified snapshot even if the original path changes.
struct SnapshotRecordingBackend {
    original_path: PathBuf,
    expected: Vec<u8>,
    invoked: std::sync::atomic::AtomicBool,
}

impl ScriptExecutionBackend for SnapshotRecordingBackend {
    fn execute<'a>(
        &'a self,
        request: ScriptBackendRequest,
        _cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<RawProcessOutput, ScriptBackendError>> + Send + 'a>>
    {
        Box::pin(async move {
            let path = PathBuf::from(
                request
                    .invocation
                    .args
                    .first()
                    .expect("script invocation path"),
            );
            assert_ne!(path, self.original_path);
            assert_eq!(
                request
                    .invocation
                    .extra_env
                    .get("ORA_SCRIPT_PATH")
                    .map(|path| std::fs::canonicalize(path).unwrap()),
                Some(self.original_path.canonicalize().unwrap()),
            );
            std::fs::write(&self.original_path, "// New workspace contents").unwrap();
            assert_eq!(std::fs::read(path).unwrap(), self.expected);
            assert_eq!(&request.invocation.args[1..], &["--mode", "safe"]);
            std::fs::write(request.invocation.output_file, br#"{"val":"snapshot"}"#).unwrap();
            self.invoked
                .store(true, std::sync::atomic::Ordering::Relaxed);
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

/// `workspaceFile` confirmation binds the exact on-disk file bytes and `args`. Missing files
/// cannot be confirmed; editing the file on disk invalidates confirmation at both precheck and
/// the confirmation snapshot prepared at dispatch.
#[test]
fn workspace_file_confirmation_binds_file_bytes_and_invalidates_on_disk_edit() {
    run_test(async {
        let temp = tempfile::TempDir::new().expect("tempdir");
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("backend");
        let runs = backend.workflow_runs();

        let graph = workspace_file_script_graph("scripts/task.js", &["--mode", "safe"]);
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::Marketplace);

        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id.clone(),
                workflow_id: seeded.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
            })
            .expect("create workspaceFile run")
            .run
            .id;

        // Before file exists: preview reports missing and fingerprint is None.
        let missing_preview = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,

                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
            })
            .expect("preview missing file");
        assert!(missing_preview.requires_confirmation);
        assert_eq!(missing_preview.scripts[0].file_status, "missing");
        assert_eq!(missing_preview.scripts[0].fingerprint, None);

        // Write the script file inside the workspace.
        let scripts_dir = temp.path().join("fixture-project").join("scripts");
        std::fs::create_dir_all(&scripts_dir).expect("create scripts dir");
        let script_path = scripts_dir.join("task.js");
        let v1_code = "const fs = require('fs'); fs.writeFileSync(process.env.ORA_OUTPUT_FILE, JSON.stringify({ val: 'v1' }));";
        std::fs::write(&script_path, v1_code).expect("write v1 script");

        let workspace_root = temp.path().join("fixture-project");
        let sibling = scripts_dir.join("other.js");
        std::fs::write(&sibling, v1_code).expect("copy script bytes to a different path");
        let base = WorkflowGraph::parse(&graph).unwrap();
        let args_changed = WorkflowGraph::parse(&workspace_file_script_graph(
            "scripts/task.js",
            &["--other"],
        ))
        .unwrap();
        let path_changed = WorkflowGraph::parse(&workspace_file_script_graph(
            "scripts/other.js",
            &["--mode", "safe"],
        ))
        .unwrap();
        let digest = |g: &WorkflowGraph| {
            super::script::compute_node_fingerprint(g.node("s1").unwrap(), Some(&workspace_root))
                .unwrap()
        };
        assert_ne!(digest(&base), digest(&args_changed));
        assert_ne!(digest(&base), digest(&path_changed));

        let present_preview = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,

                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
            })
            .expect("preview present file");
        assert!(present_preview.requires_confirmation);
        assert_eq!(present_preview.scripts[0].file_status, "present");
        assert_eq!(
            present_preview.scripts[0].file_content.as_deref(),
            Some(v1_code)
        );
        assert_eq!(present_preview.scripts[0].args, vec!["--mode", "safe"]);
        let v1_fp = present_preview.scripts[0]
            .fingerprint
            .clone()
            .expect("v1 fingerprint");

        runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
            rollback: None,
            resume_plan_fingerprint: None,

            run_id: run_id.clone(),
            intent: None,
            snapshot_id: None,
            preview_id: None,
            confirmations: vec![WorkflowScriptNodeConfirmation {
                node_id: "s1".to_string(),
                fingerprint: v1_fp.clone(),
            }],
        })
        .expect("confirm v1 file");

        let recorder = Arc::new(SnapshotRecordingBackend {
            original_path: script_path.clone(),
            expected: v1_code.as_bytes().to_vec(),
            invoked: std::sync::atomic::AtomicBool::new(false),
        });
        runs.script_attempts_for_test()
            .set_backend_override(Some(recorder.clone()));
        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect("start confirmed workspaceFile run");
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Succeeded
        );

        assert!(recorder.invoked.load(std::sync::atomic::Ordering::Relaxed));
        runs.script_attempts_for_test().set_backend_override(None);

        // Modify the script file on disk -> invalidates confirmation at both precheck and dispatch!
        let v2_code = "const fs = require('fs'); fs.writeFileSync(process.env.ORA_OUTPUT_FILE, JSON.stringify({ val: 'v2-tampered' }));";
        std::fs::write(&script_path, v2_code).expect("modify script on disk");

        let restart_err = runs
            .restart(RestartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .expect_err("modified workspaceFile must block restart");
        assert_eq!(
            restart_err.public_error().code(),
            "workflow_script_origin_blocked"
        );

        // Direct engine dispatch gate check also rejects the modified file.
        let repo = SqliteWorkflowRunEngineRepository::new(runs.pool_for_test().clone());
        let ctx = repo
            .find_execution_context(&WorkflowRunId::new(&run_id))
            .expect("load ctx")
            .expect("ctx exists");
        let parsed = WorkflowGraph::parse(&ctx.graph_json).expect("parse graph");
        let node = parsed.node("s1").expect("s1 node");
        let config = node.script_config.as_ref().expect("script config");
        assert!(
            prepare_confirmed_script(
                runs.pool_for_test(),
                &ctx,
                node,
                config,
                &temp.path().join("fixture-project"),
            )
            .is_err(),
            "dispatch gate must fail closed when workspaceFile changed on disk"
        );

        std::fs::write(&script_path, vec![b' '; 64 * 1024 + 1]).expect("write oversized file");
        let large = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,

                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
            })
            .expect("preview oversized file");
        assert_eq!(large.scripts[0].file_status, "too_large");
        assert_eq!(large.scripts[0].fingerprint, None);
        assert!(
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback: None,
                resume_plan_fingerprint: None,

                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "s1".to_string(),
                    fingerprint: v1_fp,
                }],
            })
            .is_err()
        );
        std::fs::write(&script_path, v2_code).expect("restore the second version");

        // Re-confirming against v2 allows restart to succeed.
        let v2_preview = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,

                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
            })
            .expect("preview v2");
        assert!(v2_preview.requires_confirmation);
        let v2_fp = v2_preview.scripts[0].fingerprint.clone().expect("v2 fp");
        runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
            rollback: None,
            resume_plan_fingerprint: None,

            run_id: run_id.clone(),
            intent: None,
            snapshot_id: None,
            preview_id: None,
            confirmations: vec![WorkflowScriptNodeConfirmation {
                node_id: "s1".to_string(),
                fingerprint: v2_fp,
            }],
        })
        .expect("confirm v2");
        runs.restart(RestartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect("restart after v2 confirmation");
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Succeeded
        );
    });
}

/// Restart rechecks the settled prefix after failure or cancellation. Resume preserves it.
#[test]
fn restarting_a_terminal_run_requires_confirmation_for_its_settled_script_prefix() {
    run_test(async {
        use WorkflowRunScriptConfirmationIntent::{Restart, Resume, Start};
        for (terminal, handled_prefix) in [
            (WorkflowRunStatus::Failed, false),
            (WorkflowRunStatus::Cancelled, false),
            (WorkflowRunStatus::Failed, true),
        ] {
            let temp = tempfile::TempDir::new().unwrap();
            let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
            let runs = backend.workflow_runs();
            let mut graph: Value =
                serde_json::from_str(&workspace_file_script_graph("scripts/a.js", &[])).unwrap();
            let mut second = graph["nodes"][1].clone();
            second["id"] = json!("s2");
            second["data"]["scriptConfig"]["source"]["path"] = json!("scripts/b.js");
            graph["nodes"].as_array_mut().unwrap().push(second);
            graph["edges"][1]["target"] = json!("s2");
            if handled_prefix {
                graph["nodes"][1]["data"]["failureStrategy"] = json!("failBranch");
                graph["edges"][1]["sourceHandle"] = json!("fail");
            }
            graph["edges"]
                .as_array_mut()
                .unwrap()
                .push(json!({"source":"s2","target":"out"}));
            let graph = if handled_prefix {
                json!({"schemaVersion":3,"graph":graph})
            } else {
                graph
            };
            let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph.to_string());
            set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::FileImport);
            let scripts = temp.path().join("fixture-project").join("scripts");
            std::fs::create_dir_all(&scripts).unwrap();
            let success = r#"require("fs").writeFileSync(process.env.ORA_OUTPUT_FILE, JSON.stringify({ val: "ok" }));"#;
            std::fs::write(
                scripts.join("a.js"),
                if handled_prefix {
                    "process.exit(1);"
                } else {
                    success
                },
            )
            .unwrap();
            let second_script = if terminal == WorkflowRunStatus::Cancelled {
                "setInterval(() => {}, 1000);"
            } else {
                "process.exit(1);"
            };
            std::fs::write(scripts.join("b.js"), second_script).unwrap();
            let run_id = runs
                .create(CreateWorkflowRunRequest {
                    workspace_id: seeded.workspace_id,
                    workflow_id: seeded.workflow_id.clone(),
                    locale: WorkflowRunLocale::EnUs,
                    snapshot_id: None,
                    kickoff_input: None,
                    name: None,
                    inject_last_failure: None,
                })
                .unwrap()
                .run
                .id;
            let preview = |intent| {
                runs.preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    rollback: None,

                    run_id: run_id.clone(),
                    intent: Some(intent),
                    snapshot_id: None,
                    preview_id: None,
                })
                .unwrap()
            };
            let confirm =
                |intent, materials: ora_contracts::PreviewWorkflowRunScriptConfirmationResponse| {
                    runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                        rollback: None,
                        resume_plan_fingerprint: None,

                        run_id: run_id.clone(),
                        intent: Some(intent),
                        snapshot_id: None,
                        preview_id: None,
                        confirmations: materials
                            .scripts
                            .into_iter()
                            .map(|item| WorkflowScriptNodeConfirmation {
                                node_id: item.node_id,
                                fingerprint: item.fingerprint.unwrap(),
                            })
                            .collect(),
                    })
                };
            confirm(Start, preview(Start)).unwrap();
            runs.start(StartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap();
            if terminal == WorkflowRunStatus::Cancelled {
                let repo = SqliteWorkflowRunEngineRepository::new(runs.pool_for_test().clone());
                let started = Instant::now();
                loop {
                    let nodes = repo.list_node_runs(&WorkflowRunId::new(&run_id)).unwrap();
                    if nodes.iter().any(|node| {
                        node.node_id == "s2"
                            && node.status == ora_domain::WorkflowNodeStatus::Running
                    }) {
                        break;
                    }
                    assert!(
                        started.elapsed() < Duration::from_secs(10),
                        "second script was never dispatched"
                    );
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                runs.cancel(ora_contracts::CancelWorkflowRunRequest {
                    run_id: run_id.clone(),
                })
                .await
                .unwrap();
            }
            assert_eq!(wait_for_run_terminal(&backend, &run_id).await, terminal);
            if handled_prefix {
                let repo = SqliteWorkflowRunEngineRepository::new(runs.pool_for_test().clone());
                assert!(
                    repo.list_node_runs(&WorkflowRunId::new(&run_id))
                        .unwrap()
                        .iter()
                        .any(|node| node.status == ora_domain::WorkflowNodeStatus::FailedHandled)
                );
            }

            std::fs::write(
                scripts.join("a.js"),
                format!("// Changed after success\n{success}"),
            )
            .unwrap();
            std::fs::write(scripts.join("b.js"), success).unwrap();
            let restart = || {
                runs.restart(RestartWorkflowRunRequest {
                    run_id: run_id.clone(),
                })
            };
            assert_eq!(
                restart().unwrap_err().public_error().code(),
                "workflow_script_origin_blocked"
            );
            if terminal == WorkflowRunStatus::Failed {
                let context = SqliteWorkflowRunEngineRepository::new(runs.pool_for_test().clone())
                    .find_execution_context(&WorkflowRunId::new(&run_id))
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    ConfirmedScriptExecutionGate::new(runs.pool_for_test().clone())
                        .check_run_wave(
                            &context,
                            &WorkflowGraph::parse(&graph.to_string()).unwrap(),
                            &ora_application::WorkflowRunWavePayload::new(
                                context.run.payload.as_deref()
                            )
                        )
                        .unwrap(),
                    Some(()),
                );
                let store =
                    ora_db::workflow_debug::WorkflowDebugStore::new(runs.pool_for_test().clone());
                assert_eq!(
                    store
                        .effective_scripts_for_run_wave(&run_id)
                        .unwrap()
                        .into_iter()
                        .map(|entry| entry.node.id)
                        .collect::<Vec<_>>(),
                    vec!["s2"],
                );
                // A new snapshot must use the same atomic recovery dispatch subset:
                // the already-settled prefix is retained even though its file bytes changed.
                let published = backend
                    .workflows()
                    .publish(PublishWorkflowRequest {
                        workflow_id: seeded.workflow_id.clone(),
                        version: None,
                    })
                    .unwrap();
                let switched_preview = runs
                    .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                        rollback: None,

                        run_id: run_id.clone(),
                        intent: Some(Resume),
                        snapshot_id: Some(published.snapshot.id.clone()),
                        preview_id: None,
                    })
                    .unwrap();
                assert_eq!(
                    switched_preview
                        .scripts
                        .iter()
                        .map(|item| item.node_id.as_str())
                        .collect::<Vec<_>>(),
                    vec!["s2"],
                );
                assert!(!switched_preview.scripts[0].confirmed);
                let resume_preview = preview(Resume);
                assert_eq!(
                    resume_preview
                        .scripts
                        .iter()
                        .map(|item| item.node_id.as_str())
                        .collect::<Vec<_>>(),
                    vec!["s2"]
                );
                assert_eq!(
                    confirm(Restart, resume_preview)
                        .unwrap_err()
                        .public_error()
                        .code(),
                    "workflow_script_origin_blocked"
                );
            }
            let restart_preview = preview(Restart);
            assert_eq!(
                restart_preview
                    .scripts
                    .iter()
                    .map(|item| item.node_id.as_str())
                    .collect::<Vec<_>>(),
                vec!["s1", "s2"]
            );
            assert_eq!(
                confirm(Restart, restart_preview).unwrap().confirmed_count,
                2
            );
            restart().unwrap();
            assert_eq!(
                wait_for_run_terminal(&backend, &run_id).await,
                WorkflowRunStatus::Succeeded
            );
        }
    });
}

/// A snapshot switch confirms only scripts that may dispatch again, even without debug revisions.
#[test]
fn snapshot_switch_resume_preserves_unconfirmed_changed_inline_prefix() {
    run_test(async {
        use WorkflowRunScriptConfirmationIntent::{Resume, Start};
        let temp = tempfile::TempDir::new().unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let success = r#"function main() { return { val: "ok" }; }"#;
        let mut graph: Value =
            serde_json::from_str(&workspace_file_script_graph("unused.js", &[])).unwrap();
        graph["nodes"][1]["data"]["scriptConfig"]["source"] =
            json!({"kind":"inline","code":success});
        let mut second = graph["nodes"][1].clone();
        second["id"] = json!("s2");
        second["data"]["scriptConfig"]["source"]["code"] =
            json!("function main() { throw new Error('expected failure'); }");
        graph["nodes"].as_array_mut().unwrap().push(second);
        graph["edges"][1]["target"] = json!("s2");
        graph["edges"]
            .as_array_mut()
            .unwrap()
            .push(json!({"source":"s2","target":"out"}));
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph.to_string());
        set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::FileImport);
        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id,
                workflow_id: seeded.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
            })
            .unwrap()
            .run
            .id;
        let confirm_preview = |intent, snapshot_id: Option<String>, expected: &[&str]| {
            let rollback = (intent == Resume).then_some(ora_contracts::ResumeRollbackMode::Keep);
            let preview = runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    rollback,
                    run_id: run_id.clone(),
                    intent: Some(intent),
                    snapshot_id: snapshot_id.clone(),
                    preview_id: None,
                })
                .unwrap();
            assert_eq!(
                preview
                    .scripts
                    .iter()
                    .map(|item| item.node_id.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
            let fingerprint = preview.resume_plan_fingerprint.clone();
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback,
                resume_plan_fingerprint: fingerprint.clone(),

                run_id: run_id.clone(),
                intent: Some(intent),
                snapshot_id,
                preview_id: None,
                confirmations: preview
                    .scripts
                    .into_iter()
                    .map(|item| WorkflowScriptNodeConfirmation {
                        node_id: item.node_id,
                        fingerprint: item.fingerprint.unwrap(),
                    })
                    .collect(),
            })
            .unwrap();
            fingerprint
        };
        confirm_preview(Start, None, &["s1", "s2"]);
        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap();
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Failed
        );
        // The changed prefix would fail if it ran again. Only the failed suffix needs confirmation.
        graph["nodes"][1]["data"]["scriptConfig"]["source"]["code"] =
            json!("function main() { throw new Error('retained prefix ran again'); }");
        graph["nodes"][3]["data"]["scriptConfig"]["source"]["code"] = json!(success);
        backend
            .workflows()
            .update_draft(UpdateDraftRequest {
                workflow_id: seeded.workflow_id.clone(),
                graph: graph.to_string(),
            })
            .unwrap();
        let snapshot_id = backend
            .workflows()
            .publish(PublishWorkflowRequest {
                workflow_id: seeded.workflow_id,
                version: None,
            })
            .unwrap()
            .snapshot
            .id;
        let fingerprint = confirm_preview(Resume, Some(snapshot_id.clone()), &["s2"]);
        runs.resume_from_failure(ResumeWorkflowRunRequest {
            script_confirmation_fingerprint: fingerprint,

            run_id: run_id.clone(),
            rollback: None,
            snapshot_id: Some(snapshot_id),
        })
        .unwrap();
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Succeeded
        );
    });
}

/// `resume_from_failure` enforces script confirmation before worktree rollback and succeeds once
/// the modified script is re-confirmed.
#[test]
fn resume_from_failure_blocks_unconfirmed_script_and_succeeds_after_confirmation() {
    run_test(async {
        let temp = tempfile::TempDir::new().expect("tempdir");
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("backend");
        let runs = backend.workflow_runs();

        let graph = workspace_file_script_graph("scripts/fail_then_fix.js", &[]);
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::FileImport);

        let scripts_dir = temp.path().join("fixture-project").join("scripts");
        std::fs::create_dir_all(&scripts_dir).expect("create scripts dir");
        let script_path = scripts_dir.join("fail_then_fix.js");
        std::fs::write(&script_path, "process.exit(1);").expect("write failing script");

        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id.clone(),
                workflow_id: seeded.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
            })
            .expect("create run")
            .run
            .id;

        let p1 = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,

                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
            })
            .expect("preview failing script");
        runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
            rollback: None,
            resume_plan_fingerprint: None,

            run_id: run_id.clone(),
            intent: None,
            snapshot_id: None,
            preview_id: None,
            confirmations: vec![WorkflowScriptNodeConfirmation {
                node_id: "s1".to_string(),
                fingerprint: p1.scripts[0].fingerprint.clone().expect("fp1"),
            }],
        })
        .expect("confirm failing script");

        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect("start failing run");
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Failed
        );

        // Fix the script on disk -> invalidates confirmation, so resume must be blocked first.
        std::fs::write(
            &script_path,
            "const fs = require('fs'); fs.writeFileSync(process.env.ORA_OUTPUT_FILE, JSON.stringify({ val: 'fixed' }));",
        )
        .expect("write fixed script");

        let resume_err = runs
            .resume_from_failure(ResumeWorkflowRunRequest {
                script_confirmation_fingerprint: None,

                run_id: run_id.clone(),
                rollback: None,
                snapshot_id: None,
            })
            .expect_err("resume must block when script changed on disk");
        assert_eq!(
            resume_err.public_error().code(),
            "workflow_script_origin_blocked"
        );

        // Confirm fixed script and resume -> succeeds.
        let p2 = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,

                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
            })
            .expect("preview fixed script");
        runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
            rollback: None,
            resume_plan_fingerprint: None,

            run_id: run_id.clone(),
            intent: None,
            snapshot_id: None,
            preview_id: None,
            confirmations: vec![WorkflowScriptNodeConfirmation {
                node_id: "s1".to_string(),
                fingerprint: p2.scripts[0].fingerprint.clone().expect("fp2"),
            }],
        })
        .expect("confirm fixed script");

        runs.resume_from_failure(ResumeWorkflowRunRequest {
            script_confirmation_fingerprint: None,

            run_id: run_id.clone(),
            rollback: None,
            snapshot_id: None,
        })
        .expect("resume succeeds after re-confirmation");
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Succeeded
        );
    });
}

/// External imported workflows (`file_import`, `package_import`, `marketplace`) that contain NO
/// `script` nodes pass both precheck and engine execution without requiring confirmation.
#[test]
fn external_imported_workflows_without_script_nodes_pass_gate_without_confirmation() {
    run_test(async {
        for origin in [
            WorkflowOrigin::FileImport,
            WorkflowOrigin::PackageImport,
            WorkflowOrigin::Marketplace,
        ] {
            let temp = tempfile::TempDir::new().expect("tempdir");
            let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("backend");
            let runs = backend.workflow_runs();
            let seeded = seeded_workflow(&temp, runs.pool_for_test(), &no_script_graph());
            set_workflow_origin(&temp, &seeded.workflow_id, origin);

            let run_id = runs
                .create(CreateWorkflowRunRequest {
                    workspace_id: seeded.workspace_id.clone(),
                    workflow_id: seeded.workflow_id.clone(),
                    locale: WorkflowRunLocale::EnUs,
                    snapshot_id: None,
                    kickoff_input: None,
                    name: None,
                    inject_last_failure: None,
                })
                .expect("create run")
                .run
                .id;

            let preview = runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    rollback: None,

                    run_id: run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: None,
                })
                .expect("preview no-script workflow");
            assert!(!preview.requires_confirmation);
            assert!(preview.scripts.is_empty());

            runs.start(StartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .expect("external workflow without script nodes must pass precheck");
            assert_eq!(
                wait_for_run_terminal(&backend, &run_id).await,
                WorkflowRunStatus::Succeeded,
                "external workflow ({origin:?}) without script nodes must succeed"
            );
            let _ = WorkflowId::new(&seeded.workflow_id);
        }
    });
}

/// Confirms the fingerprint independently binds the environment even when policy rejects it.
#[test]
fn confirmation_fingerprint_binds_custom_environment() {
    let graph = WorkflowGraph::parse(&inline_script_graph(
        "javascript",
        "function main() { return { answer: 42 }; }",
        /*working_dir*/ None,
        json!({}),
        /*timeout_ms*/ 15_000,
        /*retry_enabled*/ false,
    ))
    .unwrap();
    let node = graph.node("s1").unwrap();
    let original = super::script::compute_node_fingerprint(node, None).unwrap();

    let mut updated = node.clone();
    updated
        .script_config
        .as_mut()
        .unwrap()
        .env
        .insert("APP_MODE".to_string(), "report".to_string());
    let with_env = super::script::compute_node_fingerprint(&updated, None).unwrap();

    assert_ne!(original, with_env);
}

/// Custom environment variables are invalid at every execution entry point for non-local origins.
#[test]
fn non_local_custom_env_is_rejected_at_preview_confirm_start_and_dispatch() {
    run_test(async {
        for origin in [
            WorkflowOrigin::FileImport,
            WorkflowOrigin::PackageImport,
            WorkflowOrigin::Marketplace,
            WorkflowOrigin::Unknown,
        ] {
            let temp = tempfile::TempDir::new().unwrap();
            let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
            let runs = backend.workflow_runs();
            let graph = inline_script_graph(
                "javascript",
                "function main() { return { answer: 42 }; }",
                /*working_dir*/ None,
                json!({ "APP_MODE": "report", "REGION": "east" }),
                /*timeout_ms*/ 15_000,
                /*retry_enabled*/ false,
            );
            let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
            set_workflow_origin(&temp, &seeded.workflow_id, origin);
            let run_id = runs
                .create(CreateWorkflowRunRequest {
                    workspace_id: seeded.workspace_id,
                    workflow_id: seeded.workflow_id,
                    locale: WorkflowRunLocale::EnUs,
                    snapshot_id: None,
                    kickoff_input: None,
                    name: None,
                    inject_last_failure: None,
                })
                .unwrap()
                .run
                .id;
            let expected = PublicError::ScriptInvalidConfig(Box::new(ScriptInvalidConfigParams {
                node_id: "s1".to_string(),
                node_title: "Compute".to_string(),
                keys: vec!["APP_MODE".to_string(), "REGION".to_string()],
            }));

            let preview = runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    rollback: None,

                    run_id: run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: None,
                })
                .unwrap_err();
            assert_eq!(preview.public_error(), &expected);
            let confirm = runs
                .confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                    rollback: None,
                    resume_plan_fingerprint: None,

                    run_id: run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: None,
                    confirmations: vec![WorkflowScriptNodeConfirmation {
                        node_id: "s1".to_string(),
                        fingerprint: "stale-fingerprint".to_string(),
                    }],
                })
                .unwrap_err();
            assert_eq!(confirm.public_error(), &expected);
            let start = runs
                .start(StartWorkflowRunRequest {
                    run_id: run_id.clone(),
                })
                .unwrap_err();
            assert_eq!(start.public_error(), &expected);
            assert_eq!(
                runs.get(GetWorkflowRunRequest {
                    run_id: run_id.clone()
                })
                .unwrap()
                .run
                .status,
                WorkflowRunStatus::Pending,
            );

            let context = SqliteWorkflowRunEngineRepository::new(runs.pool_for_test().clone())
                .find_execution_context(&WorkflowRunId::new(&run_id))
                .unwrap()
                .unwrap();
            let graph = WorkflowGraph::parse(&context.graph_json).unwrap();
            let node = graph.node("s1").unwrap();
            let gate = ConfirmedScriptExecutionGate::new(runs.pool_for_test().clone());
            let dispatch = gate.check_dispatch(&context, node).unwrap_err();
            assert_eq!(dispatch.kind, NodeFailureKind::ScriptInvalidConfig);
            assert!(
                dispatch
                    .message
                    .contains("imported or its origin is unknown")
            );
            assert!(dispatch.message.contains(r#""Compute""#));
            assert!(dispatch.message.contains(r#""APP_MODE""#));
            assert!(dispatch.message.contains(r#""REGION""#));
            assert!(dispatch.message.contains("scriptConfig.inputs"));
            let preparation = prepare_confirmed_script(
                runs.pool_for_test(),
                &context,
                node,
                node.script_config.as_ref().unwrap(),
                &temp.path().join("fixture-project"),
            )
            .err()
            .expect("dispatch preparation must reject custom environment");
            assert_eq!(preparation, dispatch);
        }
    });
}

/// Local scripts receive their configured business environment variables.
#[test]
fn local_script_receives_custom_environment() {
    run_test(async {
        let temp = tempfile::TempDir::new().unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let graph = inline_script_graph(
            "javascript",
            "function main() { if (process.env.APP_MODE !== 'report') throw new Error('missing APP_MODE'); return { answer: 42 }; }",
            /*working_dir*/ None,
            json!({ "APP_MODE": "report" }),
            /*timeout_ms*/ 15_000,
            /*retry_enabled*/ false,
        );
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::Local);
        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id,
                workflow_id: seeded.workflow_id,
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
            })
            .unwrap()
            .run
            .id;
        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap();
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Succeeded
        );
    });
}

/// A truly failed run must reject rollback at entry before touching files or checkpoint refs.
#[test]
fn archived_failed_run_refuses_both_rollback_modes_without_worktree_changes() {
    run_test(async {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = super::test_fixture::init_git_workspace(&temp);
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let graph = inline_script_graph(
            "javascript",
            "process.exit(1);",
            None,
            json!({}),
            15000,
            false,
        );
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id,
                workflow_id: seeded.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
            })
            .unwrap()
            .run
            .id;
        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap();
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Failed
        );
        let file = workspace.join("README.md");
        std::fs::write(&file, "keep me").unwrap();
        let refs = || {
            let output = std::process::Command::new("git")
                .current_dir(&workspace)
                .args(["for-each-ref", "refs/ora/checkpoints/"])
                .output()
                .unwrap();
            assert!(output.status.success());
            output.stdout
        };
        let before = refs();
        backend
            .workflows()
            .delete(DeleteWorkflowRequest {
                workflow_id: seeded.workflow_id,
            })
            .unwrap();
        let archive = runs
            .get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap();
        for mode in [
            ora_contracts::ResumeRollbackMode::NodeFiles,
            ora_contracts::ResumeRollbackMode::Checkpoint,
        ] {
            let error = runs
                .resume_from_failure(ResumeWorkflowRunRequest {
                    script_confirmation_fingerprint: None,
                    run_id: run_id.clone(),
                    rollback: Some(mode),
                    snapshot_id: None,
                })
                .unwrap_err();
            assert_eq!(
                error.public_error(),
                &PublicError::WorkflowRunWorkflowDeleted(
                    ora_contracts::WorkflowRunWorkflowDeletedParams {
                        pre_rollback_checkpoint: None
                    }
                )
            );
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep me");
            assert_eq!(refs(), before);
            assert_eq!(
                runs.get(GetWorkflowRunRequest {
                    run_id: run_id.clone()
                })
                .unwrap(),
                archive
            );
        }
    });
}

/// Uses the same public file recovery entry points as the UI and actual Git checkpoints.
#[test]
fn recovery_rejects_stale_checkpoint_and_confirmation_and_allows_archive() {
    run_test(async {
        use ora_contracts::{
            PreviewRollbackRecoveryRequest, RestoreRollbackRecoveryRequest, ResumeRollbackMode,
            RollbackRecoveryChange, RollbackRecoveryOperation,
        };
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = super::test_fixture::init_git_workspace(&temp);
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let graph = inline_script_graph(
            "javascript",
            "process.exit(1);",
            None,
            json!({}),
            15000,
            false,
        );
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id,
                workflow_id: seeded.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
            })
            .unwrap()
            .run
            .id;
        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap();
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Failed
        );
        let id = WorkflowRunId::new(&run_id);
        let file = workspace.join("README.md");
        let origin = super::checkpoint::take_checkpoint(
            &workspace,
            &id,
            "s1",
            &ora_domain::WorkflowNodeRunId::new("recovery-origin"),
        )
        .commit_oid
        .unwrap();
        let db_path = temp.path().join("ora.sqlite3");
        let seed_checkpoint = || {
            assert_eq!(rusqlite::Connection::open(&db_path).unwrap().execute(
                "UPDATE workflow_node_runs SET payload=json_set(COALESCE(payload,'{}'),'$.checkpoint',?2) WHERE run_id=?1 AND node_id='s1' AND is_deleted=0",
                rusqlite::params![run_id, origin],
            ).unwrap(), 1);
        };
        seed_checkpoint();
        backend
            .workflows()
            .update_draft(UpdateDraftRequest {
                workflow_id: seeded.workflow_id.clone(),
                graph: graph.clone(),
            })
            .unwrap();
        let published = backend
            .workflows()
            .publish(PublishWorkflowRequest {
                workflow_id: seeded.workflow_id.clone(),
                version: None,
            })
            .unwrap();
        let rollback = |contents: &str, switch: bool| {
            std::fs::write(&file, contents).unwrap();
            let path = db_path.clone();
            let run = run_id.clone();
            let marker = contents.to_string();
            let error = super::rollback::with_after_rollback_for_test(move || {
                assert_eq!(rusqlite::Connection::open(path).unwrap().execute(
                    "UPDATE workflow_runs SET payload=json_set(COALESCE(payload,'{}'),'$.recoveryTestMarker',?2) WHERE id=?1",
                    rusqlite::params![run, marker],
                ).unwrap(), 1);
            }, || runs.resume_from_failure(ResumeWorkflowRunRequest {
                run_id: run_id.clone(), rollback: Some(ResumeRollbackMode::Checkpoint),
                snapshot_id: switch.then(|| published.snapshot.id.clone()), script_confirmation_fingerprint: None,
            })).unwrap_err();
            let PublicError::WorkflowSnapshotIncompatibleWithResume(params) = error.public_error()
            else {
                panic!("{error:?}");
            };
            assert_eq!(params.reason, "snapshot_resume_changed");
            params.pre_rollback_checkpoint.clone().unwrap()
        };
        let first = rollback("first file\n", false);
        let latest = rollback("second file\n", true);
        assert_ne!(first, latest);
        let preview = |checkpoint: &str| {
            runs.preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: checkpoint.into(),
            })
        };
        assert!(preview(&first).is_err());
        let original = preview(&latest).unwrap();
        assert_eq!(
            original.changes,
            vec![RollbackRecoveryChange {
                path: "README.md".into(),
                operation: RollbackRecoveryOperation::Restore
            }]
        );
        let restore = |checkpoint: &str, confirmation: String| {
            runs.restore_rollback_recovery(RestoreRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: checkpoint.to_string(),
                confirmation,
            })
        };
        std::fs::write(&file, "user edit\n").unwrap();
        assert!(restore(&latest, original.confirmation).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "user edit\n");
        runs.resume_from_failure(ResumeWorkflowRunRequest {
            run_id: run_id.clone(),
            rollback: Some(ResumeRollbackMode::Keep),
            snapshot_id: None,
            script_confirmation_fingerprint: None,
        })
        .unwrap();
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Failed
        );
        assert!(
            preview(&latest).is_err(),
            "a successful resume invalidates the old generation"
        );
        seed_checkpoint();
        let before_restart = rollback("before restart\n", false);
        runs.restart(RestartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap();
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Failed
        );
        assert!(
            preview(&before_restart).is_err(),
            "a full restart invalidates the old generation"
        );
        seed_checkpoint();
        let archived_checkpoint = rollback("archived file\n", false);
        let fresh = preview(&archived_checkpoint).unwrap();
        let lock = std::rc::Rc::new(std::cell::RefCell::new(None));
        let lock_slot = lock.clone();
        let root = workspace.clone();
        let before = std::fs::read(&file).unwrap();
        let failed = super::rollback::recovery::with_snapshot_hook(
            move |name, after| {
                assert!(!after, "a failed checkpoint must not enter the write phase");
                let path = root
                    .join(".git")
                    .join("refs")
                    .join("ora")
                    .join("checkpoints")
                    .join(format!("{name}.lock"));
                std::fs::write(&path, "held lock").unwrap();
                lock_slot.replace(Some(path));
            },
            || restore(&archived_checkpoint, fresh.confirmation.clone()),
        )
        .unwrap_err();
        assert!(
            matches!(failed.public_error(), PublicError::InternalError(params) if params.pre_restore_checkpoint.is_none())
        );
        assert_eq!(std::fs::read(&file).unwrap(), before);
        std::fs::remove_file(lock.borrow_mut().take().unwrap()).unwrap();
        let changed_file = file.clone();
        let new_file = workspace.join("unconfirmed.txt");
        let created = new_file.clone();
        let failed = super::rollback::recovery::with_snapshot_hook(
            move |_, after| {
                if after {
                    std::fs::write(&changed_file, "external save\n").unwrap();
                    std::fs::write(&created, "unconfirmed\n").unwrap();
                }
            },
            || restore(&archived_checkpoint, fresh.confirmation),
        )
        .unwrap_err();
        assert!(
            matches!(failed.public_error(), PublicError::InternalError(params) if params.pre_restore_checkpoint.is_some())
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "external save\n");
        assert_eq!(std::fs::read_to_string(&new_file).unwrap(), "unconfirmed\n");
        let fresh = preview(&archived_checkpoint).unwrap();
        assert!(
            fresh
                .changes
                .iter()
                .any(|change| change.path == "unconfirmed.txt"
                    && change.operation == RollbackRecoveryOperation::Delete)
        );
        backend
            .workflows()
            .delete(DeleteWorkflowRequest {
                workflow_id: seeded.workflow_id,
            })
            .unwrap();
        let archived = runs
            .get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap();
        let recovered = restore(&archived_checkpoint, fresh.confirmation).unwrap();
        assert!(!recovered.pre_restore_checkpoint.is_empty());
        assert!(
            !new_file.exists(),
            "the newly confirmed deletion must execute"
        );
        assert_eq!(
            std::fs::read_to_string(&file)
                .unwrap()
                .replace("\r\n", "\n"),
            "archived file\n"
        );
        assert_eq!(
            runs.get(GetWorkflowRunRequest { run_id }).unwrap(),
            archived
        );
    });
}
/// Deleting a workflow removes its confirmations, and stale writes cannot recreate them.
#[test]
fn deleting_workflow_removes_script_confirmations() {
    run_test(async {
        let temp = tempfile::TempDir::new().unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let graph = inline_script_graph(
            "javascript",
            "function main() { return { answer: 1 }; }",
            /*working_dir*/ None,
            json!({}),
            15_000,
            /*retry_enabled*/ false,
        );
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::FileImport);
        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id.clone(),
                workflow_id: seeded.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
            })
            .unwrap()
            .run
            .id;
        let preview = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,

                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
            })
            .unwrap();
        let fingerprint = preview.scripts[0].fingerprint.clone().unwrap();
        runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
            rollback: None,
            resume_plan_fingerprint: None,

            run_id: run_id.clone(),
            intent: None,
            snapshot_id: None,
            preview_id: None,
            confirmations: vec![WorkflowScriptNodeConfirmation {
                node_id: "s1".to_string(),
                fingerprint: fingerprint.clone(),
            }],
        })
        .unwrap();
        let repo = SqliteWorkflowScriptConfirmationRepository::new(runs.pool_for_test().clone());
        let workflow_id = WorkflowId::new(&seeded.workflow_id);
        assert!(repo.is_confirmed(&workflow_id, "s1", &fingerprint).unwrap());
        assert!(
            backend
                .workflows()
                .delete(DeleteWorkflowRequest {
                    workflow_id: seeded.workflow_id.clone(),
                })
                .is_err(),
            "a live run prevents workflow deletion"
        );
        assert!(repo.is_confirmed(&workflow_id, "s1", &fingerprint).unwrap());

        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap();
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Succeeded,
        );
        backend
            .workflows()
            .delete(DeleteWorkflowRequest {
                workflow_id: seeded.workflow_id.clone(),
            })
            .unwrap();
        assert!(!repo.is_confirmed(&workflow_id, "s1", &fingerprint).unwrap());
        assert!(
            runs.get(ora_contracts::GetWorkflowRunRequest {
                run_id: run_id.clone()
            })
            .unwrap()
            .workflow_deleted
        );
        assert!(matches!(
            repo.confirm_all(&workflow_id, &run_id, &[("s1".to_string(), fingerprint)], 1),
            Err(error) if matches!(error.downcast_ref::<ora_db::DatabaseError>(), Some(ora_db::DatabaseError::WorkflowRunWorkflowDeleted))
        ));
        assert_eq!(
            runs.restart(ora_contracts::RestartWorkflowRunRequest {
                run_id: run_id.clone()
            })
            .expect_err("archived runs cannot restart")
            .public_error()
            .code(),
            "workflow_run_workflow_deleted",
        );
        let archive = runs
            .get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap();
        let refusals = [
            runs.diagnose_node_failure(ora_contracts::DiagnoseWorkflowNodeFailureRequest {
                run_id: run_id.clone(),
                node_id: "historical".into(),
            })
            .await
            .unwrap_err(),
            runs.retry_blocked_node(ora_contracts::RetryBlockedWorkflowNodeRequest {
                run_id: run_id.clone(),
                node_run_id: "historical".into(),
                additional_prompt: None,
            })
            .await
            .unwrap_err(),
            runs.start(StartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap_err(),
            runs.preview_resume(ora_contracts::PreviewWorkflowRunResumeRequest {
                run_id: run_id.clone(),
            })
            .unwrap_err(),
            runs.resume_from_failure(ResumeWorkflowRunRequest {
                script_confirmation_fingerprint: None,
                run_id: run_id.clone(),
                rollback: Some(ora_contracts::ResumeRollbackMode::NodeFiles),
                snapshot_id: None,
            })
            .unwrap_err(),
            runs.preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,
                intent: None,
                preview_id: None,
                run_id: run_id.clone(),
                snapshot_id: None,
            })
            .unwrap_err(),
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback: None,
                resume_plan_fingerprint: None,
                intent: None,
                preview_id: None,
                run_id: run_id.clone(),
                snapshot_id: None,
                confirmations: vec![],
            })
            .unwrap_err(),
            runs.debug_preview(ora_contracts::PreviewWorkflowDebugRequest {
                run_id: run_id.clone(),
                selection: ora_contracts::WorkflowDebugSelection::NodeRunId("historical".into()),
                base_revision: 0,
                patch: vec![],
            })
            .unwrap_err(),
            runs.debug_commit(ora_contracts::CommitWorkflowDebugRequest {
                run_id: run_id.clone(),
                request_id: "late".into(),
                preview_id: "historical".into(),
            })
            .await
            .unwrap_err(),
            runs.update_input(ora_contracts::UpdateWorkflowRunInputRequest {
                run_id: run_id.clone(),
                input: Some("changed".into()),
                variables: Default::default(),
            })
            .unwrap_err(),
        ];
        for refusal in refusals {
            assert_eq!(
                refusal.public_error().code(),
                "workflow_run_workflow_deleted"
            );
        }
        assert_eq!(
            runs.get(GetWorkflowRunRequest {
                run_id: run_id.clone()
            })
            .unwrap(),
            archive
        );
        assert_eq!(
            runs.create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id,
                workflow_id: seeded.workflow_id,
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
            })
            .unwrap_err()
            .public_error()
            .code(),
            "workflow_not_found"
        );
        runs.delete(DeleteWorkflowRunRequest { run_id }).unwrap();
    });
}

/// Workflows with `unknown` origin fail closed at dispatch time for both inline and workspaceFile
/// scripts when unconfirmed.
#[test]
fn unknown_origin_script_is_rejected_at_dispatch_time() {
    run_test(async {
        let temp = tempfile::TempDir::new().unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let gate = ConfirmedScriptExecutionGate::new(runs.pool_for_test().clone());

        // 1. Inline script with unknown origin.
        let inline_graph = inline_script_graph(
            "javascript",
            "function main() { return { answer: 1 }; }",
            None,
            json!({}),
            15_000,
            false,
        );
        let inline_seeded = seeded_workflow(&temp, runs.pool_for_test(), &inline_graph);
        set_workflow_origin(&temp, &inline_seeded.workflow_id, WorkflowOrigin::Unknown);
        let inline_run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: inline_seeded.workspace_id,
                workflow_id: inline_seeded.workflow_id,
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
            })
            .unwrap()
            .run
            .id;

        let inline_ctx = SqliteWorkflowRunEngineRepository::new(runs.pool_for_test().clone())
            .find_execution_context(&WorkflowRunId::new(&inline_run_id))
            .unwrap()
            .unwrap();
        let inline_parsed = WorkflowGraph::parse(&inline_ctx.graph_json).unwrap();
        let inline_node = inline_parsed.node("s1").unwrap();
        assert!(
            gate.check_dispatch(&inline_ctx, inline_node).is_err(),
            "unknown origin inline script must fail closed at check_dispatch"
        );
        assert!(
            prepare_confirmed_script(
                runs.pool_for_test(),
                &inline_ctx,
                inline_node,
                inline_node.script_config.as_ref().unwrap(),
                &temp.path().join("fixture-project"),
            )
            .is_err(),
            "unknown origin inline script must fail closed at prepare_confirmed_script"
        );

        // 2. Workspace file script with unknown origin.
        let file_temp = tempfile::TempDir::new().unwrap();
        let file_backend =
            Backend::open(backend_paths(file_temp.path(), file_temp.path())).unwrap();
        let file_runs = file_backend.workflow_runs();
        let scripts_dir = file_temp.path().join("fixture-project").join("scripts");
        std::fs::create_dir_all(&scripts_dir).unwrap();
        std::fs::write(scripts_dir.join("unknown_origin.js"), "console.log('hi');").unwrap();
        let file_graph = workspace_file_script_graph("scripts/unknown_origin.js", &[]);
        let file_seeded = seeded_workflow(&file_temp, file_runs.pool_for_test(), &file_graph);
        set_workflow_origin(
            &file_temp,
            &file_seeded.workflow_id,
            WorkflowOrigin::Unknown,
        );
        let file_run_id = file_runs
            .create(CreateWorkflowRunRequest {
                workspace_id: file_seeded.workspace_id,
                workflow_id: file_seeded.workflow_id,
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
            })
            .unwrap()
            .run
            .id;

        let file_ctx = SqliteWorkflowRunEngineRepository::new(file_runs.pool_for_test().clone())
            .find_execution_context(&WorkflowRunId::new(&file_run_id))
            .unwrap()
            .unwrap();
        let file_parsed = WorkflowGraph::parse(&file_ctx.graph_json).unwrap();
        let file_node = file_parsed.node("s1").unwrap();
        assert!(
            prepare_confirmed_script(
                file_runs.pool_for_test(),
                &file_ctx,
                file_node,
                file_node.script_config.as_ref().unwrap(),
                &file_temp.path().join("fixture-project"),
            )
            .is_err(),
            "unknown origin workspaceFile script must fail closed at dispatch"
        );
    });
}

/// Non-UTF-8 workspace files (such as UTF-16LE PowerShell scripts or binary payloads) are rejected
/// at preview, confirmation, start, and dispatch.
#[test]
fn non_utf8_workspace_file_is_rejected_at_preview_confirm_start_and_dispatch() {
    run_test(async {
        let temp = tempfile::TempDir::new().unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();

        let graph = workspace_file_script_graph("scripts/utf16.ps1", &[]);
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::FileImport);

        let scripts_dir = temp.path().join("fixture-project").join("scripts");
        std::fs::create_dir_all(&scripts_dir).unwrap();
        // UTF-16LE BOM + "echo 1"
        let utf16_bytes: &[u8] = &[
            0xFF, 0xFE, b'e', 0x00, b'c', 0x00, b'h', 0x00, b'o', 0x00, b' ', 0x00, b'1', 0x00,
        ];
        std::fs::write(scripts_dir.join("utf16.ps1"), utf16_bytes).unwrap();

        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id,
                workflow_id: seeded.workflow_id,
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
            })
            .unwrap()
            .run
            .id;

        let preview = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,

                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
            })
            .unwrap();
        assert!(preview.requires_confirmation);
        assert_eq!(preview.scripts[0].file_status, "invalid_encoding");
        assert_eq!(preview.scripts[0].file_content, None);
        assert_eq!(preview.scripts[0].fingerprint, None);

        assert_eq!(
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback: None,
                resume_plan_fingerprint: None,

                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "s1".to_string(),
                    fingerprint: "bogus-fp".to_string(),
                }],
            })
            .unwrap_err()
            .public_error()
            .code(),
            "workflow_script_origin_blocked"
        );

        assert_eq!(
            runs.start(StartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap_err()
            .public_error()
            .code(),
            "workflow_script_origin_blocked"
        );

        let ctx = SqliteWorkflowRunEngineRepository::new(runs.pool_for_test().clone())
            .find_execution_context(&WorkflowRunId::new(&run_id))
            .unwrap()
            .unwrap();
        let parsed = WorkflowGraph::parse(&ctx.graph_json).unwrap();
        let node = parsed.node("s1").unwrap();
        assert!(
            prepare_confirmed_script(
                runs.pool_for_test(),
                &ctx,
                node,
                node.script_config.as_ref().unwrap(),
                &temp.path().join("fixture-project"),
            )
            .is_err(),
            "non-UTF-8 workspace file must fail closed at dispatch"
        );
    });
}

/// End-to-end check that local Python workflows keep user site-packages enabled while confirmed
/// non-local Python workflows (both inline and workspaceFile) run in isolated UTF-8 mode (`-I -X utf8`).
#[test]
fn python_workflow_origin_controls_user_site_isolation_end_to_end() {
    let Ok(resolved) = super::script::probe_interpreter(ora_application::ScriptRuntime::Python)
    else {
        return;
    };
    run_test(async {
        let user_base = tempfile::TempDir::new().unwrap();
        let probe_output = std::process::Command::new(&resolved.program)
            .args(&resolved.prefix_args)
            .args(["-c", "import site; print(site.getusersitepackages())"])
            .env("PYTHONUSERBASE", user_base.path())
            .output()
            .expect("probe python user site-packages");
        assert!(probe_output.status.success());
        let user_site = std::path::PathBuf::from(
            String::from_utf8(probe_output.stdout)
                .expect("utf8 path")
                .trim(),
        );
        std::fs::create_dir_all(&user_site).unwrap();
        std::fs::write(user_site.join("ora_e2e_user_pkg.py"), "ANSWER = 77\n").unwrap();

        // 1. Local workflow imports user-site package via PYTHONUSERBASE.
        {
            let temp = tempfile::TempDir::new().unwrap();
            let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
            let runs = backend.workflow_runs();
            let graph = inline_script_graph(
                "python",
                "import ora_e2e_user_pkg\ndef main(inputs):\n    return {'answer': ora_e2e_user_pkg.ANSWER}\n",
                None,
                json!({ "PYTHONUSERBASE": user_base.path().to_string_lossy() }),
                15_000,
                false,
            );
            let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
            let run_id = runs
                .create(CreateWorkflowRunRequest {
                    workspace_id: seeded.workspace_id,
                    workflow_id: seeded.workflow_id,
                    locale: WorkflowRunLocale::EnUs,
                    snapshot_id: None,
                    kickoff_input: None,
                    name: None,
                    inject_last_failure: None,
                })
                .unwrap()
                .run
                .id;
            runs.start(StartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .expect("start local python workflow");
            assert_eq!(
                wait_for_run_terminal(&backend, &run_id).await,
                WorkflowRunStatus::Succeeded
            );
        }

        // 2. Confirmed non-local inline Python workflow runs with `-I -X utf8`.
        {
            let temp = tempfile::TempDir::new().unwrap();
            let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
            let runs = backend.workflow_runs();
            let graph = inline_script_graph(
                "python",
                "import sys\ndef main(inputs):\n    assert sys.flags.isolated == 1 and sys.flags.no_user_site == 1 and sys.flags.ignore_environment == 1 and sys.flags.utf8_mode == 1\n    return {'answer': 1}\n",
                None,
                json!({}),
                15_000,
                false,
            );
            let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
            set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::Marketplace);
            let run_id = runs
                .create(CreateWorkflowRunRequest {
                    workspace_id: seeded.workspace_id,
                    workflow_id: seeded.workflow_id,
                    locale: WorkflowRunLocale::EnUs,
                    snapshot_id: None,
                    kickoff_input: None,
                    name: None,
                    inject_last_failure: None,
                })
                .unwrap()
                .run
                .id;
            let preview = runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    rollback: None,

                    run_id: run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: None,
                })
                .unwrap();
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback: None,
                resume_plan_fingerprint: None,

                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "s1".to_string(),
                    fingerprint: preview.scripts[0].fingerprint.clone().unwrap(),
                }],
            })
            .unwrap();
            runs.start(StartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .expect("start confirmed non-local inline python workflow");
            assert_eq!(
                wait_for_run_terminal(&backend, &run_id).await,
                WorkflowRunStatus::Succeeded
            );
        }

        // 3. Confirmed non-local workspaceFile Python workflow runs with `-I -X utf8`.
        {
            let temp = tempfile::TempDir::new().unwrap();
            let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
            let runs = backend.workflow_runs();
            let scripts_dir = temp.path().join("fixture-project").join("scripts");
            std::fs::create_dir_all(&scripts_dir).unwrap();
            std::fs::write(
                scripts_dir.join("check_isolated.py"),
                "import json, os, sys\nassert sys.flags.isolated == 1 and sys.flags.no_user_site == 1 and sys.flags.ignore_environment == 1 and sys.flags.utf8_mode == 1\nwith open(os.environ['ORA_OUTPUT_FILE'], 'w', encoding='utf-8') as fh:\n    json.dump({'val': 'isolated'}, fh)\n",
            )
            .unwrap();
            let graph = serde_json::json!({
                "nodes": [
                    {"id":"start","data":{"kind":"start"}},
                    {"id":"s1","data":{
                        "kind":"script",
                        "title":"Check Isolated Python File",
                        "scriptConfig":{
                            "runtime":"python",
                            "source":{"kind":"workspaceFile","path":"scripts/check_isolated.py","args":[]},
                            "outputs":[{"name":"val","valueType":"string"}],
                            "timeoutMs":15000,
                            "env":{}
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
            set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::FileImport);
            let run_id = runs
                .create(CreateWorkflowRunRequest {
                    workspace_id: seeded.workspace_id,
                    workflow_id: seeded.workflow_id,
                    locale: WorkflowRunLocale::EnUs,
                    snapshot_id: None,
                    kickoff_input: None,
                    name: None,
                    inject_last_failure: None,
                })
                .unwrap()
                .run
                .id;
            let preview = runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    rollback: None,

                    run_id: run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: None,
                })
                .unwrap();
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback: None,
                resume_plan_fingerprint: None,

                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "s1".to_string(),
                    fingerprint: preview.scripts[0].fingerprint.clone().unwrap(),
                }],
            })
            .unwrap();
            runs.start(StartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .expect("start confirmed non-local file python workflow");
            assert_eq!(
                wait_for_run_terminal(&backend, &run_id).await,
                WorkflowRunStatus::Succeeded
            );
        }
    });
}

/// A real confirmed upstream script changes a foreach member's workspace entry after start.
/// The dispatched member's byte gate must fail the entire run despite foreach's continue policy.
#[test]
fn changed_foreach_entry_at_dispatch_fails_entire_run() {
    run_test(async {
        let temp = tempfile::TempDir::new().unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let graph = json!({
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"mutator","data":{"kind":"script","scriptConfig":{
                    "runtime":"javascript",
                    "source":{"kind":"workspaceFile","path":"mutator.cjs","args":[]},
                    "outputs":[{"name":"items","valueType":"array[number]"}],
                    "timeoutMs":15000
                }}},
                {"id":"iter","data":{"kind":"iteration","iterationConfig":{
                    "iteratorSelector":["mutator","items"],"collectSelector":["child","val"],
                    "errorStrategy":"continue","maxIterations":10
                }}},
                {"id":"child","parentId":"iter","data":{"kind":"script","scriptConfig":{
                    "runtime":"javascript",
                    "source":{"kind":"workspaceFile","path":"child.cjs","args":[]},
                    "outputs":[{"name":"val","valueType":"number"}],
                    "timeoutMs":15000
                }}},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"mutator"},{"source":"mutator","target":"iter"},
                {"source":"iter","target":"child"},{"source":"iter","target":"out"}
            ]
        })
        .to_string();
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::Marketplace);
        let workspace = temp.path().join("fixture-project");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("child.cjs"), "const fs = require('node:fs'); fs.writeFileSync(process.env.ORA_OUTPUT_FILE, JSON.stringify({val: 1}));").unwrap();
        std::fs::write(workspace.join("mutator.cjs"), r#"const fs = require('node:fs');
            fs.writeFileSync('child.cjs', "require('node:fs').writeFileSync('unexpected-dispatch', 'ran');");
            fs.writeFileSync(process.env.ORA_OUTPUT_FILE, JSON.stringify({items: [1, 2]}));"#).unwrap();
        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id,
                workflow_id: seeded.workflow_id,
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
            })
            .unwrap()
            .run
            .id;
        let preview = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,
                intent: Some(WorkflowRunScriptConfirmationIntent::Start),
                preview_id: None,
                run_id: run_id.clone(),
                snapshot_id: None,
            })
            .unwrap();
        assert_eq!(preview.scripts.len(), 2);
        runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
            rollback: None,
            resume_plan_fingerprint: None,
            intent: Some(WorkflowRunScriptConfirmationIntent::Start),
            preview_id: None,
            run_id: run_id.clone(),
            snapshot_id: None,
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
        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect("both entries confirmed at start");
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Failed
        );
        let rows = SqliteWorkflowRunEngineRepository::new(runs.pool_for_test().clone())
            .list_node_runs(&WorkflowRunId::new(&run_id))
            .unwrap();
        let upstream = rows.iter().find(|row| row.node_id == "mutator").unwrap();
        assert_eq!(upstream.status, ora_domain::WorkflowNodeStatus::Succeeded);
        let child = rows
            .iter()
            .find(|row| row.node_id == "child")
            .expect("foreach member reached dispatch");
        assert_eq!(child.status, ora_domain::WorkflowNodeStatus::Failed);
        let payload: Value = serde_json::from_str(child.payload.as_deref().unwrap()).unwrap();
        assert_eq!(
            payload["error_detail"]["kind"],
            json!("script_origin_blocked")
        );
        assert!(!workspace.join("unexpected-dispatch").exists());
    });
}
