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

/// Bound the production reader by wire size so overload does not depend on
/// scheduling. The rejected frame is valid JSON and crosses only this route.
#[test]
fn reader_seal_preserves_live_disk_replay_and_neighbor() {
    run_case(async {
        let (release, gate) = tokio::sync::oneshot::channel();
        let mut fixture = Fixture::with_router_gate(false, Some(gate)).await;
        let budget = fixture.supervisor.current().unwrap().budget.unwrap();
        budget.limit_route(4, 2048);
        fixture.add_session(OWNER);
        fixture.add_session(NEIGHBOR);
        let mut owner = opened(fixture.manager.prompt_session(prompt(OWNER)).await.unwrap()).await;
        assert_eq!(fixture.next_frame().await["params"]["sessionId"], OWNER);
        let mut other = opened(
            fixture
                .manager
                .prompt_session(prompt(NEIGHBOR))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(fixture.next_frame().await["params"]["sessionId"], NEIGHBOR);
        let mut expected = String::new();
        for i in 0..3 {
            let update = numbered_chunk(i);
            expected.extend(message_text(&update));
            fixture
                .agent
                .send(AgentInput::Update(SessionNotification::new(
                    OWNER,
                    update.clone(),
                )))
                .unwrap();
        }
        for body in ["x".repeat(4096), "rejected tail".to_owned()] {
            fixture
                .agent
                .send(AgentInput::Update(SessionNotification::new(
                    OWNER,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(body),
                    ))),
                )))
                .unwrap();
        }
        // Three accepted frames and the seal must reach the peer before routing.
        release.send(4).unwrap();
        for i in 0..3 {
            let update = numbered_chunk(i);
            let PromptSessionEvent::SessionUpdate { update: seen, .. } =
                owner.recv().await.unwrap().unwrap()
            else {
                panic!("missing accepted prefix")
            };
            assert_eq!(seen, update);
        }
        let error = owner.recv().await.unwrap().unwrap_err();
        assert_eq!(error.to_string(), "session event queue overflowed");
        assert!(owner.recv().await.is_none());
        let mut replay = fixture
            .manager
            .load_session(LoadSessionRequest {
                session_id: OWNER.to_owned(),
            })
            .await
            .unwrap();
        let mut text = String::new();
        let mut ends = Vec::new();
        while let Some(item) = replay.recv().await {
            match item.unwrap() {
                LoadSessionEvent::SessionUpdate { update, .. } => {
                    text.extend(message_text(&update))
                }
                LoadSessionEvent::TurnEnded { stop_reason, .. } => ends.push(stop_reason),
                _ => {}
            }
        }
        assert_eq!(text, expected);
        assert_eq!(ends, vec![StopReason::Cancelled]);
        let history =
            ora_history::read_session_history(&fixture._directory.path().join("sessions"), OWNER)
                .unwrap();
        assert_eq!(history.integrity, HistoryIntegrity::Complete);
        let mut text = String::new();
        let mut failures = Vec::new();
        for line in history.lines {
            match line.record {
                HistoryRecord::Update { update, .. } => text.extend(message_text(&update)),
                HistoryRecord::TurnEnded { failure, .. } => {
                    failures.push(failure.map(|failure| failure.code))
                }
                _ => {}
            }
        }
        assert_eq!(text, expected);
        assert_eq!(failures, vec![Some(TurnFailureCode::Internal)]);
        fixture
            .agent
            .send(AgentInput::Finish(NEIGHBOR.to_owned(), StopReason::EndTurn))
            .unwrap();
        assert_eq!(completion(&mut other).await, StopReason::EndTurn);
        fixture.shutdown().await;
    });
}

/// Shutdown must finish peer-to-FIFO handoff before publishing connection loss.
#[tokio::test]
async fn generation_shutdown_hands_off_the_prefix_before_disconnect() {
    ora_logging::initialize_test_clock();
    let (release, gate) = tokio::sync::oneshot::channel();
    let fixture = Fixture::with_router_gate(false, Some(gate)).await;
    let mut channel = fixture
        .supervisor
        .open_session_channel(OWNER, OWNER)
        .unwrap();
    assert!(channel.events.max_capacity() > 16384);
    for index in 0..64 {
        fixture
            .agent
            .send(AgentInput::Update(SessionNotification::new(
                OWNER,
                numbered_chunk(index),
            )))
            .unwrap();
    }
    fixture.supervisor.shutdown.send(()).unwrap();
    release.send(64).unwrap();
    let terminal = tokio::time::timeout(std::time::Duration::from_secs(5), channel.controls.recv())
        .await
        .unwrap();
    assert!(matches!(
        terminal,
        Some(crate::routing::SessionControl::ConnectionLost(_))
    ));
    for index in 0..64 {
        let SessionEvent::Update(update, _) = channel.events.try_recv().unwrap() else {
            panic!("missing accepted update")
        };
        assert_eq!(update.update, numbered_chunk(index));
    }
    assert!(channel.events.try_recv().is_err());
    drop(channel);
    fixture.shutdown().await;
}

/// The reader must discard known late bodies before the exceptional queue.
#[tokio::test]
async fn abandoned_large_answers_do_not_end_the_generation() {
    ora_logging::initialize_test_clock();
    let mut fixture = Fixture::new().await;
    let connection = fixture.supervisor.current().unwrap();
    let budget = connection.budget.as_ref().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    for _ in 0..2 {
        let response = connection
            .client
            .send_direct_request::<_, serde_json::Value>("session/close", &json!({}))
            .await
            .unwrap();
        let frame = fixture.next_frame().await;
        drop(response);
        budget.control(
            &tx,
            json!({"jsonrpc":"2.0","id":frame["id"],"result":"a".repeat(9*1024*1024)}),
            9 * 1024 * 1024 + 128,
        );
    }
    assert!(rx.try_recv().is_err());
    fixture.shutdown().await;
}

/// Hold the oldest registration's close while keeping another prompt active.
async fn hold_close(
    setup: crate::NoSessionMcp,
) -> (
    Fixture,
    crate::SessionEventStream<PromptSessionEvent>,
    serde_json::Value,
) {
    ora_logging::initialize_test_clock();
    let mut fixture = Fixture::with_load_support(/*load_session_supported*/ true).await;
    fixture.add_session("busy");
    tokio::task::yield_now().await;
    let busy = opened(
        fixture
            .manager
            .prompt_session(prompt("busy"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(fixture.next_frame().await["params"]["sessionId"], "busy");
    let mut connection = fixture.supervisor.current().unwrap();
    connection.close_session_supported = true;
    fixture
        .state
        .send_replace(super::ConnectionState::Ready(connection.clone()));
    let channel = fixture
        .supervisor
        .open_session_channel("item-0", "item-0")
        .unwrap();
    fixture.add_session_with_setup(
        "item-0",
        crate::TitleAcquisition::disabled(),
        channel,
        setup,
    );
    tokio::task::yield_now().await;
    connection.close_session_supported = false;
    fixture
        .state
        .send_replace(super::ConnectionState::Ready(connection));
    for index in 1..crate::ingress::MAX_ROUTES {
        fixture.add_session(&format!("item-{index}"));
        tokio::task::yield_now().await;
    }
    let close = tokio::time::timeout(std::time::Duration::from_secs(4), fixture.next_frame())
        .await
        .unwrap();
    assert_eq!(close["method"], "session/close");
    assert_eq!(close["params"]["sessionId"], "item-0");
    (fixture, busy, close)
}

/// Complete local replay without waiting for any provider response.
async fn local_history(fixture: &Fixture) {
    let mut replay = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        fixture.manager.load_session(LoadSessionRequest {
            session_id: "item-0".to_owned(),
        }),
    )
    .await
    .expect("local history waited for the provider close")
    .unwrap();
    while let Some(event) = replay.recv().await {
        event.unwrap();
    }
}

/// The 129th registration leaves active work alone and the parked actor can
/// restore the provider session before its next prompt.
#[tokio::test]
async fn a_parked_conversation_reattaches_on_next_prompt() {
    parked_close(Interleave::History, Close::Reply).await;
}

/// A notification queued first must not block local replay.
#[tokio::test]
async fn parked_close_broadcast_then_history() {
    parked_close(Interleave::Broadcast, Close::Reply).await;
}

/// Only the sender targeting the parked registration must wait.
#[tokio::test]
async fn parked_close_direct_prompt() {
    parked_close(Interleave::Direct, Close::Reply).await;
}

/// Exercise both orders at the real close deadline without wall-clock sleeps.
#[tokio::test(start_paused = true)]
async fn parked_close_timeout() {
    parked_close(Interleave::Broadcast, Close::Timeout).await;
    parked_close(Interleave::Direct, Close::Timeout).await;
}

enum Interleave {
    History,
    Broadcast,
    Direct,
}
enum Close {
    Reply,
    Timeout,
}

/// Drive production admission and assert the order of actual ACP frames.
async fn parked_close(order: Interleave, close_result: Close) {
    let (setup, desired, active) = crate::NoSessionMcp::tracked();
    let broadcast = matches!(order, Interleave::Broadcast);
    let (mut fixture, mut busy, close) =
        hold_close(if broadcast { setup } else { Default::default() }).await;
    let close_sent = tokio::time::Instant::now();
    if broadcast {
        desired.send_replace(1);
        fixture.manager.notify_mcp_desired_changed();
    }
    let manager = fixture.manager.clone();
    let turn = manager.prompt_session(prompt("item-0"));
    tokio::pin!(turn);
    if matches!(order, Interleave::Direct) {
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut turn)
                .await
                .is_err()
        );
    } else {
        local_history(&fixture).await;
    }
    fixture
        .agent
        .send(AgentInput::Finish("busy".to_owned(), StopReason::EndTurn))
        .unwrap();
    assert_eq!(completion(&mut busy).await, StopReason::EndTurn);
    let mut neighbor = opened(
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            fixture.manager.prompt_session(prompt("item-1")),
        )
        .await
        .expect("neighbor waited for the provider close")
        .unwrap(),
    )
    .await;
    assert_eq!(fixture.next_frame().await["params"]["sessionId"], "item-1");
    fixture
        .agent
        .send(AgentInput::Finish("item-1".to_owned(), StopReason::EndTurn))
        .unwrap();
    assert_eq!(completion(&mut neighbor).await, StopReason::EndTurn);
    if matches!(order, Interleave::Direct) {
        manager
            .cancel_session_prompt(ora_contracts::CancelSessionPromptRequest {
                session_id: "item-0".into(),
                node_run_id: None,
                turn_id: Some("previous-turn".into()),
            })
            .unwrap();
        local_history(&fixture).await;
    }
    if broadcast {
        desired.send_replace(2);
        fixture.manager.notify_mcp_desired_changed();
        local_history(&fixture).await;
        assert_eq!(*active.borrow(), 0);
    } else if matches!(order, Interleave::History) {
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut turn)
                .await
                .is_err()
        );
    }
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), fixture.next_frame())
            .await
            .is_err(),
        "reattachment raced the pending close"
    );
    if matches!(close_result, Close::Reply) {
        fixture
            .agent
            .send(AgentInput::RawFrame(
                json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
            ))
            .unwrap();
    }
    // With a paused clock the first load must occur at the specified deadline.
    // Do not advance over an early timer or derive the oracle from the production budget.
    let deadline = close_sent + std::time::Duration::from_secs(5);
    // The watchdog bounds a missing frame, not the accepted arrival time.
    let watchdog = match close_result {
        Close::Reply => tokio::time::Instant::now() + std::time::Duration::from_secs(4),
        Close::Timeout => deadline + std::time::Duration::from_millis(1),
    };
    let load = tokio::select! {
        // The broadcast must converge even without a prompt driving refresh.
        _ = &mut turn, if !broadcast => panic!("prompt admitted without load"),
        frame = fixture.next_frame() => frame,
        _ = tokio::time::sleep_until(watchdog) => panic!("load missed the close deadline"),
    };
    if matches!(close_result, Close::Timeout) {
        assert_eq!(tokio::time::Instant::now(), deadline);
    }
    assert_eq!(load["method"], "session/load");
    assert_eq!(load["params"]["sessionId"], "item-0");
    fixture
        .agent
        .send(AgentInput::RawFrame(
            json!({"jsonrpc":"2.0","id":load["id"],"result":{}}),
        ))
        .unwrap();
    let mut stream = opened(turn.await.unwrap()).await;
    if broadcast {
        assert_eq!(*active.borrow(), 2);
    }
    assert_eq!(fixture.next_frame().await["method"], "session/prompt");
    fixture
        .agent
        .send(AgentInput::Finish("item-0".to_owned(), StopReason::EndTurn))
        .unwrap();
    assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
    fixture.shutdown().await;
}

/// A parked Desktop session waits for a send, even after two MCP broadcasts.
#[tokio::test(start_paused = true)]
async fn parked_close_desktop_loads_latest_mcp_on_next_send() {
    for revisions in [&[2][..], &[3], &[3, 4], &[3, 4, 5]] {
        desktop_next_send(Close::Reply, revisions).await;
        desktop_next_send(Close::Timeout, revisions).await;
    }
}

/// An attached Desktop session with independently controlled Desired and Active revisions.
async fn attached_desktop() -> (
    Fixture,
    tokio::sync::watch::Sender<u64>,
    tokio::sync::watch::Receiver<u64>,
) {
    let (setup, desired, active) = crate::NoSessionMcp::tracked();
    (attached_mcp(setup.on_demand()).await, desired, active)
}

/// Install one already attached actor with the supplied host policy.
async fn attached_mcp(setup: crate::NoSessionMcp) -> Fixture {
    ora_logging::initialize_test_clock();
    let fixture = Fixture::with_load_support(/*load_session_supported*/ true).await;
    let channel = fixture
        .supervisor
        .open_session_channel("item-0", "item-0")
        .unwrap();
    fixture.add_session_with_setup(
        "item-0",
        crate::TitleAcquisition::disabled(),
        channel,
        setup,
    );
    fixture
}

/// Explicit stop also drops the binding before the next on-demand restore.
#[tokio::test(start_paused = true)]
async fn stopped_desktop_loads_unannounced_mcp_once() {
    let (fixture, desired, active) = attached_desktop().await;
    fixture
        .manager
        .stop_session(ora_contracts::StopSessionRequest {
            session_id: "item-0".into(),
        })
        .await
        .unwrap();
    desired.send_replace(2);
    fixture.manager.notify_mcp_desired_changed();
    local_history(&fixture).await;
    assert_desktop_loads(fixture, desired, active, &[3], /*reply_deadline*/ None).await;
}

/// An already attached session must also catch changes during successive refreshes.
#[tokio::test(start_paused = true)]
async fn live_desktop_rechecks_mcp_until_current() {
    let (fixture, desired, active) = attached_desktop().await;
    assert_desktop_loads(
        fixture,
        desired,
        active,
        &[3, 4, 5, 6],
        /*reply_deadline*/ None,
    )
    .await;
}

/// A broadcast observed during load can already be obsolete by the response.
#[tokio::test(start_paused = true)]
async fn live_desktop_supersedes_an_intermediate_broadcast() {
    for latest in [5, 3] {
        let (mut fixture, desired, active) = attached_desktop().await;
        let manager = fixture.manager.clone();
        desired.send_replace(3);
        let turn = manager.prompt_session(prompt("item-0"));
        tokio::pin!(turn);
        let mut loads = Vec::new();
        let admitted = loop {
            let frame = tokio::select! {
                biased;
                result = &mut turn => break result.unwrap(),
                frame = fixture.next_frame() => frame,
            };
            assert_eq!(frame["method"], "session/load");
            loads.push(frame["params"]["mcpServers"][0]["command"].clone());
            assert!(loads.len() <= 2, "repeated load: {loads:?}");
            if loads.len() == 1 {
                desired.send_replace(4);
                manager.notify_mcp_desired_changed();
                // ReadOptions follows the notification in the actor's command queue.
                manager
                    .get_session_options(ora_contracts::GetSessionOptionsRequest {
                        session_id: "item-0".into(),
                    })
                    .await
                    .unwrap();
                desired.send_replace(latest);
            }
            fixture
                .agent
                .send(AgentInput::RawFrame(
                    json!({"jsonrpc":"2.0","id":frame["id"],"result":{}}),
                ))
                .unwrap();
        };
        let expected = if latest == 3 {
            vec![json!("server-3")]
        } else {
            vec![json!("server-3"), json!("server-5")]
        };
        assert_eq!(loads, expected);
        assert_eq!(*active.borrow(), latest);
        let mut stream = opened(admitted).await;
        assert_eq!(fixture.next_frame().await["method"], "session/prompt");
        fixture
            .agent
            .send(AgentInput::Finish("item-0".into(), StopReason::EndTurn))
            .unwrap();
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
        fixture.shutdown().await;
    }
}

/// Identity-preserving hosts own the last check and may reject a changed target.
#[tokio::test(start_paused = true)]
async fn preserving_host_commits_after_one_admission_refresh() {
    let (setup, desired, active) = crate::NoSessionMcp::tracked();
    let mut fixture = attached_mcp(setup).await;
    let manager = fixture.manager.clone();
    let (commit, mut observed) = tokio::sync::oneshot::channel();
    desired.send_replace(3);
    let turn = manager.prompt_session_with_admission(
        prompt("item-0"),
        agent_client_protocol_schema::v1::MessageId::new("turn-1"),
        move || {
            commit.send(*active.borrow()).unwrap();
            Err(crate::RuntimeError::mcp_retry_required())
        },
    );
    tokio::pin!(turn);
    let load = tokio::select! {
        _ = &mut turn => panic!("commit before refresh"),
        frame = fixture.next_frame() => frame,
    };
    assert_eq!(load["method"], "session/load");
    desired.send_replace(4);
    fixture
        .agent
        .send(AgentInput::RawFrame(
            json!({"jsonrpc":"2.0","id":load["id"],"result":{}}),
        ))
        .unwrap();
    tokio::select! {
        result = turn => assert!(result.err().expect("host rejection ignored").is_mcp_admission()),
        frame = fixture.next_frame() => panic!("unexpected frame before commit: {frame}"),
    }
    assert_eq!(observed.try_recv().unwrap(), 3);
    assert!(fixture.frames.try_recv().is_err());
    fixture.shutdown().await;
}

/// A rejected catch-up load must not admit a prompt on the last successful snapshot.
#[tokio::test(start_paused = true)]
async fn live_desktop_rejects_failed_mcp_catch_up() {
    use std::time::Duration;
    let (mut fixture, desired, active) = attached_desktop().await;
    let manager = fixture.manager.clone();
    desired.send_replace(3);
    let turn = manager.prompt_session(prompt("item-0"));
    tokio::pin!(turn);
    for revision in [3, 5] {
        let load = tokio::select! {
            _ = &mut turn => panic!("admission settled before revision {revision}"),
            frame = tokio::time::timeout(Duration::from_secs(1), fixture.next_frame()) => frame.unwrap(),
        };
        assert_eq!(load["method"], "session/load");
        assert_eq!(
            load["params"]["mcpServers"][0]["command"],
            format!("server-{revision}")
        );
        let reply = if revision == 3 {
            // Neither change has been broadcast. Only the last one should be loaded.
            desired.send_replace(4);
            desired.send_replace(5);
            json!({"jsonrpc":"2.0","id":load["id"],"result":{}})
        } else {
            json!({"jsonrpc":"2.0","id":load["id"],"error":{"code":-32603,"message":"load rejected"}})
        };
        fixture.agent.send(AgentInput::RawFrame(reply)).unwrap();
    }
    let error = tokio::time::timeout(Duration::from_secs(1), turn)
        .await
        .unwrap()
        .err()
        .expect("stale send admitted");
    assert!(error.is_mcp_admission(), "{error:?}");
    assert_eq!(*active.borrow(), 3);
    assert!(fixture.frames.try_recv().is_err());
    fixture.shutdown().await;
}

/// Each revision must load exactly once, including changes during the restore.
async fn desktop_next_send(outcome: Close, revisions: &[u64]) {
    use std::time::Duration;
    let (setup, desired, active) = crate::NoSessionMcp::tracked();
    let (mut fixture, _busy, close) = hold_close(setup.on_demand()).await;
    let close_sent = tokio::time::Instant::now();
    let manager = fixture.manager.clone();
    for revision in [1, 2] {
        desired.send_replace(revision);
        manager.notify_mcp_desired_changed();
        local_history(&fixture).await;
    }
    if matches!(outcome, Close::Reply) {
        fixture
            .agent
            .send(AgentInput::RawFrame(
                json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
            ))
            .unwrap();
    }
    // A missing reply must not silently fall back to timeout in the reply case.
    let quiet_window = match outcome {
        Close::Reply => Duration::from_secs(1),
        Close::Timeout => Duration::from_secs(6),
    };
    assert!(
        tokio::time::timeout(quiet_window, fixture.next_frame())
            .await
            .is_err(),
        "broadcast attached a parked Desktop session"
    );
    local_history(&fixture).await;
    let reply_deadline =
        matches!(outcome, Close::Reply).then_some(close_sent + Duration::from_secs(5));
    assert_desktop_loads(fixture, desired, active, revisions, reply_deadline).await;
}

/// Observe the actual load sequence, then verify the prompt uses the last revision.
async fn assert_desktop_loads(
    mut fixture: Fixture,
    desired: tokio::sync::watch::Sender<u64>,
    active: tokio::sync::watch::Receiver<u64>,
    revisions: &[u64],
    reply_deadline: Option<tokio::time::Instant>,
) {
    use std::time::Duration;
    let manager = fixture.manager.clone();
    assert_eq!(*active.borrow(), 0);
    assert!(fixture.frames.try_recv().is_err());

    if revisions[0] != 2 {
        desired.send_replace(revisions[0]);
    }
    let turn = manager.prompt_session(prompt("item-0"));
    tokio::pin!(turn);
    for (index, revision) in revisions.iter().enumerate() {
        let load = tokio::select! {
            _ = &mut turn => panic!("send settled before loading revision {revision}"),
            frame = tokio::time::timeout(Duration::from_secs(1), fixture.next_frame()) => frame.unwrap(),
        };
        assert_eq!(load["method"], "session/load");
        assert_eq!(load["params"]["sessionId"], "item-0");
        let servers = load["params"]["mcpServers"].as_array().unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0]["name"], "official/tracked");
        assert_eq!(servers[0]["command"], format!("server-{revision}"));
        if index == 0 {
            if let Some(deadline) = reply_deadline {
                assert!(tokio::time::Instant::now() < deadline);
            }
            assert_eq!(*active.borrow(), 0);
        }
        // Change Desired without a broadcast while the previous load is in flight.
        if let Some(next) = revisions.get(index + 1) {
            desired.send_replace(*next);
        }
        fixture
            .agent
            .send(AgentInput::RawFrame(
                json!({"jsonrpc":"2.0","id":load["id"],"result":{}}),
            ))
            .unwrap();
    }
    let admitted = tokio::select! {
        biased;
        result = &mut turn => result.unwrap(),
        frame = fixture.next_frame() => panic!("unexpected frame before admission: {frame}"),
    };
    let mut stream = opened(admitted).await;
    assert_eq!(*active.borrow(), *revisions.last().unwrap());
    let sent = fixture.next_frame().await;
    assert_eq!(sent["method"], "session/prompt");
    assert_eq!(sent["params"]["sessionId"], "item-0");
    fixture
        .agent
        .send(AgentInput::Finish("item-0".into(), StopReason::EndTurn))
        .unwrap();
    assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
    fixture.shutdown().await;
}

/// Even a successful close cannot admit a send that lost its owner in the meantime.
#[tokio::test(start_paused = true)]
async fn parked_close_rechecks_ownership_before_readmission() {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    #[derive(Default)]
    struct Reservation(std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>);
    impl crate::PromptReservation for Reservation {
        // Simulate a concurrent change while the host verifies the checkout.
        fn verify_cwd(&self, _: &std::path::Path) -> Result<(), crate::RuntimeError> {
            if let Some(on_verify) = self.0.lock().unwrap().take() {
                on_verify();
            }
            Ok(())
        }
        fn mark_stop_unconfirmed(&self) {}
    }
    enum Change {
        CancelSession,
        CancelTurn,
        CancelSessionAfterClose,
        CancelTurnAfterClose,
        ReplaceSupervisor,
        RotateDuringReservation,
        CancelDuringReservation,
        CancelDuringFinalCheck,
        CancelDuringLoad,
        Stop,
        Delete,
        ReplaceActor,
        EndGeneration,
    }
    for change in [
        Change::CancelSession,
        Change::CancelTurn,
        Change::CancelSessionAfterClose,
        Change::CancelTurnAfterClose,
        Change::ReplaceSupervisor,
        Change::RotateDuringReservation,
        Change::CancelDuringReservation,
        Change::CancelDuringFinalCheck,
        Change::CancelDuringLoad,
        Change::Stop,
        Change::Delete,
        Change::ReplaceActor,
        Change::EndGeneration,
    ] {
        let (mut fixture, mut busy, close) = hold_close(Default::default()).await;
        fixture
            .agent
            .send(AgentInput::Finish("busy".into(), StopReason::EndTurn))
            .unwrap();
        assert_eq!(completion(&mut busy).await, StopReason::EndTurn);
        let manager = fixture.manager.clone();
        let reservation = Arc::new(Reservation::default());
        manager.inner.directory.set_reservation(reservation.clone());
        let turn = manager.prompt_session(prompt("item-0"));
        tokio::pin!(turn);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut turn)
                .await
                .is_err()
        );
        local_history(&fixture).await;
        assert_eq!(
            Arc::strong_count(&reservation),
            2,
            "waiting send retained the workspace"
        );
        let cancel_session = || {
            manager
                .cancel_session_prompt(ora_contracts::CancelSessionPromptRequest {
                    session_id: "item-0".into(),
                    node_run_id: None,
                    turn_id: None,
                })
                .unwrap()
        };
        let cancel_turn = || {
            manager
                .cancel_turn_prompt(
                    "item-0",
                    tokio::time::Instant::now() + crate::CANCELLATION_GRACE,
                )
                .unwrap()
        };
        if matches!(change, Change::CancelSession) {
            cancel_session();
        }
        if matches!(change, Change::CancelTurn) {
            cancel_turn();
        }
        fixture
            .agent
            .send(AgentInput::RawFrame(
                json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
            ))
            .unwrap();
        // Keep the caller unpolled until after the close and lifecycle mutation.
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        match change {
            Change::CancelSession | Change::CancelTurn => {}
            Change::CancelSessionAfterClose => {
                cancel_session();
            }
            Change::CancelTurnAfterClose => {
                cancel_turn();
            }
            Change::ReplaceSupervisor => {
                let session = manager.find_session("item-0").unwrap();
                let mut replacement = fixture.supervisor.clone();
                replacement.routes = Arc::default();
                // A full budget can independently reject attach on the empty registry.
                // Prove we rejected the wrong owner before trying the checkout at all.
                *reservation.0.lock().unwrap() =
                    Some(Box::new(|| panic!("resumed on a different supervisor")));
                manager
                    .inner
                    .connections
                    .supervisors
                    .write()
                    .unwrap()
                    .insert(session.agent_ref, replacement);
            }
            Change::Stop => {
                manager
                    .stop_session(ora_contracts::StopSessionRequest {
                        session_id: "item-0".to_owned(),
                    })
                    .await
                    .unwrap();
            }
            Change::Delete => {
                manager.delete_session("item-0").await.unwrap();
            }
            Change::ReplaceActor => {
                let _guard = manager.inner.lifecycle.lock().await;
                let session = manager.find_session("item-0").unwrap();
                manager.actors_write().unwrap().remove(&session.id);
                manager.actor_for(session).unwrap();
            }
            Change::CancelDuringReservation
            | Change::CancelDuringFinalCheck
            | Change::CancelDuringLoad => {
                if !matches!(change, Change::CancelDuringReservation) {
                    let load = tokio::select! {
                        _ = &mut turn => panic!("send settled before the restore"),
                        frame = fixture.next_frame() => frame,
                    };
                    assert_eq!(load["method"], "session/load");
                    if matches!(change, Change::CancelDuringLoad) {
                        cancel_session();
                    }
                    fixture
                        .agent
                        .send(AgentInput::RawFrame(
                            json!({"jsonrpc":"2.0","id":load["id"],"result":{}}),
                        ))
                        .unwrap();
                }
                if !matches!(change, Change::CancelDuringLoad) {
                    let caller = manager.clone();
                    *reservation.0.lock().unwrap() = Some(Box::new(move || {
                        caller
                            .cancel_session_prompt(ora_contracts::CancelSessionPromptRequest {
                                session_id: "item-0".into(),
                                node_run_id: None,
                                turn_id: None,
                            })
                            .unwrap();
                    }));
                }
            }
            Change::EndGeneration | Change::RotateDuringReservation => {
                // Keep a usable replacement so a missing check really would issue a load.
                let mut next = fixture.supervisor.current().unwrap();
                next.generation += 1;
                let active = fixture.supervisor.active_generation.clone();
                let state = fixture.state.clone();
                let rotate = move || {
                    active.store(next.generation, Ordering::Release);
                    state.send_replace(super::ConnectionState::Ready(next));
                };
                if matches!(change, Change::RotateDuringReservation) {
                    *reservation.0.lock().unwrap() = Some(Box::new(rotate));
                } else {
                    rotate();
                }
            }
        }
        tokio::select! {
            result = tokio::time::timeout(std::time::Duration::from_secs(1), turn) => {
                let error = result.unwrap().err().expect("stale prompt was admitted");
                if !matches!(change, Change::Delete | Change::ReplaceActor | Change::EndGeneration
                    | Change::ReplaceSupervisor | Change::RotateDuringReservation) {
                    assert!(matches!(error.public_error(), ora_contracts::PublicError::PromptCancelled(_)));
                }
            },
            frame = fixture.next_frame() => panic!("stale prompt reached provider: {frame}"),
        }
        assert!(fixture.frames.try_recv().is_err());
        assert_eq!(
            reservation.0.lock().unwrap().is_some(),
            matches!(change, Change::ReplaceSupervisor)
        );
        if matches!(change, Change::Stop) {
            // Stop fences only old admissions. A new user send may still restore the binding.
            let fresh = manager.prompt_session(prompt("item-0"));
            tokio::pin!(fresh);
            let load = tokio::select! {
                _ = &mut fresh => panic!("new send settled before restoring the provider"),
                frame = fixture.next_frame() => frame,
            };
            assert_eq!(load["method"], "session/load");
            assert_eq!(load["params"]["sessionId"], "item-0");
            fixture
                .agent
                .send(AgentInput::RawFrame(
                    json!({"jsonrpc":"2.0","id":load["id"],"result":{}}),
                ))
                .unwrap();
            let mut stream = opened(fresh.await.unwrap()).await;
            assert_eq!(fixture.next_frame().await["method"], "session/prompt");
            fixture
                .agent
                .send(AgentInput::Finish("item-0".into(), StopReason::EndTurn))
                .unwrap();
            assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
        }
        fixture.shutdown().await;
    }
}

/// Stop must discard both deferred work items but still join the original close.
#[tokio::test(start_paused = true)]
async fn parked_close_stop_retires_waiter_before_reply() {
    stop_while_closing(Close::Reply).await;
    stop_while_closing(Close::Timeout).await;
}

/// Losing the connection before the close settles is not a user cancellation.
#[tokio::test(start_paused = true)]
async fn parked_close_generation_loss_reports_unavailability() {
    let (fixture, _busy, close) = hold_close(Default::default()).await;
    let manager = fixture.manager.clone();
    let turn = manager.prompt_session(prompt("item-0"));
    tokio::pin!(turn);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), &mut turn)
            .await
            .is_err()
    );
    fixture
        .supervisor
        .active_generation
        .store(0, std::sync::atomic::Ordering::Release);
    fixture
        .agent
        .send(AgentInput::RawFrame(
            json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
        ))
        .unwrap();
    let error = turn.await.err().expect("lost generation was admitted");
    assert!(
        matches!(
            error.public_error(),
            ora_contracts::PublicError::AgentRuntimeUnavailable(_)
        ),
        "{error:?}"
    );
    fixture.shutdown().await;
}

/// Retiring a binding during a real switch is not an explicit user stop.
#[tokio::test(start_paused = true)]
async fn parked_close_switch_does_not_report_user_cancellation() {
    let (mut fixture, _busy, close) = hold_close(Default::default()).await;
    let mut target = Fixture::with_load_support(/*load_session_supported*/ true).await;
    let manager = fixture.manager.clone();
    let agent = "official/other.agent";
    manager
        .inner
        .connections
        .supervisors
        .write()
        .unwrap()
        .insert(
            ora_domain::AgentRef::parse(agent).unwrap(),
            target.supervisor.clone(),
        );
    let turn = manager.prompt_session(prompt("item-0"));
    tokio::pin!(turn);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), &mut turn)
            .await
            .is_err()
    );
    let switch = manager.switch_agent(ora_contracts::SwitchSessionAgentRequest {
        session_id: "item-0".into(),
        agent_ref: agent.into(),
        model: None,
    });
    tokio::pin!(switch);
    let new = tokio::select! {
        _ = &mut switch => panic!("switch skipped provider creation"),
        frame = target.next_frame() => frame,
    };
    assert_eq!(new["method"], "session/new");
    target
        .agent
        .send(AgentInput::RawFrame(
            json!({"jsonrpc":"2.0","id":new["id"],"result":{"sessionId":"replacement"}}),
        ))
        .unwrap();
    let error = tokio::select! {
        _ = &mut switch => panic!("switch skipped the old close"),
        result = tokio::time::timeout(std::time::Duration::from_secs(1), turn) => result.unwrap().err().expect("stale send was admitted"),
    };
    assert!(
        matches!(
            error.public_error(),
            ora_contracts::PublicError::AgentRuntimeUnavailable(_)
        ),
        "{error:?}"
    );
    fixture
        .agent
        .send(AgentInput::RawFrame(
            json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
        ))
        .unwrap();
    assert_eq!(switch.await.unwrap().session.agent_ref, agent);
    assert!(fixture.frames.try_recv().is_err());
    assert!(target.frames.try_recv().is_err());
    fixture.shutdown().await;
    target.shutdown().await;
}

/// The send must settle before Stop joins the old registration.
async fn stop_while_closing(outcome: Close) {
    let (setup, desired, active) = crate::NoSessionMcp::tracked();
    let (mut fixture, mut busy, close) = hold_close(setup).await;
    fixture
        .agent
        .send(AgentInput::Finish("busy".into(), StopReason::EndTurn))
        .unwrap();
    assert_eq!(completion(&mut busy).await, StopReason::EndTurn);
    let manager = fixture.manager.clone();
    desired.send_replace(1);
    manager.notify_mcp_desired_changed();
    let turn = manager.prompt_session(prompt("item-0"));
    tokio::pin!(turn);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), &mut turn)
            .await
            .is_err()
    );
    local_history(&fixture).await;
    let stop = manager.stop_session(ora_contracts::StopSessionRequest {
        session_id: "item-0".into(),
    });
    tokio::pin!(stop);
    tokio::select! {
        _ = &mut stop => panic!("stop skipped the old close"),
        result = tokio::time::timeout(std::time::Duration::from_secs(1), turn) => {
            let error = result.unwrap().err().expect("stopped turn was admitted");
            assert!(matches!(error.public_error(), ora_contracts::PublicError::PromptCancelled(_)), "{error:?}");
        },
    }
    if matches!(outcome, Close::Reply) {
        fixture
            .agent
            .send(AgentInput::RawFrame(
                json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
            ))
            .unwrap();
    } else {
        tokio::time::advance(crate::CANCELLATION_GRACE).await;
    }
    stop.await.unwrap();
    assert_eq!(*active.borrow(), 0);
    assert!(fixture.frames.try_recv().is_err());
    fixture.shutdown().await;
}
