//! Saturates only the owning stream while the live follower keeps pace with the actor.

use super::{AgentInput, Fixture, completion, opened, prompt, run_case};
use crate::routing::SessionEvent;
use agent_client_protocol_schema::v1::{
    ContentBlock, ContentChunk, SessionNotification, SessionUpdate, StopReason, TextContent,
};
use ora_contracts::{LoadSessionEvent, LoadSessionRequest, PromptSessionEvent};
use ora_history::{HistoryIntegrity, HistoryRecord, TurnFailureCode};
use pretty_assertions::assert_eq;
use serde_json::json;

const OWNER: &str = "slow-owner";
const NEIGHBOR: &str = "neighbor";

/// Setup updates can fill the owner's queue before there is a provider prompt to cancel.
#[test]
fn pending_provider_updates_report_overflow_without_writing_a_prompt() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        let mut channel = fixture
            .supervisor
            .open_session_channel(OWNER, OWNER)
            .unwrap();
        let capacity = crate::CONTRACT_QUEUE_CAPACITY;
        channel.pending_updates.extend(
            (0..capacity).map(|index| SessionNotification::new(OWNER, numbered_chunk(index))),
        );
        fixture.add_session_with_channel(OWNER, crate::TitleAcquisition::disabled(), channel);
        let mut owner = fixture.manager.prompt_session(prompt(OWNER)).await.unwrap();
        // Loading the same session gives the actor time to settle the unsent prompt while
        // leaving the owner's output untouched.
        let mut replay = fixture
            .manager
            .load_session(LoadSessionRequest {
                session_id: OWNER.to_owned(),
            })
            .await
            .unwrap();
        while let Some(item) = replay.recv().await {
            assert!(!matches!(
                item.unwrap(),
                LoadSessionEvent::TurnStarted { .. }
            ));
        }
        assert!(matches!(
            owner.recv().await.unwrap().unwrap(),
            PromptSessionEvent::SessionUpdate {
                update: SessionUpdate::ConfigOptionUpdate(_),
                ..
            }
        ));
        assert!(matches!(
            owner.recv().await.unwrap().unwrap(),
            PromptSessionEvent::TurnStarted { .. }
        ));
        for index in 0..capacity - 2 {
            match owner.recv().await.unwrap().unwrap() {
                PromptSessionEvent::SessionUpdate { update, .. } => {
                    assert_eq!(update, numbered_chunk(index));
                }
                event => panic!("unexpected presend item: {event:?}"),
            }
        }
        let error = owner.recv().await.expect("presend terminal").unwrap_err();
        assert_eq!(error.public_error().code(), "internal_error");
        assert_eq!(owner.end_cause(), Some(crate::PromptEndCause::Unknown));
        assert!(owner.recv().await.is_none());
        assert!(
            fixture.frames.try_recv().is_err(),
            "no provider prompt or cancel"
        );
        fixture.shutdown().await;
    });
}

/// The owner drains the admitted prefix before one error, while its history and other sessions
/// remain readable and usable.
#[test]
fn prompt_output_overflow_delivers_an_ordered_prefix_and_explicit_error() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        let mut connection = fixture.supervisor.current().unwrap();
        connection.close_session_supported = true;
        fixture
            .state
            .send_replace(super::ConnectionState::Ready(connection));
        fixture.add_session(OWNER);
        fixture.add_session(NEIGHBOR);
        let mut owner = opened(fixture.manager.prompt_session(prompt(OWNER)).await.unwrap()).await;
        assert_eq!(fixture.next_frame().await["params"]["sessionId"], OWNER);
        let mut neighbor = opened(
            fixture
                .manager
                .prompt_session(prompt(NEIGHBOR))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(fixture.next_frame().await["params"]["sessionId"], NEIGHBOR);

        let load = || LoadSessionRequest {
            session_id: OWNER.to_owned(),
        };
        let mut follower = fixture.manager.load_session(load()).await.unwrap();
        loop {
            if matches!(
                follower
                    .recv()
                    .await
                    .expect("active turn boundary")
                    .unwrap(),
                LoadSessionEvent::TurnStarted { .. }
            ) {
                break;
            }
        }

        let capacity = crate::CONTRACT_QUEUE_CAPACITY;
        let updates = (0..=capacity).map(numbered_chunk).collect::<Vec<_>>();
        for update in &updates[..capacity] {
            fixture
                .agent
                .send(AgentInput::Update(SessionNotification::new(
                    OWNER,
                    update.clone(),
                )))
                .unwrap();
            // This acknowledgement comes from the same actor, so the provider-side queue
            // never fills even though the owner itself consumes nothing.
            assert_eq!(
                follower.recv().await.expect("live update").unwrap(),
                LoadSessionEvent::session_update(update.clone())
            );
        }
        // Place both notices before yielding so permission is already waiting when the
        // first rejected output enters the shutdown path.
        let routes = &fixture.supervisor.routes;
        routes
            .route_event(SessionEvent::update(SessionNotification::new(
                OWNER,
                updates[capacity].clone(),
            )))
            .unwrap();
        routes
            .route_event(SessionEvent::Permission(ora_acp::PermissionRequest {
                credit: None,
                request_id: serde_json::from_value(json!("queued-at-overflow")).unwrap(),
                request: serde_json::from_value(json!({
                    "sessionId": OWNER,
                    "toolCall": {"toolCallId": "late"},
                    "options": [{"optionId": "once", "name": "Once", "kind": "allow_once"}]
                }))
                .unwrap(),
            }))
            .unwrap();
        assert_eq!(
            follower
                .recv()
                .await
                .expect("last recorded update")
                .unwrap(),
            LoadSessionEvent::session_update(updates[capacity].clone())
        );
        let cancel = fixture.next_frame().await;
        assert_eq!(
            (&cancel["method"], &cancel["params"]["sessionId"]),
            (&json!("session/cancel"), &json!(OWNER))
        );
        assert!(matches!(
            follower.recv().await.expect("follower terminal").unwrap(),
            LoadSessionEvent::TurnEnded {
                stop_reason: StopReason::Cancelled,
                ..
            }
        ));
        assert_eq!(
            follower.recv().await.expect("follower completion").unwrap(),
            LoadSessionEvent::Completed
        );
        assert!(follower.recv().await.is_none());

        let permission = fixture.next_frame().await;
        assert_eq!(
            (
                &permission["id"],
                &permission["result"]["outcome"]["outcome"]
            ),
            (&json!("queued-at-overflow"), &json!("cancelled"))
        );
        // Hold isolation open after the drain. A late request must take the orphan route.
        let close = fixture.next_frame().await;
        assert_eq!(close["method"], "session/close");
        fixture
            .agent
            .send(AgentInput::Permission {
                session_id: OWNER.to_owned(),
                tool_call: json!({"toolCallId":"after-drain"}),
            })
            .unwrap();
        let late = tokio::time::timeout(std::time::Duration::from_secs(1), fixture.next_frame())
            .await
            .expect("late permission must not wait for close");
        assert_eq!(
            (&late["id"], &late["result"]["outcome"]["outcome"]),
            (&json!(format!("permission-{OWNER}")), &json!("cancelled"))
        );
        fixture
            .agent
            .send(AgentInput::RawFrame(
                json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
            ))
            .unwrap();

        // The actor must settle the prompt before handling this replay. Keep the owner's queue
        // full until then so its terminal result must use the deferred slot.
        let mut replay = fixture.manager.load_session(load()).await.unwrap();
        let mut replayed = String::new();
        let mut replay_terminal = Vec::new();
        while let Some(item) = replay.recv().await {
            match item.unwrap() {
                LoadSessionEvent::SessionUpdate { update, .. } => {
                    replayed.extend(message_text(&update));
                }
                LoadSessionEvent::TurnEnded { stop_reason, .. } => {
                    replay_terminal.push(stop_reason)
                }
                _ => {}
            }
        }
        let expected_text = updates.iter().filter_map(message_text).collect::<String>();
        assert_eq!(replayed, expected_text);
        assert_eq!(replay_terminal, vec![StopReason::Cancelled]);
        assert!(
            fixture.frames.try_recv().is_err(),
            "no duplicate replies or resend"
        );

        for expected in &updates[..capacity] {
            match owner.recv().await.expect("admitted update").unwrap() {
                PromptSessionEvent::SessionUpdate { update, .. } => assert_eq!(&update, expected),
                item => panic!("unexpected owner item: {item:?}"),
            }
        }
        let error = owner
            .recv()
            .await
            .expect("overflow must be reported before EOF")
            .unwrap_err();
        assert_eq!(
            (error.public_error().code(), error.to_string().as_str()),
            ("internal_error", "prompt output queue overflowed")
        );
        assert!(owner.recv().await.is_none());
        assert!(owner.try_recv().is_none());
        assert_eq!(owner.end_cause(), Some(crate::PromptEndCause::Unknown));

        let history =
            ora_history::read_session_history(&fixture._directory.path().join("sessions"), OWNER)
                .unwrap();
        assert_eq!(history.integrity, HistoryIntegrity::Complete);
        let mut recorded = String::new();
        let mut terminal = Vec::new();
        for line in history.lines {
            match line.record {
                HistoryRecord::Update { update, .. } => {
                    recorded.extend(message_text(&update));
                }
                HistoryRecord::TurnEnded {
                    stop_reason,
                    ended_by,
                    failure,
                } => {
                    terminal.push((stop_reason, ended_by, failure.map(|failure| failure.code)));
                }
                _ => {}
            }
        }
        assert_eq!(recorded, expected_text);
        assert_eq!(
            terminal,
            vec![(StopReason::Cancelled, None, Some(TurnFailureCode::Internal))]
        );

        fixture
            .agent
            .send(AgentInput::Finish(NEIGHBOR.to_owned(), StopReason::EndTurn))
            .unwrap();
        assert_eq!(completion(&mut neighbor).await, StopReason::EndTurn);
        fixture.shutdown().await;
    });
}

/// Gives every admitted update an independently comparable payload.
fn numbered_chunk(index: usize) -> SessionUpdate {
    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
        format!("update-{index:03}"),
    ))))
}

/// Compares persisted text across the recorder's coalesced chunk boundaries.
fn message_text(update: &SessionUpdate) -> Option<&str> {
    if let SessionUpdate::AgentMessageChunk(chunk) = update
        && let ContentBlock::Text(text) = &chunk.content
    {
        return Some(&text.text);
    }
    None
}

/// A busy plugin can send more than one FIFO's worth without waiting for a
/// response. A continuously reading owner sees both tool and text updates in order.
#[test]
fn running_owner_drains_a_burst_larger_than_its_queue() {
    use agent_client_protocol_schema::v1::{ToolCall, ToolCallStatus};
    run_case(async {
        let mut fixture = Fixture::new().await;
        fixture.add_session(OWNER);
        let mut owner = opened(fixture.manager.prompt_session(prompt(OWNER)).await.unwrap()).await;
        assert_eq!(fixture.next_frame().await["method"], "session/prompt");
        let count = 2 * crate::CONTRACT_QUEUE_CAPACITY;
        let updates = (0..count)
            .map(|i| {
                let id = format!("item-{i}");
                if i % 2 == 0 {
                    SessionUpdate::ToolCall(
                        ToolCall::new(id, "read").status(ToolCallStatus::Completed),
                    )
                } else {
                    let mut chunk =
                        ContentChunk::new(ContentBlock::Text(TextContent::new(id.clone())));
                    chunk.message_id = Some(id.into());
                    SessionUpdate::AgentMessageChunk(chunk)
                }
            })
            .collect::<Vec<_>>();
        for update in &updates {
            fixture
                .agent
                .send(AgentInput::Update(SessionNotification::new(
                    OWNER,
                    update.clone(),
                )))
                .unwrap();
        }
        fixture
            .agent
            .send(AgentInput::Finish(OWNER.to_string(), StopReason::EndTurn))
            .unwrap();
        for expected in updates {
            match owner.recv().await.expect("admitted update").unwrap() {
                PromptSessionEvent::SessionUpdate { update, .. } => assert_eq!(update, expected),
                other => panic!("unexpected item: {other:?}"),
            }
        }
        assert_eq!(completion(&mut owner).await, StopReason::EndTurn);
        assert!(owner.recv().await.is_none());
        assert!(fixture.frames.try_recv().is_err());
        fixture.shutdown().await;
    });
}

/// An owner returning before the deadline receives the held update exactly once.
#[test]
fn a_free_slot_resumes_the_full_owner_in_order() {
    exercise_full_owner(false);
}

/// The target stop interrupts the capacity wait even behind a stale turn cancel.
#[test]
fn a_queued_stop_beats_output_overflow_and_preserves_the_prefix() {
    exercise_full_owner(true);
}

/// The follower observes the recorded update before the actor waits on its full owner.
fn exercise_full_owner(stop: bool) {
    run_case(async move {
        let mut fixture = Fixture::new().await;
        fixture.add_session(OWNER);
        let (mut owner, turn) = super::opened_with_turn_id(
            fixture.manager.prompt_session(prompt(OWNER)).await.unwrap(),
        )
        .await;
        assert_eq!(fixture.next_frame().await["method"], "session/prompt");
        let mut follower = fixture
            .manager
            .load_session(LoadSessionRequest {
                session_id: OWNER.into(),
            })
            .await
            .unwrap();
        while !matches!(
            follower.recv().await.unwrap().unwrap(),
            LoadSessionEvent::TurnStarted { .. }
        ) {}
        let capacity = crate::CONTRACT_QUEUE_CAPACITY;
        for i in 0..capacity {
            let update = numbered_chunk(i);
            fixture
                .agent
                .send(AgentInput::Update(SessionNotification::new(
                    OWNER,
                    update.clone(),
                )))
                .unwrap();
            assert_eq!(
                follower.recv().await.unwrap().unwrap(),
                LoadSessionEvent::session_update(update)
            );
        }
        fixture
            .supervisor
            .routes
            .route_event(SessionEvent::update(SessionNotification::new(
                OWNER,
                numbered_chunk(capacity),
            )))
            .unwrap();
        assert_eq!(
            follower.recv().await.unwrap().unwrap(),
            LoadSessionEvent::session_update(numbered_chunk(capacity))
        );
        let started = tokio::time::Instant::now();
        if !stop {
            for i in 0..=capacity {
                match owner.recv().await.unwrap().unwrap() {
                    PromptSessionEvent::SessionUpdate { update, .. } => {
                        assert_eq!(update, numbered_chunk(i))
                    }
                    other => panic!("unexpected item: {other:?}"),
                }
            }
            fixture
                .agent
                .send(AgentInput::Finish(OWNER.to_string(), StopReason::EndTurn))
                .unwrap();
            assert_eq!(completion(&mut owner).await, StopReason::EndTurn);
            assert!(owner.recv().await.is_none());
            assert!(fixture.frames.try_recv().is_err());
            fixture.shutdown().await;
            return;
        }
        for id in ["stale".to_string(), turn] {
            fixture
                .manager
                .cancel_session_prompt(ora_contracts::CancelSessionPromptRequest {
                    session_id: OWNER.to_string(),
                    node_run_id: None,
                    turn_id: Some(id),
                })
                .unwrap();
        }
        assert_eq!(fixture.next_frame().await["method"], "session/cancel");
        assert_eq!(tokio::time::Instant::now(), started);
        while let Some(event) = follower.recv().await {
            event.unwrap();
        }
        for i in 0..capacity {
            match owner.recv().await.unwrap().unwrap() {
                PromptSessionEvent::SessionUpdate { update, .. } => {
                    assert_eq!(update, numbered_chunk(i))
                }
                other => panic!("unexpected item: {other:?}"),
            }
        }
        assert!(matches!(
            owner.recv().await.unwrap().unwrap(),
            PromptSessionEvent::Completed {
                stop_reason: StopReason::Cancelled,
                ..
            }
        ));
        assert!(owner.recv().await.is_none());
        assert_eq!(owner.end_cause(), Some(crate::PromptEndCause::UserStopped));
        assert!(fixture.frames.try_recv().is_err());
        let h =
            ora_history::read_session_history(&fixture._directory.path().join("sessions"), OWNER)
                .unwrap();
        assert!(matches!(
            h.lines.last().map(|l| &l.record),
            Some(HistoryRecord::TurnEnded {
                stop_reason: StopReason::Cancelled,
                ended_by: Some(ora_history::TurnEndedBy::CallerCancel),
                failure: None
            })
        ));
        fixture.shutdown().await;
    });
}
