//! Task verdicts through the Desktop Backend, ACP process and host MCP socket.

use super::*;
use pretty_assertions::assert_eq;

/// Starts an automatic Agent with a real downstream consumer and optional structured output.
fn start_task(
    backend: &Backend,
    workspace_id: &str,
    prompt: &str,
    structured: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut graph = completion_graph(prompt, "end_turn", false);
    let config = &mut graph["nodes"][1]["data"]["agentConfig"];
    let fields = config
        .as_object_mut()
        .ok_or("missing Agent fixture config")?;
    fields.remove("completionSignal");
    fields.remove("autoAcceptAgentCompletion");
    config["schemaVersion"] = json!(5);
    config["interactive"] = json!(false);
    config["failureBlock"] = json!({"criteria":"All checks pass"});
    if structured {
        config["outputContract"] = json!({"type":"structured","schema":{
            "type":"object","properties":{"result":{"type":"string"}},"required":["result"]
        }});
    }
    start_run_graph(backend, workspace_id, graph)
}

/// An actual failed tool report blocks downstream; extra instructions reach a new attempt.
#[test]
fn task_verdict_retries_current_node_and_then_runs_downstream() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let run_id = start_task(&backend, &workspace, "[fake-fail-verdict]", false)?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        let view = backend.workflow_runs().get(GetWorkflowRunRequest {
            run_id: run_id.clone(),
        })?;
        assert_eq!(view.run.status, WorkflowRunStatus::AwaitingInput);
        assert!(!view.nodes.iter().any(|node| node.node_id == "output"));
        let kickoff = view
            .nodes
            .iter()
            .find(|node| node.node_id == "start")
            .ok_or("missing upstream Start attempt")?;
        assert_eq!(
            payload(&parked)["taskVerdict"]["unmetCriteria"],
            json!(["All checks pass"])
        );
        assert_eq!(payload(&parked)["taskVerdict"]["status"], "failed");
        assert!(parked.output.is_none());

        let next = backend
            .workflow_runs()
            .retry_blocked_node(RetryBlockedWorkflowNodeRequest {
                run_id: run_id.clone(),
                node_run_id: parked.id.clone(),
                additional_prompt: Some("[fake-pass-after-retry]".into()),
            })
            .await?;
        assert_ne!(next.node_run_id, parked.id);
        let finished = wait_for_run_end(&backend, &run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
        assert!(
            finished
                .nodes
                .iter()
                .any(|node| node.id == kickoff.id && node.status == WorkflowNodeStatus::Succeeded)
        );
        let agent = finished
            .nodes
            .iter()
            .find(|node| node.id == next.node_run_id)
            .ok_or("missing replacement Agent attempt")?;
        assert_eq!(payload(agent)["taskVerdict"]["status"], "passed");
        assert!(
            finished.nodes.iter().any(
                |node| node.node_id == "output" && node.status == WorkflowNodeStatus::Succeeded
            )
        );
        assert_eq!(
            finished
                .failed_attempts
                .as_deref()
                .and_then(|attempts| attempts.first())
                .ok_or("missing historical failure")?
                .node_run_id,
            parked.id,
        );
        Ok(())
    })
}

/// A missing report survives relaunch and can only advance through explicit audited force.
#[test]
fn task_verdict_missing_survives_restart_and_requires_explicit_force() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let (run_id, parked) = {
            let backend = open_ready_backend(&setup)?;
            let workspace = seeded_workspace(&setup, &backend)?;
            let run_id = start_task(&backend, &workspace, "[fake-skip-verdict]", false)?;
            let parked = wait_for_node(&backend, &run_id, "agent", |node| {
                node.status == WorkflowNodeStatus::Pending
            })
            .await?;
            (run_id, parked)
        };
        let backend = open_ready_backend(&setup)?;
        let restored = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        assert_eq!(restored.id, parked.id);
        assert_eq!(payload(&restored)["taskVerdict"]["status"], "missing");
        let request = CompleteWorkflowNodeRequest {
            node_run_id: Some(parked.id),
            run_id: run_id.clone(),
            node_id: "agent".into(),
            force: false,
            confirm_initial_turn: None,
            confirm_agent_completion: None,
            requester: None,
        };
        let Err(error) = backend.workflow_runs().complete_node(request.clone()).await else {
            return Err("ordinary completion accepted a missing verdict".into());
        };
        assert!(
            matches!(error.public_error(), PublicError::WorkflowNodeIncomplete(params)
            if params.blockers[0].kind == WorkflowNodeCompletionBlockerKind::TaskVerdictMissing)
        );
        backend
            .workflow_runs()
            .complete_node(CompleteWorkflowNodeRequest {
                force: true,
                ..request
            })
            .await?;
        let finished = wait_for_run_end(&backend, &run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
        let agent = finished
            .nodes
            .iter()
            .find(|node| node.node_id == "agent")
            .ok_or("missing completed Agent attempt")?;
        assert_eq!(
            payload(agent)["completion_forced"]["blockers"][0]["kind"],
            "task_verdict_missing"
        );
        Ok(())
    })
}

/// The semantic failure wins over malformed output; force still cannot publish that output.
#[test]
fn task_verdict_failed_with_invalid_output_cannot_be_forced() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let run_id = start_task(&backend, &workspace, "[fake-fail-verdict]", true)?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        assert_eq!(payload(&parked)["taskVerdict"]["status"], "failed");
        assert_eq!(
            payload(&parked)["blockedOutcome"]["outputContractSatisfied"],
            false
        );
        let result = backend
            .workflow_runs()
            .complete_node(CompleteWorkflowNodeRequest {
                node_run_id: Some(parked.id),
                run_id: run_id.clone(),
                node_id: "agent".into(),
                force: true,
                confirm_initial_turn: None,
                confirm_agent_completion: None,
                requester: None,
            })
            .await;
        assert!(result.is_err());
        let view = backend
            .workflow_runs()
            .get(GetWorkflowRunRequest { run_id })?;
        assert_eq!(view.run.status, WorkflowRunStatus::AwaitingInput);
        assert!(!view.nodes.iter().any(|node| node.node_id == "output"));
        Ok(())
    })
}
