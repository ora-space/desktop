//! Direct runtime evidence for task verdict compatibility and replacement boundaries.

use super::*;
use pretty_assertions::assert_eq;

/// A v5 interactive declaration retains the v4 file gate and completion tool.
#[test]
fn v5_interactive_completion_checks_files_and_accepts_human_signal() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let mut graph = completion_graph("review", "agent", false);
        let config = &mut graph["nodes"][1]["data"]["agentConfig"];
        config["schemaVersion"] = json!(5);
        config["completion"] = json!({"files":[{"path":"required.txt"}]});
        let run_id = start_run_graph(&backend, &workspace, graph)?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending && node.session_id.is_some()
        }).await?;
        let calls = completion_calls(&package)?;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["accepted"], true);
        let signal_id = payload(&parked)["agentSignal"]["signalId"]
            .as_str().ok_or("missing accepted signal")?.to_owned();
        let confirm = || Some(ConfirmAgentCompletion { signal_id: signal_id.clone() });
        let error = complete(&backend, &run_id, Some(true), false, confirm())
            .await.err().ok_or("missing file did not block completion")?;
        assert!(matches!(error.public_error(), PublicError::WorkflowNodeIncomplete(params)
            if params.blockers.iter().any(|blocker| blocker.kind == WorkflowNodeCompletionBlockerKind::FileMissing)));
        std::fs::write(setup.root().join("workspace").join("required.txt"), "ready")?;
        let error = complete(&backend, &run_id, Some(true), false, None)
            .await
            .err()
            .ok_or("completion succeeded without confirming the agent signal")?;
        assert!(matches!(
            error.public_error(),
            PublicError::WorkflowNodeIncomplete(params)
                if params.blockers.iter().any(|blocker|
                    blocker.kind == WorkflowNodeCompletionBlockerKind::AgentConfirmationPending)
        ));
        complete(&backend, &run_id, Some(true), false, confirm()).await?;
        assert_eq!(wait_for_run_end(&backend, &run_id).await?.run.status, WorkflowRunStatus::Succeeded);
        Ok(())
    })
}

/// A v5 declaration with auto-accept only completes after a signaled human continuation.
#[test]
fn v5_interactive_completion_auto_accepts_human_turn() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let mut graph = completion_graph(&format!("review {SKIP_COMPLETION}"), "agent", true);
        graph["nodes"][1]["data"]["agentConfig"]["schemaVersion"] = json!(5);
        let run_id = start_run_graph(&backend, &workspace, graph)?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending && node.session_id.is_some()
        })
        .await?;
        assert!(completion_calls(&package)?.is_empty());
        say(
            &backend,
            parked.session_id.as_deref().ok_or("missing session")?,
            "carry on",
        )
        .await?;
        let finished = wait_for_run_end(&backend, &run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
        let agent = finished
            .nodes
            .iter()
            .find(|node| node.node_id == "agent")
            .ok_or("missing agent")?;
        assert_eq!(payload(agent)["confirmation"]["by"], "auto");
        assert_eq!(completion_calls(&package)?[0]["accepted"], true);
        Ok(())
    })
}

/// Publishes an automatic task gate with failure injection enabled.
pub(super) fn start_blocked(
    backend: &Backend,
    workspace: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut graph = completion_graph("[fake-fail-verdict]", "end_turn", false);
    let config = &mut graph["nodes"][1]["data"]["agentConfig"];
    let fields = config.as_object_mut().ok_or("missing config")?;
    fields.remove("completionSignal");
    fields.remove("autoAcceptAgentCompletion");
    config["schemaVersion"] = json!(5);
    config["interactive"] = json!(false);
    config["failureBlock"] = json!({"criteria":"All checks pass"});
    start_run_graph_with_failure_injection(backend, workspace, graph, Some(true))
}

/// An insertion failure must roll back retirement of a blocked row and allow another retry.
#[test]
fn blocked_retry_insert_failure_preserves_attempt_and_retryability() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let run_id = start_blocked(&backend, &workspace)?;
        let first = wait_for_node(&backend, &run_id, "agent", |node| node.status == WorkflowNodeStatus::Pending).await?;
        // Establish a genuine retry chain before faulting the next replacement.
        let first_retry = backend.workflow_runs().retry_blocked_node(RetryBlockedWorkflowNodeRequest {
            run_id: run_id.clone(), node_run_id: first.id.clone(), additional_prompt: None,
        }).await?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| {
            node.id == first_retry.node_run_id && node.status == WorkflowNodeStatus::Pending
        }).await?;
        assert_eq!(payload(&parked)["retry_chain"], json!([first.id]));
        let before = backend.workflow_runs().get(GetWorkflowRunRequest { run_id: run_id.clone() })?;
        let db = rusqlite::Connection::open(setup.backend_paths().app_data_directory.join("ora.sqlite3"))?;
        db.execute_batch("CREATE TRIGGER fail_agent_replacement BEFORE INSERT ON workflow_node_runs
            WHEN NEW.node_type = 'agent' BEGIN SELECT RAISE(ABORT, 'injected agent replacement failure'); END;")?;
        let request = || RetryBlockedWorkflowNodeRequest {
            run_id: run_id.clone(), node_run_id: parked.id.clone(), additional_prompt: Some("[fake-pass-after-retry]".into()),
        };
        let failure = backend.workflow_runs().retry_blocked_node(request()).await;
        db.execute_batch("DROP TRIGGER fail_agent_replacement;")?;
        let error = failure.err().ok_or("insertion unexpectedly succeeded")?;
        assert!(format!("{error:?}").contains("injected agent replacement failure"), "{error:?}");
        assert_eq!(backend.workflow_runs().get(GetWorkflowRunRequest { run_id: run_id.clone() })?, before);
        let next = backend.workflow_runs().retry_blocked_node(request()).await?;
        let finished = wait_for_run_end(&backend, &run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
        let agent = finished.nodes.iter().find(|row| row.id == next.node_run_id).ok_or("replacement missing")?;
        assert_eq!(agent.status, WorkflowNodeStatus::Succeeded);
        assert_eq!(payload(agent)["retry_chain"], json!([first.id, parked.id]));
        Ok(())
    })
}

/// Recomputing a parked task with failure injection enabled sends the revised prompt without old failure history.
#[test]
fn debug_recompute_delivers_no_blocked_attempt_failure_prompt() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let run_id = start_blocked(&backend, &workspace)?;
        let old = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        assert_eq!(payload(&old)["taskVerdict"]["reason"], "Checks failed");
        let selection = WorkflowDebugSelection::NodeRunId(old.id.clone());
        let context = backend
            .workflow_runs()
            .debug_context(GetWorkflowDebugContextRequest {
                run_id: run_id.clone(),
                selection: selection.clone(),
            })?;
        let preview = backend
            .workflow_runs()
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: run_id.clone(),
                selection,
                base_revision: context.base_revision,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/agentConfig/prompt".into(),
                    value: json!("revised task prompt"),
                }],
            })?;
        let receipt = backend
            .workflow_runs()
            .debug_commit(CommitWorkflowDebugRequest {
                run_id: run_id.clone(),
                preview_id: preview.preview_id,
                request_id: "replace-blocked".into(),
            })
            .await?;
        assert_eq!(receipt.phase, WorkflowDebugPhase::Applied { revision: 1 });
        assert_eq!(
            wait_for_run_end(&backend, &run_id).await?.run.status,
            WorkflowRunStatus::Succeeded
        );
        let journal = std::fs::read_to_string(package.join("acp_prompts.jsonl"))?;
        let prompts = journal
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(prompts.len(), 2);
        let prompt = prompts[1]["prompt"]
            .as_str()
            .ok_or("missing recomputed prompt")?;
        assert!(prompt.contains("revised task prompt"));
        assert!(!prompt.contains("## Previous attempt"));
        assert!(!prompt.contains("Checks failed"));
        assert!(!prompt.contains("[fake-fail-verdict]"));
        Ok(())
    })
}

/// A v5 completion file requiring a change rejects an unchanged tracked deliverable.
#[test]
fn v5_interactive_completion_requires_declared_file_change() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let workspace_path = setup.root().join("workspace");
        let report = workspace_path.join("report.txt");
        std::fs::write(&report, "original")?;
        for args in [
            vec!["add", "report.txt"],
            vec![
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "commit",
                "-m",
                "baseline",
            ],
        ] {
            let result = std::process::Command::new("git")
                .args(args)
                .current_dir(&workspace_path)
                .output()?;
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        let mut graph = completion_graph("review the report", "end_turn", false);
        let config = &mut graph["nodes"][1]["data"]["agentConfig"];
        config["schemaVersion"] = json!(5);
        config["completion"] = json!({"files":[{"path":"report.txt","mustChange":true}]});
        let run_id = start_run_graph(&backend, &workspace, graph)?;
        wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending && node.session_id.is_some()
        })
        .await?;

        let error = complete(&backend, &run_id, Some(true), false, None)
            .await
            .err()
            .ok_or("unchanged report did not block completion")?;
        assert_eq!(
            error.public_error(),
            &PublicError::WorkflowNodeIncomplete(WorkflowNodeIncompleteParams {
                node_id: "agent".into(),
                blockers: vec![WorkflowNodeCompletionBlocker {
                    kind: WorkflowNodeCompletionBlockerKind::FileUnchanged,
                    message: None,
                    params: Some(WorkflowNodeCompletionBlockerParams {
                        path: Some("report.txt".into())
                    }),
                }],
            })
        );
        std::fs::write(&report, "updated")?;
        complete(&backend, &run_id, Some(true), false, None).await?;
        assert_eq!(
            wait_for_run_end(&backend, &run_id).await?.run.status,
            WorkflowRunStatus::Succeeded
        );
        Ok(())
    })
}
