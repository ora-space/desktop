//! Public `WorkflowRuns::debug_commit` regressions for script confirmation and cancel teardown.
//!
//! These tests exercise the real `Backend::open` composition so wiring regressions (skipping the
//! gate, reintroducing an unlocked pre-check, dropping the workspace root, or reordering the
//! cancel-teardown fence ahead of idempotent replay) all fail.

use super::WorkflowRuns;
use crate::Backend;
use crate::test_backend::backend_paths;
use crate::workflow::run::script::{AdapterError, ResolvedInterpreter};
use crate::workflow::run::test_fixture::{run_test, seeded_workflow};
use ora_application::ScriptRuntime;
use ora_contracts::{
    CommitWorkflowDebugRequest, ConfirmWorkflowRunScriptsRequest, CreateWorkflowRunRequest,
    GetWorkflowDebugContextRequest, GetWorkflowDebugHistoryRequest, GetWorkflowRunRequest,
    PreviewWorkflowDebugRequest, PreviewWorkflowRunScriptConfirmationRequest,
    StartWorkflowRunRequest, WorkflowDebugPatch, WorkflowDebugPhase, WorkflowDebugPreview,
    WorkflowDebugSelection, WorkflowRunLocale, WorkflowRunStatus, WorkflowScriptNodeConfirmation,
};
use ora_domain::WorkflowOrigin;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// Stub interpreter probe so `start()` does not depend on Node.js being present on `PATH`.
fn always_available_interpreter(
    runtime: ScriptRuntime,
) -> Result<ResolvedInterpreter, AdapterError> {
    Ok(ResolvedInterpreter {
        program: PathBuf::from(runtime.as_str()),
        prefix_args: Vec::new(),
        display_name: runtime.as_str().to_string(),
    })
}

/// Simulates an interpreter that disappears between preview and commit.
fn missing_interpreter(runtime: ScriptRuntime) -> Result<ResolvedInterpreter, AdapterError> {
    Err(AdapterError::InterpreterNotFound {
        runtime: runtime.as_str(),
    })
}

/// Real backend fixture with a non-local workflow containing a `condition` before a
/// `workspaceFile` script node.
struct ScriptDebugFixture {
    _temp: TempDir,
    backend: Backend,
    runs: Arc<WorkflowRuns>,
    run_id: String,
    script_path: PathBuf,
}

impl ScriptDebugFixture {
    /// Opens a real backend, seeds a non-local workflow with `scripts/task.js`, confirms v1, and
    /// runs it to completion so debug previews can target the completed condition node.
    async fn start_confirmed_run() -> Self {
        Self::start_confirmed_run_with_source(
            json!({
                "kind": "workspaceFile",
                "path": "scripts/task.js",
                "args": ["--mode", "safe"]
            }),
            "skip",
        )
        .await
    }

    /// Starts the same condition workflow with the supplied script source.
    async fn start_confirmed_run_with_source(
        source: serde_json::Value,
        kickoff_input: &str,
    ) -> Self {
        let temp = TempDir::new().expect("debug script confirmation tempdir");
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("open backend");
        let runs = backend.workflow_runs();
        runs.set_interpreter_probe_for_test(always_available_interpreter);

        let graph = json!({
            "nodes": [
                {
                    "id": "start",
                    "data": { "kind": "start" }
                },
                {
                    "id": "c",
                    "data": {
                        "kind": "condition",
                        "cases": [{
                            "id": "yes",
                            "logic": "and",
                            "conditions": [{
                                "variableSelector": ["start", "input"],
                                "operator": "is",
                                "value": "go"
                            }]
                        }]
                    }
                },
                {
                    "id": "s1",
                    "data": {
                        "kind": "script",
                        "title": "Workspace Script",
                        "scriptConfig": {
                            "runtime": "javascript",
                            "source": source,
                            "outputs": [{ "name": "val", "valueType": "string" }],
                            "timeoutMs": 15000,
                            "env": {},
                            "retry": {
                                "enabled": false,
                                "maxRetries": 0,
                                "initialDelaySeconds": 1
                            }
                        }
                    }
                },
                {
                    "id": "out",
                    "data": {
                        "kind": "output",
                        "outputs": [{ "name": "val", "variableSelector": ["s1", "val"] }]
                    }
                }
            ],
            "edges": [
                { "source": "start", "target": "c" },
                { "source": "c", "sourceHandle": "yes", "target": "s1" },
                { "source": "s1", "target": "out" }
            ]
        })
        .to_string();

        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::FileImport);

        let scripts_dir = temp.path().join("fixture-project").join("scripts");
        std::fs::create_dir_all(&scripts_dir).expect("create workspace scripts dir");
        let script_path = scripts_dir.join("task.js");
        std::fs::write(&script_path, "// v1\n").expect("write v1 script");

        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id,
                workflow_id: seeded.workflow_id,
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: Some(kickoff_input.to_string()),
                name: None,
                allow_agent_switch: None,
                preferred_agent: None,
                inject_last_failure: None,
            })
            .expect("create workflow run")
            .run
            .id;

        let fixture = Self {
            _temp: temp,
            backend,
            runs,
            run_id,
            script_path,
        };
        fixture.confirm_current_script();
        fixture
            .runs
            .start(StartWorkflowRunRequest {
                run_id: fixture.run_id.clone(),
            })
            .expect("start confirmed run");
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );
        fixture
    }

    /// Overwrites the workspace script file on disk to invalidate prior confirmations.
    fn write_script(&self, contents: &str) {
        std::fs::write(&self.script_path, contents).expect("overwrite workspace script");
    }

    /// Previews and confirms the current `s1` script fingerprint through the public API.
    fn confirm_current_script(&self) {
        let preview = self
            .runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,

                run_id: self.run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
            })
            .expect("preview script confirmation");
        assert!(preview.requires_confirmation);
        let fingerprint = preview.scripts[0]
            .fingerprint
            .clone()
            .expect("present workspaceFile fingerprint");
        let response = self
            .runs
            .confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback: None,
                resume_plan_fingerprint: None,

                run_id: self.run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "s1".to_string(),
                    fingerprint,
                }],
            })
            .expect("confirm script fingerprint");
        assert_eq!(response.confirmed_count, 1);
    }

    /// Creates a debug preview that changes the condition node's expected input value.
    fn preview_condition_edit(
        &self,
        base_revision: u32,
        expected_input: &str,
    ) -> WorkflowDebugPreview {
        let detail = self
            .runs
            .get(GetWorkflowRunRequest {
                run_id: self.run_id.clone(),
            })
            .expect("get workflow run detail");
        let condition_node = detail
            .nodes
            .into_iter()
            .find(|node| node.node_id == "c")
            .expect("condition attempt exists");
        let request = PreviewWorkflowDebugRequest {
            run_id: self.run_id.clone(),
            selection: WorkflowDebugSelection::NodeRunId(condition_node.id),
            base_revision,
            patch: vec![WorkflowDebugPatch::Replace {
                path: "/cases/0/conditions/0/value".to_string(),
                value: json!(expected_input),
            }],
        };
        self.runs
            .debug_preview(request)
            .expect("preview condition debug edit")
    }

    /// Builds a `CommitWorkflowDebugRequest` bound to `preview` and `request_id`.
    fn commit_request(
        &self,
        preview: &WorkflowDebugPreview,
        request_id: &str,
    ) -> CommitWorkflowDebugRequest {
        CommitWorkflowDebugRequest {
            run_id: self.run_id.clone(),
            preview_id: preview.preview_id.clone(),
            request_id: request_id.to_string(),
        }
    }

    /// Returns the number of persisted debug history entries for this run.
    fn history_len(&self) -> usize {
        self.runs
            .debug_history(GetWorkflowDebugHistoryRequest {
                run_id: self.run_id.clone(),
            })
            .expect("read debug history")
            .entries
            .len()
    }

    /// Polls until the run reaches a terminal status.
    async fn wait_for_terminal(&self) -> WorkflowRunStatus {
        let started = Instant::now();
        let runs = self.backend.workflow_runs();
        loop {
            let status = runs
                .get(GetWorkflowRunRequest {
                    run_id: self.run_id.clone(),
                })
                .expect("get run status")
                .run
                .status;
            if matches!(
                status,
                WorkflowRunStatus::Succeeded
                    | WorkflowRunStatus::Failed
                    | WorkflowRunStatus::Cancelled
            ) {
                return status;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "timed out waiting for run {} to settle",
                self.run_id
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// Marks both workflow and snapshot origins as non-local in the fixture database.
fn set_workflow_origin(temp: &TempDir, workflow_id: &str, origin: WorkflowOrigin) {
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

/// Public `WorkflowRuns::debug_commit` must verify script confirmation under the run gate:
/// 1. Modifying a `workspaceFile` script while `debug_commit` waits on the run gate rejects the
///    claim and leaves debug history empty.
/// 2. A different preview that excludes the unconfirmed script may be applied.
/// 3. Invalidating confirmation again still lets an idempotent replay of the accepted request
///    return the original operation without re-checking scripts.
/// 4. A fresh preview with a new `request_id` against the invalidated script is blocked.
#[test]
fn debug_commit_enforces_script_confirmation_under_run_gate_and_replays_after_invalidation() {
    run_test(async {
        let fixture = ScriptDebugFixture::start_confirmed_run().await;
        let preview1 = fixture.preview_condition_edit(0, "skip");
        let request1 = fixture.commit_request(&preview1, "req-1");

        // Hold a shared run gate so `debug_commit` queues as a writer; a second reader is refused
        // only once the commit is waiting at the run gate.
        let locks = fixture.runs.run_locks_for_test();
        let gate = locks.acquire_shared(fixture.run_id.clone());
        let (entered_tx, entered_rx) = mpsc::channel();
        let runs_for_thread = fixture.runs.clone();
        let request_for_thread = request1.clone();
        let join = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("build thread runtime");
            entered_tx.send(()).expect("signal commit thread started");
            runtime.block_on(runs_for_thread.debug_commit(request_for_thread))
        });
        entered_rx.recv().expect("wait for commit thread start");
        let started = Instant::now();
        while locks.try_acquire_shared(fixture.run_id.as_str()).is_some() {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "debug_commit did not queue at the run gate"
            );
            std::thread::yield_now();
        }
        fixture.write_script("// v2 modified while waiting on run gate\n");
        drop(gate);

        let blocked = join
            .join()
            .expect("commit thread joined")
            .expect_err("script modified while waiting on run gate must block debug_commit");
        assert_eq!(
            blocked.public_error().code(),
            "workflow_script_origin_blocked"
        );
        assert_eq!(fixture.history_len(), 0);

        // Excluding the script removes its confirmation obligation.
        let excluded = fixture.preview_condition_edit(0, "stop");
        let material = fixture
            .runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                run_id: fixture.run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: Some(excluded.preview_id.clone()),
                rollback: None,
            })
            .unwrap();
        assert!(material.scripts.is_empty());
        let request1 = fixture.commit_request(&excluded, "req-excluded");
        let accepted = fixture
            .runs
            .debug_commit(request1.clone())
            .await
            .expect("excluded script must not block the new request");
        assert_eq!(accepted.phase, WorkflowDebugPhase::Applied { revision: 1 });
        assert_eq!(fixture.history_len(), 1);
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );

        // Tamper with the script again so confirmation is invalidated; replaying the accepted key
        // must still return the original durable operation instead of running a pre-check.
        fixture.write_script("// v3 modified after commit applied\n");
        let replayed = fixture
            .runs
            .debug_commit(request1)
            .await
            .expect("idempotent replay must succeed even after script confirmation expires");
        assert_eq!(replayed, accepted);
        assert_eq!(fixture.history_len(), 1);

        // A new preview and new request_id must still be blocked by the invalidated confirmation.
        let preview2 = fixture.preview_condition_edit(1, "skip");
        let request2 = fixture.commit_request(&preview2, "req-2");
        let blocked_new = fixture.runs.debug_commit(request2).await.expect_err(
            "new preview with new request_id must be blocked when script is unconfirmed",
        );
        assert_eq!(
            blocked_new.public_error().code(),
            "workflow_script_origin_blocked"
        );
        assert_eq!(fixture.history_len(), 1);
    });
}

/// A missing inline confirmation on a discarded branch must not fail an accepted debug run.
#[test]
fn condition_debug_run_wave_excludes_unconfirmed_inline_script() {
    run_test(async {
        let fixture = ScriptDebugFixture::start_confirmed_run_with_source(
            json!({
                "kind": "inline", "code": "function main() { return { val: 'script' }; }"
            }),
            "go",
        )
        .await;
        let original = fixture
            .runs
            .get(GetWorkflowRunRequest {
                run_id: fixture.run_id.clone(),
            })
            .unwrap();
        assert!(original.nodes.iter().any(|node| node.node_id == "s1"
            && node.status == ora_contracts::WorkflowNodeStatus::Succeeded));
        // Simulate a historical run whose inline trust record is missing. No public
        // operation revokes an inline fingerprint while leaving the workflow live.
        let db = rusqlite::Connection::open(fixture._temp.path().join("ora.sqlite3")).unwrap();
        assert_eq!(
            db.execute(
                "DELETE FROM workflow_script_confirmations WHERE node_id='s1'",
                []
            )
            .unwrap(),
            1
        );
        drop(db);

        let excluded = fixture.preview_condition_edit(0, "stop");
        assert!(excluded.impact.predicted_branch.is_some());
        let material = fixture
            .runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                run_id: fixture.run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: Some(excluded.preview_id.clone()),
                rollback: None,
            })
            .unwrap();
        assert!(material.scripts.is_empty());
        let accepted = fixture
            .runs
            .debug_commit(fixture.commit_request(&excluded, "excluded-inline"))
            .await
            .unwrap();
        assert_eq!(accepted.phase, WorkflowDebugPhase::Applied { revision: 1 });
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );
        let detail = fixture
            .runs
            .get(GetWorkflowRunRequest {
                run_id: fixture.run_id.clone(),
            })
            .unwrap();
        assert!(
            !detail
                .nodes
                .iter()
                .any(|node| node.node_id == "s1" && node.started_at.is_some())
        );

        // Selecting the same script again must restore its confirmation obligation.
        let selected = fixture.preview_condition_edit(1, "go");
        let blocked = fixture
            .runs
            .debug_commit(fixture.commit_request(&selected, "selected-inline"))
            .await
            .unwrap_err();
        assert_eq!(
            blocked.public_error().code(),
            "workflow_script_origin_blocked"
        );
        assert_eq!(fixture.history_len(), 1);
        let restart = fixture
            .runs
            .restart(ora_contracts::RestartWorkflowRunRequest {
                run_id: fixture.run_id.clone(),
            })
            .unwrap_err();
        assert_eq!(
            restart.public_error().code(),
            "workflow_script_origin_blocked"
        );
        let material = fixture
            .runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                run_id: fixture.run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: Some(selected.preview_id.clone()),
                rollback: None,
            })
            .unwrap();
        assert_eq!(material.scripts.len(), 1);
        assert_eq!(material.scripts[0].node_id, "s1");
        assert!(!material.scripts[0].confirmed);
        fixture
            .runs
            .confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                run_id: fixture.run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: Some(selected.preview_id.clone()),
                rollback: None,
                resume_plan_fingerprint: None,
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "s1".into(),
                    fingerprint: material.scripts[0].fingerprint.clone().unwrap(),
                }],
            })
            .unwrap();
        let accepted = fixture
            .runs
            .debug_commit(fixture.commit_request(&selected, "selected-inline"))
            .await
            .unwrap();
        assert_eq!(accepted.phase, WorkflowDebugPhase::Applied { revision: 2 });
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );
        let rerouted = fixture
            .runs
            .get(GetWorkflowRunRequest {
                run_id: fixture.run_id.clone(),
            })
            .unwrap();
        assert!(rerouted.nodes.iter().any(|node| node.node_id == "s1"
            && node.status == ora_contracts::WorkflowNodeStatus::Succeeded));
    });
}

/// Rechecks the interpreter before claim, permits retry once restored, and preserves receipt replay.
#[test]
fn debug_commit_rechecks_interpreter_before_claim() {
    run_test(async {
        let fixture = ScriptDebugFixture::start_confirmed_run().await;
        let preview = fixture.preview_condition_edit(0, "skip");
        let request = fixture.commit_request(&preview, "interpreter-precheck");
        let before = fixture
            .runs
            .get(GetWorkflowRunRequest {
                run_id: fixture.run_id.clone(),
            })
            .expect("read run before confirmation");

        fixture
            .runs
            .set_interpreter_probe_for_test(missing_interpreter);
        let error = fixture
            .runs
            .debug_commit(request.clone())
            .await
            .expect_err("missing interpreter must block confirmation");
        assert_eq!(
            error.public_error(),
            &ora_contracts::PublicError::WorkflowScriptInterpreterNotFound(Box::new(
                ora_contracts::WorkflowScriptInterpreterNotFoundParams {
                    node_id: "s1".to_string(),
                    node_title: "Workspace Script".to_string(),
                    runtime: "javascript".to_string(),
                }
            ))
        );
        assert_eq!(fixture.history_len(), 0);
        assert_eq!(
            fixture
                .runs
                .get(GetWorkflowRunRequest {
                    run_id: fixture.run_id.clone(),
                })
                .expect("read unchanged run"),
            before
        );

        fixture
            .runs
            .set_interpreter_probe_for_test(always_available_interpreter);
        let accepted = fixture
            .runs
            .debug_commit(request.clone())
            .await
            .expect("restoring the interpreter must allow the same confirmation");
        assert_eq!(accepted.phase, WorkflowDebugPhase::Applied { revision: 1 });
        assert_eq!(fixture.history_len(), 1);

        fixture
            .runs
            .set_interpreter_probe_for_test(missing_interpreter);
        assert_eq!(
            fixture
                .runs
                .debug_commit(request)
                .await
                .expect("replay returns the accepted receipt"),
            accepted
        );
    });
}

/// The interpreter probe shares the condition's potential dispatch range.
#[test]
fn condition_debug_preview_probes_only_potentially_dispatched_scripts() {
    run_test(async {
        let fixture = ScriptDebugFixture::start_confirmed_run().await;
        fixture.runs.set_interpreter_probe_for_test(|_| {
            Err(AdapterError::InterpreterNotFound {
                runtime: "javascript",
            })
        });
        let excluded = fixture.preview_condition_edit(0, "stop");
        assert!(!excluded.impact.schedule.contains(&"s1".into()));
        let selected = fixture
            .runs
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: fixture.run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(
                    excluded.target.node_run_id.clone().unwrap(),
                ),
                base_revision: 0,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/cases/0/conditions/0/value".into(),
                    value: json!("skip"),
                }],
            })
            .unwrap_err();
        assert_eq!(
            selected.public_error().code(),
            "workflow_script_interpreter_not_found"
        );
        assert_eq!(fixture.history_len(), 0);
        let request = fixture.commit_request(&excluded, "excluded-interpreter");
        let accepted = fixture.runs.debug_commit(request).await.unwrap();
        assert_eq!(accepted.phase, WorkflowDebugPhase::Applied { revision: 1 });
    });
}

/// An archive retains accepted debug history but prevents a valid pending scope from being used.
#[test]
fn workflow_archive_refuses_pending_debug_scope_and_preserves_history() {
    run_test(async {
        let fixture = ScriptDebugFixture::start_confirmed_run().await;
        let first = fixture.preview_condition_edit(0, "stop");
        let accepted = fixture
            .runs
            .debug_commit(fixture.commit_request(&first, "accepted-before-archive"))
            .await
            .unwrap();
        assert_eq!(accepted.phase, WorkflowDebugPhase::Applied { revision: 1 });
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );

        let pending = fixture.preview_condition_edit(1, "stop-again");
        let material_request = PreviewWorkflowRunScriptConfirmationRequest {
            run_id: fixture.run_id.clone(),
            intent: None,
            snapshot_id: None,
            preview_id: Some(pending.preview_id.clone()),
            rollback: None,
        };
        assert!(
            fixture
                .runs
                .preview_script_confirmation(material_request.clone())
                .unwrap()
                .scripts
                .is_empty()
        );
        let detail_request = GetWorkflowRunRequest {
            run_id: fixture.run_id.clone(),
        };
        let workflow_id = fixture
            .runs
            .get(detail_request.clone())
            .unwrap()
            .run
            .workflow_id;
        fixture
            .backend
            .workflows()
            .delete(ora_contracts::DeleteWorkflowRequest { workflow_id })
            .unwrap();
        let archived = fixture.runs.get(detail_request.clone()).unwrap();
        assert!(archived.workflow_deleted);

        let material_error = fixture
            .runs
            .preview_script_confirmation(material_request)
            .unwrap_err();
        let commit_error = fixture
            .runs
            .debug_commit(fixture.commit_request(&pending, "pending-before-archive"))
            .await
            .unwrap_err();
        assert_eq!(
            material_error.public_error().code(),
            "workflow_run_workflow_deleted"
        );
        assert_eq!(
            commit_error.public_error().code(),
            "workflow_run_workflow_deleted"
        );
        assert_eq!(fixture.history_len(), 1);
        assert_eq!(fixture.runs.get(detail_request).unwrap(), archived);
    });
}
/// While a run cancel teardown fence is active, idempotent replay of an already-accepted debug
/// operation must still return that operation, whereas a new debug claim must be rejected.
#[test]
fn debug_commit_replays_accepted_operation_during_cancel_teardown_while_blocking_new_claims() {
    run_test(async {
        let fixture = ScriptDebugFixture::start_confirmed_run().await;
        let preview1 = fixture.preview_condition_edit(0, "stop");
        let request1 = fixture.commit_request(&preview1, "req-accepted");

        let accepted = fixture
            .runs
            .debug_commit(request1.clone())
            .await
            .expect("initial confirmed debug_commit succeeds");
        assert_eq!(accepted.phase, WorkflowDebugPhase::Applied { revision: 1 });
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );

        // Prepare a second valid preview before raising the cancel teardown fence.
        let preview2 = fixture.preview_condition_edit(1, "go");
        let request2 = fixture.commit_request(&preview2, "req-new-under-cancel");

        fixture
            .runs
            .cancel_fences_for_test()
            .mark_stopping(&fixture.run_id);

        // Replay of the accepted operation runs ahead of the cancel fence and returns the receipt.
        let replayed = fixture
            .runs
            .debug_commit(request1)
            .await
            .expect("idempotent replay must remain readable during cancel teardown");
        assert_eq!(replayed, accepted);

        // A brand-new claim must still be blocked by the active cancel teardown fence.
        let blocked = fixture
            .runs
            .debug_commit(request2)
            .await
            .expect_err("new debug claim must be rejected while cancel teardown is pending");
        assert_eq!(
            blocked.public_error().code(),
            "workflow_run_cancel_teardown_pending"
        );
        assert_eq!(fixture.history_len(), 1);
    });
}

/// Opens a real backend with a non-local inline JavaScript workflow (`start -> s1 -> out`),
/// confirms v1, and runs it to completion so debug previews can target `s1` directly.
async fn start_confirmed_inline_script_run(origin: WorkflowOrigin) -> ScriptDebugFixture {
    let temp = TempDir::new().expect("inline script debug tempdir");
    let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("open backend");
    let runs = backend.workflow_runs();
    let graph = json!({
        "nodes": [
            { "id": "start", "data": { "kind": "start" } },
            {
                "id": "s1",
                "data": {
                    "kind": "script",
                    "title": "Inline Script",
                    "scriptConfig": {
                        "runtime": "javascript",
                        "source": {
                            "kind": "inline",
                            "code": "function main() { return { val: 'v1' }; }"
                        },
                        "outputs": [{ "name": "val", "valueType": "string" }],
                        "timeoutMs": 15000,
                        "env": {},
                        "retry": {
                            "enabled": false,
                            "maxRetries": 0,
                            "initialDelaySeconds": 1
                        }
                    }
                }
            },
            {
                "id": "out",
                "data": {
                    "kind": "output",
                    "outputs": [{ "name": "val", "variableSelector": ["s1", "val"] }]
                }
            }
        ],
        "edges": [
            { "source": "start", "target": "s1" },
            { "source": "s1", "target": "out" }
        ]
    })
    .to_string();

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
            allow_agent_switch: None,
            preferred_agent: None,
            inject_last_failure: None,
        })
        .expect("create inline script run")
        .run
        .id;

    let fixture = ScriptDebugFixture {
        _temp: temp,
        backend,
        runs,
        run_id,
        script_path: PathBuf::new(),
    };
    if !origin.is_local() {
        fixture.confirm_current_script();
    }
    fixture
        .runs
        .start(StartWorkflowRunRequest {
            run_id: fixture.run_id.clone(),
        })
        .expect("start confirmed inline script run");
    assert_eq!(
        fixture.wait_for_terminal().await,
        WorkflowRunStatus::Succeeded
    );
    fixture
}

/// Editing a script node's source in a non-local workflow requires confirming the candidate
/// configuration bound to `preview_id`, then dispatches and retries using only the revised configuration.
#[test]
fn script_node_debug_edit_dispatches_and_retries_the_confirmed_revision() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    runtime.block_on(async {
        let fixture = start_confirmed_inline_script_run(WorkflowOrigin::FileImport).await;
        let detail = fixture
            .runs
            .get(GetWorkflowRunRequest {
                run_id: fixture.run_id.clone(),
            })
            .expect("get workflow run detail");
        let script_node = detail
            .nodes
            .into_iter()
            .find(|node| node.node_id == "s1")
            .expect("script attempt exists");

        // Context loads normalized effective scriptConfig for the script attempt.
        let ctx = fixture
            .runs
            .debug_context(GetWorkflowDebugContextRequest {
                run_id: fixture.run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(script_node.id.clone()),
            })
            .expect("load script debug context");
        assert_eq!(ctx.base_revision, 0);

        let original = fixture.runs.preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
            rollback: None,

            run_id: fixture.run_id.clone(), intent: None, snapshot_id: None, preview_id: None,
        }).unwrap();
        let original_fingerprint = original.scripts[0].fingerprint.as_deref().unwrap();
        let revised_code = r#"const fs = require("fs");
function main() {
    const marker = ".retry-revised-script";
    if (!fs.existsSync(marker)) { fs.writeFileSync(marker, "1"); process.exit(1); }
    return { val: 'revised-99' };
} "#;
        let preview = fixture
            .runs
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: fixture.run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(script_node.id),
                base_revision: 0,
                patch: vec![
                    WorkflowDebugPatch::Replace {
                        path: "/scriptConfig/source".into(),
                        value: json!({"kind":"inline","code":revised_code}),
                    },
                    WorkflowDebugPatch::Replace {
                        path: "/scriptConfig/retry".into(),
                        value: json!({"enabled":true,"maxRetries":1,"initialDelaySeconds":1}),
                    },
                ],
            })
            .expect("preview script source edit");

        // Commit is blocked until the candidate script fingerprint is confirmed.
        let request = fixture.commit_request(&preview, "req-script-edit-1");
        let blocked = fixture
            .runs
            .debug_commit(request.clone())
            .await
            .expect_err("unconfirmed candidate script must be blocked");
        assert_eq!(
            blocked.public_error().code(),
            "workflow_script_origin_blocked"
        );
        assert_eq!(fixture.history_len(), 0);

        // Candidate-bound script confirmation preview exposes the edited inline code.
        let confirm_preview = fixture
            .runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,

                run_id: fixture.run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: Some(preview.preview_id.clone()),
            })
            .expect("preview candidate script confirmation");
        assert!(confirm_preview.requires_confirmation);
        assert_eq!(confirm_preview.scripts.len(), 1);
        let item = &confirm_preview.scripts[0];
        assert_eq!(item.node_id, "s1");
        assert_eq!(item.source_kind, "inline");
        assert_eq!(item.inline_code.as_deref(), Some(revised_code));
        let candidate_fp = item.fingerprint.clone().expect("candidate fingerprint");

        // Confirm the candidate fingerprint and retry debug_commit with the same requestId.
        let confirmed = fixture
            .runs
            .confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback: None,
                resume_plan_fingerprint: None,

                run_id: fixture.run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: Some(preview.preview_id.clone()),
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "s1".to_string(),
                    fingerprint: candidate_fp,
                }],
            })
            .expect("confirm candidate script");
        assert_eq!(confirmed.confirmed_count, 1);
        let db = rusqlite::Connection::open(fixture._temp.path().join("ora.sqlite3")).unwrap();
            assert_eq!(db.execute(
                "DELETE FROM workflow_script_confirmations WHERE workflow_id=?1 AND node_id='s1' AND fingerprint=?2",
                rusqlite::params![original.workflow_id, original_fingerprint],
            ).unwrap(), 1);
        drop(db);

        let accepted = fixture
            .runs
            .debug_commit(request)
            .await
            .expect("commit confirmed script edit");
        assert_eq!(accepted.phase, WorkflowDebugPhase::Applied { revision: 1 });
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );

        let updated = fixture
            .runs
            .get(GetWorkflowRunRequest {
                run_id: fixture.run_id.clone(),
            })
            .expect("get updated run detail");
        let revised_attempt = updated
            .nodes
            .into_iter()
            .find(|node| node.node_id == "s1" && node.output.as_deref().is_some_and(|out| out.contains("revised-99")))
            .expect("the revised script succeeds on its retry");
        assert!(
            revised_attempt
                .output
                .as_deref()
                .is_some_and(|out| out.contains("revised-99")),
            "expected revised script output containing revised-99, got {:?}",
            revised_attempt.output
        );
    });
}

/// Non-local workflows reject non-empty `/scriptConfig/env` and frozen script fields at preview.
#[test]
fn script_node_debug_preview_rejects_non_local_env_and_frozen_fields() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    runtime.block_on(async {
        let fixture = start_confirmed_inline_script_run(WorkflowOrigin::FileImport).await;
        let detail = fixture
            .runs
            .get(GetWorkflowRunRequest {
                run_id: fixture.run_id.clone(),
            })
            .expect("get workflow run detail");
        let script_node_id = detail
            .nodes
            .into_iter()
            .find(|node| node.node_id == "s1")
            .expect("script attempt exists")
            .id;

        let env_err = fixture
            .runs
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: fixture.run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(script_node_id.clone()),
                base_revision: 0,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/scriptConfig/env".to_string(),
                    value: json!({ "SECRET": "1" }),
                }],
            })
            .expect_err("non-local workflow must reject custom env at debug preview");
        assert_eq!(
            env_err.public_error().code(),
            "workflow_debug_patch_invalid"
        );

        for frozen_path in ["/scriptConfig/outputs", "/scriptConfig/executionProfile", "/failureStrategy"] {
            let err = fixture
                .runs
                .debug_preview(PreviewWorkflowDebugRequest {
                    run_id: fixture.run_id.clone(),
                    selection: WorkflowDebugSelection::NodeRunId(script_node_id.clone()),
                    base_revision: 0,
                    patch: vec![WorkflowDebugPatch::Replace {
                        path: frozen_path.to_string(),
                        value: json!([]),
                    }],
                })
                .expect_err("frozen script field must be rejected");
            assert!(matches!(err.public_error(), ora_contracts::PublicError::WorkflowDebugPatchInvalid(params) if params.path == frozen_path));
        }
    });
}

/// Editing `/scriptConfig/runtime` probes the new runtime interpreter at debug preview (ADR D2).
#[test]
fn script_node_debug_preview_probes_edited_runtime_interpreter() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    runtime.block_on(async {
        let fixture = start_confirmed_inline_script_run(WorkflowOrigin::FileImport).await;
        fixture
            .runs
            .set_interpreter_probe_for_test(|runtime| match runtime {
                ScriptRuntime::Python => {
                    Err(AdapterError::InterpreterNotFound { runtime: "python" })
                }
                other => crate::workflow::run::script::probe_interpreter(other),
            });
        let detail = fixture
            .runs
            .get(GetWorkflowRunRequest {
                run_id: fixture.run_id.clone(),
            })
            .expect("get workflow run detail");
        let script_node_id = detail
            .nodes
            .into_iter()
            .find(|node| node.node_id == "s1")
            .expect("script attempt exists")
            .id;

        let err = fixture
            .runs
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: fixture.run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(script_node_id),
                base_revision: 0,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/scriptConfig/runtime".to_string(),
                    value: json!("python"),
                }],
            })
            .expect_err("missing edited runtime interpreter must fail at preview");
        assert_eq!(
            err.public_error().code(),
            "workflow_script_interpreter_not_found"
        );
    });
}

/// The commit must probe the candidate runtime even when the frozen runtime remains available.
#[test]
fn script_node_debug_commit_probes_edited_runtime_interpreter() {
    run_test(async {
        let fixture = start_confirmed_inline_script_run(WorkflowOrigin::FileImport).await;
        fixture
            .runs
            .set_interpreter_probe_for_test(always_available_interpreter);
        let script_node = fixture
            .runs
            .get(GetWorkflowRunRequest {
                run_id: fixture.run_id.clone(),
            })
            .expect("get run detail")
            .nodes
            .into_iter()
            .find(|node| node.node_id == "s1")
            .expect("script attempt exists");
        let preview = fixture
            .runs
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: fixture.run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(script_node.id),
                base_revision: 0,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/scriptConfig/runtime".into(),
                    value: json!("python"),
                }],
            })
            .expect("preview edited runtime");
        let confirmation = fixture
            .runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,
                run_id: fixture.run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: Some(preview.preview_id.clone()),
            })
            .expect("preview candidate script confirmation");
        fixture
            .runs
            .confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback: None,
                resume_plan_fingerprint: None,
                run_id: fixture.run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: Some(preview.preview_id.clone()),
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "s1".into(),
                    fingerprint: confirmation.scripts[0]
                        .fingerprint
                        .clone()
                        .expect("candidate fingerprint"),
                }],
            })
            .expect("confirm candidate script");

        fixture.runs.set_interpreter_probe_for_test(|runtime| {
            if runtime == ScriptRuntime::Python {
                missing_interpreter(runtime)
            } else {
                always_available_interpreter(runtime)
            }
        });
        let error = fixture
            .runs
            .debug_commit(fixture.commit_request(&preview, "candidate-runtime"))
            .await
            .expect_err("missing candidate interpreter must block confirmation");
        assert_eq!(
            error.public_error(),
            &ora_contracts::PublicError::WorkflowScriptInterpreterNotFound(Box::new(
                ora_contracts::WorkflowScriptInterpreterNotFoundParams {
                    node_id: "s1".to_string(),
                    node_title: "Inline Script".to_string(),
                    runtime: "python".to_string(),
                }
            ))
        );
        assert_eq!(fixture.history_len(), 0);
    });
}
#[path = "debug_script_scope_tests.rs"]
mod debug_script_scope_tests;
