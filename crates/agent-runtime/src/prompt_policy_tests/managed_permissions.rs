//! Managed chat authorization through the real ACP transport and actor.
use super::{AgentInput, Fixture, completion, opened, prompt, run_case};
use crate::SessionEventStream;
use agent_client_protocol_schema::v1::StopReason;
use ora_contracts::{
    CancelSessionPromptRequest, PromptSessionEvent, RespondToPermissionRequest,
    SessionPermissionRequest,
};
use ora_domain::WorkspaceId;
use serde_json::json;
use std::time::Duration;

async fn start(fixture: &mut Fixture, id: &str) -> SessionEventStream<PromptSessionEvent> {
    fixture
        .manager
        .inner
        .store
        .managed
        .lock()
        .unwrap()
        .push(WorkspaceId::new("workspace"));
    fixture.add_session(id);
    let stream = opened(fixture.manager.prompt_session(prompt(id)).await.unwrap()).await;
    assert_eq!(fixture.next_frame().await["method"], "session/prompt");
    stream
}

fn request(fixture: &Fixture, id: &str, once: bool) {
    let mut options = vec![json!({"optionId":"permanent","name":"Always","kind":"allow_always"})];
    if once {
        options.push(json!({"optionId":"once","name":"Once","kind":"allow_once"}));
    }
    fixture
        .agent
        .send(AgentInput::RawFrame(json!({
            "jsonrpc":"2.0","id":"provider-id","method":"session/request_permission",
            "params":{"sessionId":id,"toolCall":{"toolCallId":"edit","kind":"edit",
                "rawInput":{"command":format!("edit {}", "very-long/".repeat(200))},
                "locations":[{"path":"/tmp/a file with spaces/example.txt"}]},"options":options}
        })))
        .unwrap();
}

async fn next_request(
    stream: &mut SessionEventStream<PromptSessionEvent>,
) -> SessionPermissionRequest {
    match stream.recv().await.unwrap().unwrap() {
        PromptSessionEvent::PermissionRequest(request) => request,
        other => panic!("expected permission request: {other:?}"),
    }
}

fn answer(
    id: &str,
    payload: &SessionPermissionRequest,
    option: &str,
) -> RespondToPermissionRequest {
    RespondToPermissionRequest {
        session_id: id.into(),
        permission_request_id: payload.permission_request_id.clone(),
        option_id: option.into(),
    }
}

#[test]
fn managed_permission_keeps_scope_and_waits_past_edit_deadline_without_replay() {
    use super::pending_tool_liveness::{SESSION, send_update};
    use agent_client_protocol_schema::v1::{SessionUpdate, ToolCall, ToolCallStatus, ToolKind};
    run_case(async {
        let mut f = Fixture::new().await;
        let mut stream = start(&mut f, SESSION).await;
        for (id, kind, status) in [
            ("completed", ToolKind::Read, ToolCallStatus::Completed),
            ("edit", ToolKind::Edit, ToolCallStatus::Pending),
        ] {
            send_update(
                &f,
                &mut stream,
                SessionUpdate::ToolCall(
                    ToolCall::new(id.to_owned(), "Tool")
                        .kind(kind)
                        .status(status),
                ),
            )
            .await;
        }
        tokio::time::advance(Duration::from_secs(100)).await;
        request(&f, SESSION, true);
        let payload = next_request(&mut stream).await;
        let tool = serde_json::to_value(&payload.tool_call).unwrap();
        assert_eq!(
            tool["rawInput"]["command"],
            format!("edit {}", "very-long/".repeat(200))
        );
        assert_eq!(
            tool["locations"][0]["path"],
            "/tmp/a file with spaces/example.txt"
        );
        assert_eq!(payload.options.len(), 1);
        assert_ne!(payload.permission_request_id, "provider-id");
        assert!(
            f.manager
                .respond_to_permission(answer(SESSION, &payload, "permanent"))
                .await
                .is_err()
        );
        tokio::time::advance(Duration::from_secs(700)).await;
        assert!(f.frames.try_recv().is_err());
        f.manager
            .respond_to_permission(answer(SESSION, &payload, "once"))
            .await
            .unwrap();
        let reply = f.next_frame().await;
        assert_eq!(reply["id"], "provider-id");
        assert_eq!(reply["result"]["outcome"]["optionId"], "once");
        request(&f, SESSION, true);
        let second = next_request(&mut stream).await;
        assert_ne!(payload.permission_request_id, second.permission_request_id);
        assert!(
            f.manager
                .respond_to_permission(answer(SESSION, &payload, "once"))
                .await
                .is_err()
        );
        f.manager
            .respond_to_permission(answer(SESSION, &second, ""))
            .await
            .unwrap();
        assert_eq!(
            f.next_frame().await["result"]["outcome"]["outcome"],
            "cancelled"
        );
        tokio::time::advance(Duration::from_secs(599)).await;
        assert!(f.frames.try_recv().is_err());
        tokio::time::advance(Duration::from_secs(2)).await;
        assert_eq!(f.next_frame().await["method"], "session/cancel");
        assert!(stream.recv().await.unwrap().is_err());
        assert!(f.frames.try_recv().is_err());
        f.shutdown().await;
    });
}

#[test]
fn managed_auto_allow_is_version_local_and_never_selects_permanent() {
    run_case(async {
        let mut f = Fixture::new().await;
        let mut a = start(&mut f, "a").await;
        let mut b = start(&mut f, "b").await;
        assert!(
            f.manager
                .set_managed_auto_allow("a", true, "official/old.agent")
                .is_err()
        );
        f.manager
            .set_managed_auto_allow("a", true, "official/test.agent")
            .unwrap();
        request(&f, "a", true);
        assert_eq!(
            f.next_frame().await["result"]["outcome"]["optionId"],
            "once"
        );
        request(&f, "a", false);
        let payload = next_request(&mut a).await;
        assert!(payload.options.is_empty());
        f.manager
            .respond_to_permission(answer("a", &payload, ""))
            .await
            .unwrap();
        assert_eq!(
            f.next_frame().await["result"]["outcome"]["outcome"],
            "cancelled"
        );
        request(&f, "b", true);
        let other = next_request(&mut b).await;
        assert!(
            f.manager
                .respond_to_permission(answer("a", &other, "once"))
                .await
                .is_err()
        );
        f.manager
            .cancel_session_prompt(CancelSessionPromptRequest {
                session_id: "b".into(),
                turn_id: None,
                node_run_id: None,
            })
            .unwrap();
        assert!(
            f.manager
                .respond_to_permission(answer("b", &other, "once"))
                .await
                .is_err()
        );
        assert_eq!(
            f.next_frame().await["result"]["outcome"]["outcome"],
            "cancelled"
        );
        assert_eq!(f.next_frame().await["method"], "session/cancel");
        f.agent
            .send(AgentInput::Finish("a".into(), StopReason::EndTurn))
            .unwrap();
        assert_eq!(completion(&mut a).await, StopReason::EndTurn);
        assert_eq!(completion(&mut b).await, StopReason::Cancelled);
        assert!(f.frames.try_recv().is_err());
        f.shutdown().await;
    });
}

#[test]
fn unconfirmed_managed_stop_blocks_retirement_until_late_terminal_response() {
    run_case(async {
        let mut f = Fixture::new().await;
        let _stream = start(&mut f, "live").await;
        let (configured, done) = tokio::sync::oneshot::channel();
        f.agent
            .send(AgentInput::CancelReply {
                session_id: "live".into(),
                reply: super::CancelReply::Ignore,
                configured,
            })
            .unwrap();
        done.await.unwrap();
        let workspace = WorkspaceId::new("workspace");
        assert!(f.manager.retire_managed_sessions(&workspace).await.is_err());
        assert_eq!(f.next_frame().await["method"], "session/cancel");
        f.agent
            .send(AgentInput::Finish("live".into(), StopReason::Cancelled))
            .unwrap();
        f.manager.retire_managed_sessions(&workspace).await.unwrap();
        assert!(
            f.manager
                .lookup_actor(&ora_domain::SessionId::new("live"))
                .unwrap()
                .is_none()
        );
        f.manager
            .set_managed_auto_allow("live", false, "official/test.agent")
            .unwrap();
        assert!(
            f.manager
                .lookup_actor(&ora_domain::SessionId::new("live"))
                .unwrap()
                .is_none()
        );
        assert!(f.frames.try_recv().is_err());
        f.shutdown().await;
    });
}

#[test]
fn unresolved_first_delivery_never_reaches_the_provider() {
    run_case(async {
        let mut f = Fixture::new().await;
        let store = &f.manager.inner.store;
        store
            .managed
            .lock()
            .unwrap()
            .push(WorkspaceId::new("workspace"));
        store
            .unresolved
            .lock()
            .unwrap()
            .push(ora_domain::SessionId::new("unknown"));
        f.add_session("unknown");
        let mut stream = f.manager.prompt_session(prompt("unknown")).await.unwrap();
        let mut failed = false;
        while let Some(event) = stream.recv().await {
            assert!(!matches!(
                event,
                Ok(PromptSessionEvent::PromptAccepted { .. })
            ));
            if event.is_err() {
                failed = true;
                break;
            }
        }
        assert!(failed);
        assert!(f.frames.try_recv().is_err());
        f.shutdown().await;
    });
}

#[test]
fn directory_recovery_skips_old_binding_and_commits_only_on_first_accepted_prompt() {
    run_case(async {
        let mut f = Fixture::with_load_support(true).await;
        let old = f.seed_session("old");
        let store = &f.manager.inner.store;
        store.managed.lock().unwrap().push(old.workspace_id.clone());
        store.stale_bindings.lock().unwrap().push(old.id.clone());
        assert!(
            f.manager
                .set_managed_auto_allow("old", true, old.agent_ref.as_str())
                .is_err()
        );
        let manager = f.manager.clone();
        let admission = tokio::spawn(async move { manager.prompt_session(prompt("old")).await });
        let setup = f.next_frame().await;
        assert_eq!(setup["method"], "session/new");
        assert_eq!(
            f.manager.find_session("old").unwrap().agent_session_id,
            "old"
        );
        f.agent
            .send(AgentInput::RawFrame(json!({
                "jsonrpc":"2.0","id":setup["id"],"result":{"sessionId":"replacement"}
            })))
            .unwrap();
        let mut stream = opened(admission.await.unwrap().unwrap()).await;
        let sent = f.next_frame().await;
        assert_eq!(sent["method"], "session/prompt");
        assert_eq!(sent["params"]["sessionId"], "replacement");
        f.agent
            .send(AgentInput::Finish(
                "replacement".into(),
                StopReason::EndTurn,
            ))
            .unwrap();
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
        assert_eq!(
            f.manager.find_session("old").unwrap().agent_session_id,
            "replacement"
        );
        assert!(f.frames.try_recv().is_err());
        f.shutdown().await;
    });
}

#[test]
fn a_stale_managed_load_does_not_replay_a_failed_send() {
    run_case(async {
        let mut f = Fixture::with_load_support(true).await;
        let old = f.seed_session("old");
        f.manager
            .inner
            .store
            .managed
            .lock()
            .unwrap()
            .push(old.workspace_id);
        let manager = f.manager.clone();
        let admission = tokio::spawn(async move { manager.prompt_session(prompt("old")).await });
        let setup = f.next_frame().await;
        assert_eq!(setup["method"], "session/load");
        f.agent
            .send(AgentInput::RawFrame(json!({
                "jsonrpc":"2.0","id":setup["id"],"result":{}
            })))
            .unwrap();
        let mut stream = opened(admission.await.unwrap().unwrap()).await;
        let sent = f.next_frame().await;
        assert_eq!(sent["method"], "session/prompt");
        f.agent.send(AgentInput::RawFrame(json!({
            "jsonrpc":"2.0","id":sent["id"],"error":{"code":-32000,"message":"provider session missing"}
        }))).unwrap();
        assert!(stream.recv().await.unwrap().is_err());
        assert!(f.frames.try_recv().is_err());
        f.shutdown().await;
    });
}

#[test]
fn managed_rebuild_without_load_revokes_previous_grant_before_the_first_tool() {
    run_case(async {
        let mut f = Fixture::with_load_support(false).await;
        let mut initial = start(&mut f, "old").await;
        f.manager
            .set_managed_auto_allow("old", true, "official/test.agent")
            .unwrap();
        assert_eq!(f.manager.managed_auto_allow_sessions().unwrap(), ["old"]);
        f.agent
            .send(AgentInput::Finish("old".into(), StopReason::EndTurn))
            .unwrap();
        assert_eq!(completion(&mut initial).await, StopReason::EndTurn);
        f.manager
            .stop_session(ora_contracts::StopSessionRequest {
                session_id: "old".into(),
            })
            .await
            .unwrap();
        let manager = f.manager.clone();
        let admission = tokio::spawn(async move { manager.prompt_session(prompt("old")).await });
        let setup = f.next_frame().await;
        assert_eq!(setup["method"], "session/new");
        f.agent
            .send(AgentInput::RawFrame(json!({
                "jsonrpc":"2.0","id":setup["id"],"result":{"sessionId":"replacement"}
            })))
            .unwrap();
        let mut stream = opened(admission.await.unwrap().unwrap()).await;
        assert_eq!(f.next_frame().await["params"]["sessionId"], "replacement");
        assert!(f.manager.managed_auto_allow_sessions().unwrap().is_empty());
        request(&f, "replacement", true);
        let payload = next_request(&mut stream).await;
        assert!(f.frames.try_recv().is_err());
        f.manager
            .respond_to_permission(answer("old", &payload, ""))
            .await
            .unwrap();
        assert_eq!(
            f.next_frame().await["result"]["outcome"]["outcome"],
            "cancelled"
        );
        f.agent
            .send(AgentInput::Finish(
                "replacement".into(),
                StopReason::EndTurn,
            ))
            .unwrap();
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
        f.shutdown().await;
    });
}

#[test]
fn managed_start_returns_real_model_choices_without_prompting_on_discovery_mismatch() {
    run_case(async {
        let mut f = Fixture::new().await;
        f.manager
            .inner
            .store
            .managed
            .lock()
            .unwrap()
            .push(WorkspaceId::new("workspace"));
        let manager = f.manager.clone();
        let start = tokio::spawn(async move {
            manager
                .start_session(ora_contracts::StartSessionRequest {
                    workspace_id: "workspace".into(),
                    agent_ref: "official/test.agent".into(),
                    model: Some("discovered".into()),
                })
                .await
        });
        let setup = f.next_frame().await;
        assert_eq!(setup["method"], "session/new");
        let options = json!([{"id":"model","name":"Model","category":"model","type":"select",
            "currentValue":"actual","options":[{"value":"actual","name":"Actual"}]}]);
        f.agent.send(AgentInput::RawFrame(json!({
            "jsonrpc":"2.0","id":setup["id"],"result":{"sessionId":"new","configOptions":options}
        }))).unwrap();
        let created = start.await.unwrap().unwrap();
        assert_eq!(
            serde_json::to_value(&created.config_options).unwrap(),
            options
        );
        assert_eq!(
            f.manager
                .find_session(&created.session.id)
                .unwrap()
                .agent_session_id,
            "new"
        );
        assert!(f.frames.try_recv().is_err());
        f.shutdown().await;
    });
}

#[test]
fn managed_first_send_rechecks_rebuilt_model_before_claim_or_history() {
    run_case(async {
        use agent_client_protocol_schema::v1::SessionUpdate;
        let mut f = Fixture::with_load_support(false).await;
        let saved = f.seed_session("draft");
        f.manager
            .inner
            .store
            .managed
            .lock()
            .unwrap()
            .push(saved.workspace_id);
        let receipts = f.manager.inner.store.receipts.clone();
        let mut request = prompt("draft");
        request.managed_intent_id = Some("intent".into());
        request.model = Some("B".into());
        let manager = f.manager.clone();
        let admission = tokio::spawn(async move { manager.prompt_session(request).await });
        let setup = f.next_frame().await;
        assert_eq!(setup["method"], "session/new");
        let options = json!([{"id":"model","name":"Model","category":"model","type":"select",
            "currentValue":"C","options":[{"value":"C","name":"C"}]}]);
        f.agent.send(AgentInput::RawFrame(json!({
            "jsonrpc":"2.0","id":setup["id"],"result":{"sessionId":"replacement","configOptions":options}
        }))).unwrap();
        let mut stream = admission.await.unwrap().unwrap();
        let Some(Ok(PromptSessionEvent::SessionUpdate {
            update: SessionUpdate::ConfigOptionUpdate(update),
            ..
        })) = stream.recv().await
        else {
            panic!("missing replacement choices")
        };
        assert_eq!(
            crate::model_config::current_model(&update.config_options).as_deref(),
            Some("C")
        );
        let failure = stream.recv().await.unwrap().unwrap_err();
        assert!(matches!(
            failure.public_error(),
            ora_contracts::PublicError::AgentModelDiscoveryFailed(_)
        ));
        assert!(f.frames.try_recv().is_err());
        assert_eq!(receipts.lock().unwrap().claims, 0);
        assert_eq!(
            f.manager.find_session("draft").unwrap().agent_session_id,
            "draft"
        );
        let history =
            ora_history::read_session_history(&f._directory.path().join("sessions"), "draft")
                .unwrap();
        assert!(
            history
                .lines
                .iter()
                .all(|line| matches!(line.record, ora_history::HistoryRecord::Meta(_)))
        );

        // The user explicitly accepts the provider default on the same intent.
        let mut confirmed = prompt("draft");
        confirmed.managed_intent_id = Some("intent".into());
        let mut stream = opened(f.manager.prompt_session(confirmed).await.unwrap()).await;
        let sent = f.next_frame().await;
        assert_eq!(sent["method"], "session/prompt");
        assert_eq!(sent["params"]["sessionId"], "replacement");
        assert_eq!(receipts.lock().unwrap().claims, 1);
        f.agent
            .send(AgentInput::Finish(
                "replacement".into(),
                StopReason::EndTurn,
            ))
            .unwrap();
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
        assert_eq!(
            f.manager.find_session("draft").unwrap().agent_session_id,
            "replacement"
        );
        f.shutdown().await;
    });
}

#[test]
fn managed_successful_load_keeps_the_same_bindings_explicit_grant() {
    run_case(async {
        let mut f = Fixture::with_load_support(true).await;
        let saved = f.seed_session("saved");
        f.manager
            .inner
            .store
            .managed
            .lock()
            .unwrap()
            .push(saved.workspace_id);
        f.manager
            .set_managed_auto_allow("saved", true, "official/test.agent")
            .unwrap();
        let manager = f.manager.clone();
        let admission = tokio::spawn(async move { manager.prompt_session(prompt("saved")).await });
        let setup = f.next_frame().await;
        assert_eq!(setup["method"], "session/load");
        f.agent
            .send(AgentInput::RawFrame(json!({
                "jsonrpc":"2.0","id":setup["id"],"result":{}
            })))
            .unwrap();
        let mut stream = opened(admission.await.unwrap().unwrap()).await;
        assert_eq!(f.next_frame().await["params"]["sessionId"], "saved");
        assert_eq!(f.manager.managed_auto_allow_sessions().unwrap(), ["saved"]);
        request(&f, "saved", true);
        assert_eq!(
            f.next_frame().await["result"]["outcome"]["optionId"],
            "once"
        );
        f.agent
            .send(AgentInput::Finish("saved".into(), StopReason::EndTurn))
            .unwrap();
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
        f.shutdown().await;
    });
}

#[test]
fn explicit_denial_prefers_unambiguous_reject_once_and_never_reject_always() {
    run_case(async {
        let mut f = Fixture::new().await;
        let mut stream = start(&mut f, "deny").await;
        for (id, duplicate) in [(1, false), (2, true)] {
            let mut options = json!([
                {"optionId":"always","name":"Always deny","kind":"reject_always"},
                {"optionId":"deny","name":"Deny once","kind":"reject_once"}
            ]);
            if duplicate {
                options[0]["optionId"] = json!("deny");
            }
            f.agent
                .send(AgentInput::RawFrame(json!({
                    "jsonrpc":"2.0","id":id,"method":"session/request_permission","params":{
                        "sessionId":"deny","toolCall":{"toolCallId":"dangerous"},"options":options
                    }
                })))
                .unwrap();
            let payload = next_request(&mut stream).await;
            assert!(payload.options.is_empty());
            f.manager
                .respond_to_permission(answer("deny", &payload, ""))
                .await
                .unwrap();
            let result = f.next_frame().await;
            assert_eq!(result["id"], id);
            if duplicate {
                assert_eq!(result["result"]["outcome"]["outcome"], "cancelled");
            } else {
                assert_eq!(result["result"]["outcome"]["optionId"], "deny");
            }
        }
        f.agent
            .send(AgentInput::Finish("deny".into(), StopReason::EndTurn))
            .unwrap();
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
        f.shutdown().await;
    });
}

fn first_delivery(f: &Fixture) -> ora_contracts::PromptSessionRequest {
    f.manager
        .inner
        .store
        .managed
        .lock()
        .unwrap()
        .push(WorkspaceId::new("workspace"));
    f.add_session("receipt");
    let mut request = prompt("receipt");
    request.managed_intent_id = Some("intent".into());
    request
}

#[test]
fn failed_admission_receipt_retries_on_activity_and_matched_response_without_resend() {
    run_case(async {
        let mut f = Fixture::new().await;
        let receipts = f.manager.inner.store.receipts.clone();
        receipts.lock().unwrap().failures = 2;
        let first = first_delivery(&f);
        let mut stream = opened(f.manager.prompt_session(first).await.unwrap()).await;
        assert_eq!(f.next_frame().await["method"], "session/prompt");
        assert_eq!(receipts.lock().unwrap().attempts, 1);
        request(&f, "receipt", true);
        let payload = next_request(&mut stream).await;
        assert_eq!(receipts.lock().unwrap().attempts, 2);
        f.manager
            .respond_to_permission(answer("receipt", &payload, ""))
            .await
            .unwrap();
        assert_eq!(
            f.next_frame().await["result"]["outcome"]["outcome"],
            "cancelled"
        );
        f.agent
            .send(AgentInput::Finish("receipt".into(), StopReason::EndTurn))
            .unwrap();
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
        assert_eq!(receipts.lock().unwrap().attempts, 3);
        assert_eq!(
            receipts.lock().unwrap().accepted,
            [ora_domain::SessionId::new("receipt")]
        );
        assert!(receipts.lock().unwrap().released.is_empty());
        assert!(f.frames.try_recv().is_err());
        f.shutdown().await;
    });
}

#[test]
fn response_slot_refusal_releases_only_the_unsent_managed_intent() {
    run_case(async {
        let mut f = Fixture::new().await;
        let first = first_delivery(&f);
        let budget = f.supervisor.current().unwrap().budget.unwrap();
        let slots: Vec<_> = (1..=1024)
            .map_while(|id| {
                budget
                    .reserve(
                        &agent_client_protocol_schema::v1::RequestId::Number(-id),
                        "initialize",
                        None,
                    )
                    .ok()
            })
            .collect();
        assert!(!slots.is_empty() && slots.len() < 1024);
        let mut stream = f.manager.prompt_session(first).await.unwrap();
        while let Some(event) = stream.recv().await {
            if event.is_err() {
                break;
            }
            assert!(!matches!(
                event,
                Ok(PromptSessionEvent::PromptAccepted { .. })
            ));
        }
        let receipts = &f.manager.inner.store.receipts;
        assert_eq!(
            receipts.lock().unwrap().released,
            [(
                ora_domain::SessionId::new("receipt"),
                String::from("intent")
            )]
        );
        assert_eq!(receipts.lock().unwrap().attempts, 0);
        assert!(f.frames.try_recv().is_err());
        drop(slots);
        f.manager
            .retire_managed_sessions(&WorkspaceId::new("workspace"))
            .await
            .unwrap();
        f.shutdown().await;
    });
}
