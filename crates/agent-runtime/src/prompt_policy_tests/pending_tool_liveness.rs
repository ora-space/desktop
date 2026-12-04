//! Timeout-policy timing by pending tool kind and the wait before a re-send, through the real
//! routed ACP peer (pending-tool-liveness D1-D4).
//!
//! See specs/test-cases/node/agent-runtime/pending-tool-liveness.md.

use super::{
    AgentInput, Fixture, completion, opened, prompt, run_case, s1_parent_open, s1_subagent_frame,
};
use crate::{PromptEndCause, SessionEventStream};
use agent_client_protocol_schema::v1::{
    SessionNotification, SessionUpdate, StopReason, ToolCall, ToolCallStatus, ToolCallUpdate,
    ToolCallUpdateFields, ToolKind, UsageUpdate,
};
use ora_contracts::{EmptyErrorParams, PromptSessionEvent, PublicError};
use ora_history::{HistoryRecord, TurnFailure, TurnFailureAnswer, TurnFailureCode};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::Instant;

/// Every case runs on the s1 session id so captured CodeAgent frames route to it unchanged.
pub(super) const SESSION: &str = "sess-1";

/// Starts a default-policy prompt on a fresh attached session and consumes its first send.
pub(super) async fn started(fixture: &mut Fixture) -> SessionEventStream<PromptSessionEvent> {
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
pub(super) async fn send_update(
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

/// Reads the stop reason and failure the turn recorded on `TurnEnded`, as history readers see
/// them.
pub(super) fn recorded_turn_end(fixture: &Fixture) -> Option<(StopReason, Option<TurnFailure>)> {
    ora_history::read_session_history(&fixture._directory.path().join("sessions"), SESSION)
        .unwrap()
        .lines
        .into_iter()
        .filter_map(|line| match line.record {
            HistoryRecord::TurnEnded {
                stop_reason,
                failure,
                ..
            } => Some((stop_reason, failure)),
            _ => None,
        })
        .last()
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

/// D3 quiet path: a confirmed cancel is re-sent two seconds later, and the next window is timed
/// from that write, so the wait never shortens it.
#[test]
fn a_quiet_cancel_is_resent_after_the_settle_wait_and_times_the_next_window_from_the_write() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        let mut stream = started(&mut fixture).await;
        assert_eq!(fixture.next_frame().await["method"], "session/cancel");
        let cancelled_at = Instant::now();
        assert_eq!(fixture.next_frame().await["method"], "session/prompt");
        let written = Instant::now();
        assert_eq!(written - cancelled_at, crate::limits::RESEND_SETTLE_WAIT);
        assert!(matches!(
            stream.recv().await.unwrap().unwrap(),
            PromptSessionEvent::Retrying { retry: 1, .. }
        ));
        assert_eq!(fixture.next_frame().await["method"], "session/cancel");
        assert_eq!(Instant::now() - written, Duration::from_secs(60));
        stream.cancel_and_wait().await.unwrap();
        fixture.shutdown().await;
    });
}

/// One way the Agent proves, after answering `Cancelled`, that it is still running the attempt.
enum LateFrame {
    Update(SessionUpdate),
    Raw(Value),
    Permission,
    /// A status delta without any source for the child tool opened before the cancel.
    ChildDelta,
}

/// Opens the captured s1 delegation on the parent so child frames have an open outer id.
pub(super) async fn open_delegation(
    fixture: &Fixture,
    stream: &mut SessionEventStream<PromptSessionEvent>,
) {
    fixture
        .agent
        .send(AgentInput::Update(s1_parent_open()))
        .unwrap();
    stream.recv().await.unwrap().unwrap();
}

/// D3 blocking frames: a parent message, plan or tool frame, a permission request, a child
/// frame of a still-open delegation, and a sourceless delta inheriting that delegation each end
/// the turn as `agent_not_stopped` with no re-send; the permission is answered `cancelled`.
#[test]
fn frames_of_the_cancelled_attempt_fail_the_turn_as_agent_not_stopped() {
    let child_tool = s1_subagent_frame(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "call-2",
        "title": "Bash",
        "kind": "execute",
        "status": "pending",
    }));
    let cases: Vec<(&str, bool, Option<Value>, LateFrame)> = vec![
        (
            "parent message",
            false,
            None,
            LateFrame::Update(
                serde_json::from_value(json!({
                    "sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"late"}
                }))
                .unwrap(),
            ),
        ),
        (
            "parent plan",
            false,
            None,
            LateFrame::Update(SessionUpdate::Plan(
                agent_client_protocol_schema::v1::Plan::new(Vec::new()),
            )),
        ),
        (
            "parent tool",
            false,
            None,
            LateFrame::Update(tool("late", ToolKind::Edit, ToolCallStatus::Pending)),
        ),
        ("permission request", false, None, LateFrame::Permission),
        (
            "child of an open delegation",
            true,
            None,
            LateFrame::Raw(s1_subagent_frame(json!({
                "sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"child"}
            }))),
        ),
        (
            "sourceless delta of a known child",
            true,
            Some(child_tool),
            LateFrame::ChildDelta,
        ),
    ];
    run_case(async {
        for (name, delegation, before_cancel, late) in cases {
            let mut fixture = Fixture::new().await;
            let mut stream = started(&mut fixture).await;
            if delegation {
                open_delegation(&fixture, &mut stream).await;
            }
            let mut child = None;
            if let Some(frame) = before_cancel {
                fixture.agent.send(AgentInput::RawFrame(frame)).unwrap();
                // The translator scopes the child's id; the later delta must use that id.
                if let PromptSessionEvent::SessionUpdate {
                    update: SessionUpdate::ToolCall(call),
                    ..
                } = stream.recv().await.unwrap().unwrap()
                {
                    child = Some(call.tool_call_id);
                }
            }
            assert_eq!(
                fixture.next_frame().await["method"],
                "session/cancel",
                "{name}"
            );
            let late_at = Instant::now();
            match late {
                LateFrame::Update(update) => fixture
                    .agent
                    .send(AgentInput::Update(SessionNotification::new(
                        SESSION, update,
                    )))
                    .unwrap(),
                LateFrame::Raw(frame) => fixture.agent.send(AgentInput::RawFrame(frame)).unwrap(),
                LateFrame::ChildDelta => fixture
                    .agent
                    .send(AgentInput::Update(SessionNotification::new(
                        SESSION,
                        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                            child.clone().expect("the child tool was opened"),
                            ToolCallUpdateFields::new().status(ToolCallStatus::Failed),
                        )),
                    )))
                    .unwrap(),
                LateFrame::Permission => {
                    fixture
                        .agent
                        .send(AgentInput::Permission {
                            session_id: SESSION.to_string(),
                            tool_call: json!({"toolCallId":"late-tool","title":"Bash"}),
                        })
                        .unwrap();
                    let reply = fixture.next_frame().await;
                    assert_eq!(reply["result"]["outcome"]["outcome"], "cancelled", "{name}");
                }
            }
            let error = loop {
                match stream.recv().await.expect("the prompt ends") {
                    Err(error) => break error,
                    Ok(PromptSessionEvent::SessionUpdate { .. }) => {}
                    Ok(other) => panic!("{name}: unexpected {other:?}"),
                }
            };
            // The blocking frame ends the wait at once instead of after the full two seconds.
            assert_eq!(Instant::now(), late_at, "{name}");
            assert_eq!(
                (
                    error.public_error(),
                    error.agent_answered(),
                    error.classification()
                ),
                (
                    &PublicError::AgentNotStopped(EmptyErrorParams {}),
                    true,
                    crate::ErrorClassification::Unprocessable
                ),
                "{name}"
            );
            assert_eq!(
                recorded_turn_end(&fixture),
                Some((
                    StopReason::Cancelled,
                    Some(TurnFailure {
                        code: TurnFailureCode::AgentNotStopped,
                        acp_code: None,
                        message: None,
                        message_truncated: None,
                        attempts: Some(1),
                        answer: Some(TurnFailureAnswer::Cancelled),
                    })
                )),
                "{name}"
            );
            assert_eq!(stream.end_cause(), Some(PromptEndCause::InactivityTimeout));
            assert!(fixture.frames.try_recv().is_err(), "{name}: never re-sent");
            fixture.shutdown().await;
        }
    });
}

/// D3 non-blocking frames: a child frame of a delegation that already returned and a session
/// notification are recorded and shown, and the prompt is still re-sent after the wait.
#[test]
fn background_and_session_frames_do_not_block_the_resend() {
    let cases: Vec<(&str, bool, LateFrame)> = vec![
        (
            "child of a returned delegation",
            true,
            LateFrame::Raw(s1_subagent_frame(json!({
                "sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"background"}
            }))),
        ),
        (
            "session notification",
            false,
            LateFrame::Update(SessionUpdate::UsageUpdate(UsageUpdate::new(1, 100))),
        ),
    ];
    run_case(async {
        for (name, delegation, late) in cases {
            let mut fixture = Fixture::new().await;
            let mut stream = started(&mut fixture).await;
            if delegation {
                open_delegation(&fixture, &mut stream).await;
                send_update(
                    &fixture,
                    &mut stream,
                    tool_status("call-1", ToolCallStatus::Completed),
                )
                .await;
            }
            assert_eq!(
                fixture.next_frame().await["method"],
                "session/cancel",
                "{name}"
            );
            let cancelled_at = Instant::now();
            match late {
                LateFrame::Update(update) => fixture
                    .agent
                    .send(AgentInput::Update(SessionNotification::new(
                        SESSION, update,
                    )))
                    .unwrap(),
                LateFrame::Raw(frame) => fixture.agent.send(AgentInput::RawFrame(frame)).unwrap(),
                LateFrame::Permission | LateFrame::ChildDelta => {
                    unreachable!("these always block while the delegation is open")
                }
            }
            assert!(
                matches!(
                    stream.recv().await.unwrap().unwrap(),
                    PromptSessionEvent::SessionUpdate { .. }
                ),
                "{name}: the frame is still shown"
            );
            assert_eq!(
                fixture.next_frame().await["method"],
                "session/prompt",
                "{name}"
            );
            assert_eq!(
                Instant::now() - cancelled_at,
                crate::limits::RESEND_SETTLE_WAIT,
                "{name}"
            );
            assert!(matches!(
                stream.recv().await.unwrap().unwrap(),
                PromptSessionEvent::Retrying { retry: 1, .. }
            ));
            stream.cancel_and_wait().await.unwrap();
            fixture.shutdown().await;
        }
    });
}

/// D3 stop priority: a turn cancel that arrives during the wait ends the turn as the user's stop,
/// with nothing re-sent and the provider session kept.
#[test]
fn a_turn_cancel_during_the_settle_wait_wins_over_the_resend() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        let mut stream = started(&mut fixture).await;
        assert_eq!(fixture.next_frame().await["method"], "session/cancel");
        // A non-blocking frame proves the actor is inside the wait before the cancel arrives.
        send_update(
            &fixture,
            &mut stream,
            SessionUpdate::UsageUpdate(UsageUpdate::new(1, 100)),
        )
        .await;
        fixture
            .manager
            .cancel_turn_prompt(SESSION, Instant::now() + Duration::from_secs(15))
            .unwrap();
        assert_eq!(completion(&mut stream).await, StopReason::Cancelled);
        assert_eq!(stream.end_cause(), Some(PromptEndCause::UserStopped));
        assert!(fixture.frames.try_recv().is_err(), "never re-sent");
        fixture.shutdown().await;
    });
}

/// D3 / invariant 8: after `agent_not_stopped` the old channel is isolated even when
/// `session/close` fails, and the next send re-attaches through `session/load` before writing
/// its prompt.
#[test]
fn agent_not_stopped_isolates_the_channel_and_the_next_send_reattaches() {
    run_case(async {
        let mut fixture = Fixture::with_load_support(/*load_session_supported*/ true).await;
        let mut connection = fixture.supervisor.current().unwrap();
        connection.close_session_supported = true;
        fixture
            .state
            .send_replace(super::ConnectionState::Ready(connection));
        let mut stream = started(&mut fixture).await;
        assert_eq!(fixture.next_frame().await["method"], "session/cancel");
        fixture
            .agent
            .send(AgentInput::Update(SessionNotification::new(
                SESSION,
                serde_json::from_value(json!({
                    "sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"still"}
                }))
                .unwrap(),
            )))
            .unwrap();
        let error = loop {
            if let Err(error) = stream.recv().await.expect("the prompt ends") {
                break error;
            }
        };
        assert_eq!(
            error.public_error(),
            &PublicError::AgentNotStopped(EmptyErrorParams {})
        );
        let close = fixture.next_frame().await;
        assert_eq!(close["method"], "session/close");
        fixture
            .agent
            .send(AgentInput::RawFrame(json!({
                "jsonrpc":"2.0","id":close["id"],"error":{"code":-32603,"message":"close failed"}
            })))
            .unwrap();

        // A kept channel would take the next prompt directly; the isolated session loads first.
        let manager = fixture.manager.clone();
        let admission = tokio::spawn(async move { manager.prompt_session(prompt(SESSION)).await });
        let load = fixture.next_frame().await;
        assert_eq!(load["method"], "session/load");
        fixture
            .agent
            .send(AgentInput::RawFrame(
                json!({"jsonrpc":"2.0","id":load["id"],"result":{}}),
            ))
            .unwrap();
        let mut next = admission.await.unwrap().unwrap();
        assert_eq!(fixture.next_frame().await["method"], "session/prompt");
        fixture
            .agent
            .send(AgentInput::Finish(SESSION.to_string(), StopReason::EndTurn))
            .unwrap();
        assert_eq!(completion(&mut next).await, StopReason::EndTurn);
        fixture.shutdown().await;
    });
}

/// The last window has no re-send to protect: its confirmed cancel fails the turn as `no_progress`
/// at once, without the wait before a re-send.
#[test]
fn the_last_attempt_fails_without_the_settle_wait() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        let mut stream = started(&mut fixture).await;
        for _ in 0..3 {
            assert_eq!(fixture.next_frame().await["method"], "session/cancel");
            assert_eq!(fixture.next_frame().await["method"], "session/prompt");
        }
        assert_eq!(fixture.next_frame().await["method"], "session/cancel");
        let cancelled_at = Instant::now();
        let error = loop {
            if let Err(error) = stream.recv().await.expect("the prompt ends") {
                break error;
            }
        };
        assert_eq!(Instant::now(), cancelled_at);
        assert_eq!(
            error.turn_failure().map(|failure| &failure.code),
            Some(&TurnFailureCode::NoProgress)
        );
        fixture.shutdown().await;
    });
}

/// D4: the `agent_not_stopped` warning names the attempt and counts the wait's frames by type,
/// never their content.
#[test]
fn the_agent_not_stopped_warning_counts_the_frames_by_type_only() {
    let logs = super::InactivityLogs::default();
    ora_logging::initialize_test_clock();
    ora_logging::with_recorded_trace_logging(logs.clone(), || {
        super::block_on_paused_clock(async {
            let mut fixture = Fixture::new().await;
            let mut stream = started(&mut fixture).await;
            assert_eq!(fixture.next_frame().await["method"], "session/cancel");
            send_update(
                &fixture,
                &mut stream,
                SessionUpdate::UsageUpdate(UsageUpdate::new(1, 100)),
            )
            .await;
            fixture
                .agent
                .send(AgentInput::Update(SessionNotification::new(
                    SESSION,
                    serde_json::from_value(json!({
                        "sessionUpdate":"agent_message_chunk",
                        "content":{"type":"text","text":"private-late-sentinel"}
                    }))
                    .unwrap(),
                )))
                .unwrap();
            while let Some(event) = stream.recv().await {
                if event.is_err() {
                    break;
                }
            }
            fixture.shutdown().await;
        });
    });
    let recorded = logs.0.lock().unwrap().clone();
    let warning = recorded
        .into_iter()
        .find(|fields| {
            fields.get("message")
                == Some(&json!(
                    "agent kept working after confirming the cancel; not re-sending"
                ))
        })
        .expect("the warning is logged");
    assert_eq!(
        warning,
        std::collections::BTreeMap::from([
            ("session_id".to_string(), json!(SESSION)),
            ("policy".to_string(), json!("Timeout")),
            ("attempt".to_string(), json!(1)),
            ("frames".to_string(), json!(2)),
            (
                "frame_types".to_string(),
                json!("agent_message_chunk=1,session_notification=1")
            ),
            ("method".to_string(), json!("retry_stalled_prompt")),
            ("level".to_string(), json!("WARN")),
            (
                "message".to_string(),
                json!("agent kept working after confirming the cancel; not re-sending")
            ),
        ])
    );
}
