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

/// Chat never delegates recovery. Silence retries in the same opening turn cannot renew it.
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
        assert_eq!(
            grants(&package)?,
            vec![None, Some(true), Some(false), Some(false), Some(false)]
        );
        let (_, payload) = worker(&detail)?;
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
        assert_eq!(parked.session_id, Some(session_id));
        assert_eq!(grants(&package)?, vec![Some(false)]);
        Ok(())
    })
}
