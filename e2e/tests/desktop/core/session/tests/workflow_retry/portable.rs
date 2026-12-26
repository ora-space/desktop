//! Exercise the package importer and scheduler in sequence without mounting the editor.
use super::super::seed_workspace;
use super::*;
use pretty_assertions::assert_eq;
use std::io::Write;
use zip::{ZipWriter, write::SimpleFileOptions};

async fn install(setup: &DesktopTestSetup, request: &Value) -> Result<Published, TestError> {
    let package_root = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
    let backend = open_ready_backend(setup)?;
    let workspace_id = seed_workspace(setup, &backend)?;
    let path = setup.root().join("portable.orax");
    let mut archive = ZipWriter::new(fs::File::create(&path)?);
    archive.start_file("orax.toml", SimpleFileOptions::default())?;
    archive.write_all(
        br#"resolver = 1
identifier = "portable"
kind = "workflow"
version = "1.0.0"
description = "Portable model fixture"
"#,
    )?;
    let mut document: Value = serde_json::from_str(&single_agent_graph(
        json!({"executor":request,"prompt":"review the project"}),
    ))?;
    document["name"] = json!("Portable");
    document["version"] = json!("1.0.0");
    document["viewport"] = json!({"x":0,"y":0,"zoom":1});
    for (i, node) in document["nodes"]
        .as_array_mut()
        .ok_or("missing nodes")?
        .iter_mut()
        .enumerate()
    {
        node["type"] = json!("workflow");
        node["position"] = json!({"x":i*300,"y":0});
        node["data"]["title"] = node["id"].clone();
    }
    for (i, edge) in document["edges"]
        .as_array_mut()
        .ok_or("missing edges")?
        .iter_mut()
        .enumerate()
    {
        edge["id"] = json!(format!("edge-{i}"));
        edge["type"] = json!("workflow");
    }
    archive.start_file("assets/workflows/1.0.0.json", SimpleFileOptions::default())?;
    serde_json::to_writer(&mut archive, &document)?;
    archive.finish()?;
    let installed = backend
        .plugins()
        .import(ImportPluginRequest {
            path: path.to_string_lossy().into_owned(),
            hook_execution_acknowledged: false,
        })
        .await?;
    let [ImportedWorkflowOutcome::Imported { workflow_id, .. }] = installed.workflows.as_slice()
    else {
        return Err(format!("package import: {:?}", installed.workflows).into());
    };
    Ok(Published {
        runs: backend.workflow_runs(),
        backend,
        workspace_id,
        workflow_id: workflow_id.clone(),
        package_root,
    })
}

#[test]
fn workflow_routes_installed_package_without_opening_settings() -> TestResult {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let original = json!({"agentCli":"other/author","modelId":"retired"});
        let published = install(&setup, &original).await?;
        let run = published.start_run(None)?;
        let detail = published.settle(&run, WorkflowRunStatus::Succeeded).await?;
        let (_, payload) = worker(&detail)?;
        assert_eq!(payload["executorRoute"]["requested"], original);
        assert_eq!(
            payload["effectiveExecutor"],
            json!({"agentCli":agent_ref(),"modelId":"anthropic/claude-sonnet-4"})
        );
        assert_eq!(prompt_texts(&published.package_root)?.len(), 1);
        let snapshot = || {
            published.backend.workflows().get(GetWorkflowRequest {
                workflow_id: published.workflow_id.clone(),
            })
        };
        let before = snapshot()?;
        for graph in [
            &before.draft.graph,
            &before.published.as_ref().ok_or("not published")?.graph,
        ] {
            let doc: Value = serde_json::from_str(graph)?;
            let node = doc["nodes"]
                .as_array()
                .ok_or("missing nodes")?
                .iter()
                .find(|n| n["id"] == "worker")
                .ok_or("missing worker")?;
            assert_eq!(node["data"]["agentConfig"]["executor"], original);
        }
        let blocked = published.start_with_routing(None, Some(false), Some(agent_ref()))?;
        let stopped = published
            .settle(&blocked, WorkflowRunStatus::Failed)
            .await?;
        assert!(worker(&stopped)?.1["effectiveExecutor"].is_null());
        assert_eq!(prompt_texts(&published.package_root)?.len(), 1);
        let retry = published.start_run(None)?;
        published
            .settle(&retry, WorkflowRunStatus::Succeeded)
            .await?;
        assert_eq!(prompt_texts(&published.package_root)?.len(), 2);
        assert_eq!(snapshot()?, before);
        Ok(())
    })
}
