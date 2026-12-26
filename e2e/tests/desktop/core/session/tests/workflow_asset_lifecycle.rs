//! Cross-feature regressions through real package import, Skill Catalog and workflow operations.

use super::{
    acp_calls, agent_ref, current_thread_runtime, install_fake_opencode_plugin, open_ready_backend,
    seed_workspace,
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

type TestResult = Result<(), Box<dyn std::error::Error>>;
const PLUGIN: &str = "local/joint-review";

/// Creates a genuine local package, rather than editing the installed tree or the Catalog.
fn skill_archive(root: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let path = root.join("joint-review.orax");
    let mut zip = ZipWriter::new(File::create(&path)?);
    zip.start_file("orax.toml", SimpleFileOptions::default())?;
    zip.write_all(b"resolver = 1\nidentifier = \"joint-review\"\nkind = \"skill\"\nversion = \"1.0.0\"\ndescription = \"Joint regression\"\n")?;
    zip.start_file("assets/review/SKILL.md", SimpleFileOptions::default())?;
    zip.write_all(b"---\nname: review\ndescription: Plugin review\n---\n\nReview the change.\n")?;
    zip.finish()?;
    Ok(path)
}

/// Installs via the same local import operation that contributes skills to the shared Catalog.
async fn import(backend: &Backend, path: &Path) -> TestResult {
    let result = backend
        .plugins()
        .import(ImportPluginRequest {
            path: path.to_string_lossy().into_owned(),
            hook_execution_acknowledged: false,
        })
        .await?;
    assert_eq!(result.plugin_id, PLUGIN);
    Ok(())
}

/// Removes the plugin through its lifecycle and verifies the unrelated local namesake survives.
async fn uninstall(backend: &Backend, skill_id: &str) -> TestResult {
    backend
        .plugins()
        .uninstall(UninstallPluginRequest {
            plugin_id: PLUGIN.into(),
            data_disposition: PluginDataDisposition::Delete,
            hook_execution_acknowledged: false,
        })
        .await?;
    let catalog = backend.skills().list(ListSkillsRequest {})?.skills;
    assert!(
        !catalog.iter().any(|skill| skill.id == skill_id),
        "{catalog:?}"
    );
    assert!(
        catalog
            .iter()
            .any(|skill| skill.name == "review" && matches!(skill.source, SkillSource::Local))
    );
    Ok(())
}

/// Waits for both the actual provider send and the run's durable session binding.
async fn wait_prompt(backend: &Backend, run: &str, package: &Path, count: usize) -> TestResult {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let detail = backend
                .workflow_runs()
                .get(GetWorkflowRunRequest { run_id: run.into() })?;
            assert_eq!(
                detail.run.status,
                WorkflowRunStatus::Running,
                "{:?}",
                detail.nodes
            );
            let sent = acp_calls(package)
                .iter()
                .filter(|call| call.starts_with("session/prompt "))
                .count();
            if sent >= count
                && detail
                    .nodes
                    .iter()
                    .any(|node| node.node_id == "reviewer" && node.session_id.is_some())
            {
                return Ok::<_, Box<dyn std::error::Error>>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?
}

#[derive(Clone, Copy)]
enum OperationOrder {
    UninstallThenCancel,
    CancelThenUninstall,
    Concurrent,
    MissingSkillFileThenConcurrent,
}

/// Exercises one retained frozen run through either order and its eventual archive deletion.
async fn run_order(order: OperationOrder) -> TestResult {
    let setup = DesktopTestSetup::new()?;
    let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
    let backend = open_ready_backend(&setup)?;
    let workspace = seed_workspace(&setup, &backend)?;
    let archive = skill_archive(setup.root())?;
    import(&backend, &archive).await?;
    let skill_id = backend
        .skills()
        .list(ListSkillsRequest {})?
        .skills
        .into_iter()
        .find(|skill| matches!(skill.source, SkillSource::Plugin { .. }))
        .ok_or("imported Skill missing from Catalog")?
        .id;
    backend.skills().create(CreateSkillRequest {
        name: "review".into(),
        description: "Local review".into(),
        content: Some("Local review instructions".into()),
    })?;
    let graph = json!({"nodes":[
        {"id":"start","data":{"kind":"start"}},
        {"id":"reviewer","data":{"kind":"agent","title":"Reviewer","agentConfig":{
            "executor":{"agentCli":agent_ref(),"modelId":"anthropic/claude-sonnet-4"},
            "prompt":"[hold-for-cancel]","skills":[{"skillId":skill_id,"enabled":true}]
        }}}
        ],"edges":[{"source":"start","target":"reviewer"}]})
    .to_string();
    let workflow = backend
        .workflows()
        .create(CreateWorkflowRequest {
            name: "Joint Skill lifecycle".into(),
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
            workflow_id: workflow.id.clone(),
            locale: WorkflowRunLocale::EnUs,
            snapshot_id: None,
            kickoff_input: None,
            name: None,
            allow_agent_switch: None,
            preferred_agent: None,
            inject_last_failure: None,
        })?
        .run;
    runs.start(StartWorkflowRunRequest {
        run_id: run.id.clone(),
    })?;
    wait_prompt(&backend, &run.id, &package, 1).await?;
    let asset = || GetWorkflowAssetImpactRequest {
        plugin_ids: vec![],
        skill_ids: vec![skill_id.clone()],
    };
    let affected = runs.asset_impact(asset())?;
    assert_eq!(affected.unreadable, 0);
    assert_eq!(
        affected
            .runs
            .iter()
            .map(|impact| impact.run_id.as_str())
            .collect::<Vec<_>>(),
        vec![run.id.as_str()]
    );
    let rejected_delete = backend
        .workflows()
        .delete(DeleteWorkflowRequest {
            workflow_id: workflow.id.clone(),
        })
        .err()
        .ok_or("a running workflow must not be deleted")?;
    assert_eq!(
        rejected_delete.public_error().code(),
        "workflow_active_runs"
    );

    if matches!(order, OperationOrder::MissingSkillFileThenConcurrent) {
        let installed_skill = setup
            .backend_paths()
            .home_directory
            .join("plugins/installed/local/joint-review/1.0.0/assets/review/SKILL.md");
        std::fs::remove_file(installed_skill)?;
        let unavailable = backend
            .skills()
            .list(ListSkillsRequest {})?
            .skills
            .into_iter()
            .find(|skill| skill.id == skill_id)
            .ok_or("the existing unavailable Skill must remain visible until source removal")?;
        assert_eq!(unavailable.availability, SkillAvailability::Unavailable);
    }

    let cancel = || {
        runs.cancel(CancelWorkflowRunRequest {
            run_id: run.id.clone(),
        })
    };
    let stopped = match order {
        OperationOrder::UninstallThenCancel => {
            uninstall(&backend, &skill_id).await?;
            cancel().await?
        }
        OperationOrder::CancelThenUninstall => {
            let stopped = cancel().await?;
            uninstall(&backend, &skill_id).await?;
            stopped
        }
        OperationOrder::Concurrent | OperationOrder::MissingSkillFileThenConcurrent => {
            let gate = package.join("hold_session_cancel");
            std::fs::write(&gate, "")?;
            let remove_during_cancel = async {
                tokio::time::timeout(Duration::from_secs(3), async {
                    while !acp_calls(&package)
                        .iter()
                        .any(|call| call.starts_with("session/cancel "))
                    {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    let detail = runs.get(GetWorkflowRunRequest {
                        run_id: run.id.clone(),
                    })?;
                    assert_eq!(detail.run.status, WorkflowRunStatus::Cancelled);
                    assert_eq!(
                        detail.cancel_teardown,
                        Some(WorkflowRunCancelTeardown::Stopping)
                    );
                    uninstall(&backend, &skill_id).await?;
                    assert_eq!(
                        runs.get(GetWorkflowRunRequest {
                            run_id: run.id.clone()
                        })?
                        .cancel_teardown,
                        Some(WorkflowRunCancelTeardown::Stopping)
                    );
                    Ok::<_, Box<dyn std::error::Error>>(())
                })
                .await?
            };
            let (stopped, removed) = tokio::time::timeout(Duration::from_secs(15), async {
                tokio::join!(cancel(), async {
                    let removed = remove_during_cancel.await;
                    std::fs::remove_file(&gate)?;
                    removed
                })
            })
            .await?;
            removed?;
            stopped?
        }
    };
    assert_eq!(stopped.run.status, WorkflowRunStatus::Cancelled);
    assert!(runs.asset_impact(asset())?.runs.is_empty());
    let rejected = runs
        .restart(RestartWorkflowRunRequest {
            run_id: run.id.clone(),
        })
        .err()
        .ok_or("same-name local Skill must not substitute for frozen plugin")?;
    assert_eq!(rejected.public_error().code(), "workflow_skill_not_found");

    import(&backend, &archive).await?;
    assert!(
        backend
            .skills()
            .list(ListSkillsRequest {})?
            .skills
            .iter()
            .any(|skill| skill.id == skill_id)
    );
    runs.restart(RestartWorkflowRunRequest {
        run_id: run.id.clone(),
    })?;
    wait_prompt(&backend, &run.id, &package, 2).await?;
    runs.cancel(CancelWorkflowRunRequest {
        run_id: run.id.clone(),
    })
    .await?;
    backend.workflows().delete(DeleteWorkflowRequest {
        workflow_id: workflow.id,
    })?;
    assert!(
        runs.get(GetWorkflowRunRequest {
            run_id: run.id.clone()
        })?
        .workflow_deleted
    );
    let rejected = runs
        .restart(RestartWorkflowRunRequest {
            run_id: run.id.clone(),
        })
        .err()
        .ok_or("archived run must be read-only even after plugin reinstall")?;
    assert_eq!(
        rejected.public_error().code(),
        "workflow_run_workflow_deleted"
    );
    runs.delete(DeleteWorkflowRunRequest { run_id: run.id })?;
    uninstall(&backend, &skill_id).await?;
    Ok(())
}

/// Uninstall during an active turn, cancel, reimport, restart, and archive the workflow.
#[test]
fn skill_uninstall_before_cancel_recovers_then_archives() -> TestResult {
    current_thread_runtime()?.block_on(run_order(OperationOrder::UninstallThenCancel))
}

/// Stop first and then uninstall; the same frozen run still requires the exact source.
#[test]
fn skill_cancel_before_uninstall_recovers_then_archives() -> TestResult {
    current_thread_runtime()?.block_on(run_order(OperationOrder::CancelThenUninstall))
}

/// Competing uninstall and cancel calls must both settle and allow a later reinstall/restart.
#[test]
fn skill_cancel_and_uninstall_concurrently_recover_then_archive() -> TestResult {
    current_thread_runtime()?.block_on(run_order(OperationOrder::Concurrent))
}

/// The user's unavailable plugin Skill is still removable through the source plugin lifecycle.
#[test]
fn unavailable_plugin_skill_uninstalls_during_workflow_cancel() -> TestResult {
    current_thread_runtime()?.block_on(run_order(OperationOrder::MissingSkillFileThenConcurrent))
}

/// Creates the same plugin protocol fixture through a genuine local Agent package.
fn agent_archive(root: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let path = root.join("joint-agent.orax");
    let mut zip = ZipWriter::new(File::create(&path)?);
    zip.start_file("orax.toml", SimpleFileOptions::default())?;
    zip.write_all(b"resolver = 1\nidentifier = \"joint-agent\"\nkind = \"agent\"\nversion = \"1.0.0\"\ndescription = \"Joint regression agent\"\n")?;
    zip.start_file("main.js", SimpleFileOptions::default())?;
    zip.write_all(b"export {};\n")?;
    zip.finish()?;
    Ok(path)
}

/// Waits on the production runtime status for the package that was just installed or reactivated.
async fn ready(backend: &Backend, plugin: &str) -> TestResult {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if backend
                .agent_runtime()
                .status(GetAgentRuntimeStatusRequest {})?
                .statuses
                .iter()
                .any(|runtime| runtime.agent_ref == plugin && runtime.status == AgentStatus::Ready)
            {
                return Ok::<_, Box<dyn std::error::Error>>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?
}

/// The Agent's own process can stop or be removed while its prompt is active, then recover through
/// the same plugin lifecycle. Check workflow terminal settlement and isolation of the other Agent.
#[test]
fn active_agent_stop_and_uninstall_can_recover_without_orphaning_the_workflow() -> TestResult {
    current_thread_runtime()?.block_on(active_agent_lifecycle())
}

async fn active_agent_lifecycle() -> TestResult {
    const AGENT: &str = "local/joint-agent";
    let setup = DesktopTestSetup::new()?;
    let unrelated = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
    let backend = open_ready_backend(&setup)?;
    let workspace = seed_workspace(&setup, &backend)?;
    let archive = agent_archive(setup.root())?;
    let plugins = backend.plugins();
    let install = || {
        plugins.import(ImportPluginRequest {
            path: archive.to_string_lossy().into_owned(),
            hook_execution_acknowledged: false,
        })
    };
    let installed = install().await?;
    assert_eq!(installed.plugin_id, AGENT);
    ready(&backend, AGENT).await?;
    let package = setup
        .backend_paths()
        .home_directory
        .join("plugins")
        .join("installed")
        .join("local")
        .join("joint-agent")
        .join("1.0.0");
    let graph = json!({"nodes":[
            {"id":"start","data":{"kind":"start"}},
            {"id":"reviewer","data":{"kind":"agent","title":"Agent lifecycle","agentConfig":{
                "executor":{"agentCli":AGENT,"modelId":"anthropic/claude-sonnet-4"},
                "prompt":"[hold-for-cancel]","retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0}
            }}}
        ],"edges":[{"source":"start","target":"reviewer"}]}).to_string();
    let workflow = backend
        .workflows()
        .create(CreateWorkflowRequest {
            name: "Joint Agent lifecycle".into(),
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
            workflow_id: workflow.id.clone(),
            locale: WorkflowRunLocale::EnUs,
            snapshot_id: None,
            kickoff_input: None,
            name: None,
            allow_agent_switch: None,
            preferred_agent: None,
            inject_last_failure: None,
        })?
        .run;
    runs.start(StartWorkflowRunRequest {
        run_id: run.id.clone(),
    })?;
    wait_prompt(&backend, &run.id, &package, 1).await?;
    let affected = runs.asset_impact(GetWorkflowAssetImpactRequest {
        plugin_ids: vec![AGENT.into()],
        skill_ids: vec![],
    })?;
    assert_eq!(
        affected
            .runs
            .iter()
            .map(|impact| impact.run_id.as_str())
            .collect::<Vec<_>>(),
        vec![run.id.as_str()]
    );
    let stopped = tokio::time::timeout(
        Duration::from_secs(15),
        backend.plugins().stop(StopPluginRequest {
            plugin_id: AGENT.into(),
        }),
    )
    .await??;
    assert_eq!(stopped.plugin.runtime, PluginRuntimeStatus::Stopped);
    // Scope teardown is safe regardless of whether plugin stop already settled the node.
    let detail = runs.get(GetWorkflowRunRequest {
        run_id: run.id.clone(),
    })?;
    if detail.run.status == WorkflowRunStatus::Running {
        runs.cancel(CancelWorkflowRunRequest {
            run_id: run.id.clone(),
        })
        .await?;
    }
    backend
        .plugins()
        .activate(ActivatePluginRequest {
            plugin_id: AGENT.into(),
        })
        .await?;
    ready(&backend, AGENT).await?;
    runs.restart(RestartWorkflowRunRequest {
        run_id: run.id.clone(),
    })?;
    wait_prompt(&backend, &run.id, &package, 2).await?;
    tokio::time::timeout(
        Duration::from_secs(15),
        backend.plugins().uninstall(UninstallPluginRequest {
            plugin_id: AGENT.into(),
            data_disposition: PluginDataDisposition::Delete,
            hook_execution_acknowledged: false,
        }),
    )
    .await??;
    let detail = runs.get(GetWorkflowRunRequest {
        run_id: run.id.clone(),
    })?;
    if detail.run.status == WorkflowRunStatus::Running {
        runs.cancel(CancelWorkflowRunRequest {
            run_id: run.id.clone(),
        })
        .await?;
    }
    assert!(!package.exists());
    assert!(acp_calls(&unrelated).is_empty());
    ready(&backend, &agent_ref()).await?;
    install().await?;
    ready(&backend, AGENT).await?;
    runs.restart(RestartWorkflowRunRequest {
        run_id: run.id.clone(),
    })?;
    wait_prompt(&backend, &run.id, &package, 1).await?;
    runs.cancel(CancelWorkflowRunRequest {
        run_id: run.id.clone(),
    })
    .await?;
    backend.workflows().delete(DeleteWorkflowRequest {
        workflow_id: workflow.id,
    })?;
    assert!(
        runs.get(GetWorkflowRunRequest {
            run_id: run.id.clone()
        })?
        .workflow_deleted
    );
    runs.delete(DeleteWorkflowRunRequest { run_id: run.id })?;
    backend
        .plugins()
        .uninstall(UninstallPluginRequest {
            plugin_id: AGENT.into(),
            data_disposition: PluginDataDisposition::Delete,
            hook_execution_acknowledged: false,
        })
        .await?;
    Ok(())
}
