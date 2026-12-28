//! Saturates only the owning stream while the live follower keeps pace with the actor.

use super::{AgentInput, Fixture, completion, opened, prompt, run_case};
use agent_client_protocol_schema::v1::{
    ContentBlock, ContentChunk, SessionNotification, SessionUpdate, StopReason, TextContent,
};
use ora_contracts::{LoadSessionEvent, LoadSessionRequest, PromptSessionEvent};
use ora_history::{HistoryIntegrity, HistoryRecord, TurnFailureCode};
use pretty_assertions::assert_eq;

const OWNER: &str = "slow-owner";
const NEIGHBOR: &str = "neighbor";

/// The owner drains the admitted prefix before one error, while its history and other sessions
/// remain readable and usable.
#[test]
fn prompt_output_overflow_delivers_an_ordered_prefix_and_explicit_error() {
    run_case(async {
        let mut fixture = Fixture::new().await;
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
        for update in &updates {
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
        let cancel = fixture.next_frame().await;
        assert_eq!(
            (&cancel["method"], &cancel["params"]["sessionId"]),
            (
                &serde_json::json!("session/cancel"),
                &serde_json::json!(OWNER)
            )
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
