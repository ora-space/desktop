//! Fixture for the opt-in native WebView smoke test of the runtime deliverable checklist
//! (`e2e/native/runtime-checklist.mjs`).
//!
//! The seed parks a checklist-enabled node whose declared revision is still unconfirmed and
//! creates a draft workflow for the editor toggle. The debug Desktop then drives the real card and
//! inspector over this data root; nothing here asserts product behaviour itself.

use super::runtime_checklist::runtime_checklist_graph;
use super::*;
use pretty_assertions::assert_eq;

/// The sidebar name the smoke test uses to open the parked run.
const UI_RUN_NAME: &str = "Checklist UI smoke";
/// The sidebar name the smoke test uses to open the editor on the draft.
const UI_EDITOR_WORKFLOW_NAME: &str = "Checklist editor smoke";

/// A draft with one interactive Agent that declares a static completion file at version 4, so the
/// editor smoke can watch the checklist switch raise and lower the schema version.
fn editor_draft_graph() -> Value {
    let mut graph = completion_graph("review the plan", "agent", false);
    let config = &mut graph["nodes"][1]["data"]["agentConfig"];
    config["schemaVersion"] = json!(4);
    config["completion"] = json!({ "files": [{ "path": "reports/summary.md" }] });
    graph
}

/// Prepares the parked run and the editor draft; the debug WebView drives the real UI.
#[test]
#[ignore = "fixture for the opt-in native WebView smoke test"]
fn seed_runtime_checklist_ui() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let root: std::path::PathBuf = std::env::var_os("ORA_CHECKLIST_UI_ROOT")
            .ok_or("missing smoke test root")?
            .into();
        let setup = DesktopTestSetup::in_shared_root(root)?;
        let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        // The declared item exists, so only the missing confirmation blocks the parked node.
        let reports = setup.root().join("workspace").join("reports");
        std::fs::create_dir_all(&reports)?;
        std::fs::write(reports.join("summary.md"), "summary")?;
        let run_id = prepare_run_graph(
            &backend,
            &workspace,
            runtime_checklist_graph(
                "prepare the release notes [fake-checklist:reports/summary.md]",
            ),
            None,
        )?;
        // The run parks inside the seed; the Desktop only drives the human side of the card.
        backend.workflow_runs().start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })?;
        backend.workflow_runs().rename(RenameWorkflowRunRequest {
            run_id: run_id.clone(),
            name: UI_RUN_NAME.into(),
        })?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
                && node.session_id.is_some()
                && payload(node)["deliverableChecklist"]["current"]["revision"] == json!(1)
        })
        .await?;
        assert_eq!(
            payload(&parked)["deliverableChecklist"]["confirmation"],
            Value::Null,
            "the smoke test starts from an unconfirmed revision"
        );
        let editor_workflow = backend
            .workflows()
            .create(CreateWorkflowRequest {
                name: UI_EDITOR_WORKFLOW_NAME.into(),
                graph: Some(editor_draft_graph().to_string()),
                source_workflow_id: None,
            })?
            .workflow;
        std::fs::write(
            setup.root().join("fixture.json"),
            serde_json::to_vec(&json!({
                "runId": run_id,
                "nodeRunId": parked.id,
                "editorWorkflowId": editor_workflow.id,
                "package": package,
                "fakeAgent": env!("CARGO_BIN_EXE_fake-agent"),
            }))?,
        )?;
        Ok(())
    })
}
