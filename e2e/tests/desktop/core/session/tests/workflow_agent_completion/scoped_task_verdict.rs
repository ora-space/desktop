//! Actual host verdict settlement and recovery in both composite execution positions.

use super::*;
use pretty_assertions::assert_eq;
use std::time::{Duration, Instant};

mod failure_paths;

/// Two sequential items or rounds with the same Agent node identity and a distinct execution
/// position for each invocation. The fake agent initially fails every verdict.
fn scoped_graph(is_while: bool, prompt: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let mut agent = super::task_verdict::task_graph(prompt, false)?["nodes"][1].clone();
    agent["parentId"] = json!("container");
    agent["data"]["agentConfig"]["schemaVersion"] = json!(8);
    let start = json!({"id":"start","data":{"kind":"start"}});
    let output = json!({"id":"output","data":{"kind":"output"}});
    if is_while {
        agent["data"]["containerId"] = json!("container");
        return Ok(json!({"schemaVersion":2,"nodes":[
            start,
            {"id":"container","data":{"kind":"loop","loopConfig":{
                "maxIterations":2,"maxIterationsBehavior":"succeed",
                "variables":[{"name":"draft","valueType":"string",
                    "initial":{"kind":"constant","value":"seed"},"feedback":["agent","output"]}],
                "until":{"logic":"and","conditions":[{"variableSelector":["agent","output"],
                    "operator":"equals","value":"not the fake agent output"}]},
                "outputs":[{"name":"result","variableSelector":["agent","output"]}]
            }}},
            {"id":"entry","parentId":"container","data":{"kind":"start","containerId":"container"}},
            agent, output
        ],"edges":[{"source":"start","target":"container"},{"source":"entry","target":"agent"},
            {"source":"container","target":"output"}]}));
    }
    Ok(json!({"nodes":[start,
        {"id":"container","data":{"kind":"iteration","iterationConfig":{
            "iteratorSelector":["global","items"],"collectSelector":["agent","output"],
            "errorStrategy":"continue","maxIterations":2
        }}}, agent, output
    ],"globalVariables":[{"name":"global.items","valueType":"array[string]","value":["first","second"]}],
        "edges":[{"source":"start","target":"container"},{"source":"container","target":"agent"},
            {"source":"container","target":"output"}]}))
}

/// Polls by the actual pending execution row, not merely the first occurrence of a node id.
async fn parked_attempt(
    backend: &Backend,
    run_id: &str,
) -> Result<WorkflowNodeRun, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        let detail = backend.workflow_runs().get(GetWorkflowRunRequest {
            run_id: run_id.into(),
        })?;
        if let Some(row) = detail
            .nodes
            .into_iter()
            .find(|row| row.node_id == "agent" && row.status == WorkflowNodeStatus::Pending)
        {
            return Ok(row);
        }
        assert!(
            Instant::now() < deadline,
            "scoped Agent did not park: {:?}",
            detail.run.status
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A real plain-text ACP reply is kept as a candidate without publishing business output.
fn assert_candidate(row: &WorkflowNodeRun, marker: &str) -> TestResult {
    let snapshot = payload(row);
    let candidate = &snapshot["blockedOutcome"];
    let output = candidate["output"]
        .as_str()
        .ok_or("missing candidate output")?;
    assert!(
        output.contains(marker) || output == r#"{"ok":true}"#,
        "{output}"
    );
    assert_eq!(candidate["structuredOutput"], Value::Null);
    assert_eq!(candidate["outputContractSatisfied"], true);
    assert_eq!(candidate["outputContractError"], Value::Null);
    assert_eq!(candidate["stopReason"], "end_turn");
    assert_eq!(candidate["fileChanges"], json!([]));
    assert!(row.output.is_none());
    Ok(())
}
/// Both positions keep prior completed work and survive a process restart without beginning a
/// new item or round; retry and force each settle only the selected attempt.
fn retry_and_restart_scoped(is_while: bool) -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let (run_id, first, replacement, second) = {
            let backend = open_ready_backend(&setup)?;
            let workspace = seeded_workspace(&setup, &backend)?;
            let run_id = start_run_graph(&backend, &workspace, scoped_graph(is_while, "[fake-fail-verdict]")?)?;
            let first = parked_attempt(&backend, &run_id).await?;
            assert_eq!(payload(&first)["taskVerdict"]["status"], "failed");
            assert!(first.output.is_none());
            assert_candidate(&first, "[fake-fail-verdict]")?;
            let before = backend.workflow_runs().get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })?;
            assert_eq!(before.run.status, WorkflowRunStatus::AwaitingInput);
            assert!(!before.nodes.iter().any(|node| node.node_id == "output"));

            let replacement = backend
                .workflow_runs()
                .retry_blocked_node(RetryBlockedWorkflowNodeRequest {
                    run_id: run_id.clone(),
                    node_run_id: first.id.clone(),
                    additional_prompt: Some("[fake-pass-after-retry]".into()),
                })
                .await?;
            let second = parked_attempt(&backend, &run_id).await?;
            assert_ne!(second.id, first.id);
            assert_ne!(second.id, replacement.node_run_id);
            let detail = backend.workflow_runs().get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })?;
            let successful = detail
                .nodes
                .iter()
                .find(|row| row.id == replacement.node_run_id)
                .ok_or("replacement attempt is missing")?;
            assert_eq!(successful.scope_id, first.scope_id);
            assert_eq!(successful.iteration, first.iteration);
            assert_eq!(successful.status, WorkflowNodeStatus::Succeeded);
            assert_eq!(payload(successful)["taskVerdict"]["status"], "passed");
            if is_while {
                assert_ne!(second.scope_id, first.scope_id);
            } else {
                assert_eq!((first.iteration, second.iteration), (Some(0), Some(1)));
                assert_eq!(first.scope_id, second.scope_id);
            }
            let journal = std::fs::read_to_string(package.join("acp_prompts.jsonl"))?;
            let prompts = journal
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(prompts.len(), 3);
            let first_token = super::remaining_evidence::physical_token(&prompts[0])?;
            let retry_token = super::remaining_evidence::physical_token(&prompts[1])?;
            let second_token = super::remaining_evidence::physical_token(&prompts[2])?;
            assert_ne!(first_token, retry_token);
            assert_ne!(retry_token, second_token);
            let endpoint = std::fs::read_to_string(package.join("verdict_endpoint.txt"))?;
            for (arguments, malformed) in [
                (json!({"attemptToken":first_token,"passed":true,"reason":"stale","unmetCriteria":[]}), false),
                (json!({"attemptToken":second_token,"passed":"invalid","reason":"malformed","unmetCriteria":[]}), true),
            ] {
                let response = super::remaining_evidence::probe_mcp(
                    &endpoint,
                    &json!({
                        "jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                            "name":"ora_report_task_verdict","arguments":arguments
                        }
                    }),
                )
                .await?;
                if malformed {
                    assert_eq!(response["error"]["code"], -32602);
                } else {
                    assert_eq!(response["result"]["isError"], true);
                    assert_eq!(response["result"]["content"][0]["text"], "stale_attempt");
                }
            }
            assert_candidate(&second, "[fake-fail-verdict]")?;
            let unchanged = parked_attempt(&backend, &run_id).await?;
            assert_eq!(
                payload(&unchanged)["taskVerdict"],
                payload(&second)["taskVerdict"]
            );
            assert_eq!(payload(&unchanged)["blockedOutcome"], payload(&second)["blockedOutcome"]);
            (run_id, first, replacement, second)
        };

        let backend = open_ready_backend(&setup)?;
        let restored = parked_attempt(&backend, &run_id).await?;
        assert_eq!(restored.id, second.id);
        assert_eq!(restored.scope_id, second.scope_id);
        assert_eq!(restored.iteration, second.iteration);
        assert_eq!(payload(&restored)["blockedOutcome"], payload(&second)["blockedOutcome"]);
        let force = CompleteWorkflowNodeRequest {
            run_id: run_id.clone(),
            node_id: "agent".into(),
            node_run_id: Some(first.id),
            force: true,
            confirm_initial_turn: None,
            confirm_agent_completion: None,
            requester: None,
        };
        assert!(
            backend
                .workflow_runs()
                .complete_node(force.clone())
                .await
                .is_err()
        );
        backend
            .workflow_runs()
            .complete_node(CompleteWorkflowNodeRequest {
                node_run_id: Some(restored.id.clone()),
                ..force
            })
            .await?;
        let finished = wait_for_run_end(&backend, &run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
        assert!(
            finished
                .nodes
                .iter()
                .any(|node| node.id == replacement.node_run_id
                    && node.status == WorkflowNodeStatus::Succeeded)
        );
        let forced = finished
            .nodes
            .iter()
            .find(|node| node.id == restored.id)
            .ok_or("missing forced node")?;
        assert_eq!(forced.status, WorkflowNodeStatus::Succeeded);
        assert!(payload(forced)["completion_forced"].is_object());
        assert_eq!(forced.output.as_deref(), payload(&restored)["blockedOutcome"]["output"].as_str());
        assert_eq!(
            finished
                .nodes
                .iter()
                .filter(|node| node.node_id == "agent")
                .count(),
            2
        );
        Ok(())
    })
}

#[test]
fn foreach_task_verdict_retry_force_restart_keeps_item_identity() -> TestResult {
    retry_and_restart_scoped(/*is_while*/ false)
}

#[test]
fn while_task_verdict_retry_force_restart_keeps_round_identity() -> TestResult {
    retry_and_restart_scoped(/*is_while*/ true)
}

#[test]
fn scoped_task_verdict_missing_retries_without_consuming_technical_budget() -> TestResult {
    current_thread_runtime()?.block_on(async {
        for is_while in [false, true] {
            let setup = DesktopTestSetup::new()?;
            let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
            let backend = open_ready_backend(&setup)?;
            let workspace = seeded_workspace(&setup, &backend)?;
            let mut graph = scoped_graph(is_while, "[fake-skip-verdict]")?;
            let agent = graph["nodes"]
                .as_array_mut()
                .and_then(|nodes| nodes.iter_mut().find(|node| node["id"] == "agent"))
                .ok_or("missing Agent fixture config")?;
            agent["data"]["agentConfig"]["retry"] =
                json!({"enabled":true,"maxRetries":2,"initialDelaySeconds":0});
            let run_id = start_run_graph(&backend, &workspace, graph)?;
            let first = parked_attempt(&backend, &run_id).await?;
            assert_eq!(payload(&first)["taskVerdict"]["status"], "missing");
            assert!(first.output.is_none());
            assert_candidate(&first, "[fake-skip-verdict]")?;
            let replacement = backend
                .workflow_runs()
                .retry_blocked_node(RetryBlockedWorkflowNodeRequest {
                    run_id: run_id.clone(),
                    node_run_id: first.id.clone(),
                    additional_prompt: None,
                })
                .await?;
            let retry = parked_attempt(&backend, &run_id).await?;
            assert_eq!(retry.id, replacement.node_run_id);
            assert_ne!(retry.id, first.id);
            assert_eq!(retry.scope_id, first.scope_id);
            assert_eq!(retry.iteration, first.iteration);
            assert_eq!(payload(&retry)["taskVerdict"]["status"], "missing");
            assert!(retry.output.is_none());
            assert_candidate(&retry, "[fake-skip-verdict]")?;
            let journal = std::fs::read_to_string(package.join("acp_prompts.jsonl"))?;
            let prompts = journal
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(prompts.len(), 2);
            let first_token = super::remaining_evidence::physical_token(&prompts[0])?;
            let retry_token = super::remaining_evidence::physical_token(&prompts[1])?;
            assert!(!first_token.is_empty() && !retry_token.is_empty());
            assert_ne!(first_token, retry_token);
            let endpoint = std::fs::read_to_string(package.join("verdict_endpoint.txt"))?;
            let stale = super::remaining_evidence::probe_mcp(&endpoint, &json!({
                "jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                    "name":"ora_report_task_verdict","arguments":{
                        "attemptToken":first_token,"passed":true,"reason":"stale","unmetCriteria":[]
                    }
                }
            })).await?;
            assert_eq!(stale["result"]["isError"], true);
            assert_eq!(stale["result"]["content"][0]["text"], "stale_attempt");
            let unchanged = parked_attempt(&backend, &run_id).await?;
            assert_eq!(
                payload(&unchanged)["taskVerdict"],
                payload(&retry)["taskVerdict"]
            );
            assert_eq!(
                payload(&unchanged)["blockedOutcome"],
                payload(&retry)["blockedOutcome"]
            );
            let calls = std::fs::read_to_string(package.join("acp_calls.txt"))?;
            assert_eq!(calls.matches("session/prompt").count(), 2);
            let detail = backend.workflow_runs().get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })?;
            assert_eq!(detail.run.status, WorkflowRunStatus::AwaitingInput);
            assert!(!detail.nodes.iter().any(|node| node.node_id == "output"));
            assert_eq!(
                detail
                    .failed_attempts
                    .as_deref()
                    .and_then(|attempts| attempts.first())
                    .ok_or("missing historical failure")?
                    .node_run_id,
                first.id,
            );
        }
        Ok(())
    })
}

/// Faults the actual public retry after the replacement INSERT, so the commit is durable.
#[test]
fn while_public_task_retry_closes_a_committed_attempt_when_dispatch_fails() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let run_id = start_run_graph(
            &backend,
            &workspace,
            scoped_graph(true, "[fake-fail-verdict] [fail-delay-ms:3000]")?,
        )?;
        let journal = package.join("acp_prompts.jsonl");
        let deadline = Instant::now() + Duration::from_secs(30);
        while std::fs::read_to_string(&journal)
            .unwrap_or_default()
            .is_empty()
        {
            assert!(Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        std::fs::write(
            setup.root().join("workspace").join("candidate.txt"),
            "candidate change\n",
        )?;
        let first = parked_attempt(&backend, &run_id).await?;
        let candidate = payload(&first)["blockedOutcome"].clone();
        assert!(
            candidate["fileChanges"]
                .as_array()
                .ok_or("missing file changes")?
                .iter()
                .any(|change| change["path"] == "candidate.txt")
        );
        let db = rusqlite::Connection::open(
            setup.backend_paths().app_data_directory.join("ora.sqlite3"),
        )?;
        db.execute_batch(
            "CREATE TRIGGER corrupt_committed_retry AFTER INSERT ON workflow_node_runs
            WHEN NEW.node_type = 'agent' BEGIN
            UPDATE workflow_execution_scopes SET state = 'null' WHERE id = NEW.scope_id;
            END;",
        )?;
        let replacement = backend
            .workflow_runs()
            .retry_blocked_node(RetryBlockedWorkflowNodeRequest {
                run_id: run_id.clone(),
                node_run_id: first.id.clone(),
                additional_prompt: None,
            })
            .await?;
        db.execute_batch("DROP TRIGGER corrupt_committed_retry;")?;
        let finished = wait_for_run_end(&backend, &run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Failed);
        let failed = finished
            .nodes
            .iter()
            .find(|row| row.id == replacement.node_run_id)
            .ok_or("missing committed replacement")?;
        assert_eq!(
            (
                failed.scope_id.clone(),
                failed.status,
                failed.output.as_deref()
            ),
            (first.scope_id, WorkflowNodeStatus::Failed, None)
        );
        assert_eq!(
            payload(failed)["error_detail"]["kind"],
            "invalid_run_payload"
        );
        let retired: (Option<String>, String) = db.query_row(
            "SELECT output,payload FROM workflow_node_runs WHERE id=?1 AND is_deleted=1",
            [&first.id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(retired.0.as_deref(), candidate["output"].as_str());
        assert_eq!(
            serde_json::from_str::<Value>(&retired.1)?["file_changes"],
            candidate["fileChanges"]
        );
        assert!(!finished.nodes.iter().any(|row| row.node_id == "output"));
        let calls = std::fs::read_to_string(package.join("acp_calls.txt"))?;
        assert_eq!(calls.matches("session/prompt").count(), 1);
        assert!(
            backend
                .workflow_runs()
                .retry_blocked_node(RetryBlockedWorkflowNodeRequest {
                    run_id,
                    node_run_id: first.id,
                    additional_prompt: None,
                })
                .await
                .is_err()
        );
        Ok(())
    })
}

/// Runs a version-pinned older Backend executable against the current version's real parked data.
/// The historical executable is built separately and receives only the isolated test root.
#[test]
#[ignore = "requires an independently built historical Backend executable"]
fn scoped_task_verdict_v32_historical_backend_roundtrip() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let old =
            std::env::var_os("ORA_V32_OLD_BACKEND").ok_or("missing historical test executable")?;
        for is_while in [false, true] {
            let setup = DesktopTestSetup::new()?;
            let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
            let (run_id, parked) = {
                let backend = open_ready_backend(&setup)?;
                let workspace = seeded_workspace(&setup, &backend)?;
                let run_id = start_run_graph(
                    &backend,
                    &workspace,
                    scoped_graph(is_while, "[fake-fail-verdict] [fail-delay-ms:3000]")?,
                )?;
                let journal = package.join("acp_prompts.jsonl");
                let start = Instant::now();
                while std::fs::read_to_string(&journal)
                    .unwrap_or_default()
                    .is_empty()
                {
                    assert!(start.elapsed() < Duration::from_secs(30));
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                std::fs::write(
                    setup.root().join("workspace").join("candidate.txt"),
                    "candidate change\n",
                )?;
                let parked = parked_attempt(&backend, &run_id).await?;
                assert_eq!(payload(&parked)["taskVerdict"]["status"], "failed");
                assert!(
                    payload(&parked)["blockedOutcome"]["fileChanges"]
                        .as_array()
                        .ok_or("missing file changes")?
                        .iter()
                        .any(|change| change["path"] == "candidate.txt")
                );
                assert!(payload(&parked)["checkpoint"].is_string());
                (run_id, parked)
            };
            let candidate = payload(&parked)["blockedOutcome"].clone();
            for _ in 0..2 {
                let output = std::process::Command::new(&old)
                    .env("ORA_V32_TEST_ROOT", setup.root())
                    .args(["v32_open_historical_backend", "--ignored", "--nocapture"])
                    .output()?;
                assert!(
                    output.status.success(),
                    "old backend: {} {}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
                let db = rusqlite::Connection::open(
                    setup.backend_paths().app_data_directory.join("ora.sqlite3"),
                )?;
                let (status, stored): (i64, String) = db.query_row(
                    "SELECT status,payload FROM workflow_node_runs WHERE id=?1",
                    [&parked.id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                let stored: Value = serde_json::from_str(&stored)?;
                assert_eq!(status, ora_domain::WorkflowNodeStatus::Failed.database_value());
                let run_status: i64 = db.query_row(
                    "SELECT run_status FROM workflow_runs WHERE id=?1", [&run_id], |row| row.get(0),
                )?;
                assert_eq!(run_status, ora_domain::WorkflowRunStatus::Failed.database_value());
                let active_rows: i64 = db.query_row(
                    "SELECT COUNT(*) FROM workflow_node_runs WHERE run_id=?1 AND is_deleted=0 AND status IN (0,1)",
                    [&run_id], |row| row.get(0),
                )?;
                assert_eq!(active_rows, 0);
                if is_while {
                    let scope_status: i64 = db.query_row(
                        "SELECT status FROM workflow_execution_scopes WHERE id=?1", [&parked.scope_id],
                        |row| row.get(0),
                    )?;
                    assert_eq!(scope_status, ora_domain::WorkflowScopeStatus::Failed.database_value());
                }
                assert_eq!(stored["error_detail"]["kind"], "interrupted_by_restart");
                assert_eq!(stored["blockedOutcome"]["output"], candidate["output"]);
                assert_eq!(stored["file_changes"], candidate["fileChanges"]);
                assert_eq!(stored["checkpoint"], payload(&parked)["checkpoint"]);
                assert_eq!(
                    std::fs::read_to_string(setup.root().join("workspace").join("candidate.txt"))?,
                    "candidate change\n"
                );
            }
            let backend = open_ready_backend(&setup)?;
            let detail = backend.workflow_runs().get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })?;
            assert_eq!(detail.run.status, WorkflowRunStatus::Failed);
            assert!(
                detail
                    .nodes
                    .iter()
                    .all(|row| row.status != WorkflowNodeStatus::Running)
            );
            assert!(!detail.nodes.iter().any(|row| row.node_id == "output"));
            let preview = backend.workflow_runs().preview_resume(
                ora_contracts::PreviewWorkflowRunResumeRequest {
                    run_id: run_id.clone(),
                },
            )?;
            assert!(preview.resumable);
            backend.workflow_runs().resume_from_failure(
                ora_contracts::ResumeWorkflowRunRequest {
                    run_id: run_id.clone(),
                    rollback: Some(ora_contracts::ResumeRollbackMode::Keep),
                    rollback_confirmation: None,
                    snapshot_id: None,
                    script_confirmation_fingerprint: None,
                },
            )?;
            let resumed = parked_attempt(&backend, &run_id).await?;
            assert_ne!(resumed.id, parked.id);
            assert_eq!(resumed.iteration, parked.iteration);
            if is_while {
                assert_ne!(resumed.scope_id, parked.scope_id);
            }
            assert!(resumed.output.is_none());
            // Force each currently parked attempt after the ordinary resume. A recovered graph
            // must reach its real outer successor, without reusing the old candidate as output.
            for _ in 0..2 {
                let current = parked_attempt(&backend, &run_id).await?;
                assert_ne!(current.id, parked.id);
                backend.workflow_runs().complete_node(CompleteWorkflowNodeRequest {
                    run_id:run_id.clone(), node_id:"agent".into(), node_run_id:Some(current.id),
                    force:true, confirm_initial_turn:None, confirm_agent_completion:None, requester:None,
                }).await?;
            }
            let finished = wait_for_run_end(&backend, &run_id).await?;
            assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
            assert!(finished.nodes.iter().any(|row| row.node_id == "output" && row.status == WorkflowNodeStatus::Succeeded));
        }
        Ok(())
    })
}
