//! Real host-tool handoff flow through automatic and interactive Agent attempt lifecycles.

use super::super::workflow_interactive::wait_for_node;
use super::super::{current_thread_runtime, install_fake_opencode_plugin, open_ready_backend};
use super::{
    AGENT_CLI, TestResult, complete, completion_calls, mcp_calls, payload, say, seeded_workspace,
    start_run_graph,
};
use crate::setup::DesktopTestSetup;
use ora_contracts::*;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::path::Path;

/// Reads the handoff tool calls the fake agent journaled.
fn handoff_calls(package_root: &Path) -> Result<Vec<Value>, serde_json::Error> {
    std::fs::read_to_string(package_root.join("mcp_handoff_calls.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(serde_json::from_str)
        .collect()
}

/// Interactive Agent node opting into host-submitted handoff at schema version 6.
fn interactive_handoff_graph() -> Value {
    json!({
        "nodes": [
            {"id": "start", "data": {"kind": "start"}},
            {"id": "agent", "data": {"kind": "agent", "title": "Review", "agentConfig": {
                "retry": {"enabled": false, "maxRetries": 0, "initialDelaySeconds": 0},
                "schemaVersion": 6,
                "handoff": true,
                "executor": {"agentCli": AGENT_CLI, "modelId": "anthropic/claude-sonnet-4"},
                "prompt": "review the plan",
                "interactive": true,
                "completionSignal": "agent",
                "autoAcceptAgentCompletion": false
            }}},
            {"id": "output", "data": {"kind": "output", "title": "Deliver"}}
        ],
        "edges": [
            {"source": "start", "target": "agent"},
            {"source": "agent", "target": "output"}
        ]
    })
}

/// Human turns keep the handoff token alive until the turn settles and completion writes the
/// sealed handoff variable in the same transaction.
#[test]
fn interactive_handoff_stays_submittable_through_human_turns_and_writes_the_variable() -> TestResult
{
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package_root = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace_id = seeded_workspace(&setup, &backend)?;
        let run_id = start_run_graph(&backend, &workspace_id, interactive_handoff_graph())?;

        let first = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending && node.session_id.is_some()
        })
        .await?;
        let first_payload = payload(&first);
        assert_eq!(
            first_payload["handoff"]["status"],
            json!("submitted"),
            "the opening turn must seal its accepted handoff: {first_payload}"
        );
        assert_eq!(
            first_payload["handoffObservations"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );
        let session_id = first.session_id.ok_or("the node owns a session")?;

        say(&backend, &session_id, "carry on").await?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
                && payload(node)["completion"]["turnOrigin"] == "human"
        })
        .await?;
        let parked_payload = payload(&parked);
        assert_eq!(
            parked_payload["handoff"]["status"],
            json!("submitted"),
            "a human turn must seal its own accepted handoff, not a stale token: {parked_payload}"
        );
        let observations = parked_payload["handoffObservations"]
            .as_array()
            .ok_or("per-turn handoff observations")?;
        assert_eq!(observations.len(), 2, "{parked_payload}");
        assert!(
            observations
                .iter()
                .all(|entry| entry["status"] == json!("submitted"))
        );
        let calls = handoff_calls(&package_root)?;
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(
            calls.iter().all(|call| call["accepted"] == json!(true)),
            "{calls:?}"
        );
        assert!(!completion_calls(&package_root)?.is_empty());
        assert!(
            mcp_calls(&package_root)?.iter().any(|call| {
                call["method"] == "session/new"
                    && call["servers"].as_array().is_some_and(|servers| {
                        servers.iter().any(|name| name == "ora-workflow-handoff")
                    })
            }),
            "the session must receive the isolated handoff server"
        );

        let signal_id = parked_payload["agentSignal"]["signalId"]
            .as_str()
            .ok_or("human turn accepted signal")?
            .to_string();
        complete(
            &backend,
            &run_id,
            None,
            false,
            Some(ConfirmAgentCompletion { signal_id }),
        )
        .await?;
        let finished = backend.workflow_runs().get(GetWorkflowRunRequest {
            run_id: run_id.clone(),
        })?;
        let value = finished
            .variables
            .iter()
            .find(|variable| variable.selector == vec!["agent".to_string(), "handoff".to_string()])
            .and_then(|variable| variable.value.as_ref())
            .and_then(Value::as_str)
            .ok_or("completed node must expose the handoff variable")?;
        assert!(value.contains("fake decision"), "{value}");
        assert!(value.contains("fake checks"), "{value}");
        Ok(())
    })
}
