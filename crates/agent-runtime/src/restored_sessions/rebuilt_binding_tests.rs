//! Verifies history persistence, handoff settlement, and crash-safe recovery when a provider
//! session is rebuilt under the same agent (`commit_rebuilt_binding`).
use super::*;
use ora_domain::{
    AgentRef, AuditFields, Session, SessionId, SessionMcpSelection, SessionStatus, WorkspaceId,
};
use ora_history::{
    AgentSwitch, HistoryLine, HistoryRecord, SCHEMA_VERSION, SessionMeta, binding_needs_handoff,
    read_session_history,
};
use pretty_assertions::assert_eq;
use std::sync::atomic::{AtomicUsize, Ordering};

const TEST_AGENT: &str = "official/test.agent";
const OTHER_AGENT: &str = "official/other.agent";
const RECORDED_AT: &str = "2026-12-11T10:00:00+08:00";

/// Controls how the fake ACP agent answers `session/load` and `session/new`.
#[derive(Clone, Copy)]
enum LoadBehavior {
    /// Rejects every `session/load` so each cold prompt triggers a same-agent rebuild.
    FailLoad,
    /// Accepts `session/load` so the actor reuses the persisted binding directly.
    SucceedLoad,
}

/// Runs a scripted ACP peer that optionally mutates state right before answering `session/new`.
async fn rebuild_agent(
    load: LoadBehavior,
    on_session_new: Option<Arc<dyn Fn() + Send + Sync>>,
    mut reader: DuplexStream,
    mut writer: DuplexStream,
    frames: mpsc::UnboundedSender<Value>,
    exited: watch::Sender<bool>,
) {
    let registration = json!({
        "jsonrpc": "2.0",
        "method": "ora/register",
        "params": {"methods": [], "emits": ["agent/acp"]}
    });
    write_message(&mut writer, &registration).await.unwrap();
    let next_rebuilt = AtomicUsize::new(0);
    while let Ok(Some(envelope)) = read_message(&mut reader).await {
        if envelope["method"] == "ora/shutdown" {
            break;
        }
        let frame = &envelope["params"];
        frames.send(frame.clone()).unwrap();
        let id = &frame["id"];
        let mut response = match frame["method"].as_str() {
            Some("session/load") => match load {
                LoadBehavior::FailLoad => {
                    json!({"id": id, "error": {"code": -32000, "message": "not found"}})
                }
                LoadBehavior::SucceedLoad => json!({"id": id, "result": {}}),
            },
            Some("session/new") => {
                if let Some(hook) = &on_session_new {
                    hook();
                }
                let index = next_rebuilt.fetch_add(1, Ordering::Relaxed) + 1;
                json!({"id": id, "result": {"sessionId": format!("rebuilt-{index}")}})
            }
            Some("session/prompt") => {
                json!({"id": id, "result": PromptResponse::new(StopReason::EndTurn)})
            }
            _ => continue,
        };
        response["jsonrpc"] = json!("2.0");
        write_message(
            &mut writer,
            &json!({"jsonrpc": "2.0", "method": "agent/acp", "params": response}),
        )
        .await
        .unwrap();
    }
    exited.send_replace(true);
}

/// Persists a stopped session row with explicit `agent_ref` and `agent_session_id` and no live actor.
fn seed_stopped_session(
    fixture: &ReviewDrainFixture,
    session_id: &str,
    agent_ref: &str,
    agent_session_id: &str,
) {
    fixture
        .manager
        .inner
        .store
        .create_session(Session::new(
            SessionId::new(session_id),
            WorkspaceId::new("workspace"),
            AgentRef::parse(agent_ref).unwrap(),
            agent_session_id,
            SessionStatus::Stopped,
            SessionMcpSelection::Automatic,
            AuditFields::new(
                /*created_at*/ 1, /*updated_at*/ 1, /*is_deleted*/ false,
            ),
        ))
        .unwrap();
}

/// Writes `records` sequentially as a valid JSONL history file for `session_id`.
fn write_history(fixture: &ReviewDrainFixture, session_id: &str, records: Vec<HistoryRecord>) {
    let path = ora_history::history_path(&fixture.manager.inner.sessions_root, session_id).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut body = String::new();
    for (seq, record) in records.into_iter().enumerate() {
        let line = HistoryLine::new(RECORDED_AT, seq as u32, record);
        body.push_str(&serde_json::to_string(&line).unwrap());
        body.push('\n');
    }
    std::fs::write(path, body).unwrap();
}

/// Returns only the binding and handoff-delivery records from `session_id`'s history, in seq order.
fn binding_records(fixture: &ReviewDrainFixture, session_id: &str) -> Vec<HistoryRecord> {
    read_session_history(&fixture.manager.inner.sessions_root, session_id)
        .unwrap()
        .lines
        .into_iter()
        .filter_map(|line| match line.record {
            record @ (HistoryRecord::Meta(_)
            | HistoryRecord::AgentSwitched(_)
            | HistoryRecord::HandoffDelivered { .. }) => Some(record),
            HistoryRecord::Update { .. }
            | HistoryRecord::PromptRetried
            | HistoryRecord::TurnEnded { .. }
            | HistoryRecord::Gap { .. } => None,
        })
        .collect()
}

/// Builds a `Meta` header matching `fixture`'s workspace and cwd.
fn session_meta(
    fixture: &ReviewDrainFixture,
    session_id: &str,
    agent_ref: &str,
    agent_session_id: &str,
) -> HistoryRecord {
    HistoryRecord::Meta(SessionMeta {
        schema_version: SCHEMA_VERSION,
        session_id: session_id.to_string(),
        workspace_id: "workspace".to_string(),
        agent_ref: AgentRef::parse(agent_ref).unwrap(),
        agent_session_id: agent_session_id.to_string(),
        cwd: fixture._directory.path().to_path_buf(),
    })
}

/// Builds a user text update record.
fn user_record(text: &str) -> HistoryRecord {
    HistoryRecord::Update {
        update: Box::new(SessionUpdate::UserMessageChunk(
            agent_client_protocol_schema::v1::ContentChunk::new(ContentBlock::Text(
                agent_client_protocol_schema::v1::TextContent::new(text),
            )),
        )),
        tool_timing: None,
    }
}

/// Drops the live actor for `session_id` so the next prompt goes through a cold restart attach.
async fn evict_actor(fixture: &ReviewDrainFixture, session_id: &str) {
    fixture
        .manager
        .stop_session(ora_contracts::StopSessionRequest {
            session_id: session_id.to_string(),
        })
        .await
        .unwrap();
    fixture
        .manager
        .inner
        .actors
        .write()
        .unwrap()
        .remove(&SessionId::new(session_id));
}

/// Single and consecutive same-agent rebuilds each append `AgentSwitched` (`from == to`) and a
/// single `HandoffDelivered`, leaving no rotated provider id lost and settling handoff debt.
#[test]
fn consecutive_same_agent_rebuilds_record_each_rebuilt_binding_and_settle_handoff() {
    run_case(async {
        let fixture = ReviewDrainFixture::new_with(|reader, writer, _, frames, exited| {
            rebuild_agent(LoadBehavior::FailLoad, None, reader, writer, frames, exited)
        })
        .await;
        let session_id = "rebuild-consecutive";
        let agent = AgentRef::parse(TEST_AGENT).unwrap();
        seed_stopped_session(&fixture, session_id, TEST_AGENT, "initial-1");
        write_history(
            &fixture,
            session_id,
            vec![
                session_meta(&fixture, session_id, TEST_AGENT, "initial-1"),
                user_record("turn one"),
                HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            ],
        );

        // First rebuild: initial-1 -> rebuilt-1.
        let mut first = fixture
            .manager
            .prompt_session(prompt(session_id))
            .await
            .unwrap();
        assert_eq!(completion(&mut first).await, StopReason::EndTurn);

        let stored = fixture
            .manager
            .inner
            .store
            .find_session(&SessionId::new(session_id))
            .unwrap()
            .unwrap();
        assert_eq!(stored.agent_session_id, "rebuilt-1");
        let history_after_first =
            read_session_history(&fixture.manager.inner.sessions_root, session_id).unwrap();
        assert_eq!(binding_needs_handoff(&history_after_first), false);
        assert_eq!(
            binding_records(&fixture, session_id),
            vec![
                session_meta(&fixture, session_id, TEST_AGENT, "initial-1"),
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: agent.clone(),
                    to: agent.clone(),
                    agent_session_id: "rebuilt-1".to_string(),
                }),
                HistoryRecord::HandoffDelivered {
                    agent_session_id: "rebuilt-1".to_string(),
                },
            ]
        );

        // Second consecutive rebuild after restart: rebuilt-1 -> rebuilt-2.
        evict_actor(&fixture, session_id).await;
        let mut second = fixture
            .manager
            .prompt_session(prompt(session_id))
            .await
            .unwrap();
        assert_eq!(completion(&mut second).await, StopReason::EndTurn);

        let stored = fixture
            .manager
            .inner
            .store
            .find_session(&SessionId::new(session_id))
            .unwrap()
            .unwrap();
        assert_eq!(stored.agent_session_id, "rebuilt-2");
        let history_after_second =
            read_session_history(&fixture.manager.inner.sessions_root, session_id).unwrap();
        assert_eq!(binding_needs_handoff(&history_after_second), false);
        assert_eq!(
            binding_records(&fixture, session_id),
            vec![
                session_meta(&fixture, session_id, TEST_AGENT, "initial-1"),
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: agent.clone(),
                    to: agent.clone(),
                    agent_session_id: "rebuilt-1".to_string(),
                }),
                HistoryRecord::HandoffDelivered {
                    agent_session_id: "rebuilt-1".to_string(),
                },
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: agent.clone(),
                    to: agent,
                    agent_session_id: "rebuilt-2".to_string(),
                }),
                HistoryRecord::HandoffDelivered {
                    agent_session_id: "rebuilt-2".to_string(),
                },
            ]
        );
        fixture.shutdown().await;
    });
}

/// Rebuilding after a cross-agent switch that restarted before its first prompt writes
/// `AgentSwitched` (`from == to`) followed by exactly one `HandoffDelivered`, removing the
/// dangling delivery record and avoiding duplicate delivery lines.
#[test]
fn cross_agent_switch_rebuilt_after_restart_writes_one_delivery_record() {
    run_case(async {
        let fixture = ReviewDrainFixture::new_with(|reader, writer, _, frames, exited| {
            rebuild_agent(LoadBehavior::FailLoad, None, reader, writer, frames, exited)
        })
        .await;
        let session_id = "switch-then-rebuild";
        let other = AgentRef::parse(OTHER_AGENT).unwrap();
        let test = AgentRef::parse(TEST_AGENT).unwrap();
        seed_stopped_session(&fixture, session_id, TEST_AGENT, "switched-1");
        write_history(
            &fixture,
            session_id,
            vec![
                session_meta(&fixture, session_id, OTHER_AGENT, "other-1"),
                user_record("work on other agent"),
                HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: other.clone(),
                    to: test.clone(),
                    agent_session_id: "switched-1".to_string(),
                }),
            ],
        );

        let mut stream = fixture
            .manager
            .prompt_session(prompt(session_id))
            .await
            .unwrap();
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);

        let stored = fixture
            .manager
            .inner
            .store
            .find_session(&SessionId::new(session_id))
            .unwrap()
            .unwrap();
        assert_eq!(stored.agent_session_id, "rebuilt-1");
        let history =
            read_session_history(&fixture.manager.inner.sessions_root, session_id).unwrap();
        assert_eq!(binding_needs_handoff(&history), false);
        assert_eq!(
            binding_records(&fixture, session_id),
            vec![
                session_meta(&fixture, session_id, OTHER_AGENT, "other-1"),
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: other,
                    to: test.clone(),
                    agent_session_id: "switched-1".to_string(),
                }),
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: test.clone(),
                    to: test,
                    agent_session_id: "rebuilt-1".to_string(),
                }),
                HistoryRecord::HandoffDelivered {
                    agent_session_id: "rebuilt-1".to_string(),
                },
            ]
        );
        fixture.shutdown().await;
    });
}

/// If `update_session_binding` fails when committing a rebuilt binding, neither `AgentSwitched`
/// nor `HandoffDelivered` may be written, even when the session also carried `Recorded` debt.
#[test]
fn failed_row_update_writes_neither_rebuilt_switch_nor_handoff_delivery() {
    for prior_recorded_switch in [false, true] {
        run_case(async {
            let store_slot: Arc<Mutex<Option<(MemorySessionStore, SessionId)>>> =
                Arc::new(Mutex::new(None));
            let hook_slot = Arc::clone(&store_slot);
            let on_new: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                if let Some((store, id)) = hook_slot.lock().unwrap().take() {
                    // Removing the row after prompt admission forces `update_session_binding` to fail.
                    store.soft_delete_session(&id, /*deleted_at*/ 9).unwrap();
                }
            });
            let fixture = ReviewDrainFixture::new_with(move |reader, writer, _, frames, exited| {
                rebuild_agent(
                    LoadBehavior::FailLoad,
                    Some(on_new),
                    reader,
                    writer,
                    frames,
                    exited,
                )
            })
            .await;
            let session_id = "rebuild-row-fail";
            let other = AgentRef::parse(OTHER_AGENT).unwrap();
            let test = AgentRef::parse(TEST_AGENT).unwrap();
            seed_stopped_session(&fixture, session_id, TEST_AGENT, "initial-1");
            let mut initial_records = vec![
                session_meta(
                    &fixture,
                    session_id,
                    if prior_recorded_switch {
                        OTHER_AGENT
                    } else {
                        TEST_AGENT
                    },
                    "initial-1",
                ),
                user_record("prior work"),
                HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            ];
            let mut expected_bindings = vec![initial_records[0].clone()];
            if prior_recorded_switch {
                let switch = HistoryRecord::AgentSwitched(AgentSwitch {
                    from: other,
                    to: test,
                    agent_session_id: "initial-1".to_string(),
                });
                initial_records.push(switch.clone());
                expected_bindings.push(switch);
            }
            write_history(&fixture, session_id, initial_records);
            *store_slot.lock().unwrap() = Some((
                fixture.manager.inner.store.clone(),
                SessionId::new(session_id),
            ));

            let mut stream = fixture
                .manager
                .prompt_session(prompt(session_id))
                .await
                .unwrap();
            assert_eq!(completion(&mut stream).await, StopReason::EndTurn);

            // The rebuilt binding stays in memory after the failed row update (core case ④):
            // restore only the old row, and the next prompt must still target the rebuilt
            // provider session through the live actor rather than fall back to the old id.
            let mut fixture = fixture;
            let first = next_prompt_frame(&mut fixture).await;
            assert_eq!(first["params"]["sessionId"], "rebuilt-1");
            seed_stopped_session(&fixture, session_id, TEST_AGENT, "initial-1");
            let mut next = fixture
                .manager
                .prompt_session(prompt(session_id))
                .await
                .unwrap();
            let second = next_prompt_frame(&mut fixture).await;
            assert_eq!(second["params"]["sessionId"], "rebuilt-1");
            assert_eq!(completion(&mut next).await, StopReason::EndTurn);

            let history =
                read_session_history(&fixture.manager.inner.sessions_root, session_id).unwrap();
            assert_eq!(binding_records(&fixture, session_id), expected_bindings);
            assert_eq!(binding_needs_handoff(&history), prior_recorded_switch);
            fixture.shutdown().await;
        });
    }
}

/// If a crash happens after writing the rebuilt `AgentSwitched` and before writing
/// `HandoffDelivered`, restarting re-delivers the transcript once in the safe direction and
/// records the missing `HandoffDelivered` with same-agent rebuild wording.
#[test]
fn crash_between_rebuilt_switch_and_delivery_reinjects_transcript_on_restart() {
    run_case(async {
        let mut fixture = ReviewDrainFixture::new_with(|reader, writer, _, frames, exited| {
            rebuild_agent(
                LoadBehavior::SucceedLoad,
                None,
                reader,
                writer,
                frames,
                exited,
            )
        })
        .await;
        let session_id = "rebuild-crash-between-lines";
        let test = AgentRef::parse(TEST_AGENT).unwrap();
        seed_stopped_session(&fixture, session_id, TEST_AGENT, "rebuilt-1");
        write_history(
            &fixture,
            session_id,
            vec![
                session_meta(&fixture, session_id, TEST_AGENT, "initial-1"),
                user_record("remember canary alpha"),
                HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
                user_record("turn that rebuilt"),
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: test.clone(),
                    to: test.clone(),
                    agent_session_id: "rebuilt-1".to_string(),
                }),
            ],
        );

        let mut stream = fixture
            .manager
            .prompt_session(prompt(session_id))
            .await
            .unwrap();
        assert_eq!(fixture.next_frame().await["method"], "session/load");
        let sent_prompt = fixture.next_frame().await;
        assert_eq!(sent_prompt["method"], "session/prompt");
        let blocks = sent_prompt["params"]["prompt"].as_array().unwrap();
        assert!(
            blocks.len() >= 2,
            "unpaired rebuilt AgentSwitched must re-inject the handoff block on restart"
        );
        let transcript = blocks[0]["text"].as_str().unwrap();
        assert!(transcript.starts_with("<ora_session_handoff>"));
        assert!(transcript.contains("remember canary alpha"));
        assert!(transcript.contains(
            "_The provider session was rebuilt under official/test.agent at this point._"
        ));
        assert!(!transcript.contains("moved from official/test.agent to official/test.agent"));
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);

        let history =
            read_session_history(&fixture.manager.inner.sessions_root, session_id).unwrap();
        assert_eq!(binding_needs_handoff(&history), false);
        assert_eq!(
            binding_records(&fixture, session_id),
            vec![
                session_meta(&fixture, session_id, TEST_AGENT, "initial-1"),
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: test.clone(),
                    to: test,
                    agent_session_id: "rebuilt-1".to_string(),
                }),
                HistoryRecord::HandoffDelivered {
                    agent_session_id: "rebuilt-1".to_string(),
                },
            ]
        );
        fixture.shutdown().await;
    });
}

/// Rebuilding under the same agent and then switching to a different agent preserves the
/// intermediate rebuilt id in history so neither diagnostics nor native ownership loses it.
#[test]
fn same_agent_rebuild_followed_by_cross_agent_switch_preserves_intermediate_rebuilt_id() {
    run_case(async {
        let fixture = ReviewDrainFixture::new_with(|reader, writer, _, frames, exited| {
            rebuild_agent(LoadBehavior::FailLoad, None, reader, writer, frames, exited)
        })
        .await;
        let other = AgentRef::parse(OTHER_AGENT).unwrap();
        let test = AgentRef::parse(TEST_AGENT).unwrap();
        fixture
            .manager
            .inner
            .connections
            .supervisors
            .write()
            .unwrap()
            .insert(other.clone(), fixture.supervisor.clone());

        let session_id = "rebuild-then-switch";
        seed_stopped_session(&fixture, session_id, TEST_AGENT, "initial-1");
        write_history(
            &fixture,
            session_id,
            vec![
                session_meta(&fixture, session_id, TEST_AGENT, "initial-1"),
                user_record("initial work"),
                HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            ],
        );

        let mut rebuilt_turn = fixture
            .manager
            .prompt_session(prompt(session_id))
            .await
            .unwrap();
        assert_eq!(completion(&mut rebuilt_turn).await, StopReason::EndTurn);

        fixture
            .manager
            .switch_agent(ora_contracts::SwitchSessionAgentRequest {
                session_id: session_id.to_string(),
                agent_ref: OTHER_AGENT.to_string(),
                model: None,
            })
            .await
            .unwrap();

        let stored = fixture
            .manager
            .inner
            .store
            .find_session(&SessionId::new(session_id))
            .unwrap()
            .unwrap();
        assert_eq!(stored.agent_ref, other);
        assert_eq!(stored.agent_session_id, "rebuilt-2");

        let history =
            read_session_history(&fixture.manager.inner.sessions_root, session_id).unwrap();
        assert_eq!(binding_needs_handoff(&history), true);
        assert_eq!(
            binding_records(&fixture, session_id),
            vec![
                session_meta(&fixture, session_id, TEST_AGENT, "initial-1"),
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: test.clone(),
                    to: test.clone(),
                    agent_session_id: "rebuilt-1".to_string(),
                }),
                HistoryRecord::HandoffDelivered {
                    agent_session_id: "rebuilt-1".to_string(),
                },
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: test,
                    to: other,
                    agent_session_id: "rebuilt-2".to_string(),
                }),
            ]
        );
        fixture.shutdown().await;
    });
}
