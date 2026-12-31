//! End-to-end verification that a message reaches the agent with the exact Skills it picked.
//!
//! Covers `specs/test-cases/desktop/core/agent/session/skill/chat-selected-skill.md`.

use super::{
    agent_ref, collect_load, current_thread_runtime, drain_prompt, install_fake_opencode_plugin,
    install_skill_plugin, main_workspace_id, open_ready_backend,
};
use crate::setup::DesktopTestSetup;
use agent_client_protocol_schema::v1::{ContentBlock, SessionUpdate, TextContent};
use ora_contracts::*;
use pretty_assertions::assert_eq;
use std::fs;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Two namesakes picked in one message reach the agent as their own paths under the markers of
/// the text, while the history replays only what the user wrote.
#[test]
fn picked_namesakes_reach_the_agent_by_path_and_stay_out_of_history() -> TestResult {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let paths = setup.backend_paths();
        let agent_root = install_fake_opencode_plugin(&paths.home_directory)?;
        let plugin_root = install_skill_plugin(&paths.home_directory, "review-pack", "review")?;
        let workspace = setup.root().join("workspace");
        fs::create_dir_all(&workspace)?;

        let backend = open_ready_backend(&setup)?;
        backend.projects().create(CreateProjectRequest {
            name: "Selected Skills E2E".to_string(),
            main_workspace_path: workspace.display().to_string(),
        })?;
        backend.skills().create(CreateSkillRequest {
            name: "review".to_string(),
            description: "Local review".to_string(),
            content: Some("local review instructions".to_string()),
        })?;
        // Plugin Skill first, so the order of the paths cannot come from the catalog's own.
        let mut picked = backend.skills().list(ListSkillsRequest {})?.skills;
        picked.sort_by_key(|skill| matches!(skill.source, SkillSource::Local));
        let picked = picked
            .into_iter()
            .map(|skill| SelectedSkill {
                skill_id: skill.id,
                name: skill.name,
            })
            .collect::<Vec<_>>();
        assert_eq!(picked.len(), 2);
        let session_id = backend
            .sessions()
            .start(StartSessionRequest {
                workspace_id: main_workspace_id(&backend)?,
                agent_ref: agent_ref(),
                model: None,
            })
            .await?
            .session
            .id;

        let sent = "compare [skill 1: review] with [skill 2: review]";
        let written = "compare $review with $review";
        drain_prompt(backend.sessions().prompt(PromptSessionRequest {
            queued: false,
            managed_intent_id: None,
            session_id: session_id.clone(),
            prompt: vec![text(sent)],
            message_id: None,
            record_prompt: Some(vec![text(written)]),
            selected_skills: picked,
            model: None,
        }))
        .await?;

        let journal = fs::read_to_string(agent_root.join("acp_prompts.jsonl"))?;
        let frame: serde_json::Value = serde_json::from_str(
            journal
                .lines()
                .next()
                .ok_or("no prompt reached the agent")?,
        )?;
        let received = frame["prompt"].as_str().ok_or("missing prompt text")?;
        let (before, block) = received
            .split_once("<selected_skills>")
            .ok_or("missing selected skills")?;
        assert!(before.trim_end().ends_with(sent), "prompt: {received}");
        assert!(block.ends_with("</selected_skills>"), "prompt: {received}");
        let plugin = plugin_root.join("assets").join("review").join("SKILL.md");
        let local = paths
            .app_data_directory
            .join("atoms")
            .join("skills")
            .join("review")
            .join("SKILL.md");
        assert_eq!(
            block
                .lines()
                .filter(|line| line.starts_with("- "))
                .collect::<Vec<_>>(),
            vec![
                format!("- [skill 1: review] {}", plugin.display()),
                format!("- [skill 2: review] {}", local.display()),
            ]
        );

        let replayed = collect_load(backend.sessions().load(LoadSessionRequest { session_id }))
            .await?
            .into_iter()
            .filter_map(|update| match update {
                SessionUpdate::UserMessageChunk(chunk) => Some(chunk.content),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(replayed, vec![text(written)]);
        Ok(())
    })
}

fn text(value: &str) -> ContentBlock {
    ContentBlock::Text(TextContent::new(value))
}

fn run_case(test: impl std::future::Future<Output = TestResult>) -> TestResult {
    ora_logging::with_trace_logging(|| {
        current_thread_runtime()?
            .block_on(async { tokio::time::timeout(Duration::from_secs(20), test).await? })
    })
}
