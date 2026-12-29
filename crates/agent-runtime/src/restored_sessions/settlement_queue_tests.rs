use super::*;
use agent_client_protocol_schema::v1::ContentChunk;
use tokio::time::timeout;

/// Exercises a real generation router while the peer keeps stdout open and leaves stdin unread.
#[tokio::test]
async fn required_settlement_overflow_ends_only_the_blocked_generation() {
    ora_logging::initialize_test_clock();
    let (flood, release) = oneshot::channel();
    let mut blocked =
        ReviewDrainFixture::new_with(|mut reader, mut writer, _, frames, exited| async move {
            async fn send(writer: &mut DuplexStream, frame: Value) -> std::io::Result<()> {
                write_message(
                    writer,
                    &json!({
                        "jsonrpc": "2.0", "method": "agent/acp", "params": frame,
                    }),
                )
                .await
            }
            write_message(
                &mut writer,
                &json!({
                    "jsonrpc":"2.0", "method":"ora/register",
                    "params":{"methods":[], "emits":["agent/acp"]},
                }),
            )
            .await
            .unwrap();
            let prompt = read_message(&mut reader).await.unwrap().unwrap()["params"].clone();
            frames.send(prompt).unwrap();

            let update = SessionNotification::new(
                "blocked".to_string(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("accepted prefix"),
                ))),
            );
            send(
                &mut writer,
                json!({
                    "jsonrpc":"2.0", "method":"session/update", "params":update,
                }),
            )
            .await
            .unwrap();
            release.await.unwrap();

            // The process does not read stdin again. These small synthetic requests saturate the
            // reserved lane after one response blocks in the real 64 KiB pipe.
            for sequence in 0..384 {
                let request = json!({
                    "jsonrpc": "2.0",
                    "id": format!("permission-{sequence}-{}", "x".repeat(2048)),
                    "method": "session/request_permission",
                    "params": {
                        "sessionId": "no-route",
                        "toolCall": { "toolCallId": "fixture", "title": "fixture" },
                        "options": [],
                    },
                });
                if send(&mut writer, request).await.is_err() {
                    break;
                }
            }
            // Leave both pipes open until the process owner reaps the terminated generation.
            exited.closed().await;
        })
        .await;
    let route = blocked
        .supervisor
        .open_session_channel("blocked", "blocked")
        .unwrap();
    blocked.add_session_with(
        "blocked",
        crate::TitleAcquisition::disabled(),
        Some(route),
        LiveMcpState::Active(crate::SessionMcpRevision::default()),
    );

    let mut healthy = Fixture::new().await;
    healthy.add_session("healthy");
    let mut other = opened(
        healthy
            .manager
            .prompt_session(prompt("healthy"))
            .await
            .unwrap(),
    )
    .await;
    std::assert_eq!(healthy.next_frame().await["method"], "session/prompt");

    let mut turn = opened(
        blocked
            .manager
            .prompt_session(prompt("blocked"))
            .await
            .unwrap(),
    )
    .await;
    std::assert_eq!(blocked.next_frame().await["method"], "session/prompt");
    let first = timeout(Duration::from_secs(2), turn.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(
        first,
        PromptSessionEvent::SessionUpdate {
            update: SessionUpdate::AgentMessageChunk(_),
            ..
        }
    ));

    flood.send(()).unwrap();
    let terminal = timeout(Duration::from_secs(5), turn.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(terminal.is_err());
    assert!(
        timeout(Duration::from_secs(2), turn.recv())
            .await
            .unwrap()
            .is_none()
    );

    healthy
        .agent
        .send(AgentInput::Finish(
            "healthy".to_owned(),
            StopReason::EndTurn,
        ))
        .unwrap();
    std::assert_eq!(completion(&mut other).await, StopReason::EndTurn);

    timeout(Duration::from_secs(5), blocked.shutdown())
        .await
        .unwrap();
    healthy.shutdown().await;
}
