//! Read the actual ACP wire grant from an independently identified CodeAgent.
use super::super::{drain_prompt, install_fake_agent, workflow_interactive::wait_for_node};
use super::*;
use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use pretty_assertions::assert_eq;
use std::{fs, path::Path};

const CODE: &str = "official/ora-space.codeagent";

/// Read only the recovery field; absent and explicitly forbidden are distinct.
fn grants(root: &Path) -> Result<Vec<Option<bool>>, Box<dyn std::error::Error>> {
    fs::read_to_string(root.join("acp_prompts.jsonl"))?
        .lines()
        .map(|line| {
            let entry: Value = serde_json::from_str(line)?;
            Ok(entry["recovery"].as_bool())
        })
        .collect()
}

/// Chat never delegates recovery. The silent workflow sends exactly one authorized prompt.
#[test]
fn codeagent_wire_grant_is_single_use() -> TestResult {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let home = &setup.backend_paths().home_directory;
        install_fake_opencode_plugin(home)?;
        let package = install_fake_agent(home, "ora-space.codeagent")?;
        let backend = open_abnormal_backend(&setup)?;
        let workspace_id = seed_workspace(&setup, &backend)?;
        let sessions = backend.sessions();
        let chat = sessions
            .start(StartSessionRequest {
                workspace_id: workspace_id.clone(),
                agent_ref: CODE.into(),
                model: None,
            })
            .await?;
        drain_prompt(sessions.prompt(PromptSessionRequest {
            session_id: chat.session.id,
            prompt: vec![ContentBlock::Text(TextContent::new("hello"))],
            record_prompt: None,
            selected_skills: Vec::new(),
            model: None,
        }))
        .await?;
        assert_eq!(grants(&package)?, vec![None]);
        let mut config = agent_config(SILENT_MARKER);
        config["executor"]["agentCli"] = json!(CODE);
        config["interactive"] = json!(false);
        config["retry"] = json!({"enabled":true,"maxRetries":1,"initialDelaySeconds":0});
        let run = start_run(&backend, &workspace_id, config)?;
        let detail = settle_failed(&backend, &run).await?;
        assert_eq!(grants(&package)?, vec![None, Some(true)]);
        let (_, payload) = worker(&detail)?;
        assert_eq!(payload["error_detail"]["kind"], "agent_interrupted");
        assert_eq!(payload["error_detail"]["auto_retryable"], false);
        assert_eq!(payload["error_detail"]["resumable"], true);
        assert!(
            payload["error_detail"]["source_chain"]
                .to_string()
                .contains("prompt made no progress"),
            "{payload}"
        );
        Ok(())
    })
}

/// A confirmed interactive cancellation parks the original session for the user.
#[test]
fn codeagent_cancelled_opening_turn_parks() -> TestResult {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let home = &setup.backend_paths().home_directory;
        install_fake_opencode_plugin(home)?;
        let package = install_fake_agent(home, "ora-space.codeagent")?;
        let backend = open_ready_backend(&setup)?;
        let workspace_id = seed_workspace(&setup, &backend)?;
        let mut config = agent_config("[hold-for-cancel]");
        config["executor"]["agentCli"] = json!(CODE);
        let run = start_run(&backend, &workspace_id, config)?;
        wait_for_prompt_marker(&package, "[hold-for-cancel]").await?;
        let running =
            wait_for_node(&backend, &run, "worker", |node| node.session_id.is_some()).await?;
        let session_id = running.session_id.ok_or("missing session")?;
        backend
            .sessions()
            .cancel_prompt(CancelSessionPromptRequest {
                session_id: session_id.clone(),
                node_run_id: None,
                turn_id: None,
            })?;
        let parked = wait_for_node(&backend, &run, "worker", |node| {
            node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        assert_eq!(parked.session_id.as_ref(), Some(&session_id));
        assert_eq!(grants(&package)?, vec![Some(false)]);
        // A human follow-up is still part of the disabled-retry workflow, not ordinary chat.
        drain_prompt(backend.sessions().prompt(PromptSessionRequest {
            session_id,
            prompt: vec![ContentBlock::Text(TextContent::new("continue"))],
            record_prompt: None,
            selected_skills: Vec::new(),
            model: None,
        }))
        .await?;
        assert_eq!(grants(&package)?, vec![Some(false), Some(false)]);
        Ok(())
    })
}

/// A real provider error must reach the configured branch on the first attempt.
#[test]
fn codeagent_error_routes_without_replaying_the_prompt() -> TestResult {
    for prompt in [
        "[fail-times:1] run once",
        "[provider-cancelled]",
        "[hold-for-cancel]",
    ] {
        run_case(async {
            use super::super::workflow_retry::Published;
            let setup = DesktopTestSetup::new()?;
            let package =
                install_fake_agent(&setup.backend_paths().home_directory, "ora-space.codeagent")?;
            let mut config = agent_config(prompt);
            config["executor"]["agentCli"] = json!(CODE);
            config["interactive"] = json!(false);
            config["retry"] = json!({"enabled":true,"maxRetries":2,"initialDelaySeconds":0});
            let mut graph: Value = serde_json::from_str(&single_agent_graph(config))?;
            graph["nodes"][1]["data"]["failureStrategy"] = json!("failBranch");
            let mut fallback = agent_config("recover");
            fallback["interactive"] = json!(false);
            graph["nodes"]
                .as_array_mut()
                .ok_or("nodes")?
                .push(json!({"id":"fallback","data":{"kind":"agent","agentConfig":fallback}}));
            graph["edges"]
                .as_array_mut()
                .ok_or("edges")?
                .push(json!({"source":"worker","target":"fallback","sourceHandle":"fail"}));
            let published =
                Published::new(&setup, json!({"schemaVersion":3,"graph":graph}).to_string())?;
            let run = published.start_run(None)?;
            if prompt == "[hold-for-cancel]" {
                wait_for_prompt_marker(&package, prompt).await?;
                published
                    .backend
                    .workflow_runs()
                    .cancel(ora_contracts::CancelWorkflowRunRequest {
                        run_id: run.clone(),
                    })
                    .await?;
                let detail = published.settle(&run, WorkflowRunStatus::Cancelled).await?;
                assert!(
                    detail.nodes.iter().any(|row| row.node_id == "worker"
                        && row.status == WorkflowNodeStatus::Cancelled)
                );
                assert_eq!(grants(&package)?, vec![Some(true)]);
                assert!(detail.nodes.iter().all(|row| row.node_id != "fallback"));
                return Ok(());
            }
            let detail = published.settle(&run, WorkflowRunStatus::Succeeded).await?;
            let (node, payload) = worker(&detail)?;
            assert_eq!(node.status, WorkflowNodeStatus::FailedHandled);
            assert_eq!(grants(&package)?, vec![Some(true)]);
            assert_eq!(payload["error_detail"]["kind"], "agent_interrupted");
            if prompt.starts_with("[fail-times:") {
                assert!(
                    payload["error_detail"]["source_chain"]
                        .to_string()
                        .contains("fake agent failed prompt"),
                    "{payload}"
                );
            }
            assert!(detail.nodes.iter().any(|row| row.node_id == "fallback"));
            assert!(detail.nodes.iter().all(|row| row.node_id != "output"));
            Ok(())
        })?;
    }
    Ok(())
}

/// A manual resume creates a fresh row without retry_chain, but not a new opening grant.
#[test]
fn codeagent_manual_resume_never_renews_recovery() -> TestResult {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let home = &setup.backend_paths().home_directory;
        install_fake_opencode_plugin(home)?;
        let package = install_fake_agent(home, "ora-space.codeagent")?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seed_workspace(&setup, &backend)?;
        let mut config = agent_config("[provider-cancelled]");
        config["executor"]["agentCli"] = json!(CODE);
        config["interactive"] = json!(false);
        config["retry"] = json!({"enabled":true,"maxRetries":2,"initialDelaySeconds":0});
        let run = start_run(&backend, &workspace, config)?;
        let first = settle_failed(&backend, &run).await?;
        assert_eq!(
            worker(&first)?.1["error_detail"]["kind"],
            "agent_interrupted"
        );
        assert_eq!(grants(&package)?, vec![Some(true)]);
        backend
            .workflow_runs()
            .resume_from_failure(ResumeWorkflowRunRequest {
                run_id: run.clone(),
                rollback_confirmation: None,
                rollback: None,
                snapshot_id: None,
                script_confirmation_fingerprint: None,
            })?;
        let resumed = settle_failed(&backend, &run).await?;
        assert_ne!(worker(&first)?.0.id, worker(&resumed)?.0.id);
        assert_eq!(grants(&package)?, vec![Some(true), Some(false)]);
        Ok(())
    })
}

/// Resuming round one replaces its scope row. Round two still has a fresh position.
#[test]
fn codeagent_loop_resume_preserves_the_logical_round() -> TestResult {
    run_case(async {
        use super::super::workflow_retry::Published;
        let setup = DesktopTestSetup::new()?;
        let package =
            install_fake_agent(&setup.backend_paths().home_directory, "ora-space.codeagent")?;
        let mut config = agent_config("[fail-times:1] write");
        config["executor"]["agentCli"] = json!(CODE);
        config["interactive"] = json!(false);
        config["retry"] = json!({"enabled":true,"maxRetries":2,"initialDelaySeconds":0});
        let graph = json!({
            "schemaVersion":2,
            "nodes":[
                {"id":"start","data":{"kind":"start"}},
                {"id":"loop","data":{"kind":"loop","loopConfig":{
                    "maxIterations":2,"variables":[],
                    "until":{"logic":"and","conditions":[
                        {"variableSelector":["writer","output"],"operator":"equals","value":"never"}
                    ]},
                    "outputs":[{"name":"result","variableSelector":["writer","output"]}]
                }}},
                {"id":"entry","parentId":"loop","data":{"kind":"start","containerId":"loop"}},
                {"id":"writer","parentId":"loop","data":{"kind":"agent","containerId":"loop","agentConfig":config}},
                {"id":"out","data":{"kind":"output","outputs":[
                    {"name":"result","variableSelector":["loop","result"]}
                ]}}
            ],
            "edges":[{"source":"start","target":"loop"},{"source":"entry","target":"writer"},{"source":"loop","target":"out"}]
        });
        let published = Published::new(&setup, graph.to_string())?;
        let run = published.start_run(None)?;
        published.settle(&run, WorkflowRunStatus::Failed).await?;
        assert_eq!(grants(&package)?, vec![Some(true)]);
        published
            .backend
            .workflow_runs()
            .resume_from_failure(ResumeWorkflowRunRequest {
                run_id: run.clone(),
                rollback_confirmation: None,
                rollback: None,
                snapshot_id: None,
                script_confirmation_fingerprint: None,
            })?;
        published.settle(&run, WorkflowRunStatus::Failed).await?;
        assert_eq!(grants(&package)?, vec![Some(true), Some(false), Some(true)]);
        published
            .backend
            .workflow_runs()
            .restart(RestartWorkflowRunRequest {
                run_id: run.clone(),
            })?;
        published.settle(&run, WorkflowRunStatus::Failed).await?;
        assert_eq!(
            grants(&package)?,
            vec![Some(true), Some(false), Some(true), Some(true), Some(true)]
        );
        Ok(())
    })
}
