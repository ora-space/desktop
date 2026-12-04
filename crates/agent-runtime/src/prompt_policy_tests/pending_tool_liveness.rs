//! Timeout-policy timing by pending tool kind through the real routed ACP peer
//! (pending-tool-liveness D1).
//!
//! See specs/test-cases/node/agent-runtime/pending-tool-liveness.md.

use super::{AgentInput, Fixture, opened, prompt, run_case};
use crate::SessionEventStream;
use agent_client_protocol_schema::v1::{
    SessionNotification, SessionUpdate, StopReason, ToolCall, ToolCallStatus, ToolCallUpdate,
    ToolCallUpdateFields, ToolKind,
};
use ora_contracts::PromptSessionEvent;
use pretty_assertions::assert_eq;
use serde_json::Value;
use std::time::Duration;
use tokio::time::Instant;

/// Every case runs on the s1 session id so captured CodeAgent frames route to it unchanged.
const SESSION: &str = "sess-1";

/// Starts a default-policy prompt on a fresh attached session and consumes its first send.
async fn started(fixture: &mut Fixture) -> SessionEventStream<PromptSessionEvent> {
    fixture.add_session(SESSION);
    let stream = opened(
        fixture
            .manager
            .prompt_session(prompt(SESSION))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(fixture.next_frame().await["method"], "session/prompt");
    stream
}

/// Sends one parent update and waits until the actor forwarded it, so liveness saw it now.
async fn send_update(
    fixture: &Fixture,
    stream: &mut SessionEventStream<PromptSessionEvent>,
    update: SessionUpdate,
) {
    fixture
        .agent
        .send(AgentInput::Update(SessionNotification::new(
            SESSION, update,
        )))
        .unwrap();
    match stream.recv().await.unwrap().unwrap() {
        PromptSessionEvent::SessionUpdate { .. } => {}
        other => panic!("expected the update to be forwarded, got {other:?}"),
    }
}

/// Builds a parent tool call with an explicit ACP kind, as the captured Agents declare it.
fn tool(id: &str, kind: ToolKind, status: ToolCallStatus) -> SessionUpdate {
    SessionUpdate::ToolCall(
        ToolCall::new(id.to_owned(), "Tool")
            .kind(kind)
            .status(status),
    )
}

/// Builds a parent status change that declares no kind of its own.
fn tool_status(id: &str, status: ToolCallStatus) -> SessionUpdate {
    SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
        id.to_owned(),
        ToolCallUpdateFields::new().status(status),
    ))
}

/// Finishes the provider turn and returns every event up to its completion, so a case can prove
/// no retry happened on the way.
async fn finish(
    fixture: &Fixture,
    stream: &mut SessionEventStream<PromptSessionEvent>,
) -> Vec<PromptSessionEvent> {
    fixture
        .agent
        .send(AgentInput::Finish(SESSION.to_string(), StopReason::EndTurn))
        .unwrap();
    let mut seen = Vec::new();
    while let Some(event) = stream.recv().await {
        let event = event.unwrap();
        let done = matches!(event, PromptSessionEvent::Completed { .. });
        seen.push(event);
        if done {
            return seen;
        }
    }
    panic!("prompt ended without completion")
}

/// Asserts the turn completed on its own, without a re-send or any frame the watchdog wrote.
fn assert_never_retried(fixture: &mut Fixture, events: &[PromptSessionEvent]) {
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, PromptSessionEvent::Retrying { .. })),
        "the prompt must not be re-sent: {events:?}"
    );
    assert!(matches!(
        events.last(),
        Some(PromptSessionEvent::Completed {
            stop_reason: StopReason::EndTurn,
            ..
        })
    ));
    let mut frames = Vec::new();
    while let Ok(frame) = fixture.frames.try_recv() {
        frames.push(frame["method"].clone());
    }
    assert_eq!(frames, Vec::<Value>::new());
}

/// Acceptance 2, the CodeAgent bash shape: an `execute` reported only as `pending` survives half
/// an hour of silence, and the turn ends on the provider's own answer.
#[test]
fn a_pending_execute_is_never_cancelled_for_silence() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        let mut stream = started(&mut fixture).await;
        send_update(
            &fixture,
            &mut stream,
            tool("bash", ToolKind::Execute, ToolCallStatus::Pending),
        )
        .await;
        tokio::time::advance(Duration::from_secs(30 * 60)).await;
        send_update(
            &fixture,
            &mut stream,
            tool_status("bash", ToolCallStatus::Failed),
        )
        .await;
        let events = finish(&fixture, &mut stream).await;
        assert_never_retried(&mut fixture, &events);
        fixture.shutdown().await;
    });
}

/// Acceptance 1, the OpenCode large-write shape: a pending `edit` silent for 80 s while its
/// arguments stream, then `in_progress` and `completed`, is not cancelled.
#[test]
fn a_pending_edit_streaming_its_arguments_is_not_cancelled_at_45s() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        let mut stream = started(&mut fixture).await;
        send_update(
            &fixture,
            &mut stream,
            tool("write", ToolKind::Edit, ToolCallStatus::Pending),
        )
        .await;
        tokio::time::advance(Duration::from_secs(80)).await;
        send_update(
            &fixture,
            &mut stream,
            tool_status("write", ToolCallStatus::InProgress),
        )
        .await;
        send_update(
            &fixture,
            &mut stream,
            tool_status("write", ToolCallStatus::Completed),
        )
        .await;
        let events = finish(&fixture, &mut stream).await;
        assert_never_retried(&mut fixture, &events);
        fixture.shutdown().await;
    });
}

/// The pending-tool window still bounds argument generation: a pending `edit` with no further
/// activity is cancelled after exactly ten minutes and re-sent.
#[test]
fn a_pending_edit_silent_for_the_whole_pending_tool_window_is_cancelled() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        let mut stream = started(&mut fixture).await;
        send_update(
            &fixture,
            &mut stream,
            tool("write", ToolKind::Edit, ToolCallStatus::Pending),
        )
        .await;
        let pending_at = Instant::now();
        assert_eq!(fixture.next_frame().await["method"], "session/cancel");
        assert_eq!(Instant::now() - pending_at, Duration::from_secs(600));
        assert_eq!(fixture.next_frame().await["method"], "session/prompt");
        assert!(matches!(
            stream.recv().await.unwrap().unwrap(),
            PromptSessionEvent::Retrying {
                retry: 1,
                max_retries: 3
            }
        ));
        stream.cancel_and_wait().await.unwrap();
        fixture.shutdown().await;
    });
}
