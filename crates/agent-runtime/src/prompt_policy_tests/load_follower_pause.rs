//! Exercises slow history-following views through the real prompt actor and ACP transport.

use super::{AgentInput, Fixture, completion, opened, prompt, run_case};
use agent_client_protocol_schema::v1::{SessionNotification, SessionUpdate, StopReason};
use ora_contracts::{LoadSessionEvent, LoadSessionRequest, PromptSessionEvent};
use pretty_assertions::assert_eq;
use serde_json::json;

const ID: &str = "follower-pause";
const HISTORY_TURNS: usize = 280;
const IPC_WINDOW: usize = 512;
const LIVE_UPDATES: usize = 300;

/// Supplies an ACP message update and waits for the owning stream to observe that exact update.
async fn publish(
    fixture: &Fixture,
    owner: &mut crate::SessionEventStream<PromptSessionEvent>,
    text: &str,
) -> SessionUpdate {
    let update: SessionUpdate = serde_json::from_value(json!({
        "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text }
    }))
    .unwrap();
    fixture
        .agent
        .send(AgentInput::Update(SessionNotification::new(
            ID,
            update.clone(),
        )))
        .unwrap();
    match owner.recv().await.unwrap().unwrap() {
        PromptSessionEvent::SessionUpdate {
            update: received, ..
        } => assert_eq!(&received, &update),
        other => panic!("expected owner's live update, got {other:?}"),
    }
    update
}

/// Paused replay and fresh loads deliver the whole ordered prefix and join the same active turn.
#[test]
fn slow_history_follower_resumes_in_order_and_reloads_the_completed_turn() {
    run_case(async {
        let mut fixture = Fixture::new().await;
        fixture.add_session(ID);
        for index in 0..HISTORY_TURNS {
            let mut seed = opened(fixture.manager.prompt_session(prompt(ID)).await.unwrap()).await;
            assert_eq!(fixture.next_frame().await["method"], "session/prompt");
            publish(&fixture, &mut seed, &format!("history-{index}")).await;
            fixture
                .agent
                .send(AgentInput::Finish(ID.to_owned(), StopReason::EndTurn))
                .unwrap();
            assert_eq!(completion(&mut seed).await, StopReason::EndTurn);
        }

        let mut owner = opened(
            fixture
                .manager
                .prompt_session_with_inactivity_policy(
                    prompt(ID),
                    ora_domain::PromptInactivityPolicy::Wait,
                )
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(fixture.next_frame().await["method"], "session/prompt");
        let load = || LoadSessionRequest {
            session_id: ID.to_owned(),
        };
        let mut paused = fixture.manager.load_session(load()).await.unwrap();
        let mut closing = fixture.manager.load_session(load()).await.unwrap();
        let mut fast = fixture.manager.load_session(load()).await.unwrap();
        let mut paused_prefix = Vec::new();
        for follower in [&mut paused, &mut closing] {
            assert_provider_configuration(follower).await;
            let mut prefix = Vec::new();
            for _ in 1..IPC_WINDOW {
                let event = follower.recv().await.unwrap().unwrap();
                assert!(!matches!(event, LoadSessionEvent::TurnStarted { .. }));
                prefix.push(event);
            }
            if paused_prefix.is_empty() {
                paused_prefix = prefix;
            } else {
                assert_eq!(prefix, paused_prefix);
            }
        }
        assert_provider_configuration(&mut fast).await;
        let (fast_prefix, boundary) = replay_until_live(&mut fast).await;
        assert_history(&fast_prefix);

        let mut expected_text = String::new();
        let mut live = Vec::new();
        for index in 0..LIVE_UPDATES {
            let text = format!("<{index:03}>");
            expected_text.push_str(&text);
            let update = publish(&fixture, &mut owner, &text).await;
            let event = LoadSessionEvent::session_update(update);
            assert_eq!(fast.recv().await.unwrap().unwrap(), event);
            live.push(event);
            if index == 15 {
                closing.cancel_and_wait().await.unwrap();
                assert!(closing.recv().await.is_none());
                assert!(
                    fixture.frames.try_recv().is_err(),
                    "closing a follower cancelled the owner"
                );
            }
        }
        let (remaining_prefix, paused_boundary) = replay_until_live(&mut paused).await;
        assert!(remaining_prefix.len() > 256);
        paused_prefix.extend(remaining_prefix);
        assert_eq!(
            (paused_prefix, paused_boundary),
            (fast_prefix.clone(), boundary.clone())
        );
        for event in live {
            assert_eq!(paused.recv().await.unwrap().unwrap(), event);
        }

        let mut resumed = fixture.manager.load_session(load()).await.unwrap();
        assert_provider_configuration(&mut resumed).await;
        let (resumed_prefix, resumed_boundary) = replay_until_live(&mut resumed).await;
        assert_eq!(resumed_boundary, boundary);
        assert_eq!(
            &resumed_prefix[..HISTORY_TURNS * 3],
            &fast_prefix[..HISTORY_TURNS * 3]
        );
        assert_history(&resumed_prefix);
        assert_eq!(resumed_prefix.len(), HISTORY_TURNS * 3 + 2);
        assert_eq!(
            resumed_prefix[HISTORY_TURNS * 3..]
                .iter()
                .filter_map(agent_text)
                .collect::<Vec<_>>(),
            vec![expected_text.as_str()]
        );
        let update = publish(&fixture, &mut owner, "<tail>").await;
        expected_text.push_str("<tail>");
        let next_event = LoadSessionEvent::session_update(update);
        for follower in [&mut paused, &mut fast, &mut resumed] {
            assert_eq!(follower.recv().await.unwrap().unwrap(), next_event);
        }
        fixture
            .agent
            .send(AgentInput::Finish(ID.to_owned(), StopReason::EndTurn))
            .unwrap();
        assert_eq!(completion(&mut owner).await, StopReason::EndTurn);
        for follower in [&mut paused, &mut fast, &mut resumed] {
            assert_eq!(
                follower.recv().await.unwrap().unwrap(),
                LoadSessionEvent::turn_ended(StopReason::EndTurn)
            );
            assert_eq!(
                follower.recv().await.unwrap().unwrap(),
                LoadSessionEvent::Completed
            );
            assert!(follower.recv().await.is_none());
        }

        let mut reloaded = fixture.manager.load_session(load()).await.unwrap();
        assert_provider_configuration(&mut reloaded).await;
        let mut history = Vec::new();
        while let Some(event) = reloaded.recv().await {
            history.push(event.unwrap());
        }
        assert_history(&history[..history.len() - 1]);
        assert_eq!(history.len(), HISTORY_TURNS * 3 + 4);
        assert_eq!(
            &history[..HISTORY_TURNS * 3],
            &fast_prefix[..HISTORY_TURNS * 3]
        );
        assert_eq!(
            history[HISTORY_TURNS * 3..]
                .iter()
                .filter_map(agent_text)
                .collect::<Vec<_>>(),
            vec![expected_text.as_str()]
        );
        assert_eq!(history.pop(), Some(LoadSessionEvent::Completed));
        assert!(matches!(
            history.pop(),
            Some(LoadSessionEvent::TurnEnded {
                stop_reason: StopReason::EndTurn,
                seq: Some(_),
                ..
            })
        ));
        fixture.shutdown().await;
    });
}

/// The attached provider's current configuration precedes the recorded conversation.
async fn assert_provider_configuration(view: &mut crate::SessionEventStream<LoadSessionEvent>) {
    assert_eq!(
        view.recv().await.unwrap().unwrap(),
        LoadSessionEvent::session_update(SessionUpdate::ConfigOptionUpdate(
            agent_client_protocol_schema::v1::ConfigOptionUpdate::new(Vec::new()),
        )),
    );
}

/// Collects every replay event up to the active turn boundary.
async fn replay_until_live(
    view: &mut crate::SessionEventStream<LoadSessionEvent>,
) -> (Vec<LoadSessionEvent>, LoadSessionEvent) {
    let mut prefix = Vec::new();
    loop {
        let event = view.recv().await.unwrap().unwrap();
        if matches!(event, LoadSessionEvent::TurnStarted { .. }) {
            return (prefix, event);
        }
        prefix.push(event);
    }
}

/// Verifies every seeded turn and rejects duplicate or out-of-order durable and pending positions.
fn assert_history(events: &[LoadSessionEvent]) {
    let mut previous = None;
    for event in events {
        let seq = match event {
            LoadSessionEvent::SessionUpdate { seq: Some(seq), .. }
            | LoadSessionEvent::TurnEnded { seq: Some(seq), .. } => *seq,
            other => panic!("unexpected replay record: {other:?}"),
        };
        assert!(previous.is_none_or(|previous| previous < seq));
        previous = Some(seq);
    }
    for (index, turn) in events[..HISTORY_TURNS * 3].chunks_exact(3).enumerate() {
        assert!(matches!(
            &turn[0],
            LoadSessionEvent::SessionUpdate {
                update: SessionUpdate::UserMessageChunk(_),
                ..
            }
        ));
        assert_eq!(
            agent_text(&turn[1]),
            Some(format!("history-{index}").as_str())
        );
        assert!(matches!(
            &turn[2],
            LoadSessionEvent::TurnEnded {
                stop_reason: StopReason::EndTurn,
                ..
            }
        ));
    }
}

/// Extracts either a replayed or a pending text record without depending on its sequence metadata.
fn agent_text(event: &LoadSessionEvent) -> Option<&str> {
    let LoadSessionEvent::SessionUpdate {
        update: SessionUpdate::AgentMessageChunk(chunk),
        ..
    } = event
    else {
        return None;
    };
    match &chunk.content {
        agent_client_protocol_schema::v1::ContentBlock::Text(text) => Some(&text.text),
        _ => None,
    }
}
