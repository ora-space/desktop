//! Interactive task verdicts through the public workflow and Session operations and the real
//! ACP/MCP transport. The v7 graph must pass the same publication gate as an authored graph.

use super::*;
use pretty_assertions::assert_eq;

/// Builds the interactive form of the existing verdict gate.
fn interactive_verdict_graph(prompt: &str, auto_accept: bool) -> Value {
    let mut graph = completion_graph(prompt, "agent", auto_accept);
    let config = &mut graph["nodes"][1]["data"]["agentConfig"];
    config["schemaVersion"] = json!(7);
    config["failureBlock"] = json!({"criteria": "All checks pass"});
    graph
}

/// Reads the accepted signal from the exact settled turn the user is confirming.
fn confirmation(
    node: &WorkflowNodeRun,
) -> Result<ConfirmAgentCompletion, Box<dyn std::error::Error>> {
    let p = payload(node);
    Ok(ConfirmAgentCompletion {
        signal_id: p["agentSignal"]["signalId"]
            .as_str()
            .ok_or("settled turn has a completion signal")?
            .into(),
    })
}

/// Requires the pending row and no downstream attempt, even when auto-accept is configured.
fn assert_blocked(backend: &Backend, run_id: &str, parked: &WorkflowNodeRun) -> TestResult {
    let view = backend.workflow_runs().get(GetWorkflowRunRequest {
        run_id: run_id.into(),
    })?;
    assert_eq!(view.run.status, WorkflowRunStatus::AwaitingInput);
    assert!(
        view.nodes
            .iter()
            .any(|node| node.id == parked.id && node.status == WorkflowNodeStatus::Pending)
    );
    assert!(!view.nodes.iter().any(|node| node.node_id == "output"));
    Ok(())
}

/// A failed report must block confirmation and auto-accept. Continuing the original session
/// obtains a new verdict and advances on the same row without replaying the upstream node.
#[test]
fn interactive_verdict_failure_continues_the_same_session_and_auto_accepts_a_pass() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let run_id = start_run_graph(&backend, &workspace, interactive_verdict_graph("[fake-fail-verdict]", true))?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| node.status == WorkflowNodeStatus::Pending).await?;
        assert_eq!(payload(&parked)["completion"]["taskVerdict"]["status"], "failed");
        assert!(blocker_kinds(&payload(&parked)).contains(&"task_verdict_failed"));
        assert_blocked(&backend, &run_id, &parked)?;
        let rejected = complete(&backend, &run_id, Some(true), false, Some(confirmation(&parked)?)).await.err().ok_or("a confirmation must not override a failed verdict")?;
        assert!(matches!(rejected.public_error(), PublicError::WorkflowNodeIncomplete(params) if params.blockers.iter().any(|blocker| blocker.kind == WorkflowNodeCompletionBlockerKind::TaskVerdictFailed)));
        let session = parked.session_id.as_deref().ok_or("original interactive session")?;
        say(&backend, session, "[fake-pass-after-retry]").await?;
        let finished = wait_for_run_end(&backend, &run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
        let node = finished.nodes.iter().find(|node| node.node_id == "agent").ok_or("completed agent")?;
        assert_eq!(node.id, parked.id);
        assert_eq!(node.session_id, parked.session_id);
        let p = payload(node);
        assert_eq!(p["completion"]["taskVerdict"]["status"], "passed");
        assert_ne!(p["completion"]["turnKey"], payload(&parked)["completion"]["turnKey"]);
        assert_eq!(p["confirmation"]["by"], "auto");
        assert!(finished.nodes.iter().any(|node| node.node_id == "output" && node.status == WorkflowNodeStatus::Succeeded));
        Ok(())
    })
}

/// A missing verdict still requires explicit force and opening-turn confirmation. The audit
/// records the overridden gate and keeps the accepted signal without inventing confirmation.
#[test]
fn interactive_verdict_missing_first_turn_requires_audited_force() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let run_id = start_run_graph(&backend, &workspace, interactive_verdict_graph("[fake-skip-verdict]", false))?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| node.status == WorkflowNodeStatus::Pending).await?;
        let parked_payload = payload(&parked);
        assert_eq!(parked_payload["completion"]["taskVerdict"]["status"], "missing");
        assert_blocked(&backend, &run_id, &parked)?;
        let rejected = complete(&backend, &run_id, Some(true), false, Some(confirmation(&parked)?)).await.err().ok_or("missing verdict must block ordinary confirmation")?;
        assert!(matches!(rejected.public_error(), PublicError::WorkflowNodeIncomplete(params) if params.blockers.iter().any(|blocker| blocker.kind == WorkflowNodeCompletionBlockerKind::TaskVerdictMissing)));
        assert!(complete(&backend, &run_id, None, true, None).await.is_err());
        complete(&backend, &run_id, Some(true), true, None).await?;
        let finished = wait_for_run_end(&backend, &run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
        let node = finished.nodes.iter().find(|node| node.id == parked.id).ok_or("same attempt")?;
        let p = payload(node);
        assert_eq!(p["requester"], "agent");
        assert_eq!(p["agentSignal"], parked_payload["agentSignal"]);
        assert!(p["confirmation"].is_null());
        assert!(p["completion_forced"]["blockers"].as_array().ok_or("missing expected array")?.iter().any(|b| b["kind"] == "task_verdict_missing"));
        assert!(!p["completion_forced"]["blockers"].as_array().ok_or("missing expected array")?.iter().any(|b| b["kind"] == "turn_unconfirmed"));
        Ok(())
    })
}

/// Ordinary questions and truncated turns do not consume an otherwise valid verdict.
#[test]
fn interactive_verdict_only_consumes_a_normally_ended_signaled_turn() -> TestResult {
    current_thread_runtime()?.block_on(async {
        for (prompt, kind, unsupported) in [
            (
                "[fake-agent-skip-completion] [fake-fail-verdict]",
                "agent_signal_pending",
                false,
            ),
            (
                "[fake-agent-skip-completion] [fake-skip-verdict]",
                "agent_signal_pending",
                true,
            ),
            (
                "[fake-max-tokens] [fake-fail-verdict]",
                "turn_truncated",
                false,
            ),
            (
                "[fake-max-turn-requests] [fake-fail-verdict]",
                "turn_truncated",
                false,
            ),
        ] {
            let setup = DesktopTestSetup::new()?;
            let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
            if unsupported {
                std::fs::write(package.join("disable_http_mcp"), "")?;
            }
            let backend = open_ready_backend(&setup)?;
            let workspace = seeded_workspace(&setup, &backend)?;
            let run_id = start_run_graph(
                &backend,
                &workspace,
                interactive_verdict_graph(prompt, true),
            )?;
            let parked = wait_for_node(&backend, &run_id, "agent", |node| {
                node.status == WorkflowNodeStatus::Pending
            })
            .await?;
            let p = payload(&parked);
            assert!(p["completion"]["taskVerdict"].is_null(), "{p}");
            assert!(blocker_kinds(&p).contains(&kind), "{p}");
            assert!(
                !blocker_kinds(&p)
                    .iter()
                    .any(|kind| kind.starts_with("task_verdict_"))
            );
            assert_blocked(&backend, &run_id, &parked)?;
        }
        Ok(())
    })
}

/// A passed verdict cannot authorize changed declared files, including after session recovery.
#[test]
fn interactive_verdict_declared_file_change_expires_after_restart() -> TestResult {
    current_thread_runtime()?.block_on(async {
        for handoff in [false, true] {
        let setup = DesktopTestSetup::new()?;
        let package_root = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let report = setup.root().join("workspace").join("report.txt");
        let (run_id, parked) = {
            let backend = open_ready_backend(&setup)?;
            let workspace = seeded_workspace(&setup, &backend)?;
            std::fs::write(&report, "original")?;
            let mut graph = interactive_verdict_graph("review the report", false);
            if handoff { graph["nodes"][1]["data"]["agentConfig"]["handoff"] = json!(true); }
            graph["nodes"][1]["data"]["agentConfig"]["completion"] = json!({"files":[{"path":"report.txt","mustChange":false}]});
            let run_id = start_run_graph(&backend, &workspace, graph)?;
            let parked = wait_for_node(&backend, &run_id, "agent", |node| node.status == WorkflowNodeStatus::Pending).await?;
            assert_eq!(payload(&parked)["completion"]["taskVerdict"]["status"], "passed");
            assert!(complete(&backend, &run_id, Some(true), true, None).await.is_err(), "a valid first-turn verdict does not allow combined confirmation and force");
            let database = rusqlite::Connection::open_with_flags(
                setup.backend_paths().app_data_directory.join("ora.sqlite3"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            let capabilities: String = database.query_row(
                "SELECT host_capabilities FROM sessions WHERE id=?1",
                [parked.session_id.as_deref().ok_or("parked session")?],
                |row| row.get(0),
            )?;
            let expected = if handoff { "workflow_completion,workflow_handoff,workflow_task_verdict" } else { "workflow_completion,workflow_task_verdict" };
            assert_eq!(capabilities, expected);
            (run_id, parked)
        };
        let backend = open_ready_backend(&setup)?;
        let restored = wait_for_node(&backend, &run_id, "agent", |node| node.status == WorkflowNodeStatus::Pending).await?;
        assert_eq!(restored.id, parked.id);
        assert_eq!(payload(&restored)["completion"]["taskVerdict"], payload(&parked)["completion"]["taskVerdict"]);
        std::fs::write(&report, "user changed the report")?;
        let rejected = complete(&backend, &run_id, Some(true), false, Some(confirmation(&restored)?)).await.err().ok_or("a previously passed verdict must expire when its file changes")?;
        assert!(matches!(rejected.public_error(), PublicError::WorkflowNodeIncomplete(params) if params.blockers.iter().any(|blocker| blocker.kind == WorkflowNodeCompletionBlockerKind::TaskVerdictExpired)));
        assert_blocked(&backend, &run_id, &restored)?;
        let session = restored.session_id.as_deref().ok_or("restored session")?;
        drain_load(backend.sessions().load(LoadSessionRequest { session_id: session.to_owned() })).await?;
        say(&backend, session, "recheck the updated report").await?;
        for method in ["session/new", "session/load"] {
            assert!(mcp_calls(&package_root)?.iter().any(|call| call["method"] == method
                && call["servers"].as_array().is_some_and(|servers| {
                    servers.iter().any(|server| server == "ora-workflow-completion")
                        && servers.iter().any(|server| server == "ora-workflow-task-verdict")
                        && servers.iter().any(|server| server == "ora-workflow-handoff") == handoff
                })), "{method} must receive both independent host endpoints");
        }
        let updated = wait_for_node(&backend, &run_id, "agent", |node| node.status == WorkflowNodeStatus::Pending && payload(node)["completion"]["turnKey"] != payload(&restored)["completion"]["turnKey"]).await?;
        assert_eq!(updated.id, restored.id);
        assert_eq!(updated.session_id, restored.session_id);
        assert_eq!(payload(&updated)["completion"]["taskVerdict"]["status"], "passed");
        complete(&backend, &run_id, None, false, Some(confirmation(&updated)?)).await?;
        assert_eq!(wait_for_run_end(&backend, &run_id).await?.run.status, WorkflowRunStatus::Succeeded);
        }
        Ok(())
    })
}

/// Interactive force retains raw output when the structured contract also failed.
#[test]
fn interactive_verdict_force_covers_structured_invalid_with_a_failed_report() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let mut graph = interactive_verdict_graph("[fake-fail-verdict]", false);
        graph["nodes"][1]["data"]["agentConfig"]["outputContract"] = json!({
            "type": "structured", "schema": {"type":"object", "properties":{"result":{"type":"string"}}, "required":["result"]}
        });
        let run_id = start_run_graph(&backend, &workspace, graph)?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| node.status == WorkflowNodeStatus::Pending).await?;
        let p = payload(&parked);
        assert_eq!(p["completion"]["taskVerdict"]["status"], "failed");
        assert_eq!(p["completion"]["parkKind"], "abnormal");
        assert!(blocker_kinds(&p).contains(&"structured_invalid"));
        assert!(blocker_kinds(&p).contains(&"task_verdict_failed"));
        assert_blocked(&backend, &run_id, &parked)?;
        // A precise output blocker may take priority over the normal opening confirmation gate.
        let confirm_initial = blocker_kinds(&p).contains(&"turn_unconfirmed").then_some(true);
        complete(&backend, &run_id, confirm_initial, true, None).await?;
        let finished = wait_for_run_end(&backend, &run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
        let agent = finished.nodes.iter().find(|node| node.id == parked.id).ok_or("original row")?;
        assert!(agent.output.is_some());
        assert!(finished.variables.iter().filter(|variable| variable.source_node_id == "agent" && variable.selector.last().is_some_and(|part| part == "structured_output")).all(|variable| variable.value.is_none()));
        let audit = payload(agent);
        assert!(audit["completion_forced"]["blockers"].as_array().ok_or("missing expected array")?.iter().any(|b| b["kind"] == "structured_invalid"));
        assert!(audit["completion_forced"]["blockers"].as_array().ok_or("missing expected array")?.iter().any(|b| b["kind"] == "task_verdict_failed"));
        Ok(())
    })
}

/// The live host tools have distinct endpoints and tokens. Cross-tool requests fail while the
/// legitimate requests succeed; the durable cancellation retires all three capabilities.
#[test]
fn interactive_verdict_real_mcp_tokens_are_isolated_and_cancelled_together() -> TestResult {
    use super::remaining_evidence::{physical_token, probe_mcp};
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let mut graph = interactive_verdict_graph("[fake-agent-silent]", false);
        graph["nodes"][1]["data"]["agentConfig"]["promptInactivity"] = json!("wait");
        graph["nodes"][1]["data"]["agentConfig"]["handoff"] = json!(true);
        let run_id = start_run_graph(&backend, &workspace, graph)?;
        let prompt = tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                let journal = std::fs::read_to_string(package.join("acp_prompts.jsonl")).unwrap_or_default();
                if let Some(prompt) = journal.lines().find_map(|line| serde_json::from_str::<Value>(line).ok()) {
                    break prompt;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }).await?;
        let verdict_token = physical_token(&prompt)?;
        let completion_token = prompt["prompt"].as_str().ok_or("missing prompt text")?
            .split("<workflow_completion>").nth(1).ok_or("missing completion instruction")?
            .lines().find_map(|line| line.split_once("attemptToken unchanged:").map(|(_, token)| token.trim())).ok_or("missing completion token")?;
        let handoff_token = prompt["prompt"].as_str().ok_or("missing prompt text")?
            .split("<workflow_handoff>").nth(1).ok_or("missing handoff instruction")?
            .lines().find_map(|line| line.split_once("attemptToken unchanged:").map(|(_, token)| token.trim())).ok_or("missing handoff token")?;
        assert_ne!(verdict_token, completion_token);
        assert_ne!(handoff_token, verdict_token);
        assert_ne!(handoff_token, completion_token);
        let verdict_endpoint = std::fs::read_to_string(package.join("verdict_endpoint.txt"))?;
        let completion_endpoint = std::fs::read_to_string(package.join("completion_endpoint.txt"))?;
        let handoff_endpoint = std::fs::read_to_string(package.join("handoff_endpoint.txt"))?;
        assert_ne!(verdict_endpoint, completion_endpoint);
        assert_ne!(handoff_endpoint, verdict_endpoint);
        assert_ne!(handoff_endpoint, completion_endpoint);
        let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}});
        let verdict_tools = probe_mcp(&verdict_endpoint, &list).await?;
        let completion_tools = probe_mcp(&completion_endpoint, &list).await?;
        assert_eq!(verdict_tools["result"]["tools"].as_array().ok_or("missing tool list")?.iter().map(|tool| tool["name"].as_str()).collect::<Vec<_>>(), vec![Some("ora_report_task_verdict")]);
        assert_eq!(completion_tools["result"]["tools"].as_array().ok_or("missing tool list")?.iter().map(|tool| tool["name"].as_str()).collect::<Vec<_>>(), vec![Some("ora_complete_workflow_step")]);
        let handoff_tools = probe_mcp(&handoff_endpoint, &list).await?;
        assert_eq!(handoff_tools["result"]["tools"].as_array().ok_or("missing tool list")?.iter().map(|tool| tool["name"].as_str()).collect::<Vec<_>>(), vec![Some("ora_submit_node_handoff")]);
        let handoff_call = |token: &str| json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ora_submit_node_handoff","arguments":{"attemptToken":token,"decisions":"review","verified":"checks pass","deadEnds":"none","assumptions":"none"}}});
        let verdict_call = |token: &str| json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ora_report_task_verdict","arguments":{"attemptToken":token,"passed":true,"reason":"checks pass"}}});
        let completion_call = |token: &str| json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ora_complete_workflow_step","arguments":{"attemptToken":token}}});
        assert_eq!(probe_mcp(&verdict_endpoint, &verdict_call(completion_token)).await?["result"]["isError"], true);
        assert_eq!(probe_mcp(&completion_endpoint, &completion_call(verdict_token)).await?["result"]["isError"], true);
        assert_eq!(probe_mcp(&handoff_endpoint, &handoff_call(completion_token)).await?["result"]["isError"], true);
        assert_eq!(probe_mcp(&handoff_endpoint, &handoff_call(verdict_token)).await?["result"]["isError"], true);
        assert_eq!(probe_mcp(&verdict_endpoint, &verdict_call(handoff_token)).await?["result"]["isError"], true);
        assert_eq!(probe_mcp(&completion_endpoint, &completion_call(handoff_token)).await?["result"]["isError"], true);
        assert_eq!(probe_mcp(&handoff_endpoint, &handoff_call(handoff_token)).await?["result"]["isError"], false);
        assert_eq!(probe_mcp(&verdict_endpoint, &verdict_call(verdict_token)).await?["result"]["isError"], false);
        assert_eq!(probe_mcp(&completion_endpoint, &completion_call(completion_token)).await?["result"]["isError"], false);
        let cancelled = backend.workflow_runs().cancel(CancelWorkflowRunRequest { run_id: run_id.clone() }).await?;
        assert_eq!(cancelled.run.status, WorkflowRunStatus::Cancelled);
        assert_eq!(probe_mcp(&verdict_endpoint, &verdict_call(verdict_token)).await?["result"]["isError"], true);
        assert_eq!(probe_mcp(&completion_endpoint, &completion_call(completion_token)).await?["result"]["isError"], true);
        assert_eq!(probe_mcp(&handoff_endpoint, &handoff_call(handoff_token)).await?["result"]["isError"], true);
        Ok(())
    })
}

/// Recomputing criteria retires the previous interactive attempt without inheriting its verdict.
#[test]
fn interactive_verdict_debug_recomputes_with_revised_criteria() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let run_id = start_run_graph(
            &backend,
            &workspace,
            interactive_verdict_graph("[fake-fail-verdict]", false),
        )?;
        let old = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        assert_eq!(
            payload(&old)["completion"]["taskVerdict"]["status"],
            "failed"
        );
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
                    path: "/agentConfig/failureBlock/criteria".into(),
                    value: json!("Revised checks"),
                }],
            })?;
        let receipt = backend
            .workflow_runs()
            .debug_commit(CommitWorkflowDebugRequest {
                run_id: run_id.clone(),
                preview_id: preview.preview_id,
                request_id: "replace-interactive-verdict".into(),
            })
            .await?;
        assert_eq!(receipt.phase, WorkflowDebugPhase::Applied { revision: 1 });
        let new = wait_for_node(&backend, &run_id, "agent", |node| {
            node.id != old.id && node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        assert_eq!(
            payload(&new)["completion"]["taskVerdict"]["criteriaSnapshot"],
            "Revised checks"
        );
        assert_eq!(
            payload(&new)["completion"]["taskVerdict"]["status"],
            "failed"
        );
        assert_ne!(new.session_id, old.session_id);
        let journal = std::fs::read_to_string(package.join("acp_prompts.jsonl"))?;
        let prompts = journal
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(prompts.len(), 2);
        let prompt = prompts[1]["prompt"]
            .as_str()
            .ok_or("missing recomputed prompt")?;
        assert!(prompt.contains("Revised checks"));
        assert!(!prompt.contains("All checks pass"));
        assert!(!prompt.contains("Checks failed"));
        let run = backend
            .workflow_runs()
            .get(GetWorkflowRunRequest { run_id })?;
        assert!(!run.nodes.iter().any(|node| node.id == old.id));
        Ok(())
    })
}

/// Recursive JSON patches must replace verdict evidence instead of retaining removed paths or
/// a previously accepted report on a later missing-verdict turn.
#[test]
fn interactive_verdict_replaces_declared_paths_and_clears_old_report() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let reports = setup.root().join("workspace").join("reports");
        std::fs::create_dir_all(&reports)?;
        std::fs::write(reports.join("a.txt"), "first")?;
        std::fs::write(reports.join("b.txt"), "second")?;
        let mut graph = interactive_verdict_graph("review reports", false);
        graph["nodes"][1]["data"]["agentConfig"]["completion"] =
            json!({"files":[{"path":"reports/*.txt","mustChange":false}]});
        let run_id = start_run_graph(&backend, &workspace, graph)?;
        let first = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        let session = first.session_id.as_deref().ok_or("missing session")?;
        let first_payload = payload(&first);
        assert_eq!(
            first_payload["completion"]["taskVerdict"]["declaredFiles"]
                .as_array()
                .ok_or("missing expected array")?
                .len(),
            2
        );
        std::fs::remove_file(reports.join("b.txt"))?;
        let expired = complete(&backend, &run_id, Some(true), false, Some(confirmation(&first)?)).await.err().ok_or("removing a matched path should expire the verdict")?;
        assert!(matches!(expired.public_error(), PublicError::WorkflowNodeIncomplete(params) if params.blockers.iter().any(|blocker| blocker.kind == WorkflowNodeCompletionBlockerKind::TaskVerdictExpired)));
        say(&backend, session, "review remaining report").await?;
        let second = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
                && payload(node)["completion"]["turnKey"] != first_payload["completion"]["turnKey"]
        })
        .await?;
        let second_payload = payload(&second);
        assert_eq!(
            second_payload["completion"]["taskVerdict"]["status"],
            "passed"
        );
        let paths = second_payload["completion"]["taskVerdict"]["declaredFiles"]
            .as_array()
            .ok_or("missing expected array")?;
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0][0], "reports/a.txt");
        std::fs::write(reports.join("c.txt"), "third")?;
        let expired = complete(&backend, &run_id, None, false, Some(confirmation(&second)?)).await.err().ok_or("adding a matched path should expire the verdict")?;
        assert!(matches!(expired.public_error(), PublicError::WorkflowNodeIncomplete(params) if params.blockers.iter().any(|blocker| blocker.kind == WorkflowNodeCompletionBlockerKind::TaskVerdictExpired)));
        say(&backend, session, "[fake-skip-verdict]").await?;
        let third = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
                && payload(node)["completion"]["turnKey"] != second_payload["completion"]["turnKey"]
        })
        .await?;
        let third_payload = payload(&third);
        let verdict = &third_payload["completion"]["taskVerdict"];
        assert_eq!(verdict["status"], "missing");
        for key in ["verdictId", "outputDigest", "declaredFiles"] {
            assert!(
                verdict.get(key).is_none(),
                "retained old report field: {key}"
            );
        }
        say(&backend, session, "recheck again").await?;
        let fourth = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
                && payload(node)["completion"]["turnKey"] != third_payload["completion"]["turnKey"]
        })
        .await?;
        std::fs::write(setup.root().join("workspace").join("undeclared.txt"), "outside the declared files")?;
        complete(&backend, &run_id, None, false, Some(confirmation(&fourth)?)).await?;
        assert_eq!(
            wait_for_run_end(&backend, &run_id).await?.run.status,
            WorkflowRunStatus::Succeeded
        );
        Ok(())
    })
}

/// Explicitly overriding an expired passed verdict preserves the original park fact and records
/// the live expired blocker rather than claiming the agent approved the modified artifact.
#[test]
fn interactive_verdict_expired_force_records_live_blocker() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let artifact = setup.root().join("workspace").join("artifact.txt");
        std::fs::write(&artifact, "original")?;
        let mut graph = interactive_verdict_graph("review artifact", false);
        graph["nodes"][1]["data"]["agentConfig"]["completion"] =
            json!({"files":[{"path":"artifact.txt","mustChange":false}]});
        let run_id = start_run_graph(&backend, &workspace, graph)?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| node.status == WorkflowNodeStatus::Pending).await?;
        let original = payload(&parked)["completion"]["taskVerdict"].clone();
        assert_eq!(original["status"], "passed");
        std::fs::write(&artifact, "modified")?;
        let rejected = complete(&backend, &run_id, Some(true), false, Some(confirmation(&parked)?)).await.err().ok_or("expired verdict must require force")?;
        assert!(matches!(rejected.public_error(), PublicError::WorkflowNodeIncomplete(params) if params.blockers.iter().any(|blocker| blocker.kind == WorkflowNodeCompletionBlockerKind::TaskVerdictExpired)));
        complete(&backend, &run_id, Some(true), true, None).await?;
        let finished = wait_for_run_end(&backend, &run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
        let node = finished.nodes.iter().find(|node| node.id == parked.id).ok_or("original node disappeared")?;
        let audit = payload(node);
        assert_eq!(audit["completion"]["taskVerdict"], original);
        let blockers = audit["completion_forced"]["blockers"].as_array().ok_or("missing force audit")?;
        assert!(blockers.iter().any(|blocker| blocker["kind"] == "task_verdict_expired"));
        Ok(())
    })
}

/// Passed task criteria still require the independent structured output and declared file gates.
#[test]
fn interactive_verdict_pass_does_not_override_output_or_file_gate() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let mut graph = interactive_verdict_graph("review task", false);
        let config = &mut graph["nodes"][1]["data"]["agentConfig"];
        config["completion"] = json!({"files":[{"path":"missing.txt","mustChange":false}]});
        config["outputContract"] = json!({"type":"structured","schema":{"type":"object","properties":{"result":{"type":"string"}},"required":["result"]}});
        let run_id = start_run_graph(&backend, &workspace, graph)?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| node.status == WorkflowNodeStatus::Pending).await?;
        assert_eq!(payload(&parked)["completion"]["taskVerdict"]["status"], "passed");
        let rejected = complete(&backend, &run_id, Some(true), false, Some(confirmation(&parked)?)).await.err().ok_or("passed verdict must not override output or file gates")?;
        assert!(matches!(rejected.public_error(), PublicError::WorkflowNodeIncomplete(params)
            if params.blockers.iter().any(|blocker| blocker.kind == WorkflowNodeCompletionBlockerKind::StructuredInvalid)
                && params.blockers.iter().any(|blocker| blocker.kind == WorkflowNodeCompletionBlockerKind::FileMissing)
                && !params.blockers.iter().any(|blocker| blocker.kind == WorkflowNodeCompletionBlockerKind::TaskVerdictExpired)));
        assert_blocked(&backend, &run_id, &parked)?;
        Ok(())
    })
}
