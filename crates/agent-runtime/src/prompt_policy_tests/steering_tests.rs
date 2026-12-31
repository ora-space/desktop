use super::assert_eq;
use super::*;
use ora_contracts::{SteerSessionRequest, SteeringInput, SteeringOutcome};

fn probe() -> SteerSessionRequest {
    SteerSessionRequest {
        session_id: "guide".into(),
        input: None,
    }
}
#[test]
fn steering_uses_one_attempt_and_waits_for_ack_before_terminal() {
    exercise_terminal(false);
}
#[test]
fn late_output_cannot_swallow_an_unload_while_steering_waits() {
    exercise_terminal(true);
}
fn exercise_terminal(unload: bool) {
    run_case(async move {
        let mut f = Fixture::new().await;
        let mut channel = f.supervisor.open_session_channel("guide", "guide").unwrap();
        channel.connection.steering_supported = true;
        f.add_session_with_channel("guide", crate::TitleAcquisition::disabled(), channel);
        let (mut stream, id) =
            opened_with_turn_id(f.manager.prompt_session(prompt("guide")).await.unwrap()).await;
        let initial = f.next_frame().await;
        let target = f
            .manager
            .steer_session(probe())
            .await
            .unwrap()
            .target
            .unwrap();
        assert_eq!(target.turn_id, id);
        let input = SteeringInput {
            target,
            message_id: uuid::Uuid::new_v4().to_string(),
            text: "adjust".into(),
        };
        let mut stale = input.clone();
        stale.target.attempt_id = uuid::Uuid::new_v4().to_string();
        let send = |input| SteerSessionRequest {
            input: Some(input),
            ..probe()
        };
        assert_eq!(
            f.manager.steer_session(send(stale)).await.unwrap().outcome,
            Some(SteeringOutcome::NotSent)
        );
        let manager = f.manager.clone();
        let req = send(input.clone());
        let result = tokio::spawn(async move { manager.steer_session(req).await.unwrap() });
        let frame = f.next_frame().await;
        assert_eq!(frame["method"], "_session/steering");
        assert_eq!(
            frame["params"]["_meta"]["steering"]["idleBehavior"],
            "promptRequired"
        );
        assert!(
            f.manager
                .steer_session(probe())
                .await
                .unwrap()
                .target
                .is_none()
        );
        let mut conflict = input.clone();
        conflict.text = "other".into();
        assert_eq!(
            f.manager
                .steer_session(send(conflict))
                .await
                .unwrap()
                .outcome,
            Some(SteeringOutcome::NotSent)
        );
        let reply = |id: &Value, result: Value| {
            AgentInput::RawFrame(json!({"jsonrpc":"2.0","id":id,"result":result}))
        };
        f.agent
            .send(reply(&initial["id"], json!({"stopReason":"end_turn"})))
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(!result.is_finished());
        let stop = if unload {
            for _ in 0..=crate::CONTRACT_QUEUE_CAPACITY {
                let update:SessionUpdate=serde_json::from_value(json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"late"}})).unwrap();
                f.agent
                    .send(AgentInput::Update(SessionNotification::new(
                        "guide", update,
                    )))
                    .unwrap();
                tokio::task::yield_now().await;
            }
            let manager = f.manager.clone();
            Some(tokio::spawn(async move {
                manager
                    .stop_session(ora_contracts::StopSessionRequest {
                        session_id: "guide".into(),
                    })
                    .await
            }))
        } else {
            f.manager
                .cancel_session_prompt(CancelSessionPromptRequest {
                    session_id: "guide".into(),
                    turn_id: Some(id),
                    node_run_id: None,
                })
                .unwrap();
            None
        };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!result.is_finished());
        f.agent
            .send(reply(&frame["id"], json!({"outcome":"injected"})))
            .unwrap();
        assert_eq!(
            result.await.unwrap().outcome,
            Some(SteeringOutcome::Injected)
        );
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
        if let Some(stop) = stop {
            stop.await.unwrap().unwrap();
            f.shutdown().await;
            return;
        }
        assert_eq!(
            f.manager.steer_session(send(input)).await.unwrap().outcome,
            Some(SteeringOutcome::Injected)
        );
        assert!(
            f.manager
                .steer_session(probe())
                .await
                .unwrap()
                .target
                .is_none()
        );
        assert!(f.frames.try_recv().is_err());
        f.shutdown().await;
    });
}

#[test]
fn missing_ack_never_restarts_the_budget_or_resends() {
    run_case(async {
        let mut f = Fixture::new().await;
        let mut channel = f.supervisor.open_session_channel("guide", "guide").unwrap();
        channel.connection.steering_supported = true;
        f.add_session_with_channel("guide", crate::TitleAcquisition::disabled(), channel);
        let mut stream = opened(f.manager.prompt_session(prompt("guide")).await.unwrap()).await;
        let initial = f.next_frame().await;
        let target = f
            .manager
            .steer_session(probe())
            .await
            .unwrap()
            .target
            .unwrap();
        let manager = f.manager.clone();
        let req = SteerSessionRequest {
            input: Some(SteeringInput {
                target,
                message_id: uuid::Uuid::new_v4().to_string(),
                text: "change".into(),
            }),
            ..probe()
        };
        let result = tokio::spawn(async move { manager.steer_session(req).await.unwrap() });
        let frame = f.next_frame().await;
        assert_eq!(frame["method"], "_session/steering");
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        f.agent
            .send(AgentInput::RawFrame(
                json!({"jsonrpc":"2.0","id":initial["id"],"result":{"stopReason":"end_turn"}}),
            ))
            .unwrap();
        let response = tokio::time::timeout(std::time::Duration::from_secs(6), result)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response.outcome, Some(SteeringOutcome::Unknown));
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
        assert!(
            f.manager
                .steer_session(probe())
                .await
                .unwrap()
                .target
                .is_none()
        );
        assert!(f.frames.try_recv().is_err());
        f.shutdown().await;
    });
}

fn attached(f: &Fixture) {
    let mut channel = f.supervisor.open_session_channel("guide", "guide").unwrap();
    channel.connection.steering_supported = true;
    f.add_session_with_channel("guide", crate::TitleAcquisition::disabled(), channel);
}
fn submission(target: ora_contracts::SteeringTarget) -> SteerSessionRequest {
    SteerSessionRequest {
        input: Some(SteeringInput {
            target,
            message_id: uuid::Uuid::new_v4().to_string(),
            text: "change".into(),
        }),
        ..probe()
    }
}
async fn steer(
    f: &mut Fixture,
) -> (
    Value,
    tokio::task::JoinHandle<ora_contracts::SteerSessionResponse>,
) {
    let target = f
        .manager
        .steer_session(probe())
        .await
        .unwrap()
        .target
        .unwrap();
    let manager = f.manager.clone();
    let result =
        tokio::spawn(async move { manager.steer_session(submission(target)).await.unwrap() });
    let frame = f.next_frame().await;
    assert_eq!(frame["method"], "_session/steering");
    (frame, result)
}
fn respond(f: &Fixture, frame: &Value, result: Value) {
    f.agent
        .send(AgentInput::RawFrame(
            json!({"jsonrpc":"2.0","id":frame["id"],"result":result}),
        ))
        .unwrap();
}
#[test]
fn unexpected_new_turn_cannot_rewrite_a_held_end_turn() {
    run_case(async {
        let mut f = Fixture::new().await;
        attached(&f);
        let mut stream = opened(f.manager.prompt_session(prompt("guide")).await.unwrap()).await;
        let initial = f.next_frame().await;
        let (frame, result) = steer(&mut f).await;
        respond(&f, &initial, json!({"stopReason":"end_turn"}));
        f.agent
            .send(AgentInput::Permission {
                session_id: "guide".into(),
                tool_call: json!({"toolCallId":"late"}),
            })
            .unwrap();
        let denied = f.next_frame().await;
        assert_eq!(denied["result"]["outcome"]["outcome"], "cancelled");
        respond(&f, &frame, json!({"outcome":"startedNewTurn"}));
        assert_eq!(
            result.await.unwrap().outcome,
            Some(SteeringOutcome::Unknown)
        );
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
        assert_eq!(
            f.manager.find_session("guide").unwrap().status,
            SessionStatus::Stopped
        );
        f.shutdown().await;
    });
}
#[test]
fn injected_guidance_forbids_stalled_prompt_resend() {
    run_case(async {
        let mut f = Fixture::new().await;
        attached(&f);
        let mut stream = opened(f.manager.prompt_session(prompt("guide")).await.unwrap()).await;
        assert_eq!(f.next_frame().await["method"], "session/prompt");
        let (frame, result) = steer(&mut f).await;
        respond(&f, &frame, json!({"outcome":"injected"}));
        assert_eq!(
            result.await.unwrap().outcome,
            Some(SteeringOutcome::Injected)
        );
        tokio::time::advance(Duration::from_secs(45)).await;
        assert_eq!(f.next_frame().await["method"], "session/cancel");
        let error = stream.recv().await.unwrap().unwrap_err();
        assert_eq!(
            error.public_error(),
            &ora_contracts::PublicError::AgentTimedOut(ora_contracts::EmptyErrorParams {})
        );
        assert!(f.frames.try_recv().is_err());
        f.shutdown().await;
    });
}
#[test]
fn workflow_and_permission_wait_reject_steering() {
    for workflow in [true, false] {
        run_case(async move {
            let mut f = Fixture::new().await;
            if !workflow {
                f.manager
                    .inner
                    .store
                    .managed
                    .lock()
                    .unwrap()
                    .push(WorkspaceId::new("workspace"));
            }
            attached(&f);
            let owner = if workflow {
                f.manager
                    .prompt_workflow_follow_up(
                        prompt("guide"),
                        PromptInactivityPolicy::Unbounded,
                        None,
                        false,
                    )
                    .await
                    .unwrap()
            } else {
                f.manager.prompt_session(prompt("guide")).await.unwrap()
            };
            let (mut stream, id) = opened_with_turn_id(owner).await;
            assert_eq!(f.next_frame().await["method"], "session/prompt");
            let target = if workflow {
                ora_contracts::SteeringTarget {
                    turn_id: id,
                    attempt_id: uuid::Uuid::new_v4().to_string(),
                }
            } else {
                let target = f
                    .manager
                    .steer_session(probe())
                    .await
                    .unwrap()
                    .target
                    .unwrap();
                f.agent.send(AgentInput::RawFrame(json!({"jsonrpc":"2.0","id":"ask","method":"session/request_permission","params":{"sessionId":"guide","toolCall":{"toolCallId":"edit","kind":"edit"},"options":[{"optionId":"once","name":"Once","kind":"allow_once"}]}}))).unwrap();
                assert!(matches!(
                    stream.recv().await.unwrap().unwrap(),
                    PromptSessionEvent::PermissionRequest(_)
                ));
                target
            };
            assert!(
                f.manager
                    .steer_session(probe())
                    .await
                    .unwrap()
                    .target
                    .is_none()
            );
            assert_eq!(
                f.manager
                    .steer_session(submission(target))
                    .await
                    .unwrap()
                    .outcome,
                Some(SteeringOutcome::NotSent)
            );
            assert!(f.frames.try_recv().is_err());
            drop(stream);
            f.shutdown().await;
        });
    }
}
fn models(current: &str) -> Value {
    json!([{"id":"model","name":"Model","category":"model","type":"select","currentValue":current,"options":[{"value":"default","name":"Default"},{"value":"chosen","name":"Chosen"}]}])
}
#[test]
fn unknown_steering_rebuilds_and_restores_the_confirmed_model_before_prompting() {
    run_case(async {
        let mut f = Fixture::new().await;
        attached(&f);
        let mut stream = opened(f.manager.prompt_session(prompt("guide")).await.unwrap()).await;
        let initial = f.next_frame().await;
        let update: SessionUpdate = serde_json::from_value(
            json!({"sessionUpdate":"config_option_update","configOptions":models("chosen")}),
        )
        .unwrap();
        f.agent
            .send(AgentInput::Update(SessionNotification::new(
                "guide", update,
            )))
            .unwrap();
        assert!(matches!(
            stream.recv().await.unwrap().unwrap(),
            PromptSessionEvent::SessionUpdate { .. }
        ));
        let (frame, result) = steer(&mut f).await;
        respond(&f, &frame, json!({"outcome":"failed"}));
        assert_eq!(
            result.await.unwrap().outcome,
            Some(SteeringOutcome::Unknown)
        );
        respond(&f, &initial, json!({"stopReason":"end_turn"}));
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
        let manager = f.manager.clone();
        let next = tokio::spawn(async move { manager.prompt_session(prompt("guide")).await });
        let new = f.next_frame().await;
        assert_eq!(new["method"], "session/new");
        respond(
            &f,
            &new,
            json!({"sessionId":"fresh","configOptions":models("default")}),
        );
        let config = f.next_frame().await;
        assert_eq!(config["method"], "session/set_config_option");
        assert_eq!(config["params"]["sessionId"], "fresh");
        assert_eq!(config["params"]["value"], "chosen");
        respond(&f, &config, json!({"configOptions":models("chosen")}));
        let mut owner = opened(next.await.unwrap().unwrap()).await;
        let sent = f.next_frame().await;
        assert_eq!(sent["method"], "session/prompt");
        assert_eq!(sent["params"]["sessionId"], "fresh");
        respond(&f, &sent, json!({"stopReason":"end_turn"}));
        assert_eq!(completion(&mut owner).await, StopReason::EndTurn);
        f.shutdown().await;
    });
}

#[test]
fn attached_follower_receives_durable_guidance_before_turn_end() {
    run_case(async {
        let mut f = Fixture::new().await;
        attached(&f);
        let mut stream = opened(f.manager.prompt_session(prompt("guide")).await.unwrap()).await;
        let initial = f.next_frame().await;
        let (frame, result) = steer(&mut f).await;
        let mut follower = f
            .manager
            .load_session(ora_contracts::LoadSessionRequest {
                session_id: "guide".into(),
            })
            .await
            .unwrap();
        while !matches!(
            follower.recv().await.unwrap().unwrap(),
            ora_contracts::LoadSessionEvent::TurnStarted { .. }
        ) {}
        respond(&f, &frame, json!({"outcome":"injected"}));
        assert_eq!(
            result.await.unwrap().outcome,
            Some(SteeringOutcome::Injected)
        );
        respond(&f, &initial, json!({"stopReason":"end_turn"}));
        let ora_contracts::LoadSessionEvent::SessionUpdate {
            update: SessionUpdate::UserMessageChunk(chunk),
            seq: Some(_),
            ..
        } = follower.recv().await.unwrap().unwrap()
        else {
            panic!("missing identified guidance")
        };
        assert!(chunk.message_id.unwrap().0.starts_with("ora.steer.v1/"));
        assert_eq!(
            chunk.content,
            ContentBlock::Text(TextContent::new("change"))
        );
        assert!(matches!(
            follower.recv().await.unwrap().unwrap(),
            ora_contracts::LoadSessionEvent::TurnEnded { .. }
        ));
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
        f.shutdown().await;
    });
}
