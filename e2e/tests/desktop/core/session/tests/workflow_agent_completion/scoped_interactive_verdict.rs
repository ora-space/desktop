//! Drives interactive verdicts through real workflow dispatch and the Session and MCP surfaces.

use super::*;
use pretty_assertions::assert_eq;
use std::time::{Duration, Instant};

mod races;
mod restart;

const FIRST_REPAIR: &str = "[fake-pass-after-retry] repaired-first";
const SECOND_REPAIR: &str = "[fake-pass-after-retry] repaired-second";

/// Prepares only the workflow and workspace; the debug WebView starts the run.
#[test]
#[ignore = "fixture for the opt-in native WebView smoke test"]
fn seed_foreach_interactive_verdict_ui() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let root: std::path::PathBuf = std::env::var_os("ORA_FOREACH_UI_ROOT")
            .ok_or("missing smoke test root")?
            .into();
        let setup = DesktopTestSetup::in_shared_root(root)?;
        let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let mut graph = Container::Foreach.graph()?;
        graph["nodes"][3]["data"]["title"] = json!("Review items");
        let run_id = prepare_run_graph(&backend, &workspace, graph, None)?;
        backend.workflow_runs().rename(RenameWorkflowRunRequest {
            run_id: run_id.clone(),
            name: "Foreach verdict UI smoke".into(),
        })?;
        std::fs::write(
            setup.root().join("fixture.json"),
            serde_json::to_vec(&json!({
                "runId": run_id,
                "package": package,
                "fakeAgent": env!("CARGO_BIN_EXE_fake-agent"),
            }))?,
        )?;
        Ok(())
    })
}

#[derive(Clone, Copy)]
enum Container {
    Foreach,
    While,
}

impl Container {
    fn graph(self) -> Result<Value, Box<dyn std::error::Error>> {
        let context = match self {
            Self::Foreach => "item={{#container.item#}}",
            Self::While => "draft={{#container.draft#}}",
        };
        let mut graph = completion_graph(
            &format!("[fake-fail-verdict]\n{context}"),
            "agent",
            /*auto_accept*/ false,
        );
        let agent = &mut graph["nodes"][1];
        agent["parentId"] = json!("container");
        agent["data"]["agentConfig"]["schemaVersion"] = json!(9);
        agent["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "All checks pass"});
        let mut consumer = json!({
            "id": "consumer", "parentId": "container",
            "data": {"kind": "agent", "agentConfig": {
                "executor": {"agentCli": AGENT_CLI, "modelId": "anthropic/claude-sonnet-4"},
                "prompt": "FAKE_REPLY: consumed"
            }}
        });
        graph["edges"] = json!([
            {"source": "start", "target": "container"},
            {"source": "agent", "target": "consumer"},
            {"source": "container", "target": "output"}
        ]);
        match self {
            Self::Foreach => {
                graph["nodes"][2]["data"]["outputs"] =
                    json!([{"name": "result", "variableSelector": ["container", "output"]}]);
                graph["globalVariables"] = json!([{"name": "global.items", "valueType": "array[string]", "value": ["first", "second"]}]);
                graph["nodes"].as_array_mut().ok_or("nodes array")?.push(json!({
                    "id": "container", "data": {"kind": "iteration", "iterationConfig": {
                        "iteratorSelector": ["global", "items"], "collectSelector": ["consumer", "output"],
                        "errorStrategy": "continue", "maxIterations": 2
                    }}
                }));
                graph["edges"]
                    .as_array_mut()
                    .ok_or("edges array")?
                    .push(json!({
                        "source": "container", "target": "agent"
                    }));
            }
            Self::While => {
                graph["schemaVersion"] = json!(2);
                graph["nodes"][1]["data"]["containerId"] = json!("container");
                consumer["data"]["containerId"] = json!("container");
                graph["nodes"][2]["data"]["outputs"] =
                    json!([{"name": "result", "variableSelector": ["container", "result"]}]);
                graph["nodes"].as_array_mut().ok_or("nodes array")?.extend([
                    json!({"id": "container", "data": {"kind": "loop", "loopConfig": {
                        "maxIterations": 2, "maxIterationsBehavior": "succeed",
                        "variables": [{"name": "draft", "valueType": "string",
                            "initial": {"kind": "constant", "value": "seed"}, "feedback": ["consumer", "output"]}],
                        "until": {"logic": "and", "conditions": [
                            {"variableSelector": ["consumer", "output"], "operator": "equals", "value": "early-exit"}
                        ]},
                        "outputs": [{"name": "result", "variableSelector": ["consumer", "output"]}]
                    }}}),
                    json!({"id": "entry", "parentId": "container", "data": {"kind": "start", "containerId": "container"}}),
                ]);
                graph["edges"]
                    .as_array_mut()
                    .ok_or("edges array")?
                    .push(json!({
                        "source": "entry", "target": "agent"
                    }));
            }
        }
        graph["nodes"]
            .as_array_mut()
            .ok_or("nodes array")?
            .push(consumer);
        Ok(graph)
    }
}

fn detail(backend: &Backend, run_id: &str) -> Result<GetWorkflowRunResponse, BackendError> {
    backend.workflow_runs().get(GetWorkflowRunRequest {
        run_id: run_id.into(),
    })
}

async fn wait_for_verdict(
    backend: &Backend,
    run_id: &str,
    verdict: &str,
    attempt: impl Fn(&WorkflowNodeRun) -> bool,
) -> Result<WorkflowNodeRun, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let view = detail(backend, run_id)?;
        if let Some(row) = view.nodes.iter().find(|row| {
            row.node_id == "agent"
                && row.status == WorkflowNodeStatus::Pending
                && row.session_id.is_some()
                && payload(row)["completion"]["taskVerdict"]["status"] == verdict
                && attempt(row)
        }) {
            return Ok(row.clone());
        }
        assert!(
            Instant::now() < deadline && view.run.status != WorkflowRunStatus::Failed,
            "expected pending {verdict} verdict, run status: {:?}, node errors: {:?}",
            view.run.status,
            view.nodes
                .iter()
                .filter_map(|r| r.error.as_ref().map(|error| (&r.node_id, error)))
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn approval(
    row: &WorkflowNodeRun,
    confirm_initial: bool,
) -> Result<CompleteWorkflowNodeRequest, Box<dyn std::error::Error>> {
    Ok(CompleteWorkflowNodeRequest {
        run_id: row.run_id.clone(),
        node_id: row.node_id.clone(),
        node_run_id: Some(row.id.clone()),
        force: false,
        confirm_initial_turn: confirm_initial.then_some(true),
        confirm_agent_completion: Some(ConfirmAgentCompletion {
            signal_id: payload(row)["agentSignal"]["signalId"]
                .as_str()
                .ok_or("pending turn must have a completion signal")?
                .into(),
        }),
        requester: None,
    })
}

fn same_position(left: &WorkflowNodeRun, right: &WorkflowNodeRun) -> bool {
    left.scope_id == right.scope_id && left.iteration == right.iteration
}

fn assert_blocked(
    backend: &Backend,
    row: &WorkflowNodeRun,
    started_positions: usize,
) -> TestResult {
    let view = detail(backend, &row.run_id)?;
    assert_eq!(view.run.status, WorkflowRunStatus::AwaitingInput);
    assert_eq!(
        view.nodes.iter().filter(|r| r.node_id == "agent").count(),
        started_positions
    );
    assert_eq!(
        view.nodes
            .iter()
            .filter(|r| r.node_id == "consumer")
            .count(),
        started_positions - 1
    );
    assert!(
        view.nodes.iter().any(|r| r.id == row.id
            && r.status == WorkflowNodeStatus::Pending
            && r.output.is_none())
    );
    assert!(!view.nodes.iter().any(|r| r.node_id == "output"));
    assert!(blocker_kinds(&payload(row)).contains(&"task_verdict_failed"));
    Ok(())
}

async fn repair(
    backend: &Backend,
    failed: &WorkflowNodeRun,
    message: &str,
) -> Result<WorkflowNodeRun, Box<dyn std::error::Error>> {
    say(
        backend,
        failed.session_id.as_deref().ok_or("missing session")?,
        message,
    )
    .await?;
    let passed = wait_for_verdict(backend, &failed.run_id, "passed", |r| r.id == failed.id).await?;
    assert_eq!(passed.session_id, failed.session_id);
    assert!(same_position(&passed, failed));
    assert_ne!(
        payload(&passed)["completion"]["turnKey"],
        payload(failed)["completion"]["turnKey"]
    );
    assert_ne!(
        payload(&passed)["agentSignal"]["signalId"],
        payload(failed)["agentSignal"]["signalId"]
    );
    Ok(passed)
}

fn assert_finished(
    backend: &GetWorkflowRunResponse,
    container: Container,
    first: &WorkflowNodeRun,
    second: &WorkflowNodeRun,
) -> TestResult {
    assert_eq!(backend.run.status, WorkflowRunStatus::Succeeded);
    for (attempt, expected) in [(first, "repaired-first"), (second, "repaired-second")] {
        let agent = backend
            .nodes
            .iter()
            .find(|node| node.id == attempt.id)
            .ok_or("missing Agent attempt")?;
        assert_eq!(agent.status, WorkflowNodeStatus::Succeeded);
        assert_eq!(agent.session_id, attempt.session_id);
        assert!(
            agent
                .output
                .as_deref()
                .is_some_and(|output| output.contains(expected))
        );
        let consumers = backend
            .nodes
            .iter()
            .filter(|node| node.node_id == "consumer" && same_position(node, agent))
            .collect::<Vec<_>>();
        assert_eq!(consumers.len(), 1);
        assert_eq!(
            consumers[0].status,
            WorkflowNodeStatus::Succeeded,
            "{:?}",
            consumers[0].error
        );
        assert_eq!(consumers[0].output.as_deref(), Some("consumed"));
    }
    let outputs = backend
        .nodes
        .iter()
        .filter(|node| node.node_id == "output")
        .collect::<Vec<_>>();
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].status, WorkflowNodeStatus::Succeeded);
    let output: Value = serde_json::from_str(
        outputs[0]
            .output
            .as_deref()
            .ok_or("missing workflow output")?,
    )?;
    let expected = match container {
        Container::Foreach => json!(["consumed", "consumed"]),
        Container::While => json!("consumed"),
    };
    assert_eq!(output["result"], expected);
    Ok(())
}

fn failure_then_repair_advances(container: Container) -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let run_id = start_run_graph(&backend, &workspace, container.graph()?)?;
        let first = wait_for_verdict(&backend, &run_id, "failed", |_| true).await?;
        let rejected = backend.workflow_runs().complete_node(approval(&first, /*confirm_initial*/ true)?).await
            .err().ok_or("ordinary confirmation must respect the failed verdict")?;
        assert!(matches!(rejected.public_error(), PublicError::WorkflowNodeIncomplete(params)
            if params.blockers.iter().any(|b| b.kind == WorkflowNodeCompletionBlockerKind::TaskVerdictFailed)));
        assert_blocked(&backend, &first, 1)?;

        let passed = repair(&backend, &first, FIRST_REPAIR).await?;
        backend.workflow_runs().complete_node(approval(&passed, /*confirm_initial*/ false)?).await?;

        let second = wait_for_verdict(&backend, &run_id, "failed", |r| r.id != first.id).await?;
        assert_blocked(&backend, &second, 2)?;
        assert_ne!(first.session_id, second.session_id);
        let (template, carried) = match container {
            Container::Foreach => {
                assert_eq!((first.iteration, second.iteration), (Some(0), Some(1)));
                assert_eq!(first.scope_id, second.scope_id);
                ("item=", "second")
            }
            Container::While => {
                let view = detail(&backend, &run_id)?;
                let scopes = view.scopes.ok_or("missing Loop scopes")?;
                assert!(scopes.iter().any(|s| s.id == first.scope_id && s.round_index == 1
                    && s.status == WorkflowExecutionScopeStatus::Succeeded));
                assert!(scopes.iter().any(|s| s.id == second.scope_id && s.round_index == 2
                    && s.status == WorkflowExecutionScopeStatus::Running));
                ("draft=", "consumed")
            }
        };
        let journal = std::fs::read_to_string(package.join("acp_prompts.jsonl"))?;
        let prompts = journal.lines().map(serde_json::from_str::<Value>).collect::<Result<Vec<_>, _>>()?;
        assert_eq!(prompts.len(), 4);
        assert_eq!(prompts[0]["sessionId"], prompts[1]["sessionId"]);
        assert!(prompts[3]["prompt"].as_str().is_some_and(|prompt| {
            prompt.lines().any(|line| line.starts_with(template) && line.contains(carried))
        }), "the second opening prompt must contain the rendered item or feedback");
        let passed = repair(&backend, &second, SECOND_REPAIR).await?;
        backend.workflow_runs().complete_node(approval(&passed, /*confirm_initial*/ false)?).await?;
        assert_finished(&wait_for_run_end(&backend, &run_id).await?, container, &first, &second)
    })
}

#[test]
fn foreach_interactive_verdict_failure_then_same_session_repair_advances() -> TestResult {
    failure_then_repair_advances(Container::Foreach)
}

#[test]
fn while_interactive_verdict_failure_then_same_session_repair_advances() -> TestResult {
    failure_then_repair_advances(Container::While)
}
