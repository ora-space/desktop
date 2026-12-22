//! Verifies provider process ownership across a local version upgrade of an active workflow.
use super::workflow_resume::run_case;
use super::workflow_retry::{TestError, single_agent_graph};
use super::{
    acp_calls, agent_ref, install_fake_opencode_plugin, open_ready_backend, seed_workspace,
};
use crate::setup::DesktopTestSetup;
use ora_backend::Backend;
use ora_contracts::*;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use zip::{ZipWriter, write::SimpleFileOptions};

const AGENT: &str = "local/versioned-fixture-agent";

fn archive(root: &Path, version: &str) -> Result<PathBuf, TestError> {
    let path = root.join(format!("agent-{version}.orax"));
    let mut zip = ZipWriter::new(File::create(&path)?);
    zip.start_file("orax.toml", SimpleFileOptions::default())?;
    write!(
        zip,
        "resolver = 1\nidentifier = \"versioned-fixture-agent\"\nkind = \"agent\"\nversion = \"{version}\"\ndescription = \"Versioned fixture\"\n"
    )?;
    zip.start_file("main.js", SimpleFileOptions::default())?;
    zip.write_all(b"export {};\n")?;
    zip.finish()?;
    Ok(path)
}

async fn import(backend: &Backend, archive: &Path) -> Result<(), TestError> {
    let imported = backend
        .plugins()
        .import(ImportPluginRequest {
            path: archive.to_string_lossy().into_owned(),
            hook_execution_acknowledged: false,
        })
        .await?;
    assert_eq!(imported.plugin_id, AGENT);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if backend
                .agent_runtime()
                .status(GetAgentRuntimeStatusRequest {})?
                .statuses
                .iter()
                .any(|agent| agent.agent_ref == AGENT && agent.status == AgentStatus::Ready)
            {
                return Ok::<_, TestError>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?
}

async fn wait_for_prompt(package: &Path) -> Result<(), TestError> {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !acp_calls(package)
            .iter()
            .any(|call| call.starts_with("session/prompt "))
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

#[test]
fn active_local_agent_upgrade_uses_only_the_new_package_generation() -> Result<(), TestError> {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let unrelated = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seed_workspace(&setup, &backend)?;
        let old_archive = archive(setup.root(), "1.0.0")?;
        let new_archive = archive(setup.root(), "2.0.0")?;
        import(&backend, &old_archive).await?;
        let root = setup
            .backend_paths()
            .home_directory
            .join("plugins/installed/local/versioned-fixture-agent");
        let old_package = root.join("1.0.0");
        let new_package = root.join("2.0.0");
        let graph = single_agent_graph(json!({
            "executor": {"agentCli": AGENT, "modelId":"anthropic/claude-sonnet-4"},
            "prompt":"[hold-for-cancel]"
        }));
        let workflow = backend
            .workflows()
            .create(CreateWorkflowRequest {
                name: "Local agent upgrade".into(),
                graph: Some(graph),
                source_workflow_id: None,
            })?
            .workflow;
        backend.workflows().publish(PublishWorkflowRequest {
            workflow_id: workflow.id.clone(),
            version: Some("v1".into()),
        })?;
        let runs = backend.workflow_runs();
        let run = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: workspace,
                workflow_id: workflow.id,
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
            })?
            .run;
        runs.start(StartWorkflowRunRequest {
            run_id: run.id.clone(),
        })?;
        wait_for_prompt(&old_package).await?;
        // A missing marketplace release is a preflight failure and must not stop this live Agent.
        let rejected = backend
            .plugins()
            .update(UpdatePluginRequest {
                plugin_id: AGENT.into(),
                hook_execution_acknowledged: false,
            })
            .await
            .err()
            .ok_or("local agent has no marketplace release")?;
        assert_eq!(rejected.public_error().code(), "plugin_not_found");
        assert_eq!(
            runs.get(GetWorkflowRunRequest {
                run_id: run.id.clone()
            })?
            .run
            .status,
            WorkflowRunStatus::Running
        );
        assert!(
            backend
                .agent_runtime()
                .status(GetAgentRuntimeStatusRequest {})?
                .statuses
                .iter()
                .any(|agent| agent.agent_ref == AGENT && agent.status == AgentStatus::Ready)
        );

        import(&backend, &new_archive).await?;
        let installed = backend
            .plugins()
            .list_installed(ListInstalledPluginsRequest {})?
            .plugins
            .into_iter()
            .find(|plugin| plugin.id == AGENT)
            .ok_or("new version not installed")?;
        assert_eq!(installed.version, "2.0.0");
        if runs
            .get(GetWorkflowRunRequest {
                run_id: run.id.clone(),
            })?
            .run
            .status
            == WorkflowRunStatus::Running
        {
            runs.cancel(CancelWorkflowRunRequest {
                run_id: run.id.clone(),
            })
            .await?;
        }
        runs.restart(RestartWorkflowRunRequest {
            run_id: run.id.clone(),
        })?;
        wait_for_prompt(&new_package).await?;
        assert_eq!(
            acp_calls(&old_package)
                .iter()
                .filter(|call| call.starts_with("session/prompt "))
                .count(),
            1
        );
        assert!(acp_calls(&unrelated).is_empty());
        assert!(
            backend
                .agent_runtime()
                .status(GetAgentRuntimeStatusRequest {})?
                .statuses
                .iter()
                .any(|agent| agent.agent_ref == agent_ref() && agent.status == AgentStatus::Ready)
        );
        runs.cancel(CancelWorkflowRunRequest { run_id: run.id })
            .await?;
        Ok(())
    })
}
