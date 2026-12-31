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

/// Controls how the fake ACP agent answers `session/load`, `session/new`, and `session/prompt`.
#[derive(Clone, Copy)]
enum LoadBehavior {
    /// Rejects every `session/load` so each cold prompt triggers a same-agent rebuild.
    FailLoad,
    /// Accepts `session/load` so the actor reuses the persisted binding directly.
    SucceedLoad,
    /// Accepts `session/load`, rejects the first `session/prompt` with a stale-session error so
    /// the actor rebuilds via `rebuild_prompt`, and accepts the retried prompt.
    StaleLoadFailFirstPrompt,
    FailAfterAcceptance,
}

/// Optional hooks invoked before answering `session/new` or the first `session/prompt`.
#[derive(Default)]
struct AgentHooks {
    on_session_new: Option<Arc<dyn Fn() + Send + Sync>>,
    on_first_prompt: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// Runs a scripted ACP peer that optionally mutates state right before answering a request.
async fn rebuild_agent(
    load: LoadBehavior,
    hooks: AgentHooks,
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
    let prompt_count = AtomicUsize::new(0);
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
                LoadBehavior::SucceedLoad
                | LoadBehavior::StaleLoadFailFirstPrompt
                | LoadBehavior::FailAfterAcceptance => {
                    json!({"id": id, "result": {}})
                }
            },
            Some("session/new") => {
                if let Some(hook) = &hooks.on_session_new {
                    hook();
                }
                let index = next_rebuilt.fetch_add(1, Ordering::Relaxed) + 1;
                json!({"id": id, "result": {"sessionId": format!("rebuilt-{index}")}})
            }
            Some("session/prompt") => {
                let attempt = prompt_count.fetch_add(1, Ordering::Relaxed);
                if attempt == 0
                    && let Some(hook) = &hooks.on_first_prompt
                {
                    hook();
                }
                if matches!(load, LoadBehavior::FailAfterAcceptance) && attempt == 0 {
                    json!({"id":id,"error":{"code":-32603,"message":"internal error"}})
                } else if matches!(load, LoadBehavior::StaleLoadFailFirstPrompt) && attempt == 0 {
                    json!({"id": id, "error": {"code": -32000, "message": "session not found"}})
                } else {
                    json!({"id": id, "result": PromptResponse::new(StopReason::EndTurn)})
                }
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

/// Drains captured ACP frames until the next `session/prompt` request arrives.
async fn next_prompt_frame(fixture: &mut ReviewDrainFixture) -> Value {
    loop {
        let frame = fixture.next_frame().await;
        if frame["method"] == "session/prompt" {
            return frame;
        }
    }
}

/// Extracts the leading text block of a `session/prompt` frame and returns its preamble (before
/// the first turn heading).
fn assert_neutral_rebuild_preamble(prompt_frame: &Value, forbidden_agents: &[&str]) -> String {
    let blocks = prompt_frame["params"]["prompt"].as_array().unwrap();
    assert!(
        blocks.len() >= 2,
        "expected handoff transcript block before user prompt"
    );
    let transcript = blocks[0]["text"].as_str().unwrap().to_string();
    let preamble = transcript
        .split("\n## Turn 1\n")
        .next()
        .expect("handoff transcript should contain a preamble");
    assert!(
        preamble.starts_with("<ora_session_handoff>\nThe current provider session was rebuilt."),
        "expected neutral rebuild preamble, got: {preamble}"
    );
    assert!(
        !preamble.contains("previously handled by a different coding agent"),
        "same-agent rebuild preamble must not claim a different coding agent: {preamble}"
    );
    for agent in forbidden_agents {
        assert!(
            !preamble.contains(agent),
            "same-agent rebuild preamble must not attribute the transcript to {agent}: {preamble}"
        );
    }
    transcript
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
        let mut fixture = ReviewDrainFixture::new_with(|reader, writer, _, frames, exited| {
            rebuild_agent(
                LoadBehavior::FailLoad,
                AgentHooks::default(),
                reader,
                writer,
                frames,
                exited,
            )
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

        // First rebuild (no AgentSwitched in history yet): initial-1 -> rebuilt-1.
        let mut first = fixture
            .manager
            .prompt_session(prompt(session_id))
            .await
            .unwrap();
        let first_prompt = next_prompt_frame(&mut fixture).await;
        let first_transcript = assert_neutral_rebuild_preamble(&first_prompt, &[TEST_AGENT]);
        assert!(first_transcript.contains("turn one"));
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

        // Second consecutive rebuild after restart (history now contains prior rebuild): rebuilt-1 -> rebuilt-2.
        evict_actor(&fixture, session_id).await;
        let mut second = fixture
            .manager
            .prompt_session(prompt(session_id))
            .await
            .unwrap();
        let second_prompt = next_prompt_frame(&mut fixture).await;
        let second_transcript = assert_neutral_rebuild_preamble(&second_prompt, &[TEST_AGENT]);
        assert!(second_transcript.contains(
            "_The provider session was rebuilt under official/test.agent at this point._"
        ));
        assert!(
            !second_transcript.contains("moved from official/test.agent to official/test.agent")
        );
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

/// Rebuilding after a cross-agent switch that restarted before its first prompt (D1.3) keeps the
/// cross-agent preamble on the actual `session/prompt` sent to the provider, and writes
/// `AgentSwitched` (`from == to`) followed by exactly one `HandoffDelivered`.
#[test]
fn cross_agent_switch_rebuilt_after_restart_writes_one_delivery_record() {
    run_case(async {
        let mut fixture = ReviewDrainFixture::new_with(|reader, writer, _, frames, exited| {
            rebuild_agent(
                LoadBehavior::FailLoad,
                AgentHooks::default(),
                reader,
                writer,
                frames,
                exited,
            )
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
        let sent_prompt = next_prompt_frame(&mut fixture).await;
        let blocks = sent_prompt["params"]["prompt"].as_array().unwrap();
        assert!(
            blocks.len() >= 2,
            "D1.3 Recorded restart path must inject the cross-agent handoff block"
        );
        let transcript = blocks[0]["text"].as_str().unwrap();
        assert!(
            transcript.starts_with(
                "<ora_session_handoff>\nThis conversation was previously handled by a different \
                 coding agent (official/other.agent)."
            ),
            "D1.3 must keep the cross-agent preamble crediting official/other.agent, got: {transcript}"
        );
        assert!(
            !transcript.contains("The current provider session was rebuilt."),
            "D1.3 must not downgrade an unsettled cross-agent handoff to the rebuild preamble"
        );
        assert!(transcript.contains("work on other agent"));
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
                    AgentHooks {
                        on_session_new: Some(on_new),
                        on_first_prompt: None,
                    },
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
/// `HandoffDelivered` (D1.4), restarting re-delivers the transcript with the neutral rebuild
/// preamble (whether `session/load` succeeds or rebuilds again) and settles the debt.
#[test]
fn crash_between_rebuilt_switch_and_delivery_reinjects_transcript_on_restart() {
    for load in [LoadBehavior::SucceedLoad, LoadBehavior::FailLoad] {
        run_case(async {
            let mut fixture =
                ReviewDrainFixture::new_with(move |reader, writer, _, frames, exited| {
                    rebuild_agent(load, AgentHooks::default(), reader, writer, frames, exited)
                })
                .await;
            let session_id = "rebuild-crash-between-lines";
            let test = AgentRef::parse(TEST_AGENT).unwrap();
            seed_stopped_session(&fixture, session_id, TEST_AGENT, "rebuilt-prev");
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
                        agent_session_id: "rebuilt-prev".to_string(),
                    }),
                ],
            );

            let mut stream = fixture
                .manager
                .prompt_session(prompt(session_id))
                .await
                .unwrap();
            let sent_prompt = next_prompt_frame(&mut fixture).await;
            let transcript = assert_neutral_rebuild_preamble(&sent_prompt, &[TEST_AGENT]);
            assert!(transcript.contains("remember canary alpha"));
            assert!(transcript.contains(
                "_The provider session was rebuilt under official/test.agent at this point._"
            ));
            assert!(!transcript.contains("moved from official/test.agent to official/test.agent"));
            assert_eq!(completion(&mut stream).await, StopReason::EndTurn);

            let history =
                read_session_history(&fixture.manager.inner.sessions_root, session_id).unwrap();
            assert_eq!(binding_needs_handoff(&history), false);
            let mut expected = vec![
                session_meta(&fixture, session_id, TEST_AGENT, "initial-1"),
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: test.clone(),
                    to: test.clone(),
                    agent_session_id: "rebuilt-prev".to_string(),
                }),
            ];
            match load {
                LoadBehavior::SucceedLoad => {
                    expected.push(HistoryRecord::HandoffDelivered {
                        agent_session_id: "rebuilt-prev".to_string(),
                    });
                }
                LoadBehavior::FailLoad => {
                    expected.push(HistoryRecord::AgentSwitched(AgentSwitch {
                        from: test.clone(),
                        to: test,
                        agent_session_id: "rebuilt-1".to_string(),
                    }));
                    expected.push(HistoryRecord::HandoffDelivered {
                        agent_session_id: "rebuilt-1".to_string(),
                    });
                }
                LoadBehavior::StaleLoadFailFirstPrompt | LoadBehavior::FailAfterAcceptance => {
                    unreachable!()
                }
            }
            assert_eq!(binding_records(&fixture, session_id), expected);
            fixture.shutdown().await;
        });
    }
}

/// Rebuilding under the same agent after an earlier settled cross-agent switch sends the neutral
/// rebuild preamble rather than claiming a different coding agent or attributing earlier turns.
#[test]
fn same_agent_rebuild_after_settled_cross_agent_switch_uses_neutral_rebuild_preamble() {
    run_case(async {
        let mut fixture = ReviewDrainFixture::new_with(|reader, writer, _, frames, exited| {
            rebuild_agent(
                LoadBehavior::FailLoad,
                AgentHooks::default(),
                reader,
                writer,
                frames,
                exited,
            )
        })
        .await;
        let session_id = "settled-switch-then-rebuild";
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
                user_record("work on test agent"),
                HistoryRecord::HandoffDelivered {
                    agent_session_id: "switched-1".to_string(),
                },
                HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            ],
        );

        let mut stream = fixture
            .manager
            .prompt_session(prompt(session_id))
            .await
            .unwrap();
        let sent_prompt = next_prompt_frame(&mut fixture).await;
        let transcript = assert_neutral_rebuild_preamble(&sent_prompt, &[TEST_AGENT, OTHER_AGENT]);
        assert!(transcript.contains(
            "_The conversation moved from official/other.agent to official/test.agent at this point._"
        ));
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
        fixture.shutdown().await;
    });
}

/// An empty-history same-agent rebuild (`render_handoff` returns `None`) sends no transcript
/// block yet still settles handoff, updates SQLite, and appends `AgentSwitched` (`from == to`)
/// followed by a single `HandoffDelivered`.
#[test]
fn empty_history_same_agent_rebuild_still_settles_and_records_binding() {
    run_case(async {
        let mut fixture = ReviewDrainFixture::new_with(|reader, writer, _, frames, exited| {
            rebuild_agent(
                LoadBehavior::FailLoad,
                AgentHooks::default(),
                reader,
                writer,
                frames,
                exited,
            )
        })
        .await;
        let session_id = "rebuild-empty-history";
        let test = AgentRef::parse(TEST_AGENT).unwrap();
        seed_stopped_session(&fixture, session_id, TEST_AGENT, "initial-1");
        write_history(
            &fixture,
            session_id,
            vec![session_meta(&fixture, session_id, TEST_AGENT, "initial-1")],
        );

        let mut stream = fixture
            .manager
            .prompt_session(prompt(session_id))
            .await
            .unwrap();
        let sent_prompt = next_prompt_frame(&mut fixture).await;
        let blocks = sent_prompt["params"]["prompt"].as_array().unwrap();
        assert_eq!(
            blocks.len(),
            1,
            "empty history must not prepend a handoff block"
        );
        assert!(
            !blocks[0]["text"]
                .as_str()
                .unwrap()
                .contains("<ora_session_handoff>")
        );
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

/// A stale-load rebuild (`rebuild_prompt`) sends the neutral rebuild preamble on the retried
/// `session/prompt`, commits SQLite, and records `AgentSwitched` (`from == to`) plus one
/// `HandoffDelivered`.
#[test]
fn stale_load_rebuild_sends_neutral_rebuild_preamble_and_records_binding() {
    run_case(async {
        let mut fixture = ReviewDrainFixture::new_with(|reader, writer, _, frames, exited| {
            rebuild_agent(
                LoadBehavior::StaleLoadFailFirstPrompt,
                AgentHooks::default(),
                reader,
                writer,
                frames,
                exited,
            )
        })
        .await;
        let session_id = "rebuild-stale-load";
        let test = AgentRef::parse(TEST_AGENT).unwrap();
        seed_stopped_session(&fixture, session_id, TEST_AGENT, "initial-1");
        write_history(
            &fixture,
            session_id,
            vec![
                session_meta(&fixture, session_id, TEST_AGENT, "initial-1"),
                user_record("prior work before stale load"),
                HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            ],
        );

        let mut stream = fixture
            .manager
            .prompt_session(prompt(session_id))
            .await
            .unwrap();
        // First prompt targets the stale loaded session without a handoff block.
        let first_prompt = next_prompt_frame(&mut fixture).await;
        assert_eq!(first_prompt["params"]["sessionId"], "initial-1");
        // Second prompt targets the rebuilt provider session with the neutral rebuild preamble.
        let retried_prompt = next_prompt_frame(&mut fixture).await;
        assert_eq!(retried_prompt["params"]["sessionId"], "rebuilt-1");
        let transcript = assert_neutral_rebuild_preamble(&retried_prompt, &[TEST_AGENT]);
        assert!(transcript.contains("prior work before stale load"));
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

/// If reading session history fails during a rebuild (both on cold-attach rebuild and stale-load
/// retry), the prompt does not settle handoff, SQLite keeps the old binding, and JSONL receives
/// neither `AgentSwitched` nor `HandoffDelivered`.
#[test]
fn history_read_failure_during_rebuild_does_not_settle_or_commit_binding() {
    // 1. Cold-attach rebuild: history becomes unreadable right after `session/new`.
    run_case(async {
        let path_slot: Arc<Mutex<Option<(std::path::PathBuf, std::path::PathBuf)>>> =
            Arc::new(Mutex::new(None));
        let hook_slot = Arc::clone(&path_slot);
        let on_new: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some((history_path, backup_path)) = hook_slot.lock().unwrap().take() {
                std::fs::rename(&history_path, &backup_path).unwrap();
                std::fs::create_dir(&history_path).unwrap();
            }
        });
        let fixture = ReviewDrainFixture::new_with(move |reader, writer, _, frames, exited| {
            rebuild_agent(
                LoadBehavior::FailLoad,
                AgentHooks {
                    on_session_new: Some(on_new),
                    on_first_prompt: None,
                },
                reader,
                writer,
                frames,
                exited,
            )
        })
        .await;
        let session_id = "rebuild-read-fail-cold";
        seed_stopped_session(&fixture, session_id, TEST_AGENT, "initial-1");
        write_history(
            &fixture,
            session_id,
            vec![
                session_meta(&fixture, session_id, TEST_AGENT, "initial-1"),
                user_record("prior work"),
                HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            ],
        );
        let history_path =
            ora_history::history_path(&fixture.manager.inner.sessions_root, session_id).unwrap();
        let backup_path = history_path.with_extension("jsonl.bak");
        *path_slot.lock().unwrap() = Some((history_path.clone(), backup_path.clone()));

        let mut stream = fixture
            .manager
            .prompt_session(prompt(session_id))
            .await
            .unwrap();
        let mut saw_error = false;
        while let Some(event) = stream.recv().await {
            if event.is_err() {
                saw_error = true;
                break;
            }
        }
        assert!(
            saw_error,
            "cold-attach rebuild with unreadable history must fail without settling"
        );

        let stored = fixture
            .manager
            .inner
            .store
            .find_session(&SessionId::new(session_id))
            .unwrap()
            .unwrap();
        assert_eq!(stored.agent_session_id, "initial-1");

        // Restore the file to verify no rebuilt binding records were ever appended.
        std::fs::remove_dir(&history_path).unwrap();
        std::fs::rename(&backup_path, &history_path).unwrap();
        assert_eq!(
            binding_records(&fixture, session_id),
            vec![session_meta(&fixture, session_id, TEST_AGENT, "initial-1")]
        );
        fixture.shutdown().await;
    });

    // 2. Stale-load retry rebuild: history becomes unreadable before `rebuild_prompt` runs.
    run_case(async {
        let path_slot: Arc<Mutex<Option<(std::path::PathBuf, std::path::PathBuf)>>> =
            Arc::new(Mutex::new(None));
        let hook_slot = Arc::clone(&path_slot);
        let on_first_prompt: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some((history_path, backup_path)) = hook_slot.lock().unwrap().take() {
                std::fs::rename(&history_path, &backup_path).unwrap();
                std::fs::create_dir(&history_path).unwrap();
            }
        });
        let fixture = ReviewDrainFixture::new_with(move |reader, writer, _, frames, exited| {
            rebuild_agent(
                LoadBehavior::StaleLoadFailFirstPrompt,
                AgentHooks {
                    on_session_new: None,
                    on_first_prompt: Some(on_first_prompt),
                },
                reader,
                writer,
                frames,
                exited,
            )
        })
        .await;
        let session_id = "rebuild-read-fail-stale";
        seed_stopped_session(&fixture, session_id, TEST_AGENT, "initial-1");
        write_history(
            &fixture,
            session_id,
            vec![
                session_meta(&fixture, session_id, TEST_AGENT, "initial-1"),
                user_record("prior work"),
                HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            ],
        );
        let history_path =
            ora_history::history_path(&fixture.manager.inner.sessions_root, session_id).unwrap();
        let backup_path = history_path.with_extension("jsonl.bak");
        *path_slot.lock().unwrap() = Some((history_path.clone(), backup_path.clone()));

        let mut stream = fixture
            .manager
            .prompt_session(prompt(session_id))
            .await
            .unwrap();
        let mut saw_error = false;
        while let Some(event) = stream.recv().await {
            if event.is_err() {
                saw_error = true;
                break;
            }
        }
        assert!(
            saw_error,
            "stale-load rebuild with unreadable history must surface the original failure"
        );

        let stored = fixture
            .manager
            .inner
            .store
            .find_session(&SessionId::new(session_id))
            .unwrap()
            .unwrap();
        assert_eq!(stored.agent_session_id, "initial-1");

        std::fs::remove_dir(&history_path).unwrap();
        std::fs::rename(&backup_path, &history_path).unwrap();
        assert_eq!(
            binding_records(&fixture, session_id),
            vec![session_meta(&fixture, session_id, TEST_AGENT, "initial-1")]
        );
        fixture.shutdown().await;
    });
}

/// Core case ⑥ with a read-only fault: the history file is made write-only (`0o200`), so the
/// rebuild's history read fails while appends still succeed. The prompt must not settle the
/// handoff — a prompt that wrongly settled on a read error would commit the rebuilt binding and
/// append both records, because nothing blocks the write anymore. The debt also stays open in
/// memory: once the file is readable again, the next prompt injects the transcript and only then
/// commits. Unix-only because Windows has no write-only permission bit; the directory-replacement
/// variant above covers the read-and-append failure path on every platform.
#[cfg(unix)]
#[test]
fn history_read_failure_alone_does_not_settle_or_commit_binding() {
    use std::os::unix::fs::PermissionsExt;

    run_case(async {
        let path_slot: Arc<Mutex<Option<std::path::PathBuf>>> = Arc::new(Mutex::new(None));
        let hook_slot = Arc::clone(&path_slot);
        let on_new: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(history_path) = hook_slot.lock().unwrap().take() {
                // Write-only: reads fail with a permission error, appends still succeed.
                std::fs::set_permissions(&history_path, std::fs::Permissions::from_mode(0o200))
                    .unwrap();
            }
        });
        let mut fixture = ReviewDrainFixture::new_with(move |reader, writer, _, frames, exited| {
            rebuild_agent(
                LoadBehavior::FailLoad,
                AgentHooks {
                    on_session_new: Some(on_new),
                    on_first_prompt: None,
                },
                reader,
                writer,
                frames,
                exited,
            )
        })
        .await;
        let session_id = "rebuild-read-only-fail";
        seed_stopped_session(&fixture, session_id, TEST_AGENT, "initial-1");
        write_history(
            &fixture,
            session_id,
            vec![
                session_meta(&fixture, session_id, TEST_AGENT, "initial-1"),
                user_record("prior work"),
                HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            ],
        );
        let history_path =
            ora_history::history_path(&fixture.manager.inner.sessions_root, session_id).unwrap();
        *path_slot.lock().unwrap() = Some(history_path.clone());

        let mut stream = fixture
            .manager
            .prompt_session(prompt(session_id))
            .await
            .unwrap();
        let sent_prompt = next_prompt_frame(&mut fixture).await;
        assert_eq!(sent_prompt["params"]["sessionId"], "rebuilt-1");
        let blocks = sent_prompt["params"]["prompt"].as_array().unwrap();
        assert_eq!(
            blocks.len(),
            1,
            "an unreadable history must not be rendered as a transcript"
        );
        assert!(
            !blocks[0]["text"]
                .as_str()
                .unwrap()
                .contains("<ora_session_handoff>")
        );
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);

        // Nothing settled: SQLite keeps the old binding and JSONL gains no binding records.
        let stored = fixture
            .manager
            .inner
            .store
            .find_session(&SessionId::new(session_id))
            .unwrap()
            .unwrap();
        assert_eq!(stored.agent_session_id, "initial-1");
        std::fs::set_permissions(&history_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            binding_records(&fixture, session_id),
            vec![session_meta(&fixture, session_id, TEST_AGENT, "initial-1")]
        );

        // The debt stayed open in memory: with history readable again, the next prompt injects
        // the transcript and only then commits the rebuilt binding.
        let mut next = fixture
            .manager
            .prompt_session(prompt(session_id))
            .await
            .unwrap();
        let retried_prompt = next_prompt_frame(&mut fixture).await;
        let transcript = assert_neutral_rebuild_preamble(&retried_prompt, &[TEST_AGENT]);
        assert!(transcript.contains("prior work"));
        assert_eq!(completion(&mut next).await, StopReason::EndTurn);
        let stored = fixture
            .manager
            .inner
            .store
            .find_session(&SessionId::new(session_id))
            .unwrap()
            .unwrap();
        assert_eq!(stored.agent_session_id, "rebuilt-1");
        let test = AgentRef::parse(TEST_AGENT).unwrap();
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
            rebuild_agent(
                LoadBehavior::FailLoad,
                AgentHooks::default(),
                reader,
                writer,
                frames,
                exited,
            )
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

/// A generic failure after acceptance could follow an external side effect.
#[test]
fn queued_failure_after_load_does_not_rebuild_or_resend() {
    run_case(async {
        let mut fixture = ReviewDrainFixture::new_with(|reader, writer, _, frames, exited| {
            rebuild_agent(
                LoadBehavior::FailAfterAcceptance,
                AgentHooks::default(),
                reader,
                writer,
                frames,
                exited,
            )
        })
        .await;
        fixture.add_session("restored");
        let mut request = prompt("restored");
        request.queued = true;
        let mut stream = opened(fixture.manager.prompt_session(request).await.unwrap()).await;
        assert_eq!(fixture.next_frame().await["method"], "session/load");
        assert_eq!(fixture.next_frame().await["method"], "session/prompt");
        let mut failed = false;
        while let Some(event) = stream.recv().await {
            if event.is_err() {
                failed = true;
                break;
            }
        }
        assert!(failed);
        drop(stream);
        while let Ok(frame) = fixture.frames.try_recv() {
            assert!(!matches!(
                frame["method"].as_str(),
                Some("session/new" | "session/prompt")
            ));
        }
        fixture.shutdown().await;
    });
}
