//! Interactive-node completion through the production Backend.
//!
//! These cases drive the user-visible contract end to end: an interactive node parks, the host
//! restarts, a human turn that never settles blocks the completion, continuing the step works on
//! both provider reattachment paths, and an explicit completion advances the run. The second case
//! pins the other half of ADR D6: no message text — including "继续" — advances a node on its own.
//! The last case stops the workflow's own opening turn, which must still park as waiting for the
//! user instead of as an abnormal end.

use super::{
    current_thread_runtime, drain_load, drain_prompt, install_fake_opencode_plugin,
    open_ready_backend, seed_workspace,
};
use crate::setup::DesktopTestSetup;
use agent_client_protocol_schema::v1::{ContentBlock, SessionUpdate, StopReason, TextContent};
use ora_backend::{Backend, BackendError};
use ora_contracts::*;
use ora_history::{HistoryRecord, read_session_history};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Deadline for one interactive round trip; the fake agent and the real backend are local.
const RUN_DEADLINE: Duration = Duration::from_secs(20);
const POLL_INTERVAL: Duration = Duration::from_millis(20);
/// Marker file that makes the fake agent refuse `session/load`, as a lost provider session would.
const LOAD_REFUSAL_MARKER: &str = "refuse_session_load";
/// Prompt marker that keeps the fake agent's turn open until the host cancels it.
const HOLD_FOR_CANCEL: &str = "[hold-for-cancel]";
const AGENT_CLI: &str = "official/ora-space.opencode";

/// A graph whose only agent node awaits human input: start → agent → output.
///
/// `prompt` is the workflow's own opening turn; a case that needs to stop it in flight asks for the
/// fake agent's hold marker.
pub(super) fn interactive_graph(prompt: &str) -> Value {
    json!({
        "nodes": [
            {"id": "start", "data": {"kind": "start"}},
            {"id": "agent", "data": {"kind": "agent", "title": "Review", "agentConfig": {
                "retry": {"enabled": false, "maxRetries": 0, "initialDelaySeconds": 0},
                "executor": {"agentCli": AGENT_CLI, "modelId": "anthropic/claude-sonnet-4"},
                "prompt": prompt,
                "interactive": true
            }}},
            {"id": "output", "data": {"kind": "output", "title": "Deliver"}}
        ],
        "edges": [
            {"source": "start", "target": "agent"},
            {"source": "agent", "target": "output"}
        ]
    })
}

/// Publishes the interactive graph and starts one run against it.
pub(super) fn start_interactive_run(
    backend: &Backend,
    workspace_id: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    start_interactive_run_with_prompt(backend, workspace_id, "review the plan")
}

/// Starts one run against the graph whose opening prompt is `prompt`.
fn start_interactive_run_with_prompt(
    backend: &Backend,
    workspace_id: &str,
    prompt: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    start_interactive_graph(backend, workspace_id, interactive_graph(prompt))
}

/// Publishes an interactive graph and creates a run from its frozen snapshot.
pub(super) fn start_interactive_graph(
    backend: &Backend,
    workspace_id: &str,
    graph: Value,
) -> Result<String, Box<dyn std::error::Error>> {
    let workflow = backend
        .workflows()
        .create(CreateWorkflowRequest {
            name: "Interactive".to_string(),
            graph: Some(graph.to_string()),
            source_workflow_id: None,
        })?
        .workflow;
    backend.workflows().publish(PublishWorkflowRequest {
        workflow_id: workflow.id.clone(),
        version: Some("v1".to_string()),
    })?;
    let run = backend
        .workflow_runs()
        .create(CreateWorkflowRunRequest {
            allow_agent_switch: None,
            preferred_agent: None,
            inject_last_failure: None,
            workspace_id: workspace_id.to_string(),
            workflow_id: workflow.id,
            locale: WorkflowRunLocale::EnUs,
            snapshot_id: None,
            kickoff_input: None,
            name: None,
        })?
        .run;
    backend
        .workflow_runs()
        .update_input(UpdateWorkflowRunInputRequest {
            run_id: run.id.clone(),
            input: None,
            variables: Default::default(),
        })?;
    backend.workflow_runs().start(StartWorkflowRunRequest {
        run_id: run.id.clone(),
    })?;
    Ok(run.id)
}

/// Reads one node row from the run projection.
fn node_of(backend: &Backend, run_id: &str, node_id: &str) -> Option<WorkflowNodeRun> {
    backend
        .workflow_runs()
        .get(GetWorkflowRunRequest {
            run_id: run_id.to_string(),
        })
        .ok()
        .and_then(|detail| {
            detail
                .nodes
                .into_iter()
                .find(|node| node.node_id == node_id)
        })
}

/// Polls the projection until the node row satisfies `ready`, yielding to the backend's tasks.
pub(super) async fn wait_for_node(
    backend: &Backend,
    run_id: &str,
    node_id: &str,
    mut ready: impl FnMut(&WorkflowNodeRun) -> bool,
) -> Result<WorkflowNodeRun, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + RUN_DEADLINE;
    loop {
        if let Some(node) = node_of(backend, run_id, node_id)
            && ready(&node)
        {
            return Ok(node);
        }
        let observed = node_of(backend, run_id, node_id);
        let status = observed
            .as_ref()
            .map(|node| format!("{:?}", node.status))
            .unwrap_or_else(|| "missing".to_string());
        let error = observed.and_then(|node| node.error);
        assert!(
            Instant::now() < deadline,
            "node `{node_id}` did not reach the expected state within {RUN_DEADLINE:?} (status {status}, error {error:?})",
        );
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Polls the projection until the run reaches a terminal status.
pub(super) async fn wait_for_run_end(
    backend: &Backend,
    run_id: &str,
) -> Result<GetWorkflowRunResponse, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + RUN_DEADLINE;
    loop {
        let detail = backend.workflow_runs().get(GetWorkflowRunRequest {
            run_id: run_id.to_string(),
        })?;
        if matches!(
            detail.run.status,
            WorkflowRunStatus::Succeeded | WorkflowRunStatus::Failed
        ) {
            return Ok(detail);
        }
        assert!(
            Instant::now() < deadline,
            "run did not settle within {RUN_DEADLINE:?}: {:?}",
            detail.run.status
        );
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Parses the parked node's completion blockers through their public contract type.
pub(super) fn completion_blockers(node: &WorkflowNodeRun) -> Vec<WorkflowNodeCompletionBlocker> {
    let payload: Value =
        serde_json::from_str(node.payload.as_deref().unwrap_or("{}")).unwrap_or(Value::Null);
    serde_json::from_value(payload["completion"]["blockers"].clone()).unwrap_or_default()
}

/// Reads the parked node's `payload.completion` snapshot as the raw JSON the projection parses.
pub(super) fn completion_snapshot(node: &WorkflowNodeRun) -> Value {
    let payload: Value =
        serde_json::from_str(node.payload.as_deref().unwrap_or("{}")).unwrap_or(Value::Null);
    payload["completion"].clone()
}

/// Sends one human turn on a session and drains it to its stop.
pub(super) async fn say(backend: &Backend, session_id: &str, text: &str) -> TestResult {
    drain_prompt(backend.sessions().prompt(PromptSessionRequest {
        queued: false,
        managed_intent_id: None,
        session_id: session_id.to_string(),
        prompt: vec![ContentBlock::Text(TextContent::new(text.to_string()))],
        message_id: None,
        record_prompt: None,
        selected_skills: Vec::new(),
        model: None,
    }))
    .await
}

/// Requests a manual completion with the explicit approvals the case is testing.
async fn complete_with(
    backend: &Backend,
    run_id: &str,
    confirm_initial_turn: Option<bool>,
    force: bool,
) -> Result<(), BackendError> {
    backend
        .workflow_runs()
        .complete_node(CompleteWorkflowNodeRequest {
            node_run_id: None,
            run_id: run_id.to_string(),
            node_id: "agent".to_string(),
            force,
            confirm_initial_turn,
            confirm_agent_completion: None,
            requester: Some(NodeCompletionRequester::Human),
        })
        .await
        .map(|_response| ())
}

/// Requests the plain manual completion of the interactive node.
pub(super) async fn complete(backend: &Backend, run_id: &str) -> Result<(), BackendError> {
    complete_with(backend, run_id, None, false).await
}

/// Confirms the workflow's opening turn as a normal completion.
async fn confirm_opening_turn(backend: &Backend, run_id: &str) -> Result<(), BackendError> {
    complete_with(backend, run_id, Some(true), false).await
}

/// Runs one host-restart scenario, optionally with the provider refusing `session/load`.
async fn restart_scenario(refuse_load: bool) -> TestResult {
    let setup = DesktopTestSetup::new()?;
    let package_root: PathBuf =
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
    let (run_id, session_id) = {
        let backend = open_ready_backend(&setup)?;
        let workspace_id = seed_workspace(&setup, &backend)?;
        let run_id = start_interactive_run(&backend, &workspace_id)?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        // The first park owns its own snapshot and stays unconfirmed: the agent may have ended its
        // opening reply with a question. Assert it before any human turn starts: that turn's
        // cleanup rewrites `payload.completion`, which would hide a wrong first snapshot forever.
        let first = completion_snapshot(&parked);
        assert_eq!(
            first["stopReason"],
            json!("end_turn"),
            "the settled first turn parks as end_turn"
        );
        assert_eq!(first["provisional"], json!(false));
        assert_eq!(
            completion_blockers(&parked)
                .into_iter()
                .map(|blocker| blocker.kind)
                .collect::<Vec<_>>(),
            vec![WorkflowNodeCompletionBlockerKind::TurnUnconfirmed],
            "the opening turn parks unconfirmed instead of ready"
        );
        assert!(
            first["turnKey"]["userSeq"]
                .as_u64()
                .zip(first["turnKey"]["endedSeq"].as_u64())
                .is_some_and(|(user_seq, ended_seq)| user_seq < ended_seq),
            "the snapshot names the settled turn"
        );
        assert!(
            first["outputDigest"]
                .as_str()
                .is_some_and(|digest| digest.starts_with("sha256:")),
            "the snapshot pins the output digest"
        );
        assert_eq!(
            first["parkKind"],
            json!("awaiting_user"),
            "the opening park waits for the user instead of reading as abnormal"
        );
        assert_eq!(first["turnOrigin"], json!("workflow"));
        assert_eq!(
            first["stopCause"],
            json!(null),
            "a settled opening turn has no abnormal stop cause"
        );
        // The opening turn cannot complete without the human's explicit confirmation.
        let rejected = complete(&backend, &run_id)
            .await
            .err()
            .ok_or("an unconfirmed opening turn cannot complete")?;
        assert_eq!(
            rejected.public_error(),
            &PublicError::WorkflowNodeIncomplete(WorkflowNodeIncompleteParams {
                node_id: "agent".to_string(),
                blockers: vec![WorkflowNodeCompletionBlocker {
                    kind: WorkflowNodeCompletionBlockerKind::TurnUnconfirmed,
                    message: None,
                    params: None,
                }],
            })
        );
        let session_id = parked.session_id.ok_or("the node owns a session")?;
        (run_id, session_id)
    };

    // A fresh Backend over the same data directory is what a restart leaves behind: the node row
    // and its session survive, every actor and provider session does not.
    if refuse_load {
        std::fs::write(package_root.join(LOAD_REFUSAL_MARKER), "")?;
    }
    let backend = open_ready_backend(&setup)?;
    drain_load(backend.sessions().load(LoadSessionRequest {
        session_id: session_id.clone(),
    }))
    .await?;

    // A human turn the user stops never settles as a usable output.
    let mut stream = backend
        .sessions()
        .prompt(PromptSessionRequest {
            queued: false,
            managed_intent_id: None,
            session_id: session_id.clone(),
            prompt: vec![ContentBlock::Text(TextContent::new(format!(
                "carry on {HOLD_FOR_CANCEL}"
            )))],
            message_id: None,
            record_prompt: None,
            selected_skills: Vec::new(),
            model: None,
        })
        .await?;
    wait_for_node(&backend, &run_id, "agent", |node| {
        node.status == WorkflowNodeStatus::Running
    })
    .await?;
    backend
        .sessions()
        .cancel_prompt(CancelSessionPromptRequest {
            session_id: session_id.clone(),
            node_run_id: None,
            turn_id: None,
        })?;
    while let Some(event) = stream.recv().await {
        event?;
    }
    // The node returns to `Pending` from the stream's cleanup, which runs when the stream is
    // dropped, so the drop is part of the user action rather than an afterthought.
    drop(stream);

    let stopped = wait_for_node(&backend, &run_id, "agent", |node| {
        node.status == WorkflowNodeStatus::Pending && !completion_blockers(node).is_empty()
    })
    .await?;
    assert_eq!(
        completion_blockers(&stopped)
            .into_iter()
            .map(|blocker| blocker.kind)
            .collect::<Vec<_>>(),
        vec![WorkflowNodeCompletionBlockerKind::TurnStopped],
        "a cancelled turn parks as turn_stopped"
    );
    let stopped_snapshot = completion_snapshot(&stopped);
    assert_eq!(
        stopped_snapshot["stopCause"],
        json!("user_stopped"),
        "the cancel endpoint's own stop is recorded as the park's cause"
    );
    assert_eq!(
        stopped_snapshot["parkKind"],
        json!("awaiting_user"),
        "a user stop waits for participation instead of reading as an abnormal end"
    );

    // Completing it must be refused with the blocker, not advance the run.
    let rejected = complete(&backend, &run_id)
        .await
        .err()
        .ok_or("a stopped turn cannot complete without force")?;
    assert_eq!(
        rejected.public_error(),
        &PublicError::WorkflowNodeIncomplete(WorkflowNodeIncompleteParams {
            node_id: "agent".to_string(),
            blockers: vec![WorkflowNodeCompletionBlocker {
                kind: WorkflowNodeCompletionBlockerKind::TurnStopped,
                message: None,
                params: None,
            }],
        })
    );
    assert_eq!(
        backend
            .workflow_runs()
            .get(GetWorkflowRunRequest {
                run_id: run_id.clone()
            })?
            .run
            .status,
        WorkflowRunStatus::AwaitingInput,
        "a refused completion leaves the run waiting for the human"
    );

    // Continuing the step is an ordinary human turn, and it carries the step boundary.
    say(&backend, &session_id, "keep the review in scope").await?;
    wait_for_node(&backend, &run_id, "agent", |node| {
        node.status == WorkflowNodeStatus::Pending && completion_blockers(node).is_empty()
    })
    .await?;
    let prompts = std::fs::read_to_string(package_root.join("acp_prompts.jsonl"))?;
    assert!(
        prompts.contains("<workflow_step_boundary>"),
        "every human turn carries the frozen step boundary"
    );

    complete(&backend, &run_id).await?;

    let finished = wait_for_run_end(&backend, &run_id).await?;
    assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
    assert_eq!(
        finished
            .nodes
            .iter()
            .filter(|node| node.node_id == "output")
            .map(|node| node.status)
            .collect::<Vec<_>>(),
        vec![WorkflowNodeStatus::Succeeded],
        "the explicitly completed node advances the run to the next step"
    );
    Ok(())
}

/// A stopped human turn blocks completion, survives a restart, and continues on either attach path.
///
/// The two iterations cover ADR D8: `session/load` succeeding and the agent refusing it, which the
/// runtime answers by rebuilding the provider session for the next turn.
#[test]
fn a_stopped_step_blocks_completion_and_continues_after_a_restart() -> TestResult {
    current_thread_runtime()?.block_on(async {
        restart_scenario(/*refuse_load*/ false).await?;
        restart_scenario(/*refuse_load*/ true).await
    })
}

/// A load can succeed against a provider session that is actually gone; the first prompt then
/// explicitly reports an unknown session before producing output, so the runtime rebuilds and retries it once.
#[test]
fn a_stale_loaded_session_rebuilds_and_retries_the_first_prompt() -> TestResult {
    verify_first_loaded_prompt_rebuild("[unknown-once] carry on")
}

/// An explicitly closed provider session also permits one rebuild and resend after a successful load.
#[test]
fn a_closed_loaded_session_rebuilds_and_retries_the_first_prompt() -> TestResult {
    verify_first_loaded_prompt_rebuild("[closed-once] carry on")
}

/// Checks the physical ACP requests, workflow completion and history for a first-prompt rejection.
fn verify_first_loaded_prompt_rebuild(follow_up: &str) -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package_root: PathBuf =
            install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let (run_id, session_id) = {
            let backend = open_ready_backend(&setup)?;
            let workspace_id = seed_workspace(&setup, &backend)?;
            let mut graph = interactive_graph("review the plan");
            graph["nodes"][1]["data"]["agentConfig"]["retry"]=serde_json::json!({"enabled":true,"maxRetries":1,"initialDelaySeconds":0});
            let run_id=start_interactive_graph(&backend,&workspace_id,graph)?;
            let parked = wait_for_node(&backend, &run_id, "agent", |node| {
                node.status == WorkflowNodeStatus::Pending
            })
            .await?;
            (run_id, parked.session_id.ok_or("the node owns a session")?)
        };

        let backend = open_ready_backend(&setup)?;
        drain_load(backend.sessions().load(LoadSessionRequest {
            session_id: session_id.clone(),
        }))
        .await?;

        let mut stream = backend
            .sessions()
            .prompt(PromptSessionRequest {
                message_id: None,
                queued: false,
                managed_intent_id: None,
                session_id: session_id.clone(),
                prompt: vec![ContentBlock::Text(TextContent::new(follow_up))],
                record_prompt: None,
                selected_skills: Vec::new(),
                model: None,
            })
            .await?;
        let mut config_option_updates = 0;
        let mut stop_reasons = Vec::new();
        while let Some(event) = stream.recv().await {
            match event? {
                PromptSessionEvent::SessionUpdate {
                    update: SessionUpdate::ConfigOptionUpdate(_),
                    ..
                } => config_option_updates += 1,
                PromptSessionEvent::Completed { stop_reason, .. } => stop_reasons.push(stop_reason),
                _ => {}
            }
        }
        drop(stream);
        assert_eq!(stop_reasons, [StopReason::EndTurn]);
        assert!(
            config_option_updates >= 2,
            "the load and the rebuilt session both publish config setup to the waiting prompt (got {config_option_updates})"
        );
        wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending && completion_blockers(node).is_empty()
        })
        .await?;

        let sessions_root = setup.backend_paths().app_data_directory.join("sessions");
        let history = read_session_history(&sessions_root, &session_id)?;
        let user_messages = history
            .lines
            .iter()
            .filter(|line| match &line.record {
                HistoryRecord::Update { update, .. } => {
                    matches!(update.as_ref(), SessionUpdate::UserMessageChunk(_))
                        && serde_json::to_string(update)
                            .is_ok_and(|record| record.contains(follow_up))
                }
                _ => false,
            })
            .count();
        assert_eq!(
            user_messages, 1,
            "the retry must not record the same human prompt twice"
        );

        let calls = std::fs::read_to_string(package_root.join("acp_calls.txt"))?;
        // The fake records prompt calls before session validation, including rejected requests.
        let lifecycle_calls: Vec<_> = calls
            .lines()
            .filter_map(|line| line.split_once(' '))
            .filter(|(method, _)| matches!(*method, "session/new" | "session/load" | "session/prompt"))
            .collect();
        let [("session/new", original), ("session/prompt", opening), ("session/load", loaded), ("session/prompt", rejected), ("session/new", rebuilt), ("session/prompt", resent)] =
            lifecycle_calls.as_slice()
        else {
            panic!("expected one opening prompt, one rejected prompt and one resend: {calls}");
        };
        assert_eq!([opening, loaded, rejected], [original; 3]);
        assert_ne!(rebuilt, original, "the replacement needs a new provider ID");
        assert_eq!(resent, rebuilt);

        let prompts = std::fs::read_to_string(package_root.join("acp_prompts.jsonl"))?;
        let prompt_records: Vec<Value> = prompts
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        let [_, rejected_prompt, resent_prompt] = prompt_records.as_slice() else {
            panic!("expected one opening prompt and two follow-up payloads: {prompts}");
        };
        for (record, provider_id) in [(rejected_prompt, rejected), (resent_prompt, resent)] {
            assert_eq!(record["sessionId"].as_str(), Some(*provider_id));
            assert!(
                record["prompt"]
                    .as_str()
                    .is_some_and(|prompt| prompt.ends_with(follow_up)),
                "expected the same follow-up in both ACP requests: {record}"
            );
        }
        // A stale-`session/load` retry rebuild is a same-agent rebuild: the handoff still carries
        // the pre-restart transcript, but its preamble only states that the provider session was
        // rebuilt and must not claim that a different coding agent handled the conversation
        // (specs `decisions/desktop/core/agent/session/20261211-record-rebuilt-binding-in-history.md` D3).
        assert!(
            prompts.contains("<ora_session_handoff>")
                && prompts.contains("Fake agent received: review the plan"),
            "the retry carries the transcript of the pre-restart conversation: {prompts}"
        );
        assert!(
            prompts.contains("The current provider session was rebuilt."),
            "the retry preamble positively states the provider session was rebuilt: {prompts}"
        );
        assert!(
            !prompts.contains("previously handled by a different coding agent"),
            "a same-agent rebuild must not claim a different coding agent handled the conversation: {prompts}"
        );
        Ok(())
    })
}

/// Failure after load does not authorize a second send of a workflow message.
#[test]
fn a_stale_loaded_workflow_session_records_one_failed_input() -> TestResult {
    verify_rejected_rebuild(false, 1, "")
}

#[test]
fn a_stale_loaded_workflow_with_zero_retry_budget_does_not_rebuild() -> TestResult {
    verify_rejected_rebuild(true, 0, "")
}

/// Visible output, tool activity and permission traffic independently block replay.
#[test]
fn a_stale_loaded_workflow_with_activity_does_not_rebuild() -> TestResult {
    for activity in ["[restore-text]", "[restore-tool]", "[restore-permission]"] {
        verify_rejected_rebuild(true, 1, activity)?;
    }
    Ok(())
}

#[test]
fn a_failed_automatic_rebuild_keeps_the_model_for_the_next_manual_input() -> TestResult {
    verify_rejected_rebuild(true, 1, "")
}

/// Verify the provider's original error as well as the replay boundary.
fn verify_rejected_rebuild(enabled: bool, max_retries: u32, activity: &str) -> TestResult {
    let attempts_rebuild = enabled && max_retries > 0 && activity.is_empty();
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package_root: PathBuf =
            install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let (run_id, session_id) = {
            let backend = open_ready_backend(&setup)?;
            let workspace_id = seed_workspace(&setup, &backend)?;
            let mut graph = interactive_graph("review the plan");
            graph["nodes"][1]["data"]["agentConfig"]["retry"] =
                serde_json::json!({"enabled":enabled,"maxRetries":max_retries,"initialDelaySeconds":0});
            let run_id = start_interactive_graph(&backend, &workspace_id, graph)?;
            let parked = wait_for_node(&backend, &run_id, "agent", |node| {
                node.status == WorkflowNodeStatus::Pending
            })
            .await?;
            (run_id, parked.session_id.ok_or("the node owns a session")?)
        };

        let backend = open_ready_backend(&setup)?;
        drain_load(backend.sessions().load(LoadSessionRequest {
            session_id: session_id.clone(),
        }))
        .await?;

        let mut stream = backend
            .sessions()
            .prompt(PromptSessionRequest {
                message_id: None,
                queued: false,
                managed_intent_id: None,
                session_id: session_id.clone(),
                prompt: vec![ContentBlock::Text(TextContent::new(if attempts_rebuild {
                    "[unknown-once] carry on [reject-rebuild]".to_owned()
                } else {
                    format!("[unknown-once] carry on {activity}")
                }))],
                record_prompt: None,
                selected_skills: Vec::new(),
                model: Some("openai/gpt-5".to_owned()),
            })
            .await?;
        let errors = tokio::time::timeout(RUN_DEADLINE, async {
            let mut errors = Vec::new();
            while let Some(event) = stream.recv().await {
                match (activity, event) {
                    (_, Err(error)) => errors.push(format!("{error:?}")),
                    ("[restore-text]", Ok(PromptSessionEvent::SessionUpdate {
                        update: SessionUpdate::AgentMessageChunk(_), ..
                    }))
                    | ("[restore-tool]", Ok(PromptSessionEvent::SessionUpdate {
                        update: SessionUpdate::ToolCall(_), ..
                    })) => std::fs::write(package_root.join("restore_activity_seen"), "")?,
                    (_, Ok(PromptSessionEvent::Retrying { .. } | PromptSessionEvent::Completed { .. })) => {
                        panic!("the first loaded prompt should surface the provider error: {activity}");
                    }
                    _ => {}
                }
            }
            Ok::<_, std::io::Error>(errors)
        }).await??;
        drop(stream);
        assert_eq!(errors.len(), 1, "{activity}: {errors:?}");
        assert!(errors[0].contains("unknown session"), "{activity}: {errors:?}");
        if activity == "[restore-permission]" {
            assert!(package_root.join("restore_permission_answered").exists());
        } else if !activity.is_empty() {
            assert!(package_root.join("restore_activity_seen").exists());
        }
        wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        let sessions_root = setup.backend_paths().app_data_directory.join("sessions");
        let history = read_session_history(&sessions_root, &session_id)?;
        let user_messages = history
            .lines
            .iter()
            .filter(|line| match &line.record {
                HistoryRecord::Update { update, .. } => {
                    matches!(update.as_ref(), SessionUpdate::UserMessageChunk(_))
                        && serde_json::to_string(update)
                            .is_ok_and(|record| record.contains("carry on"))
                }
                _ => false,
            })
            .count();
        assert_eq!(
            user_messages, 1,
            "the retry must not record the same human prompt twice"
        );

        let calls = std::fs::read_to_string(package_root.join("acp_calls.txt"))?;
        assert_eq!(
            calls.matches("session/new").count(),
            1 + usize::from(attempts_rebuild)
        );
        assert_eq!(calls.matches("session/load ").count(), 1, "{calls}");
        assert_eq!(calls.matches("session/prompt ").count(), 2, "{calls}");
        let prompts = std::fs::read_to_string(package_root.join("acp_prompts.jsonl"))?;
        assert_eq!(prompts.matches("[unknown-once]").count(), 1);
        // If the replacement refuses the previous model, do not run the new
        // instruction against its default. A later manual input can try again.
        let reject = package_root.join("reject_model_selection");
        std::fs::write(&reject, "")?;
        std::fs::write(package_root.join("refuse_session_load"), "")?;
        assert!(
            say(&backend, &session_id, "blocked [observe-model]")
                .await
                .is_err()
        );
        assert!(!package_root.join("observed-model.txt").exists());
        std::fs::remove_file(reject)?;
        say(
            &backend,
            &session_id,
            "new user instruction [observe-model]",
        )
        .await?;
        assert_eq!(
            std::fs::read_to_string(package_root.join("observed-model.txt"))?,
            "openai/gpt-5",
            "the next manual prompt should retain the model of the invalidated session"
        );
        let calls = std::fs::read_to_string(package_root.join("acp_calls.txt"))?;
        assert_eq!(
            calls.matches("session/new").count(),
            3 + usize::from(attempts_rebuild),
            "{calls}"
        );
        assert_eq!(calls.matches("session/load").count(), 1, "{calls}");
        assert_eq!(
            calls.matches("session/prompt").count(),
            3,
            "one opening, one rejection and one manual follow-up"
        );
        Ok(())
    })
}

/// Return the original error without a rebuild.
#[test]
fn a_stale_loaded_workflow_returns_the_original_error() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package_root: PathBuf =
            install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let session_id = {
            let backend = open_ready_backend(&setup)?;
            let workspace_id = seed_workspace(&setup, &backend)?;
            let mut graph = interactive_graph("review the plan");
            graph["nodes"][1]["data"]["agentConfig"]["retry"] =
                serde_json::json!({"enabled":true,"maxRetries":1,"initialDelaySeconds":0});
            let run_id = start_interactive_graph(&backend, &workspace_id, graph)?;
            let parked = wait_for_node(&backend, &run_id, "agent", |node| {
                node.status == WorkflowNodeStatus::Pending
            })
            .await?;
            parked.session_id.ok_or("the node owns a session")?
        };

        let backend = open_ready_backend(&setup)?;
        drain_load(backend.sessions().load(LoadSessionRequest {
            session_id: session_id.clone(),
        }))
        .await?;

        let mut stream = backend
            .sessions()
            .prompt(PromptSessionRequest {
                queued: false,
                managed_intent_id: None,
                session_id: session_id.clone(),
                prompt: vec![ContentBlock::Text(TextContent::new(
                    "[fail-times:2] carry on",
                ))],
                message_id: None,
                record_prompt: None,
                selected_skills: Vec::new(),
                model: None,
            })
            .await?;
        let mut prompt_error = None;
        while let Some(event) = stream.recv().await {
            if let Err(error) = event {
                prompt_error = Some(error.to_string());
            }
        }
        let prompt_error = prompt_error.ok_or("the retry must surface an error")?;
        assert!(
            prompt_error.contains("agent protocol operation failed"),
            "the retry surfaces an agent protocol error: {prompt_error}"
        );
        let failures = std::fs::read_to_string(package_root.join("prompt_failures.txt"))?;
        assert_eq!(
            failures.matches("[fail-times:2]").count(),
            1,
            "only the initial prompt may fail: {failures}"
        );

        let report = std::fs::read_to_string(package_root.join("acp_prompts.jsonl"))?;
        assert_eq!(report.matches("[fail-times:2]").count(), 1);
        let calls = std::fs::read_to_string(package_root.join("acp_calls.txt"))?;
        assert_eq!(calls.matches("session/load").count(), 1);
        assert_eq!(
            calls
                .lines()
                .filter(|line| line.starts_with("session/prompt "))
                .count(),
            2,
            "expected one opening prompt and one follow-up: {calls}"
        );
        assert_eq!(
            calls.matches("session/new").count(),
            1,
            "the workflow must not rebuild after an ambiguous failure: {calls}"
        );
        Ok(())
    })
}

/// A follower sees the original failed turn settle without output.
#[test]
fn a_load_follower_observes_one_failed_turn_without_replay() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package_root = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let (_run_id, session_id) = {
            let backend = open_ready_backend(&setup)?;
            let workspace_id = seed_workspace(&setup, &backend)?;
            let run_id = start_interactive_run(&backend, &workspace_id)?;
            let parked = wait_for_node(&backend, &run_id, "agent", |node| {
                node.status == WorkflowNodeStatus::Pending
            })
            .await?;
            (run_id, parked.session_id.ok_or("the node owns a session")?)
        };

        let backend = open_ready_backend(&setup)?;
        let mut stream = backend
            .sessions()
            .prompt(PromptSessionRequest {
                queued: false,
                managed_intent_id: None,
                session_id: session_id.clone(),
                prompt: vec![ContentBlock::Text(TextContent::new(
                    "[fail-times:1] [fail-delay-ms:300] carry on",
                ))],
                message_id: None,
                record_prompt: None,
                selected_skills: Vec::new(),
                model: None,
            })
            .await?;
        // Give the first attempt time to send its prompt, then attach a follower while it is held.
        tokio::time::sleep(Duration::from_millis(80)).await;
        let mut follower = backend
            .sessions()
            .load(LoadSessionRequest {
                session_id: session_id.clone(),
            })
            .await?;
        let mut live_stop_reasons = Vec::new();
        let mut live_updates = 0;
        let mut completed = 0;
        while let Some(event) = follower.recv().await {
            match event? {
                LoadSessionEvent::TurnEnded {
                    stop_reason,
                    recorded_at: None,
                    seq: None,
                } => live_stop_reasons.push(stop_reason),
                LoadSessionEvent::SessionUpdate {
                    recorded_at: None, ..
                } => live_updates += 1,
                LoadSessionEvent::Completed => completed += 1,
                _ => {}
            }
        }
        let mut failed = false;
        while let Some(event) = stream.recv().await {
            failed |= event.is_err();
        }
        assert!(failed);
        assert_eq!(
            (live_stop_reasons, completed),
            (vec![StopReason::Cancelled], 1)
        );
        assert_eq!(
            live_updates, 1,
            "the follower sees setup but no repeated response"
        );
        let calls = std::fs::read_to_string(package_root.join("acp_calls.txt"))?;
        assert_eq!(calls.matches("session/new").count(), 1);
        Ok(())
    })
}

/// A plain conversation saying "继续" advances nothing: only an explicit completion moves a node.
#[test]
fn a_plain_conversation_saying_continue_does_not_advance_a_node() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace_id = seed_workspace(&setup, &backend)?;
        let run_id = start_interactive_run(&backend, &workspace_id)?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        let node_session = parked.session_id.ok_or("bound session")?;

        // An ordinary session is not bound to a workflow node, so its turn coordinates nothing.
        let plain = backend
            .sessions()
            .start(StartSessionRequest {
                workspace_id: workspace_id.clone(),
                agent_ref: AGENT_CLI.to_string(),
                model: None,
            })
            .await?;
        assert_ne!(plain.session.id, node_session);
        say(&backend, &plain.session.id, "继续").await?;

        let unchanged = backend.workflow_runs().get(GetWorkflowRunRequest {
            run_id: run_id.clone(),
        })?;
        assert_eq!(unchanged.run.status, WorkflowRunStatus::AwaitingInput);
        let agent = unchanged
            .nodes
            .iter()
            .find(|node| node.node_id == "agent")
            .ok_or("agent node")?;
        assert_eq!(agent.status, WorkflowNodeStatus::Pending);
        assert!(
            unchanged.nodes.iter().all(|node| node.node_id != "output"),
            "no later node runs from a message alone"
        );

        // The same text said in the node's own session is a human turn, not an advancement.
        say(&backend, &node_session, "继续").await?;
        wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        let after = backend.workflow_runs().get(GetWorkflowRunRequest {
            run_id: run_id.clone(),
        })?;
        assert_eq!(after.run.status, WorkflowRunStatus::AwaitingInput);
        assert!(
            after.nodes.iter().all(|node| node.node_id != "output"),
            "a human turn in the node's session still needs the explicit completion"
        );
        Ok(())
    })
}

/// Cancellation spends the only chance to rebuild after a successful load.
#[test]
fn a_cancelled_first_loaded_prompt_consumes_the_rebuild_retry() -> TestResult {
    verify_later_loaded_prompt_failure(FirstLoadedTurn::Stopped(StopReason::Cancelled))
}

/// Normal completion also spends the only chance to rebuild after a successful load.
#[test]
fn a_completed_first_loaded_prompt_consumes_the_rebuild_retry() -> TestResult {
    verify_later_loaded_prompt_failure(FirstLoadedTurn::Stopped(StopReason::EndTurn))
}

/// A generic provider error spends the load's first-request eligibility too.
#[test]
fn an_ordinary_first_loaded_prompt_failure_consumes_the_rebuild_retry() -> TestResult {
    verify_later_loaded_prompt_failure(FirstLoadedTurn::OrdinaryError)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum FirstLoadedTurn {
    Stopped(StopReason),
    OrdinaryError,
}

/// Exercise both provider errors independently so an invalidation cannot affect the next case.
fn verify_later_loaded_prompt_failure(first_turn: FirstLoadedTurn) -> TestResult {
    current_thread_runtime()?.block_on(async {
        for (marker, expected_error) in [
            ("[fail-times:1]", "fake agent failed prompt 1 of 1 on purpose"),
            ("[unknown-once]", "unknown session"),
        ] {
            if first_turn == FirstLoadedTurn::OrdinaryError && marker != "[unknown-once]" {
                continue;
            }
            let setup = DesktopTestSetup::new()?;
            let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
            let (run_id, session_id) = {
                let backend = open_ready_backend(&setup)?;
                let workspace_id = seed_workspace(&setup, &backend)?;
                let mut graph = interactive_graph("review the plan");
                graph["nodes"][1]["data"]["agentConfig"]["retry"] =
                    json!({"enabled": true, "maxRetries": 1, "initialDelaySeconds": 0});
                let run_id = start_interactive_graph(&backend, &workspace_id, graph)?;
                let parked = wait_for_node(&backend, &run_id, "agent", |node| {
                    node.status == WorkflowNodeStatus::Pending
                })
                .await?;
                (run_id, parked.session_id.ok_or("node must own a session")?)
            };
            let backend = open_ready_backend(&setup)?;
            drain_load(backend.sessions().load(LoadSessionRequest {
                session_id: session_id.clone(),
            }))
            .await?;

            let cancel = first_turn == FirstLoadedTurn::Stopped(StopReason::Cancelled);
            let first_prompt = match first_turn {
                FirstLoadedTurn::Stopped(StopReason::Cancelled) => {
                    "first loaded human turn [fake-agent-drop]"
                }
                FirstLoadedTurn::Stopped(_) => "first loaded human turn",
                FirstLoadedTurn::OrdinaryError => "[fail-times:2] first loaded human turn",
            };
            let mut first = backend
                .sessions()
                .prompt(PromptSessionRequest {
                    message_id: None,
                    queued: false,
                    managed_intent_id: None,
                    session_id: session_id.clone(),
                    selected_skills: Vec::new(),
                    prompt: vec![ContentBlock::Text(TextContent::new(first_prompt))],
                    // Keep the fake hold marker out of replayable history.
                    record_prompt: Some(vec![ContentBlock::Text(TextContent::new(
                        "first loaded human turn",
                    ))]),
                    model: None,
                })
                .await?;
            if cancel {
                super::abnormal_support::wait_for_prompt_marker(&package, first_prompt).await?;
                backend.sessions().cancel_prompt(CancelSessionPromptRequest {
                    session_id: session_id.clone(),
                    node_run_id: None,
                    turn_id: None,
                })?;
            }
            let (stops, errors) = tokio::time::timeout(RUN_DEADLINE, async {
                let mut stops = Vec::new();
                let mut errors = Vec::new();
                while let Some(event) = first.recv().await {
                    match event {
                        Ok(PromptSessionEvent::Completed { stop_reason, .. }) => {
                            stops.push(stop_reason);
                        }
                        Err(error) => errors.push(format!("{error:?}")),
                        Ok(PromptSessionEvent::Retrying { .. }) => panic!("the first loaded prompt must not be resent"),
                        Ok(_) => {}
                    }
                }
                (stops, errors)
            })
            .await?;
            match first_turn {
                FirstLoadedTurn::Stopped(reason) => {
                    assert_eq!(stops.as_slice(), std::slice::from_ref(&reason));
                    assert!(errors.is_empty(), "{errors:?}");
                }
                FirstLoadedTurn::OrdinaryError => {
                    assert!(stops.is_empty(), "{stops:?}");
                    assert_eq!(errors.len(), 1, "{errors:?}");
                    assert!(errors[0].contains("fake agent failed prompt 1 of 2 on purpose"), "{errors:?}");
                }
            }
            drop(first);
            wait_for_node(&backend, &run_id, "agent", |node| {
                node.status == WorkflowNodeStatus::Pending
            })
            .await?;

            let calls = || std::fs::read_to_string(package.join("acp_calls.txt"));
            let before = calls()?;
            assert_eq!(before.matches("session/load ").count(), 1, "{before}");
            assert_eq!(before.matches("session/new ").count(), 1, "{before}");
            let first_provider_prompt = before
                .lines()
                .rev()
                .find(|line| line.starts_with("session/prompt "))
                .ok_or("missing first loaded prompt")?;

            let mut second = backend
                .sessions()
                .prompt(PromptSessionRequest {
                    message_id: None,
                    queued: false,
                    managed_intent_id: None,
                    session_id: session_id.clone(),
                    selected_skills: Vec::new(),
                    prompt: vec![ContentBlock::Text(TextContent::new(format!(
                        "{marker} second human turn"
                    )))],
                    record_prompt: None,
                    model: None,
                })
                .await?;
            let errors = tokio::time::timeout(RUN_DEADLINE, async {
                let mut errors = Vec::new();
                while let Some(event) = second.recv().await {
                    match event {
                        Err(error) => errors.push(format!("{error:?}")),
                        Ok(PromptSessionEvent::Retrying { .. } | PromptSessionEvent::Completed { .. }) => {
                            panic!("second turn must surface the provider error: {first_turn:?}, {marker}");
                        }
                        Ok(_) => {}
                    }
                }
                errors
            })
            .await?;
            assert_eq!(errors.len(), 1, "{first_turn:?}, {marker}: {errors:?}");
            assert!(
                errors[0].contains(expected_error),
                "{first_turn:?}, {marker}: expected original provider error, got {errors:?}"
            );
            drop(second);
            wait_for_node(&backend, &run_id, "agent", |node| {
                node.status == WorkflowNodeStatus::Pending
            })
            .await?;

            let after = calls()?;
            let new_requests = after.strip_prefix(&before).ok_or("ACP journal was rewritten")?;
            let dispatches: Vec<_> = new_requests
                .lines()
                .filter(|line| {
                    line.starts_with("session/new ")
                        || line.starts_with("session/load ")
                        || line.starts_with("session/prompt ")
                })
                .collect();
            assert_eq!(
                dispatches,
                [first_provider_prompt],
                "{first_turn:?}, {marker}: the second turn must send once to the loaded session"
            );
        }
        Ok(())
    })
}
/// The opening turn completes only when the user explicitly confirms it; force cannot stand in.
#[test]
fn the_opening_turn_completes_only_by_explicit_confirmation() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace_id = seed_workspace(&setup, &backend)?;
        let run_id = start_interactive_run(&backend, &workspace_id)?;
        wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
        })
        .await?;

        // A plain completion and a forced one are both refused for the missing confirmation.
        for rejected in [
            complete(&backend, &run_id).await,
            complete_with(&backend, &run_id, None, true).await,
        ] {
            let error = rejected
                .err()
                .ok_or("an unconfirmed opening turn cannot complete")?;
            assert_eq!(
                error.public_error(),
                &PublicError::WorkflowNodeIncomplete(WorkflowNodeIncompleteParams {
                    node_id: "agent".to_string(),
                    blockers: vec![WorkflowNodeCompletionBlocker {
                        kind: WorkflowNodeCompletionBlockerKind::TurnUnconfirmed,
                        message: None,
                        params: None,
                    }],
                })
            );
        }
        // A contradictory request is rejected before any state changes.
        let contradictory = complete_with(&backend, &run_id, Some(true), true)
            .await
            .err()
            .ok_or("force cannot be combined with confirmation")?;
        assert_eq!(
            contradictory.public_error(),
            &PublicError::InvalidRequest(EmptyErrorParams {})
        );

        // The explicit confirmation is an ordinary completion with no forced audit.
        confirm_opening_turn(&backend, &run_id).await?;
        let finished = wait_for_run_end(&backend, &run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
        let agent = finished
            .nodes
            .iter()
            .find(|node| node.node_id == "agent")
            .ok_or("agent node")?;
        assert_eq!(agent.status, WorkflowNodeStatus::Succeeded);
        let payload: Value =
            serde_json::from_str(agent.payload.as_deref().unwrap_or("{}")).unwrap_or(Value::Null);
        assert_eq!(
            payload.get("completion_forced"),
            None,
            "confirmation must not be recorded as a forced completion"
        );
        Ok(())
    })
}

/// A stopped opening turn waits for the user instead of reading as an abnormal end.
///
/// The workflow's own opening prompt is the one turn the user did not start, so the park must take
/// the cause from the cancel endpoint rather than from the `Cancelled` stop reason alone (ADR D1).
#[test]
fn a_stopped_opening_turn_waits_for_the_user() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace_id = seed_workspace(&setup, &backend)?;
        let run_id = start_interactive_run_with_prompt(
            &backend,
            &workspace_id,
            &format!("review the plan {HOLD_FOR_CANCEL}"),
        )?;
        let running = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Running && node.session_id.is_some()
        })
        .await?;
        // The opening prompt's physical reservation is created before its session binding
        // commits. Its explicit workflow owner must already be the visible update root.
        let ora_backend::UpdateImpact::Known { work } = backend.update_impact() else {
            panic!("opening workflow Agent must have known update impact");
        };
        assert_eq!(work.len(), 1, "a workflow's opening Agent is counted once");
        assert_eq!(work[0].kind, "run");
        assert_eq!(work[0].id, run_id);
        let session_id = running.session_id.ok_or("the node owns a session")?;
        backend
            .sessions()
            .cancel_prompt(CancelSessionPromptRequest {
                session_id: session_id.clone(),
                node_run_id: None,
                turn_id: None,
            })?;

        let parked = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending && !completion_blockers(node).is_empty()
        })
        .await?;
        tokio::time::timeout(RUN_DEADLINE, async {
            loop {
                let impact = backend.update_impact();
                if matches!(impact, ora_backend::UpdateImpact::Known { work }
                    if work.len() == 1 && work[0].id == run_id && work[0].status == "waiting_input")
                {
                    break;
                }
                tokio::time::sleep(POLL_INTERVAL).await;
            }
        })
        .await?;
        assert_eq!(
            completion_blockers(&parked)
                .into_iter()
                .map(|blocker| blocker.kind)
                .collect::<Vec<_>>(),
            vec![WorkflowNodeCompletionBlockerKind::TurnStopped],
            "a stopped opening turn parks as turn_stopped"
        );
        let snapshot = completion_snapshot(&parked);
        assert_eq!(snapshot["turnOrigin"], json!("workflow"));
        assert_eq!(
            snapshot["stopCause"],
            json!("user_stopped"),
            "the cancel endpoint's own stop is recorded as the park's cause"
        );
        assert_eq!(
            snapshot["parkKind"],
            json!("awaiting_user"),
            "a user stop waits for participation instead of reading as an abnormal end"
        );
        Ok(())
    })
}
