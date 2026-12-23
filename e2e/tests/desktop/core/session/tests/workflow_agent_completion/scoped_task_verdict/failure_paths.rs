//! Real host verdict and technical failure routing in both composite positions.

use super::*;
use pretty_assertions::assert_eq;

/// A scoped Agent with an explicit error path. Only that path supplies the container result.
fn routed_graph(
    is_while: bool,
    prompt: &str,
    structured: bool,
    retry_enabled: bool,
) -> Result<Value, Box<dyn std::error::Error>> {
    let mut graph = scoped_graph(is_while, prompt)?;
    let nodes = graph["nodes"].as_array_mut().ok_or("missing nodes")?;
    let agent = nodes
        .iter_mut()
        .find(|node| node["id"] == "agent")
        .ok_or("missing agent")?;
    agent["data"]["failureStrategy"] = json!("failBranch");
    if retry_enabled {
        agent["data"]["agentConfig"]["retry"] =
            json!({"enabled": true, "maxRetries": 1, "initialDelaySeconds": 0});
    }
    if structured {
        agent["data"]["agentConfig"]["outputContract"] = json!({"type":"structured","schema":{
            "type":"object","properties":{"result":{"type":"string"}},"required":["result"]
        }});
    }
    let mut fallback = agent.clone();
    fallback["id"] = json!("fallback");
    fallback["data"]
        .as_object_mut()
        .ok_or("missing fallback data")?
        .remove("failureStrategy");
    let config = fallback["data"]["agentConfig"]
        .as_object_mut()
        .ok_or("missing fallback agentConfig")?;
    config.remove("failureBlock");
    config.remove("outputContract");
    config.insert(
        "retry".into(),
        json!({"enabled": false, "maxRetries": 0, "initialDelaySeconds": 0}),
    );
    config.insert("prompt".into(), json!("FAKE_REPLY: recovered"));
    nodes.push(fallback);
    let container = nodes
        .iter_mut()
        .find(|node| node["id"] == "container")
        .ok_or("missing container")?;
    if is_while {
        let config = &mut container["data"]["loopConfig"];
        config["variables"][0]["feedback"] = json!(["fallback", "output"]);
        config["until"]["conditions"][0]["variableSelector"] = json!(["fallback", "output"]);
        config["until"]["conditions"][0]["value"] = json!("recovered");
        config["outputs"][0]["variableSelector"] = json!(["fallback", "output"]);
    } else {
        container["data"]["iterationConfig"]["collectSelector"] = json!(["fallback", "output"]);
    }
    graph["edges"]
        .as_array_mut()
        .ok_or("missing edges")?
        .push(json!({
            "source":"agent","sourceHandle":"fail","target":"fallback"
        }));
    Ok(json!({"schemaVersion":3,"graph":graph}))
}

/// Both a failed verdict and a missing verdict win over malformed output and must not claim the
/// technical fail route or consume automatic technical retries.
#[test]
fn scoped_failed_verdict_does_not_route_or_force_invalid_candidate() -> TestResult {
    current_thread_runtime()?.block_on(async {
        for is_while in [false, true] {
            for (prompt, expected_verdict) in [
                ("[fake-fail-verdict]", "failed"),
                ("[fake-skip-verdict]", "missing"),
            ] {
                let setup = DesktopTestSetup::new()?;
                let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
                let backend = open_ready_backend(&setup)?;
                let workspace = seeded_workspace(&setup, &backend)?;
                let run_id = start_run_graph(
                    &backend,
                    &workspace,
                    routed_graph(
                        is_while, prompt, /*structured*/ true, /*retry_enabled*/ true,
                    )?,
                )?;
                let parked = parked_attempt(&backend, &run_id).await?;
                let snapshot = payload(&parked);
                assert_eq!(snapshot["taskVerdict"]["status"], expected_verdict);
                assert_eq!(snapshot["blockedOutcome"]["outputContractSatisfied"], false);
                assert!(
                    snapshot["blockedOutcome"]["output"]
                        .as_str()
                        .is_some_and(|text| text.contains(prompt)),
                    "candidate output should keep raw reply marker {prompt}: {snapshot}"
                );
                assert!(parked.output.is_none());
                let before = backend.workflow_runs().get(GetWorkflowRunRequest {
                    run_id: run_id.clone(),
                })?;
                assert_eq!(before.run.status, WorkflowRunStatus::AwaitingInput);
                assert!(
                    !before
                        .nodes
                        .iter()
                        .any(|row| row.node_id == "fallback" || row.node_id == "output")
                );
                let error = backend
                    .workflow_runs()
                    .complete_node(CompleteWorkflowNodeRequest {
                        run_id: run_id.clone(),
                        node_id: "agent".into(),
                        node_run_id: Some(parked.id),
                        force: true,
                        confirm_initial_turn: None,
                        confirm_agent_completion: None,
                        requester: None,
                    })
                    .await
                    .err()
                    .ok_or("force must reject an invalid structured candidate")?;
                assert!(matches!(
                    error.public_error(),
                    PublicError::WorkflowNodeIncomplete(_)
                ));
                assert_eq!(
                    backend
                        .workflow_runs()
                        .get(GetWorkflowRunRequest { run_id })?,
                    before
                );
                let calls = std::fs::read_to_string(package.join("acp_calls.txt"))?;
                assert_eq!(calls.matches("session/prompt").count(), 1);
            }
        }
        Ok(())
    })
}

/// Both a failed ACP turn and a passed verdict with invalid output follow the technical error edge.
#[test]
fn scoped_technical_failure_and_passed_invalid_output_take_fail_branch() -> TestResult {
    current_thread_runtime()?.block_on(async {
        for is_while in [false, true] {
            for (prompt, structured, kind) in [
                ("[fail-times:99]", false, "session"),
                ("invalid JSON", true, "structured_output"),
            ] {
                let setup = DesktopTestSetup::new()?;
                install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
                let backend = open_ready_backend(&setup)?;
                let workspace = seeded_workspace(&setup, &backend)?;
                let run_id = start_run_graph(
                    &backend,
                    &workspace,
                    routed_graph(is_while, prompt, structured, /*retry_enabled*/ false)?,
                )?;
                let finished = wait_for_run_end(&backend, &run_id).await?;
                assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
                let attempts = finished
                    .nodes
                    .iter()
                    .filter(|row| row.node_id == "agent")
                    .collect::<Vec<_>>();
                let fallbacks = finished
                    .nodes
                    .iter()
                    .filter(|row| row.node_id == "fallback")
                    .collect::<Vec<_>>();
                let count = if is_while { 1 } else { 2 };
                assert_eq!((attempts.len(), fallbacks.len()), (count, count));
                for attempt in attempts {
                    assert_eq!(attempt.status, WorkflowNodeStatus::FailedHandled);
                    assert_eq!(payload(attempt)["error_detail"]["kind"], kind);
                    assert!(payload(attempt)["blockedOutcome"].is_null());
                    let fallback = fallbacks
                        .iter()
                        .find(|row| {
                            row.scope_id == attempt.scope_id && row.iteration == attempt.iteration
                        })
                        .ok_or("missing fallback at failed execution position")?;
                    assert_eq!(
                        (fallback.status, fallback.output.as_deref()),
                        (WorkflowNodeStatus::Succeeded, Some("recovered"))
                    );
                }
                assert!(
                    finished.nodes.iter().any(|row| row.node_id == "output"
                        && row.status == WorkflowNodeStatus::Succeeded)
                );
                let (expected_field, expected_value) = if is_while {
                    ("result", json!("recovered"))
                } else {
                    ("output", json!(["recovered", "recovered"]))
                };
                let exported = finished
                    .variables
                    .iter()
                    .find(|variable| {
                        variable.source_node_id == "container"
                            && variable.selector.last().map(String::as_str) == Some(expected_field)
                    })
                    .ok_or("missing container exported variable")?;
                assert_eq!(exported.value, Some(expected_value));
            }
        }
        Ok(())
    })
}
