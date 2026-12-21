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
    start_run_graph(backend, workspace_id, task_graph(prompt, structured)?)
}

/// Builds a task gate graph so cases can vary its policy without bypassing publication.
pub(super) fn task_graph(
    prompt: &str,
    structured: bool,
) -> Result<Value, Box<dyn std::error::Error>> {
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
    Ok(graph)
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
        let package_root = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let (run_id, parked) = {
            let backend = open_ready_backend(&setup)?;
            let workspace = seeded_workspace(&setup, &backend)?;
            let mut graph = task_graph("[fake-skip-verdict]", false)?;
            graph["nodes"][1]["data"]["agentConfig"]["retry"] =
                json!({"enabled":true,"maxRetries":2,"initialDelaySeconds":0});
            let run_id = start_run_graph(&backend, &workspace, graph)?;
            let parked = wait_for_node(&backend, &run_id, "agent", |node| {
                node.status == WorkflowNodeStatus::Pending
            })
            .await?;
            let view = backend.workflow_runs().get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })?;
            assert!(
                view.failed_attempts
                    .as_deref()
                    .is_none_or(<[WorkflowNodeFailedAttempt]>::is_empty)
            );
            assert!(
                view.variables
                    .iter()
                    .filter(|variable| variable.source_node_id == "agent")
                    .all(|variable| variable.value.is_none())
            );
            let calls = std::fs::read_to_string(package_root.join("acp_calls.txt"))?;
            assert_eq!(
                calls.matches("session/prompt").count(),
                1,
                "missing verdict must not re-prompt"
            );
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
        for invalid in [
            CompleteWorkflowNodeRequest {
                node_run_id: None,
                force: true,
                ..request.clone()
            },
            CompleteWorkflowNodeRequest {
                confirm_initial_turn: Some(true),
                force: true,
                ..request.clone()
            },
            CompleteWorkflowNodeRequest {
                confirm_agent_completion: Some(ConfirmAgentCompletion {
                    signal_id: "fake".into(),
                }),
                force: true,
                ..request.clone()
            },
        ] {
            let Err(error) = backend
                .workflow_runs()
                .complete_node(invalid)
                .await
            else { return Err("invalid blocked completion was accepted".into()); };
            assert!(matches!(
                error.public_error(),
                PublicError::InvalidRequest(_)
            ));
        }
        let stale = backend
            .workflow_runs()
            .complete_node(CompleteWorkflowNodeRequest {
                node_run_id: Some("stale-attempt".into()),
                force: true,
                ..request.clone()
            })
            .await;
        assert!(stale.is_err());
        let session_id = restored
            .session_id
            .as_deref()
            .ok_or("blocked attempt lacks its Agent session")?;
        assert!(
            say(&backend, session_id, "ordinary human continuation")
                .await
                .is_err()
        );
        // The parked projection derives from node payload even if session history cannot be read.
        let sessions = setup.backend_paths().app_data_directory.join("sessions");
        let history = ora_history::history_path(&sessions, session_id)?;
        let moved = history.with_extension("hidden-for-verdict-test");
        let before = backend.workflow_runs().get(GetWorkflowRunRequest { run_id: run_id.clone() })?;
        std::fs::rename(&history, &moved)?;
        let after = backend.workflow_runs().get(GetWorkflowRunRequest { run_id: run_id.clone() });
        std::fs::rename(&moved, &history)?;
        assert_eq!(after?, before);
        let candidate = payload(&restored)["blockedOutcome"]["output"]
            .as_str()
            .ok_or("missing candidate output")?
            .to_string();
        // Arrange an accepted debug confirmation still stopping, without racing a real provider
        // stop handshake, then exercise both production entry points against its persisted fence.
        let db_path = setup.backend_paths().app_data_directory.join("ora.sqlite3");
        let preview = backend.workflow_runs().debug_preview(serde_json::from_value(json!({
            "runId":run_id, "nodeRunId":restored.id, "baseRevision":0,
            "patch":[{"op":"replace","path":"/agentConfig/failureBlock/criteria","value":"new criteria"}]
        }))?)?;
        {
            let db = rusqlite::Connection::open(&db_path)?;
            db.execute("INSERT INTO workflow_debug_operations(run_id,request_id,preview_id,state,prior_status) VALUES (?1,'gate-request',?2,'stopping',1)", [&run_id, &preview.preview_id])?;
        }
        let Err(error) = backend.workflow_runs().complete_node(CompleteWorkflowNodeRequest {
            force: true, ..request.clone()
        }).await else { return Err("force overtook the debug fence".into()); };
        assert!(matches!(error.public_error(), PublicError::WorkflowDebugOperationActive(_) | PublicError::WorkflowNodeNotAwaitingInput(_)), "{error:?}");
        let Err(error) = backend.workflow_runs().retry_blocked_node(RetryBlockedWorkflowNodeRequest {
            run_id: run_id.clone(), node_run_id: restored.id.clone(), additional_prompt: None,
        }).await else { return Err("retry overtook the debug fence".into()); };
        assert!(matches!(error.public_error(), PublicError::WorkflowDebugOperationActive(_)), "{error:?}");
        let fenced = backend.workflow_runs().get(GetWorkflowRunRequest { run_id: run_id.clone() })?;
        assert!(fenced.nodes.iter().any(|row| row.id == restored.id && row.status == WorkflowNodeStatus::Pending));
        {
            let db = rusqlite::Connection::open(&db_path)?;
            db.execute("DELETE FROM workflow_debug_operations WHERE request_id='gate-request'", [])?;
            db.execute("DELETE FROM workflow_debug_previews WHERE id=?1", [&preview.preview_id])?;
        }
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
        assert_eq!(agent.output.as_deref(), Some(candidate.as_str()));
        assert!(
            finished
                .variables
                .iter()
                .any(|variable| variable.selector == ["agent", "output"]
                    && variable.value == Some(json!(candidate)))
        );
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

/// Completion limits still enforce the task verdict before publishing the candidate.
#[test]
fn task_verdict_blocks_on_max_tokens_and_max_turn_requests() -> TestResult {
    current_thread_runtime()?.block_on(async {
        for (prompt, expected_reason) in [
            ("[fake-fail-verdict] [fake-max-tokens]", "max_tokens"),
            (
                "[fake-fail-verdict] [fake-max-turn-requests]",
                "max_turn_requests",
            ),
        ] {
            let setup = DesktopTestSetup::new()?;
            install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
            let backend = open_ready_backend(&setup)?;
            let workspace = seeded_workspace(&setup, &backend)?;
            let run_id = start_task(&backend, &workspace, prompt, true)?;
            let parked = wait_for_node(&backend, &run_id, "agent", |node| {
                node.status == WorkflowNodeStatus::Pending
            })
            .await?;
            assert_eq!(payload(&parked)["taskVerdict"]["status"], "failed");
            assert_eq!(
                payload(&parked)["blockedOutcome"]["stopReason"],
                expected_reason
            );
            assert_eq!(
                payload(&parked)["blockedOutcome"]["outputContractSatisfied"],
                false
            );
            assert!(parked.output.is_none());
            let view = backend
                .workflow_runs()
                .get(GetWorkflowRunRequest { run_id })?;
            assert_eq!(view.run.status, WorkflowRunStatus::AwaitingInput);
            assert!(!view.nodes.iter().any(|node| node.node_id == "output"));
        }
        Ok(())
    })
}

/// Only gated automatic sessions receive the verdict capability, which never becomes durable.
#[test]
fn task_verdict_host_capability_is_opt_in_and_runtime_only() -> TestResult {
    current_thread_runtime()?.block_on(async {
        for gated in [false, true] {
            let setup = DesktopTestSetup::new()?;
            let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
            let backend = open_ready_backend(&setup)?;
            let workspace = seeded_workspace(&setup, &backend)?;
            let mut graph = task_graph("Perform this task", false)?;
            if !gated {
                graph["nodes"][1]["data"]["agentConfig"]
                    .as_object_mut()
                    .ok_or("missing automatic Agent config")?
                    .remove("failureBlock");
                graph["nodes"][1]["data"]["agentConfig"]["schemaVersion"] = json!(3);
            }
            let run_id = start_run_graph(&backend, &workspace, graph)?;
            let finished = wait_for_run_end(&backend, &run_id).await?;
            assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
            let row = finished
                .nodes
                .iter()
                .find(|node| node.node_id == "agent")
                .ok_or("missing Agent")?;
            assert_eq!(payload(row).get("taskVerdict").is_some(), gated);
            let prompts = std::fs::read_to_string(package.join("acp_prompts.jsonl"))?;
            assert_eq!(prompts.contains("this exact attemptToken: "), gated);
            let calls = std::fs::read_to_string(package.join("mcp_calls.jsonl"))?;
            assert_eq!(calls.contains("ora-workflow-task-verdict"), gated);
            assert!(!calls.contains("ora-workflow-completion"));
            let database = rusqlite::Connection::open_with_flags(
                setup.backend_paths().app_data_directory.join("ora.sqlite3"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            let session_id = row.session_id.as_deref().ok_or("missing Agent session")?;
            let capability: String = database.query_row(
                "SELECT host_capabilities FROM sessions WHERE id=?1",
                [session_id],
                |row| row.get(0),
            )?;
            assert_eq!(capability, "none");
        }
        Ok(())
    })
}

/// A parked gate does not block an independently reachable automatic branch.
#[test]
fn task_verdict_parks_only_the_dependent_branch() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let mut graph = task_graph("[fake-fail-verdict]", false)?;
        let mut sibling = graph["nodes"][1].clone();
        sibling["id"] = json!("sibling");
        sibling["data"]["agentConfig"]["prompt"] = json!("Independent task");
        sibling["data"]["agentConfig"]
            .as_object_mut()
            .ok_or("missing sibling Agent config")?
            .remove("failureBlock");
        graph["nodes"]
            .as_array_mut()
            .ok_or("missing graph nodes")?
            .push(sibling);
        graph["edges"]
            .as_array_mut()
            .ok_or("missing graph edges")?
            .push(json!({"source":"start","target":"sibling"}));
        let run_id = start_run_graph(&backend, &workspace, graph)?;
        wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        wait_for_node(&backend, &run_id, "sibling", |node| {
            node.status == WorkflowNodeStatus::Succeeded
        })
        .await?;
        let view = backend
            .workflow_runs()
            .get(GetWorkflowRunRequest { run_id })?;
        assert_eq!(view.run.status, WorkflowRunStatus::AwaitingInput);
        assert!(!view.nodes.iter().any(|node| node.node_id == "output"));
        Ok(())
    })
}

/// Additional retry instructions remain independent of the run's previous failure setting.
#[test]
fn task_verdict_retry_prompt_respects_failure_injection_switch() -> TestResult {
    current_thread_runtime()?.block_on(async {
        for inject_failure in [false, true] {
            let setup = DesktopTestSetup::new()?;
            let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
            let backend = open_ready_backend(&setup)?;
            let workspace = seeded_workspace(&setup, &backend)?;
            let graph = task_graph("[fake-fail-verdict]", false)?;
            let run_id = start_run_graph_with_failure_injection(
                &backend,
                &workspace,
                graph,
                Some(inject_failure),
            )?;
            let parked = wait_for_node(&backend, &run_id, "agent", |node| {
                node.status == WorkflowNodeStatus::Pending
            })
            .await?;
            backend
                .workflow_runs()
                .retry_blocked_node(RetryBlockedWorkflowNodeRequest {
                    run_id: run_id.clone(),
                    node_run_id: parked.id,
                    additional_prompt: Some("[fake-pass-after-retry]".into()),
                })
                .await?;
            let finished = wait_for_run_end(&backend, &run_id).await?;
            assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
            let journal = std::fs::read_to_string(package.join("acp_prompts.jsonl"))?;
            let prompts = journal
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(prompts.len(), 2);
            let prompt = prompts[1]["prompt"]
                .as_str()
                .ok_or("missing retry prompt")?;
            assert!(prompt.contains(
                "Additional instructions from the user for this retry:\n[fake-pass-after-retry]"
            ));
            assert_eq!(prompt.contains("## Previous attempt"), inject_failure);
        }
        Ok(())
    })
}

/// A passing verdict does not bypass a failed output contract.
#[test]
fn task_verdict_pass_with_invalid_output_fails_normally() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let run_id = start_task(&backend, &workspace, "Report task success", true)?;
        let finished = wait_for_run_end(&backend, &run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Failed);
        let agent = finished
            .nodes
            .iter()
            .find(|node| node.node_id == "agent")
            .ok_or("missing failed Agent")?;
        assert_eq!(agent.status, WorkflowNodeStatus::Failed);
        let agent_payload = payload(agent);
        assert_eq!(agent_payload["error_detail"]["kind"], "structured_output");
        assert!(agent_payload.get("blockedOutcome").is_none());
        assert!(!finished.nodes.iter().any(|node| node.node_id == "output"));
        Ok(())
    })
}
