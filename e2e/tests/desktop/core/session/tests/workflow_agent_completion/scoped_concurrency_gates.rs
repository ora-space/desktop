//! Scoped verdict independent-branch progress, force audit, concurrency, and fence gates.

use super::*;
use pretty_assertions::assert_eq;
use std::time::{Duration, Instant};

/// Builds a foreach or while graph with one task-verdict Agent (`agent`), plus optional
/// independent root (`root_side`) and in-scope (`inner_side`) sibling Agents.
fn scoped_graph(
    is_while: bool,
    prompt: &str,
    with_siblings: bool,
) -> Result<Value, Box<dyn std::error::Error>> {
    let mut agent = super::task_verdict::task_graph(prompt, false)?["nodes"][1].clone();
    agent["parentId"] = json!("container");
    agent["data"]["agentConfig"]["schemaVersion"] = json!(8);
    let mut nodes = vec![json!({"id":"start","data":{"kind":"start"}})];
    let mut edges = vec![
        json!({"source":"start","target":"container"}),
        json!({"source":"container","target":"output"}),
    ];
    let sibling_agent = |id: &str, reply: &str, parent: Option<&str>| -> Value {
        let mut node = json!({
            "id": id,
            "data": {
                "kind": "agent",
                "title": id,
                "agentConfig": {
                    "retry": {"enabled": false, "maxRetries": 0, "initialDelaySeconds": 0},
                    "schemaVersion": 4,
                    "executor": {"agentCli": AGENT_CLI, "modelId": "anthropic/claude-sonnet-4"},
                    "prompt": format!("FAKE_REPLY: {reply}"),
                    "interactive": false
                }
            }
        });
        if let Some(owner) = parent {
            node["parentId"] = json!(owner);
            if is_while {
                node["data"]["containerId"] = json!(owner);
            }
        }
        node
    };
    let gate_agent =
        |id: &str, parent: Option<&str>| -> Result<Value, Box<dyn std::error::Error>> {
            let mut node =
                super::task_verdict::task_graph("[fake-fail-verdict]", false)?["nodes"][1].clone();
            node["id"] = json!(id);
            if let Some(owner) = parent {
                node["parentId"] = json!(owner);
                node["data"]["agentConfig"]["schemaVersion"] = json!(8);
                if is_while {
                    node["data"]["containerId"] = json!(owner);
                }
            }
            Ok(node)
        };
    if is_while {
        agent["data"]["containerId"] = json!("container");
        nodes.push(json!({"id":"container","data":{"kind":"loop","loopConfig":{
            "maxIterations":1,"maxIterationsBehavior":"succeed",
            "variables":[{"name":"draft","valueType":"string",
                "initial":{"kind":"constant","value":"seed"},"feedback":["agent","output"]}],
            "until":{"logic":"and","conditions":[{"variableSelector":["agent","output"],
                "operator":"equals","value":"not the fake agent output"}]},
            "outputs":[{"name":"result","variableSelector":["agent","output"]}]
        }}}));
        nodes.push(
            json!({"id":"entry","parentId":"container","data":{"kind":"start","containerId":"container"}}),
        );
        edges.push(json!({"source":"entry","target":"agent"}));
        if with_siblings {
            nodes.push(gate_agent("inner_gate", Some("container"))?);
            nodes.push(sibling_agent("inner_side", "inner-ok", Some("container")));
            edges.push(json!({"source":"entry","target":"inner_gate"}));
            edges.push(json!({"source":"inner_gate","target":"inner_side"}));
        }
    } else {
        nodes.push(
            json!({"id":"container","data":{"kind":"iteration","iterationConfig":{
                "iteratorSelector":["global","items"],"collectSelector":["agent","output"],
                "errorStrategy":"continue","maxIterations":1
            }}}),
        );
        edges.push(json!({"source":"container","target":"agent"}));
        if with_siblings {
            // Foreach advances wave-by-wave (`has_in_flight()` waits before starting a new inner
            // wave), so an in-flight same-item sibling runs alongside `agent` while the root
            // branch is gated behind `root_gate` to prove post-park scheduling.
            nodes.push(sibling_agent("inner_side", "inner-ok", Some("container")));
            edges.push(json!({"source":"container","target":"inner_side"}));
        }
    }
    if with_siblings {
        nodes.push(gate_agent("root_gate", None)?);
        nodes.push(sibling_agent("root_side", "root-ok", None));
        edges.push(json!({"source":"start","target":"root_gate"}));
        edges.push(json!({"source":"root_gate","target":"root_side"}));
    }
    nodes.push(agent);
    nodes.push(json!({"id":"output","data":{"kind":"output"}}));
    let mut doc = json!({"nodes": nodes, "edges": edges});
    if is_while {
        doc["schemaVersion"] = json!(2);
    } else {
        doc["globalVariables"] =
            json!([{"name":"global.items","valueType":"array[string]","value":["first"]}]);
    }
    Ok(doc)
}

/// Polls until a named node is parked in `Pending`, asserting no duplicate visible attempt exists.
async fn wait_parked_node(
    backend: &Backend,
    run_id: &str,
    node_id: &str,
) -> Result<WorkflowNodeRun, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        let detail = backend.workflow_runs().get(GetWorkflowRunRequest {
            run_id: run_id.into(),
        })?;
        let mut attempts = detail
            .nodes
            .into_iter()
            .filter(|row| row.node_id == node_id);
        if let Some(row) = attempts.next() {
            assert!(
                attempts.next().is_none(),
                "duplicate visible scoped Agent attempt for {node_id}"
            );
            if row.status == WorkflowNodeStatus::Pending {
                return Ok(row);
            }
        }
        assert!(
            Instant::now() < deadline,
            "scoped Agent {node_id} did not park: {:?}",
            detail.run.status
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Polls until `agent` is parked in `Pending`, asserting no duplicate visible attempt exists.
async fn wait_parked_agent(
    backend: &Backend,
    run_id: &str,
) -> Result<WorkflowNodeRun, Box<dyn std::error::Error>> {
    wait_parked_node(backend, run_id, "agent").await
}

/// Polls until a named node succeeds within the requested scope and iteration.
async fn wait_node_succeeded(
    backend: &Backend,
    run_id: &str,
    node_id: &str,
    scope_id: Option<&str>,
    iteration: Option<u32>,
) -> Result<WorkflowNodeRun, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        let detail = backend.workflow_runs().get(GetWorkflowRunRequest {
            run_id: run_id.into(),
        })?;
        if let Some(row) = detail.nodes.iter().find(|row| {
            row.node_id == node_id
                && row.status == WorkflowNodeStatus::Succeeded
                && scope_id.is_none_or(|scope| row.scope_id == scope)
                && (scope_id.is_none() || row.iteration == iteration)
        }) {
            return Ok(row.clone());
        }
        assert!(
            Instant::now() < deadline,
            "independent sibling {node_id} did not succeed while agent parked: {:?}, nodes={:?}",
            detail.run.status,
            detail
                .nodes
                .iter()
                .map(|r| (&r.node_id, &r.scope_id, r.iteration, r.status, &r.error))
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Independent root and in-scope siblings finish while the scoped Agent is parked, and forcing
/// that parked attempt writes the full `completion_forced` audit record (V05 + V08).
#[test]
fn scoped_parked_verdict_allows_independent_branches_and_audits_force() -> TestResult {
    current_thread_runtime()?.block_on(async {
        for is_while in [false, true] {
            let setup = DesktopTestSetup::new()?;
            install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
            let backend = open_ready_backend(&setup)?;
            let workspace = seeded_workspace(&setup, &backend)?;
            let run_id = start_run_graph(
                &backend,
                &workspace,
                scoped_graph(is_while, "[fake-fail-verdict]", true)?,
            )?;
            let parked = wait_parked_agent(&backend, &run_id).await?;
            let root_gate = wait_parked_node(&backend, &run_id, "root_gate").await?;
            let inner_gate = if is_while {
                Some(wait_parked_node(&backend, &run_id, "inner_gate").await?)
            } else {
                None
            };
            // Confirm gated independent downstream branches have not started yet while `agent`
            // is parked (root branch in both containers; inner branch in `while`).
            let before_release = backend.workflow_runs().get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })?;
            assert!(
                !before_release
                    .nodes
                    .iter()
                    .any(|row| matches!(row.node_id.as_str(), "root_side" | "output"))
            );
            if is_while {
                assert!(
                    !before_release
                        .nodes
                        .iter()
                        .any(|row| row.node_id == "inner_side")
                );
            }
            // Release gated independent branches while `agent` remains parked; they must be
            // scheduled and finish BEFORE `agent` is forced.
            let mut gates = vec![("root_gate", root_gate.id)];
            if let Some(gate) = inner_gate {
                gates.push(("inner_gate", gate.id));
            }
            for (node_id, node_run_id) in gates {
                backend
                    .workflow_runs()
                    .complete_node(CompleteWorkflowNodeRequest {
                        run_id: run_id.clone(),
                        node_id: node_id.into(),
                        node_run_id: Some(node_run_id),
                        force: true,
                        confirm_initial_turn: None,
                        confirm_agent_completion: None,
                        requester: None,
                    })
                    .await?;
            }
            let root_side = wait_node_succeeded(&backend, &run_id, "root_side", None, None).await?;
            let inner_side = wait_node_succeeded(
                &backend,
                &run_id,
                "inner_side",
                Some(&parked.scope_id),
                parked.iteration,
            )
            .await?;
            assert_eq!(root_side.output.as_deref(), Some("root-ok"));
            assert_eq!(inner_side.output.as_deref(), Some("inner-ok"));
            let while_parked = backend.workflow_runs().get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })?;
            assert_eq!(while_parked.run.status, WorkflowRunStatus::AwaitingInput);
            assert!(
                while_parked
                    .nodes
                    .iter()
                    .any(|row| row.id == parked.id && row.status == WorkflowNodeStatus::Pending)
            );
            assert!(!while_parked.nodes.iter().any(|row| row.node_id == "output"));
            backend
                .workflow_runs()
                .complete_node(CompleteWorkflowNodeRequest {
                    run_id: run_id.clone(),
                    node_id: "agent".into(),
                    node_run_id: Some(parked.id.clone()),
                    force: true,
                    confirm_initial_turn: None,
                    confirm_agent_completion: None,
                    requester: None,
                })
                .await?;
            let finished = wait_for_run_end(&backend, &run_id).await?;
            assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
            let forced = finished
                .nodes
                .iter()
                .find(|row| row.id == parked.id)
                .ok_or("missing forced scoped attempt")?;
            assert_eq!(forced.status, WorkflowNodeStatus::Succeeded);
            assert_eq!(
                payload(forced)["completion_forced"],
                json!({
                    "by": "human",
                    "blockers": [{ "kind": "task_verdict_failed" }],
                    "output_source": "blocked_outcome"
                })
            );
            assert!(
                finished
                    .nodes
                    .iter()
                    .any(|row| row.node_id == "output"
                        && row.status == WorkflowNodeStatus::Succeeded)
            );
        }
        Ok(())
    })
}

/// Concurrent double-retry and concurrent retry-vs-force admit at most one action per parked
/// scoped attempt without duplicating active rows (V09).
#[test]
fn scoped_concurrent_retry_and_force_admit_only_one_action() -> TestResult {
    current_thread_runtime()?.block_on(async {
        for is_while in [false, true] {
            // Sub-case 1: two concurrent retries on the same parked scoped attempt.
            let setup = DesktopTestSetup::new()?;
            install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
            let backend = open_ready_backend(&setup)?;
            let workspace = seeded_workspace(&setup, &backend)?;
            let run_id = start_run_graph(
                &backend,
                &workspace,
                scoped_graph(is_while, "[fake-fail-verdict]", false)?,
            )?;
            let parked = wait_parked_agent(&backend, &run_id).await?;
            let req = |hint: &str| RetryBlockedWorkflowNodeRequest {
                run_id: run_id.clone(),
                node_run_id: parked.id.clone(),
                additional_prompt: Some(hint.to_string()),
            };
            let runs = backend.workflow_runs();
            let (first, second) = tokio::join!(
                runs.retry_blocked_node(req("race-a")),
                runs.retry_blocked_node(req("race-b")),
            );
            assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1);
            let winner = first.or(second)?;
            let next_parked = wait_parked_agent(&backend, &run_id).await?;
            assert_eq!(next_parked.id, winner.node_run_id);
            assert_eq!(
                (next_parked.scope_id.as_str(), next_parked.iteration),
                (parked.scope_id.as_str(), parked.iteration)
            );

            // Sub-case 2: concurrent retry vs force on the newly parked attempt.
            let (retry_res, force_res) = tokio::join!(
                runs.retry_blocked_node(RetryBlockedWorkflowNodeRequest {
                    run_id: run_id.clone(),
                    node_run_id: next_parked.id.clone(),
                    additional_prompt: Some("race-retry".into()),
                }),
                runs.complete_node(CompleteWorkflowNodeRequest {
                    run_id: run_id.clone(),
                    node_id: "agent".into(),
                    node_run_id: Some(next_parked.id.clone()),
                    force: true,
                    confirm_initial_turn: None,
                    confirm_agent_completion: None,
                    requester: None,
                }),
            );
            assert_eq!(
                usize::from(retry_res.is_ok()) + usize::from(force_res.is_ok()),
                1
            );
            if force_res.is_ok() {
                let finished = wait_for_run_end(&backend, &run_id).await?;
                assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
            } else {
                let winner = retry_res?;
                let third_parked = wait_parked_agent(&backend, &run_id).await?;
                assert_eq!(third_parked.id, winner.node_run_id);
            }
        }
        Ok(())
    })
}

/// Active debug fences and archived workflows reject both retry and force on parked scoped
/// attempts without altering run state (V09).
#[test]
fn scoped_debug_fence_and_archived_workflow_reject_retry_and_force() -> TestResult {
    current_thread_runtime()?.block_on(async {
        for is_while in [false, true] {
            let setup = DesktopTestSetup::new()?;
            install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
            let backend = open_ready_backend(&setup)?;
            let workspace = seeded_workspace(&setup, &backend)?;
            let run_id = start_run_graph(
                &backend,
                &workspace,
                scoped_graph(is_while, "[fake-fail-verdict]", false)?,
            )?;
            let workflow_id = backend
                .workflow_runs()
                .get(GetWorkflowRunRequest {
                    run_id: run_id.clone(),
                })?
                .run
                .workflow_id;
            let parked = wait_parked_agent(&backend, &run_id).await?;
            let db_path = setup.backend_paths().app_data_directory.join("ora.sqlite3");

            // Active stopping debug fence blocks both force and retry.
            let preview = backend.workflow_runs().debug_preview(serde_json::from_value(
                json!({
                    "runId": run_id,
                    "nodeRunId": parked.id,
                    "baseRevision": 0,
                    "patch": [{"op":"replace","path":"/agentConfig/failureBlock/criteria","value":"new criteria"}]
                }),
            )?)?;
            {
                let db = rusqlite::Connection::open(&db_path)?;
                db.execute(
                    "INSERT INTO workflow_debug_operations(run_id,request_id,preview_id,state,prior_status) VALUES (?1,'scoped-gate',?2,'stopping',1)",
                    [&run_id, &preview.preview_id],
                )?;
            }
            let force_req = CompleteWorkflowNodeRequest {
                run_id: run_id.clone(),
                node_id: "agent".into(),
                node_run_id: Some(parked.id.clone()),
                force: true,
                confirm_initial_turn: None,
                confirm_agent_completion: None,
                requester: None,
            };
            let retry_req = RetryBlockedWorkflowNodeRequest {
                run_id: run_id.clone(),
                node_run_id: parked.id.clone(),
                additional_prompt: None,
            };
            let Err(force_err) = backend.workflow_runs().complete_node(force_req.clone()).await
            else {
                return Err("force bypassed scoped debug fence".into());
            };
            assert!(
                matches!(
                    force_err.public_error(),
                    PublicError::WorkflowDebugOperationActive(_)
                        | PublicError::WorkflowNodeNotAwaitingInput(_)
                ),
                "{force_err:?}"
            );
            let Err(retry_err) = backend
                .workflow_runs()
                .retry_blocked_node(retry_req.clone())
                .await
            else {
                return Err("retry bypassed scoped debug fence".into());
            };
            assert!(
                matches!(
                    retry_err.public_error(),
                    PublicError::WorkflowDebugOperationActive(_)
                ),
                "{retry_err:?}"
            );
            {
                let db = rusqlite::Connection::open(&db_path)?;
                db.execute(
                    "DELETE FROM workflow_debug_operations WHERE request_id='scoped-gate'",
                    [],
                )?;
                db.execute(
                    "DELETE FROM workflow_debug_previews WHERE id=?1",
                    [&preview.preview_id],
                )?;
            }

            // Deleting a workflow with a live parked scoped run is rejected; and if the workflow
            // is marked deleted (archived) in storage, both retry and force are rejected too.
            let Err(delete_err) = backend.workflows().delete(DeleteWorkflowRequest {
                workflow_id: workflow_id.clone(),
            }) else {
                return Err("delete succeeded while scoped run was parked".into());
            };
            assert!(
                matches!(delete_err.public_error(), PublicError::WorkflowActiveRuns(_)),
                "{delete_err:?}"
            );
            {
                let db = rusqlite::Connection::open(&db_path)?;
                db.execute(
                    "UPDATE workflows SET is_deleted = 1 WHERE id = ?1",
                    [&workflow_id],
                )?;
            }
            let before_archive_ops = backend.workflow_runs().get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })?;
            assert!(before_archive_ops.workflow_deleted);
            assert!(
                backend
                    .workflow_runs()
                    .retry_blocked_node(retry_req)
                    .await
                    .is_err()
            );
            assert!(
                backend
                    .workflow_runs()
                    .complete_node(force_req)
                    .await
                    .is_err()
            );
            let after_archive_ops = backend
                .workflow_runs()
                .get(GetWorkflowRunRequest { run_id })?;
            assert_eq!(after_archive_ops, before_archive_ops);
        }
        Ok(())
    })
}
