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
    run_case(async {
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
        f.manager
            .cancel_session_prompt(CancelSessionPromptRequest {
                session_id: "guide".into(),
                turn_id: Some(id),
                node_run_id: None,
            })
            .unwrap();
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
