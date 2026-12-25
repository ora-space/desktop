//! Direct evidence for rejection and atomic publication of parked task verdicts.

use super::direct_evidence::start_blocked;
use super::*;
use pretty_assertions::assert_eq;

/// Ordinary human prompts and stale retry or force requests cannot advance an automatic blocked attempt.
#[test]
fn blocked_task_rejects_human_prompt_and_replaced_force_identity() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let run_id = start_blocked(&backend, &workspace)?;
        let old = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        let before = backend.workflow_runs().get(GetWorkflowRunRequest {
            run_id: run_id.clone(),
        })?;
        let error = backend
            .sessions()
            .prompt(PromptSessionRequest {
                session_id: old.session_id.clone().ok_or("missing blocked session")?,
                prompt: vec![ContentBlock::Text(TextContent::new("human continuation"))],
                message_id: None,
                record_prompt: None,
                selected_skills: Vec::new(),
                model: None,
            })
            .await
            .err()
            .ok_or("automatic blocked attempt accepted a human turn")?;
        assert_eq!(
            error.public_error(),
            &PublicError::WorkflowNodeNotAwaitingInput(EmptyErrorParams {})
        );
        assert_eq!(
            backend.workflow_runs().get(GetWorkflowRunRequest {
                run_id: run_id.clone()
            })?,
            before
        );

        let retry = backend
            .workflow_runs()
            .retry_blocked_node(RetryBlockedWorkflowNodeRequest {
                run_id: run_id.clone(),
                node_run_id: old.id.clone(),
                additional_prompt: None,
            })
            .await?;
        let replacement = wait_for_node(&backend, &run_id, "agent", |node| {
            node.id == retry.node_run_id && node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        let force = |id: String| CompleteWorkflowNodeRequest {
            run_id: run_id.clone(),
            node_id: "agent".into(),
            node_run_id: Some(id),
            force: true,
            confirm_initial_turn: None,
            confirm_agent_completion: None,
            requester: None,
        };
        let replacement_view = backend.workflow_runs().get(GetWorkflowRunRequest {
            run_id: run_id.clone(),
        })?;
        let error = backend
            .workflow_runs()
            .retry_blocked_node(RetryBlockedWorkflowNodeRequest {
                run_id: run_id.clone(),
                node_run_id: old.id.clone(),
                additional_prompt: None,
            })
            .await
            .err()
            .ok_or("stale retry advanced replacement")?;
        assert_eq!(
            error.public_error(),
            &PublicError::WorkflowNodeNotAwaitingInput(EmptyErrorParams {})
        );
        assert_eq!(
            backend.workflow_runs().get(GetWorkflowRunRequest {
                run_id: run_id.clone()
            })?,
            replacement_view
        );
        let error = backend
            .workflow_runs()
            .complete_node(force(old.id))
            .await
            .err()
            .ok_or("stale force advanced replacement")?;
        assert_eq!(
            error.public_error(),
            &PublicError::WorkflowNodeNotAwaitingInput(EmptyErrorParams {})
        );
        assert_eq!(
            backend.workflow_runs().get(GetWorkflowRunRequest {
                run_id: run_id.clone()
            })?,
            replacement_view
        );
        backend
            .workflow_runs()
            .complete_node(force(replacement.id))
            .await?;
        assert_eq!(
            wait_for_run_end(&backend, &run_id).await?.run.status,
            WorkflowRunStatus::Succeeded
        );
        Ok(())
    })
}

/// Read snapshots spanning a force commit expose either the complete park or the complete result.
#[test]
fn force_publishes_candidate_variables_status_and_audit_atomically() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let run_id = start_blocked(&backend, &workspace)?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| node.status == WorkflowNodeStatus::Pending).await?;
        let candidate = payload(&parked)["blockedOutcome"]["output"].as_str().ok_or("missing candidate")?.to_owned();
        let before = backend.workflow_runs().get(GetWorkflowRunRequest { run_id: run_id.clone() })?;
        let mut db = rusqlite::Connection::open(setup.backend_paths().app_data_directory.join("ora.sqlite3"))?;
        let request = || CompleteWorkflowNodeRequest {
            run_id: run_id.clone(), node_id: "agent".into(), node_run_id: Some(parked.id.clone()),
            force: true, confirm_initial_turn: None, confirm_agent_completion: None, requester: None,
        };
        // Abort each published field independently so a separate commit cannot hide behind
        // a successful final snapshot.
        for (trigger, condition) in [
            ("workflow_runs", "NEW.payload <> OLD.payload"),
            ("workflow_node_runs", "NEW.status <> OLD.status"),
            ("workflow_node_runs", "NEW.output IS NOT OLD.output"),
            (
                "workflow_node_runs",
                "json_extract(NEW.payload, '$.completion_forced') IS NOT json_extract(OLD.payload, '$.completion_forced')",
            ),
        ] {
            db.execute_batch(&format!("CREATE TRIGGER abort_force_write BEFORE UPDATE ON {trigger}
                WHEN {condition} BEGIN SELECT RAISE(ABORT, 'injected force write failure'); END;"))?;
            let failed = backend.workflow_runs().complete_node(request()).await;
            db.execute_batch("DROP TRIGGER abort_force_write;")?;
            let error = failed.err().ok_or("force ignored failed durable write")?;
            assert!(format!("{error:?}").contains("injected force write failure"), "{error:?}");
            assert_eq!(backend.workflow_runs().get(GetWorkflowRunRequest { run_id: run_id.clone() })?, before);
        }

        let read = |connection: &rusqlite::Connection| -> rusqlite::Result<(i64, Option<String>, String, Option<String>)> {
            connection.query_row(
                "SELECT n.status,n.output,n.payload,json_extract(r.payload,'$.variablePool.values.\"agent.output\"')
                 FROM workflow_node_runs n JOIN workflow_runs r ON r.id=n.run_id WHERE n.id=?1",
                [&parked.id], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
            )
        };
        let snapshot = db.transaction()?;
        let before_commit = read(&snapshot)?;
        assert_eq!(before_commit.1, None);
        assert_eq!(before_commit.3, None);
        assert!(serde_json::from_str::<Value>(&before_commit.2)?.get("completion_forced").is_none());
        backend.workflow_runs().complete_node(request()).await?;
        // WAL readers retain the old snapshot even after a successful concurrent commit.
        assert_eq!(read(&snapshot)?, before_commit);
        snapshot.commit()?;
        let committed = read(&db)?;
        assert_eq!(before_commit.0, ora_domain::WorkflowNodeStatus::Pending.database_value());
        assert_eq!(committed.0, ora_domain::WorkflowNodeStatus::Succeeded.database_value());
        assert_eq!(committed.1.as_deref(), Some(candidate.as_str()));
        assert_eq!(committed.3.as_deref(), Some(candidate.as_str()));
        assert_eq!(serde_json::from_str::<Value>(&committed.2)?["completion_forced"]["output_source"], "blocked_outcome");
        let finished = wait_for_run_end(&backend, &run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
        Ok(())
    })
}

/// The real silent provider times out every physical send; all issued tokens are then stale.
#[test]
fn timed_out_task_verdict_tokens_reject_late_mcp_calls() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = super::super::open_ready_backend_with(&setup, |paths| {
            use std::time::Duration;
            // Give the second physical send an explicit observation window for real MCP reports.
            const WINDOWS: &[Duration] = &[
                Duration::from_millis(500),
                Duration::from_secs(8),
                Duration::from_millis(500),
                Duration::from_millis(500),
            ];
            Backend::open_with_test_prompt_inactivity_windows(paths, WINDOWS).map_err(Into::into)
        })?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let mut graph = super::task_verdict::task_graph("[fake-agent-silent]", false)?;
        graph["nodes"][1]["data"]["agentConfig"]["promptInactivity"] = json!("timeout");
        let run_id = start_run_graph(&backend, &workspace, graph)?;
        let second_send = tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                let journal =
                    std::fs::read_to_string(package.join("acp_prompts.jsonl")).unwrap_or_default();
                let prompts = journal
                    .lines()
                    .map(serde_json::from_str::<Value>)
                    .collect::<Result<Vec<_>, _>>();
                if let Ok(prompts) = prompts
                    && prompts.len() >= 2
                {
                    break prompts;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await?;
        assert_eq!(second_send.len(), 2);
        let first_token = physical_token(&second_send[0])?;
        let active_token = physical_token(&second_send[1])?;
        assert_ne!(first_token, active_token);
        let endpoint = std::fs::read_to_string(package.join("verdict_endpoint.txt"))?;
        let stale = late_verdict(&endpoint, first_token).await?;
        assert_eq!(stale["result"]["isError"], true);
        assert_eq!(stale["result"]["content"][0]["text"], "stale_attempt");
        // A successful report against the second token proves the rejection happened in-flight.
        let live = late_verdict(&endpoint, active_token).await?;
        assert_eq!(live["result"]["isError"], false);
        let finished = wait_for_run_end(&backend, &run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Failed);
        let agent = finished
            .nodes
            .iter()
            .find(|node| node.node_id == "agent")
            .ok_or("missing failed agent")?;
        assert_eq!(agent.status, WorkflowNodeStatus::Failed);
        assert_eq!(
            payload(agent)["error_detail"]["message"],
            "session failed: agent prompt made no progress"
        );
        assert!(payload(agent).get("taskVerdict").is_none());
        let journal = std::fs::read_to_string(package.join("acp_prompts.jsonl"))?;
        let prompts = journal
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(prompts.len(), 4);
        let tokens = prompts
            .iter()
            .map(physical_token)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(
            tokens
                .iter()
                .copied()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            4
        );
        let endpoint = std::fs::read_to_string(package.join("verdict_endpoint.txt"))?;
        for token in tokens {
            let response = late_verdict(&endpoint, token).await?;
            assert_eq!(response["result"]["isError"], true);
            assert_eq!(response["result"]["content"][0]["text"], "stale_attempt");
        }
        assert_eq!(
            backend
                .workflow_runs()
                .get(GetWorkflowRunRequest { run_id })?,
            finished
        );
        Ok(())
    })
}

/// Extracts the host-only capability from one actually delivered physical prompt.
pub(super) fn physical_token(entry: &Value) -> Result<&str, &'static str> {
    entry["prompt"]
        .as_str()
        .ok_or("missing prompt journal text")?
        .lines()
        .find_map(|line| {
            line.split_once("this exact attemptToken: ")
                .map(|(_, token)| token.trim())
        })
        .ok_or("missing physical attempt token")
}
/// Sends a valid report over the host's actual loopback MCP wire endpoint.
async fn late_verdict(endpoint: &str, token: &str) -> Result<Value, Box<dyn std::error::Error>> {
    probe_mcp(endpoint, &json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"ora_report_task_verdict","arguments":{"attemptToken":token,"passed":true,"reason":"late report","unmetCriteria":[]}}})).await
}

/// Reads a real host MCP response, retrying only transport failures.
pub(super) async fn probe_mcp(
    endpoint: &str,
    message: &Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    for _ in 0..2 {
        match probe_mcp_once(endpoint, message).await {
            Ok(response) => return Ok(response),
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
        }
    }
    probe_mcp_once(endpoint, message).await
}

/// Reads one complete HTTP response from a host-owned loopback endpoint.
async fn probe_mcp_once(
    endpoint: &str,
    message: &Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let (authority, path) = endpoint
        .strip_prefix("http://")
        .ok_or("expected HTTP endpoint")?
        .split_once('/')
        .ok_or("missing endpoint path")?;
    let address: std::net::SocketAddr = authority.parse()?;
    assert!(address.ip().is_loopback());
    let mut stream = tokio::net::TcpStream::connect(address).await?;
    let body = message.to_string();
    let request = format!(
        "POST /{path} HTTP/1.1\r\nHost: {authority}\r\nContent-Type: application/json\r\nAccept: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await?;
    // Read the declared frame, not EOF: the Windows socket can be aborted as the host closes it.
    let response = async {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 {
            return Err(io::Error::other("missing response status line"));
        }
        assert!(line.starts_with("HTTP/1.1 200 "), "{line}");
        let mut length = None;
        loop {
            line.clear();
            if reader.read_line(&mut line).await? == 0 {
                return Err(io::Error::other("incomplete response headers"));
            }
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = Some(value.trim().parse::<usize>().map_err(io::Error::other)?);
            }
        }
        let length = length.ok_or_else(|| io::Error::other("missing content length"))?;
        let mut bytes = vec![0; length];
        reader.read_exact(&mut bytes).await?;
        serde_json::from_slice(&bytes).map_err(io::Error::other)
    };
    Ok(tokio::time::timeout(std::time::Duration::from_secs(5), response).await??)
}

/// An injected host tool rejected by the real provider's session admission must retry technically.
#[test]
fn task_verdict_provider_rejects_host_injection_as_session_failure() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        std::fs::write(package.join("reject_verdict_injection"), "")?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let mut graph = super::task_verdict::task_graph("run checks", false)?;
        graph["nodes"][1]["data"]["agentConfig"]["retry"] =
            json!({"enabled":true,"maxRetries":1,"initialDelaySeconds":0});
        let run_id = start_run_graph(&backend, &workspace, graph)?;
        let failed = wait_for_run_end(&backend, &run_id).await?;
        assert_eq!(failed.run.status, WorkflowRunStatus::Failed);
        let agent = failed
            .nodes
            .iter()
            .find(|node| node.node_id == "agent")
            .ok_or("missing failed agent")?;
        assert_eq!(agent.status, WorkflowNodeStatus::Failed);
        assert_eq!(payload(agent)["error_detail"]["kind"], "session");
        assert_eq!(payload(agent)["auto_retry"]["retry"], 1);
        assert!(payload(agent).get("taskVerdict").is_none());
        let calls = mcp_calls(&package)?;
        let attempts = calls
            .iter()
            .filter(|call| {
                call["method"] == "session/new"
                    && call.to_string().contains("ora-workflow-task-verdict")
            })
            .count();
        assert_eq!(attempts, 2);
        assert!(!package.join("acp_prompts.jsonl").exists());
        Ok(())
    })
}

/// A parked task's read projection only needs its persisted run data.
#[test]
fn blocked_task_projection_survives_missing_workspace_and_agent_catalog() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let run_id = start_blocked(&backend, &workspace)?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        assert_eq!(payload(&parked)["taskVerdict"]["status"], "failed");
        let get = || {
            backend.workflow_runs().get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })
        };
        let before = get()?;
        let calls = std::fs::read_to_string(package.join("acp_calls.txt"))?;
        let workspace_path = setup.root().join("workspace");
        let hidden_path = setup.root().join("unavailable-workspace");
        let db = rusqlite::Connection::open(
            setup.backend_paths().app_data_directory.join("ora.sqlite3"),
        )?;
        // The fixture database temporarily makes any agent-definition query fail at SQL prepare.
        db.execute_batch("ALTER TABLE agents RENAME TO unavailable_agents;")?;
        std::fs::rename(&workspace_path, &hidden_path)?;
        let after = get();
        std::fs::rename(&hidden_path, &workspace_path)?;
        db.execute_batch("ALTER TABLE unavailable_agents RENAME TO agents;")?;
        assert_eq!(after?, before);
        assert_eq!(
            std::fs::read_to_string(package.join("acp_calls.txt"))?,
            calls
        );
        Ok(())
    })
}
