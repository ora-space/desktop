//! Desktop E2E against the REAL CodeAgent plugin and CLI (not the fake agent).
//!
//! Ignored by default: it needs a real `codeagent` on PATH with working credentials, a built
//! plugin package, and network to the model gateway. Run explicitly:
//!
//! ```text
//! set CODEAGENT_E2E_PACKAGE=D:\code\codeagent-agent-ora-plugin-fork\dist\pkg
//! cargo test -p ora-desktop-tests --test desktop real_codeagent -- --ignored
//! ```
//!
//! `CODEAGENT_E2E_TRANSPORT` selects `sdk` (default) or `acp`; `DENO_PATH` overrides the deno
//! executable the plugin runtime is launched with.

use super::{current_thread_runtime, main_workspace_id, seed_workspace};
use crate::setup::DesktopTestSetup;
use agent_client_protocol_schema::v1::{ContentBlock, SessionUpdate, TextContent};
use ora_backend::{Backend, BackendPaths};
use ora_contracts::{
    AgentStatus, CreateWorkflowRequest, CreateWorkflowRunRequest, DeleteSessionRequest,
    GetAgentRuntimeStatusRequest, GetSessionRequest, GetWorkflowRunRequest, PromptSessionRequest,
    PublicError, PublishWorkflowRequest, StartSessionRequest, StartWorkflowRunRequest,
    WorkflowRunLocale, WorkflowRunStatus,
};
use ora_history::{history_path, read_session_history, HistoryRecord};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const AGENT_REF: &str = "local/ora-space.codeagent";

/// The built plugin package: a directory holding orax.toml, main.js, logo.svg, README.md.
fn package_dir() -> PathBuf {
    PathBuf::from(
        std::env::var("CODEAGENT_E2E_PACKAGE")
            .expect("CODEAGENT_E2E_PACKAGE must point at the built plugin package directory"),
    )
}

/// Installs the real package into the sandbox home under its manifest version.
fn install_real_plugin(home: &std::path::Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let package = package_dir();
    let manifest = fs::read_to_string(package.join("orax.toml"))?;
    let version = manifest
        .lines()
        .find_map(|line| line.strip_prefix("version = "))
        .map(|value| value.trim().trim_matches('"').to_string())
        .ok_or("orax.toml has no version")?;
    let root = home
        .join("plugins")
        .join("installed")
        .join("local")
        .join("ora-space.codeagent")
        .join(version);
    fs::create_dir_all(&root)?;
    for file in ["orax.toml", "main.js", "logo.svg", "README.md"] {
        fs::copy(package.join(file), root.join(file))?;
    }
    Ok(root)
}

/// Opens a Backend with the real plugin and waits for its agent to report Ready.
fn real_fixture() -> Result<(DesktopTestSetup, Backend, String), Box<dyn std::error::Error>> {
    let transport = std::env::var("CODEAGENT_E2E_TRANSPORT").unwrap_or_else(|_| "sdk".to_string());
    // SAFETY: single-threaded test setup; no other thread reads the environment concurrently.
    unsafe { std::env::set_var("ORA_CODEAGENT_TRANSPORT", &transport) };
    let setup = DesktopTestSetup::new()?;
    install_real_plugin(&setup.backend_paths().home_directory)?;
    let mut paths: BackendPaths = setup.backend_paths().clone();
    paths.deno_path = std::env::var("DENO_PATH").unwrap_or_else(|_| "deno".to_string()).into();
    let backend = Backend::open(paths)?;
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let ready = backend
            .agent_runtime()
            .status(GetAgentRuntimeStatusRequest {})
            .is_ok_and(|response| {
                response.statuses.iter().any(|runtime| {
                    runtime.agent_ref == AGENT_REF && runtime.status == AgentStatus::Ready
                })
            });
        if ready {
            break;
        }
        if Instant::now() > deadline {
            return Err(format!("real CodeAgent agent ({transport}) did not become ready").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let workspace_id = seed_workspace(&setup, &backend)?;
    Ok((setup, backend, workspace_id))
}

fn text_prompt(session_id: &str, text: &str) -> PromptSessionRequest {
    PromptSessionRequest {
        session_id: session_id.to_string(),
        prompt: vec![ContentBlock::Text(TextContent::new(text))],
        record_prompt: None,
        model: None,
    }
}

fn assistant_text(updates: &[SessionUpdate]) -> String {
    updates
        .iter()
        .filter_map(|update| match update {
            SessionUpdate::AgentMessageChunk(chunk) => match &chunk.content {
                ContentBlock::Text(text) => Some(text.text.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

/// One full turn through the real plugin and CLI, then delete cleans the Ora row and history.
#[test]
#[ignore = "needs the real codeagent CLI, credentials, and CODEAGENT_E2E_PACKAGE"]
fn real_codeagent_prompt_completes_and_delete_cleans() -> TestResult {
    ora_logging::with_trace_logging(|| {
        current_thread_runtime()?.block_on(async {
            tokio::time::timeout(Duration::from_secs(240), async {
                let (setup, backend, workspace_id) = real_fixture()?;
                let sessions = backend.sessions();
                let started = sessions
                    .start(StartSessionRequest {
                        workspace_id,
                        agent_ref: AGENT_REF.to_string(),
                        model: None,
                    })
                    .await?;
                let session_id = started.session.id;
                let mut stream = sessions
                    .prompt(text_prompt(&session_id, "Reply with exactly: desktop-e2e-ok"))
                    .await?;
                let mut updates = Vec::new();
                while let Some(event) = stream.recv().await {
                    if let ora_contracts::PromptSessionEvent::SessionUpdate { update, .. } = event? {
                        updates.push(update);
                    }
                }
                let text = assistant_text(&updates);
                assert!(
                    text.contains("desktop-e2e-ok"),
                    "real turn did not answer the marker: {text:?}"
                );
                sessions
                    .delete(DeleteSessionRequest {
                        session_id: session_id.clone(),
                    })
                    .await?;
                let history = history_path(
                    &setup.backend_paths().app_data_directory.join("sessions"),
                    &session_id,
                )?;
                assert!(!history.exists(), "history removed after delete");
                assert_eq!(
                    sessions
                        .get(GetSessionRequest { session_id })
                        .err()
                        .ok_or("deleted session still available")?
                        .public_error(),
                    &PublicError::SessionNotFound(ora_contracts::EmptyErrorParams {})
                );
                Ok(())
            })
            .await?
        })
    })
}

/// Dropping the prompt stream cancels the real turn; the session stays reusable afterwards.
#[test]
#[ignore = "needs the real codeagent CLI, credentials, and CODEAGENT_E2E_PACKAGE"]
fn real_codeagent_stream_drop_cancels_and_session_stays_reusable() -> TestResult {
    ora_logging::with_trace_logging(|| {
        current_thread_runtime()?.block_on(async {
            tokio::time::timeout(Duration::from_secs(300), async {
                let (setup, backend, workspace_id) = real_fixture()?;
                let sessions = backend.sessions();
                let started = sessions
                    .start(StartSessionRequest {
                        workspace_id,
                        agent_ref: AGENT_REF.to_string(),
                        model: None,
                    })
                    .await?;
                let session_id = started.session.id;
                let mut stream = sessions
                    .prompt(text_prompt(
                        &session_id,
                        "Use the Bash tool to run: ping -n 30 127.0.0.1, then reply done.",
                    ))
                    .await?;
                // Wait for the turn to be visibly running, then drop the stream to cancel.
                let mut saw_update = false;
                while let Some(event) = stream.recv().await {
                    if let ora_contracts::PromptSessionEvent::SessionUpdate { .. } = event? {
                        saw_update = true;
                        break;
                    }
                }
                assert!(saw_update, "real turn produced no update before cancel");
                drop(stream);
                let history_root = setup.backend_paths().app_data_directory.join("sessions");
                let deadline = Instant::now() + Duration::from_secs(60);
                loop {
                    let cancelled = read_session_history(&history_root, &session_id)?
                        .lines
                        .iter()
                        .any(|line| {
                            matches!(
                                line.record,
                                HistoryRecord::TurnEnded {
                                    stop_reason: agent_client_protocol_schema::v1::StopReason::Cancelled,
                                    ..
                                }
                            )
                        });
                    if cancelled {
                        break;
                    }
                    if Instant::now() > deadline {
                        return Err("cancelled turn never settled in history".into());
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                // The same session answers a fresh turn after the cancellation.
                let mut stream = sessions
                    .prompt(text_prompt(&session_id, "Reply with exactly: reuse-ok"))
                    .await?;
                let mut updates = Vec::new();
                let mut trace: Vec<String> = Vec::new();
                while let Some(event) = stream.recv().await {
                    match event? {
                        ora_contracts::PromptSessionEvent::SessionUpdate { update, .. } => {
                            trace.push(format!("update:{:?}", std::mem::discriminant(&update)));
                            updates.push(update);
                        }
                        ora_contracts::PromptSessionEvent::Completed { stop_reason, .. } => {
                            trace.push(format!("completed:{stop_reason:?}"));
                        }
                        ora_contracts::PromptSessionEvent::Retrying { retry, .. } => {
                            trace.push(format!("retrying:{retry}"));
                        }
                        ora_contracts::PromptSessionEvent::PermissionRequest(_) => {
                            trace.push("permission".to_string());
                        }
                    }
                }
                let text = assistant_text(&updates);
                assert!(
                    text.contains("reuse-ok"),
                    "session not reusable after cancel: text={text:?} trace={trace:?}"
                );
                sessions
                    .delete(DeleteSessionRequest { session_id })
                    .await?;
                Ok(())
            })
            .await?
        })
    })
}

/// A single-agent-node workflow runs through the real plugin and CLI: the node's session opens,
/// prompts, completes, and closes; the run succeeds and the node output carries the answer.
#[test]
#[ignore = "needs the real codeagent CLI, credentials, and CODEAGENT_E2E_PACKAGE"]
fn real_codeagent_workflow_node_completes() -> TestResult {
    ora_logging::with_trace_logging(|| {
        current_thread_runtime()?.block_on(async {
            tokio::time::timeout(Duration::from_secs(300), async {
                let (_setup, backend, workspace_id) = real_fixture()?;
                let graph = serde_json::json!({
                    "nodes": [
                        {"id":"start","type":"workflow","position":{"x":0,"y":0},"data":{"kind":"start","inputVariables":[]}},
                        {"id":"agent","type":"workflow","position":{"x":360,"y":0},"data":{"kind":"agent","agentConfig":{
                            "executor":{"agentCli":AGENT_REF,"modelId":null},
                            "prompt":"Reply with exactly: workflow-e2e-ok","interactive":false
                        }}},
                        {"id":"out","type":"workflow","position":{"x":720,"y":0},"data":{"kind":"output","outputs":[
                            {"name":"answer","variableSelector":["agent","output"]}
                        ]}}
                    ],
                    "edges":[
                        {"source":"start","target":"agent"},
                        {"source":"agent","target":"out"}
                    ]
                });
                let workflow = backend
                    .workflows()
                    .create(CreateWorkflowRequest {
                        name: "Real CodeAgent E2E".to_string(),
                        graph: Some(graph.to_string()),
                        source_workflow_id: None,
                    })?
                    .workflow;
                backend.workflows().publish(PublishWorkflowRequest {
                    workflow_id: workflow.id.clone(),
                    version: Some("v1".into()),
                })?;
                let run = backend
                    .workflow_runs()
                    .create(CreateWorkflowRunRequest {
                        inject_last_failure: None,
                        workspace_id,
                        workflow_id: workflow.id,
                        locale: WorkflowRunLocale::EnUs,
                        snapshot_id: None,
                        kickoff_input: None,
                        name: None,
                    })?
                    .run;
                backend
                    .workflow_runs()
                    .start(StartWorkflowRunRequest {
                        run_id: run.id.clone(),
                    })?;
                let deadline = tokio::time::Instant::now() + Duration::from_secs(240);
                let detail = loop {
                    let detail = backend.workflow_runs().get(GetWorkflowRunRequest {
                        run_id: run.id.clone(),
                    })?;
                    if matches!(
                        detail.run.status,
                        WorkflowRunStatus::Succeeded | WorkflowRunStatus::Failed
                    ) {
                        break detail;
                    }
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "workflow run did not settle: status {:?}, nodes {:?}",
                        detail.run.status,
                        detail
                            .nodes
                            .iter()
                            .map(|node| (node.node_id.clone(), node.status))
                            .collect::<Vec<_>>()
                    );
                    tokio::time::sleep(Duration::from_millis(100)).await;
                };
                assert_eq!(
                    detail.run.status,
                    WorkflowRunStatus::Succeeded,
                    "nodes: {:?}",
                    detail
                        .nodes
                        .iter()
                        .map(|node| (node.node_id.clone(), node.status, node.output.clone()))
                        .collect::<Vec<_>>()
                );
                let output = detail
                    .nodes
                    .iter()
                    .find(|node| node.node_id == "agent")
                    .and_then(|node| node.output.clone())
                    .unwrap_or_default();
                assert!(
                    output.contains("workflow-e2e-ok"),
                    "node output missing the marker: {output:?}"
                );
                Ok(())
            })
            .await?
        })
    })
}