//! Drives the Desktop prompt adapter against a real runtime actor and a local ACP fixture.

use super::*;
use crate::stream_registry::StreamRegistry;
use ora_backend::Backend;
use ora_contracts::{
    AgentStatus, CreateProjectRequest, GetAgentRuntimeStatusRequest, ListWorkspacesRequest,
    StartSessionRequest, WorkspaceKind,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;
use tokio::sync::mpsc;

const AGENT_REF: &str = "official/open-code";

/// Stages a tiny ACP plugin with the same frame codec used by actual plugins.
fn install_fixture(home: &Path) {
    let package = home
        .join("plugins")
        .join("installed")
        .join("official")
        .join("open-code")
        .join("1.0.0");
    std::fs::create_dir_all(&package).unwrap();
    for (name, contents) in [
        (
            "orax.toml",
            "resolver = 1\nidentifier = \"open-code\"\nkind = \"agent\"\nversion = \"1.0.0\"\ndescription = \"Prompt transport fixture\"\n",
        ),
        ("main.js", "import './fixture.ts';\n"),
        ("fixture.ts", include_str!("prompt_fixture.ts")),
        (
            "transport.ts",
            include_str!("../../../../../../packages/plugin-sdk/src/protocol/transport.ts"),
        ),
        (
            "constants.ts",
            include_str!("../../../../../../packages/plugin-sdk/src/protocol/constants.ts"),
        ),
        (
            "json.ts",
            include_str!("../../../../../../packages/plugin-sdk/src/protocol/json.ts"),
        ),
    ] {
        std::fs::write(package.join(name), contents).unwrap();
    }
}

/// Emulates channel delivery continuing while the WebView sends no credit acknowledgements.
#[test]
fn prompt_stream_finishes_during_consumer_pause_and_can_still_be_cancelled() {
    let deno = std::process::Command::new("deno")
        .arg("--version")
        .output()
        .expect("Deno on PATH is required to launch the ACP fixture");
    assert!(deno.status.success(), "Deno failed to launch");
    ora_logging::with_trace_logging(|| {
        tauri::async_runtime::block_on(async {
            tokio::time::timeout(Duration::from_secs(30), async {
                let directory = tempfile::tempdir().unwrap();
                let root = directory.path();
                install_fixture(root);
                let backend = Backend::open(crate::tests::test_backend_paths(root)).unwrap();
                loop {
                    let status = backend
                        .agent_runtime()
                        .status(GetAgentRuntimeStatusRequest {})
                        .unwrap();
                    if status.statuses.iter().any(|entry| {
                        entry.agent_ref == AGENT_REF && entry.status == AgentStatus::Ready
                    }) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                let workspace = root.join("workspace");
                std::fs::create_dir(&workspace).unwrap();
                backend
                    .projects()
                    .create(CreateProjectRequest {
                        name: "Prompt transport fixture".to_string(),
                        main_workspace_path: workspace.to_string_lossy().into_owned(),
                    })
                    .unwrap();
                let workspace = backend
                    .workspaces()
                    .list(ListWorkspacesRequest {})
                    .unwrap()
                    .workspaces
                    .into_iter()
                    .find(|workspace| workspace.kind == WorkspaceKind::Main)
                    .unwrap();
                let sessions = backend.sessions();
                let session = sessions
                    .start(StartSessionRequest {
                        workspace_id: workspace.id,
                        agent_ref: AGENT_REF.to_owned(),
                        model: None,
                    })
                    .await
                    .unwrap()
                    .session;
                let registry = StreamRegistry::default();
                for (call_id, message) in [
                    ("slow", "slow consumer"),
                    ("cancel", "hold slow consumer"),
                    ("reuse", "numbered output"),
                ] {
                    let (send, mut receive) = mpsc::channel(520);
                    let channel = Channel::new(move |body| {
                        let frame: Value = body.deserialize().unwrap();
                        send.try_send(frame).unwrap();
                        Ok(())
                    });
                    let request = serde_json::from_value(json!({
                        "sessionId": session.id,
                        "prompt": [{"type": "text", "text": message}],
                        "selectedSkills": [],
                    }))
                    .unwrap();
                    StreamStart {
                        registration: registry.register(call_id.to_owned()).unwrap(),
                        channel,
                        lifecycle: RequestLifecycle::start(
                            "stream_contract:promptSession",
                            &UuidRequestIdGenerator,
                        ),
                    }
                    .prompt(&sessions, request)
                    .await
                    .unwrap();

                    if call_id == "slow" {
                        // The browser consumes nothing until the provider's terminal
                        // record proves that the prompt ran past the credit window.
                        let id = session.id.replace("-", "");
                        let history = root
                            .join("sessions")
                            .join(&id[..2])
                            .join(&id[2..4])
                            .join(format!("{}.jsonl", session.id));
                        loop {
                            if std::fs::read_to_string(&history).is_ok_and(|contents| {
                                contents.lines().any(|line| {
                                    line.contains("turnEnded") && line.contains("end_turn")
                                })
                            }) {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    }
                    let mut chunks = Vec::new();
                    let mut stop_reasons = Vec::new();
                    let mut credits = 0;
                    loop {
                        let frame = receive.recv().await.unwrap();
                        assert_ne!(frame["type"], "error", "{frame}");
                        if frame["type"] == "end" {
                            break;
                        }
                        let items = events(&frame);
                        credits += u32::try_from(items.len()).unwrap();
                        for event in items {
                            if event["update"]["sessionUpdate"] == "agent_message_chunk" {
                                chunks.push(event["update"]["content"]["text"].clone());
                            } else if event["type"] == "completed" {
                                stop_reasons.push(event["stopReason"].clone());
                            }
                        }
                        if call_id == "cancel" {
                            if credits >= 449 {
                                registry.cancel_and_wait(call_id).await.unwrap();
                                break;
                            }
                        } else if credits >= 128 {
                            registry.grant_credits(call_id, credits).unwrap();
                            credits = 0;
                        }
                    }
                    if call_id == "cancel" {
                        continue;
                    }
                    let expected = if call_id == "slow" { 5000 } else { 1024 };
                    assert_eq!(
                        chunks,
                        (0..expected)
                            .map(|index| json!(index.to_string()))
                            .collect::<Vec<_>>()
                    );
                    assert_eq!(stop_reasons, vec![json!("end_turn")]);
                }
            })
            .await
            .expect("real Desktop prompt stream stalled");
        });
    });
}

/// Reads event payloads exactly as the WebView does for single and batched frames.
fn events(frame: &Value) -> &[Value] {
    match frame["type"].as_str() {
        Some("data") => std::slice::from_ref(&frame["data"]),
        Some("batch") => frame["items"].as_array().unwrap(),
        other => panic!("unexpected stream frame {other:?}"),
    }
}
