//! Commands and route failures that reach a prompt while the watchdog waits on the attempt it
//! cancelled: its cancel grace and the wait before a re-send (pending-tool-liveness D3).
//!
//! See specs/test-cases/node/agent-runtime/pending-tool-liveness.md.

use super::pending_tool_liveness::{
    SESSION, open_delegation, recorded_turn_end, send_update, started,
};
use super::{AgentInput, CancelReply, Fixture, completion, prompt, run_case, s1_subagent_frame};
use crate::{PromptEndCause, SessionEventStream};
use agent_client_protocol_schema::v1::{
    ContentBlock, ContentChunk, SessionNotification, SessionUpdate, StopReason, TextContent,
    UsageUpdate,
};
use ora_contracts::{
    CancelSessionPromptRequest, EmptyErrorParams, GetSessionOptionsRequest, PromptSessionEvent,
    PublicError, StopSessionRequest,
};
use ora_history::{TurnFailure, TurnFailureCode};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::Instant;

/// Where the watchdog holds the prompt loop when a command arrives.
#[derive(Clone, Copy, Debug)]
enum WaitPhase {
    /// After `session/cancel`, before the Agent answered it.
    Grace,
    /// After the Agent answered `Cancelled`, before the re-send.
    ResendWait,
}

const PHASES: [WaitPhase; 2] = [WaitPhase::Grace, WaitPhase::ResendWait];

/// Starts a prompt and lets its first window expire into `phase`. In the grace the Agent holds its
/// answer to the cancel; a forwarded usage update proves the actor is waiting there.
async fn stalled_in(
    fixture: &mut Fixture,
    phase: WaitPhase,
) -> SessionEventStream<PromptSessionEvent> {
    if let WaitPhase::Grace = phase {
        hold_the_cancel_answer(fixture).await;
    }
    let mut stream = started(fixture).await;
    assert_eq!(fixture.next_frame().await["method"], "session/cancel");
    send_update(
        fixture,
        &mut stream,
        SessionUpdate::UsageUpdate(UsageUpdate::new(1, 100)),
    )
    .await;
    stream
}

/// Like [`stalled_in`], retaining the runtime-assigned `turn_id` of the stalled turn.
async fn stalled_in_with_turn_id(
    fixture: &mut Fixture,
    phase: WaitPhase,
) -> (SessionEventStream<PromptSessionEvent>, String) {
    if let WaitPhase::Grace = phase {
        hold_the_cancel_answer(fixture).await;
    }
    fixture.add_session(SESSION);
    let (mut stream, turn_id) = super::opened_with_turn_id(
        fixture
            .manager
            .prompt_session(prompt(SESSION))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(fixture.next_frame().await["method"], "session/prompt");
    assert_eq!(fixture.next_frame().await["method"], "session/cancel");
    send_update(
        fixture,
        &mut stream,
        SessionUpdate::UsageUpdate(UsageUpdate::new(1, 100)),
    )
    .await;
    (stream, turn_id)
}

/// Makes the Agent hold its answer to the next `session/cancel` until the test sends one.
async fn hold_the_cancel_answer(fixture: &Fixture) {
    let (configured, confirmed) = oneshot::channel();
    fixture
        .agent
        .send(AgentInput::CancelReply {
            session_id: SESSION.to_string(),
            reply: CancelReply::Ignore,
            configured,
        })
        .unwrap();
    confirmed.await.unwrap();
}

/// In the grace, answers the held cancel only after the actor has read what was just queued, so
/// the grace is what sees the command; the resend wait needs no answer.
async fn answer_the_cancel_after_the_command(fixture: &Fixture, phase: WaitPhase) {
    if let WaitPhase::Grace = phase {
        tokio::time::sleep(Duration::from_millis(1)).await;
        fixture
            .agent
            .send(AgentInput::Finish(
                SESSION.to_string(),
                StopReason::Cancelled,
            ))
            .unwrap();
    }
}

/// The wait itself saw the stop: the turn ended as soon as the Agent's answer allowed, not only at
/// the last check before a re-send two seconds later.
fn assert_stopped_at_once(asked: Instant, phase: WaitPhase) {
    let took = Instant::now() - asked;
    assert!(
        took < crate::limits::RESEND_SETTLE_WAIT,
        "{phase:?}: stopped after {took:?}"
    );
}

/// Every method the Agent received since the stalled prompt's `session/cancel`.
fn frames_since_the_cancel(fixture: &mut Fixture) -> Vec<Value> {
    let mut frames = Vec::new();
    while let Ok(frame) = fixture.frames.try_recv() {
        frames.push(frame["method"].clone());
    }
    frames
}

/// The chat's stop (`cancel_and_wait`) during either wait ends the turn with its cleanup receipt,
/// and the Agent never receives the re-sent prompt.
#[test]
fn the_chat_stop_during_the_watchdog_waits_is_never_followed_by_a_resend() {
    run_case(async {
        for phase in PHASES {
            let mut fixture = Fixture::new().await;
            let mut stream = stalled_in(&mut fixture, phase).await;
            let asked = Instant::now();
            let (stopped, ()) = tokio::join!(
                stream.cancel_and_wait(),
                answer_the_cancel_after_the_command(&fixture, phase)
            );
            assert!(stopped.is_ok(), "{phase:?}: {stopped:?}");
            assert_stopped_at_once(asked, phase);
            tokio::time::sleep(crate::limits::RESEND_SETTLE_WAIT).await;
            assert_eq!(
                frames_since_the_cancel(&mut fixture),
                Vec::<Value>::new(),
                "{phase:?}"
            );
            fixture.shutdown().await;
        }
    });
}

/// `cancelSessionPrompt` during either wait ends the turn as the user's stop, never re-sent.
#[test]
fn cancel_session_prompt_during_the_watchdog_waits_ends_as_the_users_stop() {
    run_case(async {
        for phase in PHASES {
            let mut fixture = Fixture::new().await;
            let mut stream = stalled_in(&mut fixture, phase).await;
            let asked = Instant::now();
            fixture
                .manager
                .cancel_session_prompt(CancelSessionPromptRequest {
                    session_id: SESSION.to_string(),
                    node_run_id: None,
                    turn_id: None,
                })
                .unwrap();
            answer_the_cancel_after_the_command(&fixture, phase).await;
            assert_eq!(
                completion(&mut stream).await,
                StopReason::Cancelled,
                "{phase:?}"
            );
            assert_eq!(
                stream.end_cause(),
                Some(PromptEndCause::UserStopped),
                "{phase:?}"
            );
            assert_stopped_at_once(asked, phase);
            tokio::time::sleep(crate::limits::RESEND_SETTLE_WAIT).await;
            assert_eq!(
                frames_since_the_cancel(&mut fixture),
                Vec::<Value>::new(),
                "{phase:?}"
            );
            fixture.shutdown().await;
        }
    });
}

/// `cancelSessionPrompt` during either wait filters by the target turn id: a stale turn id is
/// ignored and the watchdog still re-sends and settles normally, while the active turn id stops
/// the turn as the user's stop without re-sending.
#[test]
fn cancel_session_prompt_during_the_watchdog_waits_filters_by_target_turn_id() {
    run_case(async {
        for phase in PHASES {
            // Stale turn id is ignored during the wait; the prompt is still re-sent and settles.
            let mut fixture = Fixture::new().await;
            let (mut stream, _turn_id) = stalled_in_with_turn_id(&mut fixture, phase).await;
            fixture
                .manager
                .cancel_session_prompt(CancelSessionPromptRequest {
                    session_id: SESSION.to_string(),
                    node_run_id: None,
                    turn_id: Some("earlier-turn".to_string()),
                })
                .unwrap();
            answer_the_cancel_after_the_command(&fixture, phase).await;
            assert_eq!(
                fixture.next_frame().await["method"],
                "session/prompt",
                "{phase:?}: stale turn id must not stop the resend"
            );
            fixture
                .agent
                .send(AgentInput::Finish(
                    SESSION.to_string(),
                    StopReason::EndTurn,
                ))
                .unwrap();
            assert_eq!(
                completion(&mut stream).await,
                StopReason::EndTurn,
                "{phase:?}"
            );
            assert_eq!(
                stream.end_cause(),
                Some(PromptEndCause::Settled),
                "{phase:?}"
            );
            fixture.shutdown().await;

            // Matching turn id stops the turn during the wait without a re-send.
            let mut fixture = Fixture::new().await;
            let (mut stream, turn_id) = stalled_in_with_turn_id(&mut fixture, phase).await;
            let asked = Instant::now();
            fixture
                .manager
                .cancel_session_prompt(CancelSessionPromptRequest {
                    session_id: SESSION.to_string(),
                    node_run_id: None,
                    turn_id: Some(turn_id),
                })
                .unwrap();
            answer_the_cancel_after_the_command(&fixture, phase).await;
            assert_eq!(
                completion(&mut stream).await,
                StopReason::Cancelled,
                "{phase:?}"
            );
            assert_eq!(
                stream.end_cause(),
                Some(PromptEndCause::UserStopped),
                "{phase:?}"
            );
            assert_stopped_at_once(asked, phase);
            tokio::time::sleep(crate::limits::RESEND_SETTLE_WAIT).await;
            assert_eq!(
                frames_since_the_cancel(&mut fixture),
                Vec::<Value>::new(),
                "{phase:?}"
            );
            fixture.shutdown().await;
        }
    });
}

/// `stop_session` during either wait answers the stop at once, even while the Agent still holds
/// its answer to the cancel, and nothing is re-sent.
#[test]
fn stop_session_during_the_watchdog_waits_answers_without_a_resend() {
    run_case(async {
        for phase in PHASES {
            let mut fixture = Fixture::new().await;
            let mut stream = stalled_in(&mut fixture, phase).await;
            fixture
                .manager
                .stop_session(StopSessionRequest {
                    session_id: SESSION.to_string(),
                })
                .await
                .unwrap();
            while let Some(event) = stream.recv().await {
                assert!(
                    !matches!(event, Ok(PromptSessionEvent::Retrying { .. })),
                    "{phase:?}: a stopped session is never retried"
                );
            }
            tokio::time::sleep(crate::limits::RESEND_SETTLE_WAIT).await;
            assert!(
                !frames_since_the_cancel(&mut fixture).contains(&json!("session/prompt")),
                "{phase:?}"
            );
            fixture.shutdown().await;
        }
    });
}

/// In the grace, `cancelSessionPrompt` is the user's stop even when the Agent never answers the
/// cancel: the turn ends as `UserStopped` with no failure recorded, not as the watchdog giving up
/// (`no_progress`), which is what a grace that never read the command would report.
#[test]
fn cancel_session_prompt_in_the_grace_is_the_users_stop_even_unanswered() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        let mut stream = stalled_in(&mut fixture, WaitPhase::Grace).await;
        fixture
            .manager
            .cancel_session_prompt(CancelSessionPromptRequest {
                session_id: SESSION.to_string(),
                node_run_id: None,
                turn_id: None,
            })
            .unwrap();
        assert_eq!(completion(&mut stream).await, StopReason::Cancelled);
        assert_eq!(stream.end_cause(), Some(PromptEndCause::UserStopped));
        assert_eq!(
            recorded_turn_end(&fixture),
            Some((StopReason::Cancelled, None))
        );
        assert_eq!(frames_since_the_cancel(&mut fixture), Vec::<Value>::new());
        fixture.shutdown().await;
    });
}

/// In the grace, `stop_session` answers before the grace would have expired, although the Agent
/// never answers the cancel: a session that is going away does not wait for it.
#[test]
fn stop_session_in_the_grace_answers_before_the_grace_expires() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        let _stream = stalled_in(&mut fixture, WaitPhase::Grace).await;
        let asked = Instant::now();
        fixture
            .manager
            .stop_session(StopSessionRequest {
                session_id: SESSION.to_string(),
            })
            .await
            .unwrap();
        assert!(
            asked.elapsed() < crate::limits::CANCELLATION_GRACE,
            "{:?}",
            asked.elapsed()
        );
        fixture.shutdown().await;
    });
}

/// A command that is not a stop is not lost in either wait: it is served once the prompt loop
/// reads the queue again, after the re-send.
#[test]
fn other_commands_read_during_the_watchdog_waits_are_served_afterwards() {
    run_case(async {
        for phase in PHASES {
            let mut fixture = Fixture::new().await;
            let mut stream = stalled_in(&mut fixture, phase).await;
            let manager = fixture.manager.clone();
            let options = tokio::spawn(async move {
                manager
                    .get_session_options(GetSessionOptionsRequest {
                        session_id: SESSION.to_string(),
                    })
                    .await
            });
            answer_the_cancel_after_the_command(&fixture, phase).await;
            assert_eq!(
                fixture.next_frame().await["method"],
                "session/prompt",
                "{phase:?}"
            );
            // A dropped command would answer `None`; the attached session reports its options.
            let options = options.await.unwrap().unwrap();
            assert!(options.config_options.is_some(), "{phase:?}");
            stream.cancel_and_wait().await.unwrap();
            fixture.shutdown().await;
        }
    });
}

/// An event queue that overflows during the resend wait may have dropped exactly the frame that
/// should block the re-send, so the turn fails as Ora's overflow: `internal`, with the attempt
/// cancelled and nothing re-sent. A permission request queued before the overflow is still
/// answered `cancelled`, or the Agent would wait on it forever.
#[test]
fn an_event_queue_overflow_during_the_resend_wait_fails_as_internal() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        let mut stream = stalled_in(&mut fixture, WaitPhase::ResendWait).await;
        // Routed without a pause, so the waiting actor cannot read any of it first.
        let routes = fixture.supervisor.routes.clone();
        routes
            .route_event(crate::routing::SessionEvent::Permission(
                ora_acp::PermissionRequest {
                    request_id: serde_json::from_value(json!("queued")).unwrap(),
                    request: serde_json::from_value(json!({
                        "sessionId": SESSION, "toolCall": {"toolCallId": "late"},
                        "options": [{"optionId": "once", "name": "Once", "kind": "allow_once"}]
                    }))
                    .unwrap(),
                },
            ))
            .unwrap();
        for _ in 0..=crate::CONTRACT_QUEUE_CAPACITY {
            let _ = routes.route_event(crate::routing::SessionEvent::update(
                SessionNotification::new(
                    SESSION,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new("late".into())),
                ),
            ));
        }
        let error = loop {
            match stream.recv().await.expect("the prompt ends") {
                Err(error) => break error,
                Ok(PromptSessionEvent::Retrying { .. }) => panic!("an overflow is never retried"),
                Ok(_) => {}
            }
        };
        assert_eq!(
            error.public_error(),
            &PublicError::InternalError(Box::default())
        );
        assert_eq!(
            recorded_turn_end(&fixture),
            Some((
                StopReason::Cancelled,
                Some(TurnFailure {
                    code: TurnFailureCode::Internal,
                    acp_code: None,
                    message: None,
                    message_truncated: None,
                    attempts: None,
                    answer: None,
                })
            ))
        );
        let mut frames = Vec::new();
        while let Ok(frame) = fixture.frames.try_recv() {
            frames.push(frame);
        }
        assert!(
            frames.iter().any(|frame| frame["id"] == "queued"
                && frame["result"]["outcome"]["outcome"] == "cancelled"),
            "{frames:?}"
        );
        assert!(
            !frames
                .iter()
                .any(|frame| frame["method"] == "session/prompt"),
            "{frames:?}"
        );
        fixture.shutdown().await;
    });
}

/// A stop queued while the re-send is prepared (here, by the attempt instruction it rotates) wins
/// before anything announces or records the retry: no `retrying`, no `PromptRetried`, no write.
#[test]
fn a_stop_while_the_resend_is_prepared_leaves_no_retry_behind() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        fixture.add_session(SESSION);
        let manager = fixture.manager.clone();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let instruction: crate::AttemptInstruction = Box::new(move || {
            if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                manager
                    .cancel_session_prompt(CancelSessionPromptRequest {
                        session_id: SESSION.to_string(),
                        node_run_id: None,
                        turn_id: None,
                    })
                    .unwrap();
            }
            ContentBlock::Text(TextContent::new("instruction"))
        });
        let mut stream = super::opened(
            fixture
                .manager
                .prompt_session_with_attempt_instruction(
                    super::prompt(SESSION),
                    ora_domain::PromptInactivityPolicy::Timeout,
                    Some(instruction),
                )
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(fixture.next_frame().await["method"], "session/prompt");
        assert_eq!(fixture.next_frame().await["method"], "session/cancel");
        loop {
            match stream.recv().await.expect("the prompt ends") {
                Ok(PromptSessionEvent::Retrying { .. }) => panic!("the stop came first"),
                Ok(PromptSessionEvent::Completed { stop_reason, .. }) => {
                    assert_eq!(stop_reason, StopReason::Cancelled);
                    break;
                }
                Ok(_) => {}
                Err(error) => panic!("{error:?}"),
            }
        }
        assert_eq!(stream.end_cause(), Some(PromptEndCause::UserStopped));
        let retried =
            ora_history::read_session_history(&fixture._directory.path().join("sessions"), SESSION)
                .unwrap()
                .lines
                .into_iter()
                .any(|line| matches!(line.record, ora_history::HistoryRecord::PromptRetried));
        assert!(!retried, "a stopped re-send is not recorded as a retry");
        assert_eq!(frames_since_the_cancel(&mut fixture), Vec::<Value>::new());
        fixture.shutdown().await;
    });
}

/// An overflow in the grace, before the Agent answers the cancel, also closes the route's events.
/// It is still Ora's overflow, not a lost Agent: the turn fails as `internal`, never as
/// `agent_unavailable`, and nothing is re-sent.
#[test]
fn an_event_queue_overflow_in_the_grace_fails_as_internal() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        let mut stream = stalled_in(&mut fixture, WaitPhase::Grace).await;
        let routes = fixture.supervisor.routes.clone();
        for _ in 0..=crate::CONTRACT_QUEUE_CAPACITY {
            let _ = routes.route_event(crate::routing::SessionEvent::update(
                SessionNotification::new(
                    SESSION,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new("late".into())),
                ),
            ));
        }
        let error = loop {
            match stream.recv().await.expect("the prompt ends") {
                Err(error) => break error,
                Ok(PromptSessionEvent::Retrying { .. }) => panic!("an overflow is never retried"),
                Ok(_) => {}
            }
        };
        assert_eq!(
            error.public_error(),
            &PublicError::InternalError(Box::default())
        );
        assert_eq!(
            recorded_turn_end(&fixture)
                .and_then(|(_, failure)| failure)
                .map(|f| f.code),
            Some(TurnFailureCode::Internal)
        );
        assert!(
            !frames_since_the_cancel(&mut fixture).contains(&json!("session/prompt")),
            "nothing is re-sent"
        );
        fixture.shutdown().await;
    });
}

/// A route lost in the grace, before the Agent answers the cancel, is the Agent's absence: the
/// turn fails as `agent_unavailable` and the chat is told `agent_runtime_unavailable`, as for a
/// loss while streaming, not `agent_timed_out`, which it reads as an exhausted retry schedule.
#[test]
fn a_route_lost_in_the_grace_reports_the_runtime_unavailable() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        let mut stream = stalled_in(&mut fixture, WaitPhase::Grace).await;
        fixture.supervisor.routes.fail_generation(
            1,
            super::runtime_unavailable_because("fake provider disconnected"),
        );
        let error = loop {
            match stream.recv().await.expect("the prompt ends") {
                Err(error) => break error,
                Ok(PromptSessionEvent::Retrying { .. }) => panic!("a lost Agent is never retried"),
                Ok(_) => {}
            }
        };
        assert_eq!(
            error.public_error(),
            &PublicError::AgentRuntimeUnavailable(EmptyErrorParams {})
        );
        assert_eq!(
            error.turn_failure().map(|failure| failure.code.clone()),
            Some(TurnFailureCode::AgentUnavailable)
        );
        fixture.shutdown().await;
    });
}

/// A stop that arrives while the retry is being recorded (history append and its host callback
/// run before the write) still keeps the re-send from the Agent; the retry already announced
/// stays on the record.
#[test]
fn a_stop_while_the_retry_is_recorded_is_never_followed_by_a_resend() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        let mut manager = Some(fixture.manager.clone());
        fixture.manager.inner.events.on_settled(move |line| {
            if matches!(line.record, ora_history::HistoryRecord::PromptRetried)
                && let Some(manager) = manager.take()
            {
                manager
                    .cancel_session_prompt(CancelSessionPromptRequest {
                        session_id: SESSION.to_string(),
                        node_run_id: None,
                        turn_id: None,
                    })
                    .unwrap();
            }
        });
        let mut stream = started(&mut fixture).await;
        assert_eq!(fixture.next_frame().await["method"], "session/cancel");
        assert_eq!(completion(&mut stream).await, StopReason::Cancelled);
        assert_eq!(stream.end_cause(), Some(PromptEndCause::UserStopped));
        tokio::time::sleep(crate::limits::RESEND_SETTLE_WAIT).await;
        assert_eq!(frames_since_the_cancel(&mut fixture), Vec::<Value>::new());
        fixture.shutdown().await;
    });
}

/// The wait judges frames by what the cancelled attempt reported while its cancel drained: a
/// delegation that returned during the grace is no longer open, so its later child frames are
/// background output and the prompt is still re-sent.
#[test]
fn a_delegation_that_returns_while_the_cancel_drains_does_not_block_the_resend() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        hold_the_cancel_answer(&fixture).await;
        let mut stream = started(&mut fixture).await;
        open_delegation(&fixture, &mut stream).await;
        assert_eq!(fixture.next_frame().await["method"], "session/cancel");
        send_update(
            &fixture,
            &mut stream,
            SessionUpdate::ToolCallUpdate(agent_client_protocol_schema::v1::ToolCallUpdate::new(
                "call-1",
                agent_client_protocol_schema::v1::ToolCallUpdateFields::new()
                    .status(agent_client_protocol_schema::v1::ToolCallStatus::Completed),
            )),
        )
        .await;
        fixture
            .agent
            .send(AgentInput::Finish(
                SESSION.to_string(),
                StopReason::Cancelled,
            ))
            .unwrap();
        fixture
            .agent
            .send(AgentInput::RawFrame(s1_subagent_frame(json!({
                "sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"background"}
            }))))
            .unwrap();
        assert_eq!(fixture.next_frame().await["method"], "session/prompt");
        stream.cancel_and_wait().await.unwrap();
        fixture.shutdown().await;
    });
}
