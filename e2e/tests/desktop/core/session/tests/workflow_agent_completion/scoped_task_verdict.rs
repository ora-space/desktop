//! Actual host verdict settlement and recovery in both composite execution positions.

use super::*;
use pretty_assertions::assert_eq;
use std::time::{Duration, Instant};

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
            let unchanged = parked_attempt(&backend, &run_id).await?;
            assert_eq!(
                payload(&unchanged)["taskVerdict"],
                payload(&second)["taskVerdict"]
            );
            (run_id, first, replacement, second)
        };

        let backend = open_ready_backend(&setup)?;
        let restored = parked_attempt(&backend, &run_id).await?;
        assert_eq!(restored.id, second.id);
        assert_eq!(restored.scope_id, second.scope_id);
        assert_eq!(restored.iteration, second.iteration);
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
