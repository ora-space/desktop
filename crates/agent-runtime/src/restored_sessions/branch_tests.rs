//! Runtime coverage for branching sessions, branch handoff delivery/recovery, and risk probes.

use super::super::run_case;
use super::ReviewDrainFixture;
use crate::host::SessionStore;

use agent_client_protocol_schema::v1::{ContentBlock, PromptResponse, StopReason, TextContent};
use ora_contracts::{
    BranchSessionRequest, BranchWorkspaceStatus, CheckSessionBranchRiskRequest,
    DiscardUnacceptedBranchRequest, PromptSessionEvent, PromptSessionRequest, PublicError,
    SessionForkKind, SwitchSessionAgentRequest,
};
use ora_domain::{AgentRef, PluginId, Session, SessionId};
use ora_history::{HistoryLine, HistoryRecord, SCHEMA_VERSION, SessionMeta};
use ora_plugin_protocol::{read_message, write_message};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::io::DuplexStream;
use tokio::sync::{mpsc, oneshot, watch};

const AGENT: &str = "official/test.agent";
const OTHER_AGENT: &str = "official/other.agent";
const RECORDED_AT: &str = "2026-12-25T10:00:00+08:00";

#[derive(Clone)]
enum PromptReply {
    EndTurnNoOutput,
    Titles,
    ErrorNoOutput(String),
    Hold(Arc<tokio::sync::Notify>),
}

#[derive(Default)]
struct BranchState {
    provider_seq: usize,
    fail_session_new: usize,
    session_new_started: usize,
    hold_session_new: Option<oneshot::Receiver<()>>,
    prompt_replies: VecDeque<PromptReply>,
    prompts: Vec<Value>,
}

#[derive(Clone, Default)]
struct BranchScript {
    state: Arc<Mutex<BranchState>>,
}

impl BranchScript {
    fn fail_next_session_new(&self, count: usize) {
        self.state.lock().unwrap().fail_session_new = count;
    }

    fn queue_reply(&self, reply: PromptReply) {
        self.state.lock().unwrap().prompt_replies.push_back(reply);
    }

    fn prompts(&self) -> Vec<Value> {
        self.state.lock().unwrap().prompts.clone()
    }

    fn last_prompt_text(&self) -> String {
        let prompts = self.state.lock().unwrap().prompts.clone();
        prompt_texts(prompts.last().expect("prompt frame recorded"))
            .into_iter()
            .next()
            .unwrap_or_default()
    }

    fn hold_next_session_new(&self) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        self.state.lock().unwrap().hold_session_new = Some(rx);
        tx
    }
}

async fn branch_agent(
    mut reader: DuplexStream,
    mut writer: DuplexStream,
    _commands: mpsc::UnboundedReceiver<super::super::AgentInput>,
    frames: mpsc::UnboundedSender<Value>,
    exited: watch::Sender<bool>,
    script: BranchScript,
) {
    write_message(
        &mut writer,
        &json!({"jsonrpc":"2.0","method":"ora/register","params":{"methods":[],"emits":["agent/acp"]}}),
    )
    .await
    .unwrap();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
    let writer_task = tokio::spawn(async move {
        while let Some(envelope) = out_rx.recv().await {
            if write_message(&mut writer, &envelope).await.is_err() {
                break;
            }
        }
    });
    while let Ok(Some(envelope)) = read_message(&mut reader).await {
        if envelope["method"] == "ora/shutdown" {
            break;
        }
        let frame = envelope["params"].clone();
        frames.send(frame.clone()).ok();
        let response = match frame["method"].as_str() {
            Some("session/load") => Some(json!({"jsonrpc":"2.0","id":frame["id"],"result":{}})),
            Some("session/new") => {
                let (fail, hold, provider_id) = {
                    let mut state = script.state.lock().unwrap();
                    state.session_new_started += 1;
                    let fail = state.fail_session_new > 0;
                    if fail {
                        state.fail_session_new -= 1;
                    }
                    let hold = state.hold_session_new.take();
                    let provider_id = if fail {
                        String::new()
                    } else {
                        state.provider_seq += 1;
                        format!("provider-{}", state.provider_seq)
                    };
                    (fail, hold, provider_id)
                };
                let session_new_response = |id: &Value, fail: bool, provider_id: &str| {
                    if fail {
                        json!({
                            "jsonrpc":"2.0","id":id,
                            "error":{"code":-32000,"message":"synthetic session/new failure"}
                        })
                    } else {
                        json!({
                            "jsonrpc":"2.0","id":id,
                            "result":{"sessionId": provider_id}
                        })
                    }
                };
                if let Some(hold) = hold {
                    let id = frame["id"].clone();
                    let out_tx = out_tx.clone();
                    tokio::spawn(async move {
                        let _ = hold.await;
                        let response = session_new_response(&id, fail, &provider_id);
                        let _ = out_tx.send(json!({
                            "jsonrpc":"2.0","method":"agent/acp","params":response
                        }));
                    });
                    None
                } else {
                    Some(session_new_response(&frame["id"], fail, &provider_id))
                }
            }
            Some("session/prompt") => {
                let reply = {
                    let mut state = script.state.lock().unwrap();
                    state.prompts.push(frame.clone());
                    state
                        .prompt_replies
                        .pop_front()
                        .unwrap_or(PromptReply::EndTurnNoOutput)
                };
                match reply {
                    PromptReply::Titles => {
                        for title in ["Agent first", "Agent later"] {
                            let _ = out_tx.send(json!({"jsonrpc":"2.0","method":"agent/acp","params":{
                                "jsonrpc":"2.0","method":"session/update","params":{"sessionId":frame["params"]["sessionId"],
                                "update":{"sessionUpdate":"session_info_update","title":title}}
                            }}));
                        }
                        Some(
                            json!({"jsonrpc":"2.0","id":frame["id"],"result":PromptResponse::new(StopReason::EndTurn)}),
                        )
                    }
                    PromptReply::Hold(release) => {
                        release.notified().await;
                        Some(json!({
                            "jsonrpc":"2.0","id":frame["id"],
                            "result":PromptResponse::new(StopReason::EndTurn)
                        }))
                    }
                    PromptReply::ErrorNoOutput(message) => Some(json!({
                        "jsonrpc":"2.0","id":frame["id"],
                        "error":{"code":-32000,"message":message}
                    })),
                    PromptReply::EndTurnNoOutput => Some(json!({
                        "jsonrpc":"2.0","id":frame["id"],
                        "result":PromptResponse::new(StopReason::EndTurn)
                    })),
                }
            }
            Some("session/cancel") => Some(json!({"jsonrpc":"2.0","id":frame["id"],"result":{}})),
            _ => None,
        };
        if let Some(response) = response {
            let envelope = json!({"jsonrpc":"2.0","method":"agent/acp","params":response});
            if out_tx.send(envelope).is_err() {
                break;
            }
        }
    }
    drop(out_tx);
    let _ = writer_task.await;
    exited.send_replace(true);
}

fn prompt_texts(prompt_frame: &Value) -> Vec<String> {
    prompt_frame["params"]["prompt"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|block| block["text"].as_str().map(str::to_string))
        .collect()
}

fn user_line(seq: u32, text: &str) -> HistoryLine {
    HistoryLine::new(
        RECORDED_AT,
        seq,
        HistoryRecord::Update {
            update: Box::new(
                agent_client_protocol_schema::v1::SessionUpdate::UserMessageChunk(
                    agent_client_protocol_schema::v1::ContentChunk::new(ContentBlock::Text(
                        TextContent::new(text),
                    )),
                ),
            ),
            tool_timing: None,
        },
    )
}

fn assistant_line(seq: u32, text: &str) -> HistoryLine {
    HistoryLine::new(
        RECORDED_AT,
        seq,
        HistoryRecord::Update {
            update: Box::new(
                agent_client_protocol_schema::v1::SessionUpdate::AgentMessageChunk(
                    agent_client_protocol_schema::v1::ContentChunk::new(ContentBlock::Text(
                        TextContent::new(text),
                    )),
                ),
            ),
            tool_timing: None,
        },
    )
}

fn turn_end_line(seq: u32) -> HistoryLine {
    HistoryLine::new(
        RECORDED_AT,
        seq,
        HistoryRecord::TurnEnded {
            stop_reason: StopReason::EndTurn,
            ended_by: None,
            failure: None,
        },
    )
}

fn meta_line(session_id: &str, provider_session_id: &str, cwd: &std::path::Path) -> HistoryLine {
    HistoryLine::new(
        RECORDED_AT,
        0,
        HistoryRecord::Meta(SessionMeta {
            schema_version: SCHEMA_VERSION,
            session_id: session_id.to_string(),
            workspace_id: "workspace".to_string(),
            agent_ref: AgentRef::parse(AGENT).unwrap(),
            agent_session_id: provider_session_id.to_string(),
            cwd: cwd.to_path_buf(),
        }),
    )
}

fn count_history_jsonl(dir: &std::path::Path) -> usize {
    let mut count = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "jsonl") {
                count += 1;
            }
        }
    }
    count
}

fn write_history(fixture: &ReviewDrainFixture, session_id: &str, lines: &[HistoryLine]) {
    let path = ora_history::history_path(&fixture.manager.inner.sessions_root, session_id).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut body = String::new();
    for line in lines {
        body.push_str(&serde_json::to_string(line).unwrap());
        body.push('\n');
    }
    std::fs::write(path, body).unwrap();
}

fn seed_parent(fixture: &ReviewDrainFixture, session_id: &str, lines: &[HistoryLine]) -> Session {
    let session = fixture.seed_session_on(session_id, AGENT);
    write_history(fixture, session_id, lines);
    session
}

fn parent_with_two_turns(fixture: &ReviewDrainFixture, session_id: &str) -> Session {
    let lines = [
        meta_line(session_id, "provider-parent", fixture._directory.path()),
        user_line(1, "first question"),
        assistant_line(2, "first answer"),
        turn_end_line(3),
        user_line(4, "second question"),
        assistant_line(5, "second answer"),
        turn_end_line(6),
    ];
    seed_parent(fixture, session_id, &lines)
}

fn prompt_request(session_id: &str, text: &str) -> PromptSessionRequest {
    PromptSessionRequest {
        queued: false,
        managed_intent_id: None,
        session_id: session_id.to_string(),
        prompt: vec![ContentBlock::Text(TextContent::new(text))],
        message_id: None,
        record_prompt: None,
        selected_skills: Vec::new(),
        model: None,
    }
}

async fn send_prompt(
    fixture: &ReviewDrainFixture,
    session_id: &str,
    text: &str,
) -> (Vec<PromptSessionEvent>, Option<String>) {
    let mut stream = fixture
        .manager
        .prompt_session(prompt_request(session_id, text))
        .await
        .unwrap();
    let mut events = Vec::new();
    let mut error = None;
    while let Some(event) = stream.recv().await {
        match event {
            Ok(event) => events.push(event),
            Err(err) => {
                error = Some(format!("{:?}", err.public_error()));
            }
        }
    }
    (events, error)
}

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

async fn new_fixture() -> (ReviewDrainFixture, BranchScript) {
    let script = BranchScript::default();
    let agent_script = script.clone();
    let fixture = ReviewDrainFixture::new_with(move |reader, writer, commands, frames, exited| {
        branch_agent(reader, writer, commands, frames, exited, agent_script)
    })
    .await;
    (fixture, script)
}

#[test]
fn branch_titles_use_visible_text_without_skill_and_attachment_metadata() {
    let prompt = |text: &str| ContentBlock::Text(TextContent::new(text));
    let title = crate::branch::visible_title(
        &[prompt("$review  Compare   designs\n📎 hidden.pdf")],
        &["review".to_string()],
    )
    .unwrap();
    assert_eq!(title.as_str(), "Compare designs");
    assert!(crate::branch::visible_title(&[prompt("📎 hidden.pdf")], &[]).is_none());
    assert_eq!(
        crate::branch::visible_title(&[prompt("budget is $100 $USD")], &[])
            .unwrap()
            .as_str(),
        "budget is $100 $USD"
    );
}

#[test]
fn branch_session_creates_edit_siblings_and_prefix_edits_with_lineage() {
    run_case(async {
        let (fixture, _script) = new_fixture().await;
        let parent = parent_with_two_turns(&fixture, "parent");

        // Edit turn 2 in the parent.
        let first = fixture
            .manager
            .branch_session(BranchSessionRequest {
                session_id: parent.id.to_string(),
                fork_from_seq: 4,
                cutoff_seq: 4,
                fork_kind: SessionForkKind::Edit,
                replacement_prompt: Some(vec![ContentBlock::Text(TextContent::new("edited two"))]),
                model: None,
            })
            .await
            .unwrap()
            .session;
        assert_eq!(first.root_session_id.as_deref(), Some("parent"));
        assert_eq!(first.parent_session_id.as_deref(), Some("parent"));
        assert_eq!(first.fork_from_seq, Some(4));
        assert_eq!(first.entry_id.as_deref(), Some("parent"));
        assert_eq!(first.edited_from_id.as_deref(), Some("parent"));
        assert_eq!(first.edit_accepted, Some(false));
        assert_eq!(first.fork_turn, Some(2));
        assert_eq!(first.cutoff_seq, Some(4));
        assert_eq!(first.fork_kind, Some(SessionForkKind::Edit));
        assert_eq!(first.source_ranges.len(), 1);
        assert_eq!(first.source_ranges[0].source_session_id, "parent");
        assert_eq!(
            (
                first.source_ranges[0].start_seq,
                first.source_ranges[0].end_seq
            ),
            (1, 4)
        );

        // Send the replacement message to the branch, then edit that first own message again.
        let (_events, error) = send_prompt(&fixture, first.id.as_ref(), "edited two").await;
        assert!(error.is_none());
        let saved = fixture
            .manager
            .inner
            .store
            .find_session(&SessionId::new(first.id.to_string()))
            .unwrap()
            .unwrap();
        assert_eq!(saved.edit_accepted, Some(true));
        assert_eq!(saved.title.unwrap().as_str(), "first question");
        let second = fixture
            .manager
            .branch_session(BranchSessionRequest {
                session_id: first.id.to_string(),
                fork_from_seq: 4,
                cutoff_seq: 4,
                fork_kind: SessionForkKind::Edit,
                replacement_prompt: Some(vec![ContentBlock::Text(TextContent::new(
                    "edited two again",
                ))]),
                model: None,
            })
            .await
            .unwrap()
            .session;
        assert_eq!(second.root_session_id.as_deref(), Some("parent"));
        assert_eq!(second.parent_session_id.as_deref(), Some("parent"));
        assert_eq!(second.fork_from_seq, Some(4));
        assert_eq!(second.entry_id, first.entry_id);
        assert_eq!(second.edited_from_id.as_deref(), Some(first.id.as_str()));
        assert_eq!(second.fork_turn, first.fork_turn);
        assert_eq!(second.cutoff_seq, Some(4));

        // Edit a message inherited from the parent prefix inside the branch.
        let from_prefix = fixture
            .manager
            .branch_session(BranchSessionRequest {
                session_id: first.id.to_string(),
                fork_from_seq: 1,
                cutoff_seq: 1,
                fork_kind: SessionForkKind::Edit,
                replacement_prompt: Some(vec![ContentBlock::Text(TextContent::new("edited one"))]),
                model: None,
            })
            .await
            .unwrap()
            .session;
        assert_eq!(from_prefix.root_session_id.as_deref(), Some("parent"));
        assert_eq!(from_prefix.parent_session_id.as_deref(), Some("parent"));
        assert_eq!(from_prefix.fork_from_seq, Some(1));
        assert_eq!(from_prefix.cutoff_seq, Some(1));
        assert!(from_prefix.source_ranges.is_empty());

        fixture.shutdown().await;
    });
}

#[test]
fn branch_creation_cleans_up_rejects_busy_and_coalesces_concurrent_creates() {
    run_case(async {
        let (fixture, script) = new_fixture().await;
        let parent = parent_with_two_turns(&fixture, "parent");
        let request = || BranchSessionRequest {
            session_id: parent.id.to_string(),
            fork_from_seq: 4,
            cutoff_seq: 4,
            fork_kind: SessionForkKind::Edit,
            replacement_prompt: Some(vec![ContentBlock::Text(TextContent::new("retry edit"))]),
            model: None,
        };

        // Failed provider creation leaves no child row or history file behind.
        script.fail_next_session_new(10);
        let failed = fixture.manager.branch_session(request()).await.unwrap_err();
        assert!(matches!(
            failed.public_error(),
            PublicError::InternalError(_)
                | PublicError::AgentStartFailed(_)
                | PublicError::AgentRuntimeUnavailable(_)
        ));
        assert_eq!(
            fixture.manager.inner.store.list_sessions().unwrap().len(),
            1
        );
        assert_eq!(count_history_jsonl(&fixture.manager.inner.sessions_root), 1);
        script.fail_next_session_new(0);

        // A running source prompt refuses branching.
        let release = Arc::new(tokio::sync::Notify::new());
        script.queue_reply(PromptReply::Hold(release.clone()));
        let mut stream = fixture
            .manager
            .prompt_session(prompt_request(parent.id.as_ref(), "hold parent busy"))
            .await
            .unwrap();
        loop {
            if !script.prompts().is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
        let busy = fixture.manager.branch_session(request()).await.unwrap_err();
        assert!(matches!(busy.public_error(), PublicError::SessionBusy(_)));
        release.notify_one();
        while stream.recv().await.is_some() {}

        // Concurrent creates on the same source session admit at most one branch.
        let hold = script.hold_next_session_new();
        let session_new_before = script.state.lock().unwrap().session_new_started;
        let first_request = request();
        let (first_result, second_result) =
            tokio::join!(fixture.manager.branch_session(first_request), async {
                loop {
                    if script.state.lock().unwrap().session_new_started > session_new_before {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
                let concurrent = fixture.manager.branch_session(request()).await;
                hold.send(()).unwrap();
                concurrent
            });
        let created = first_result.unwrap();
        let concurrent = second_result.unwrap_err();
        assert!(matches!(
            concurrent.public_error(),
            PublicError::SessionBusy(_)
        ));
        assert_eq!(created.session.parent_session_id.as_deref(), Some("parent"));
        assert_eq!(
            fixture.manager.inner.store.list_sessions().unwrap().len(),
            2
        );

        // Discarding an unaccepted branch removes it; discarding after acceptance keeps it.
        let discarded = fixture
            .manager
            .discard_unaccepted_branch(DiscardUnacceptedBranchRequest {
                session_id: created.session.id.to_string(),
            })
            .await
            .unwrap();
        assert!(discarded.discarded);
        assert_eq!(
            fixture.manager.inner.store.list_sessions().unwrap().len(),
            1
        );

        let kept = fixture
            .manager
            .branch_session(request())
            .await
            .unwrap()
            .session;
        let (_events, error) = send_prompt(&fixture, kept.id.as_ref(), "accepted").await;
        assert!(error.is_none());
        let kept_result = fixture
            .manager
            .discard_unaccepted_branch(DiscardUnacceptedBranchRequest {
                session_id: kept.id.to_string(),
            })
            .await
            .unwrap();
        assert!(!kept_result.discarded);

        fixture.shutdown().await;
    });
}

#[test]
fn branch_creation_rejects_source_binding_changed_during_session_new() {
    run_case(async {
        let (fixture, script) = new_fixture().await;
        let parent = parent_with_two_turns(&fixture, "parent");
        let other_ref = AgentRef::for_plugin(&PluginId::parse(OTHER_AGENT).unwrap());
        fixture
            .manager
            .inner
            .connections
            .supervisors
            .write()
            .unwrap()
            .insert(other_ref.clone(), fixture.supervisor.clone());

        let hold = script.hold_next_session_new();
        let session_new_before = script.state.lock().unwrap().session_new_started;
        let branch = fixture.manager.branch_session(BranchSessionRequest {
            session_id: parent.id.to_string(),
            fork_from_seq: 4,
            cutoff_seq: 4,
            fork_kind: SessionForkKind::Edit,
            replacement_prompt: Some(vec![ContentBlock::Text(TextContent::new(
                "edited during switch",
            ))]),
            model: None,
        });
        let switched = async {
            loop {
                if script.state.lock().unwrap().session_new_started > session_new_before {
                    break;
                }
                tokio::task::yield_now().await;
            }
            let switched = fixture
                .manager
                .switch_agent(SwitchSessionAgentRequest {
                    session_id: parent.id.to_string(),
                    agent_ref: OTHER_AGENT.to_string(),
                    model: None,
                })
                .await
                .unwrap();
            hold.send(()).unwrap();
            switched
        };
        let (branch_result, switched) = tokio::join!(branch, switched);
        assert_eq!(switched.session.agent_ref, OTHER_AGENT);
        let error = branch_result.unwrap_err();
        assert!(matches!(error.public_error(), PublicError::SessionBusy(_)));
        let current_parent = fixture.manager.find_session(parent.id.as_ref()).unwrap();
        assert_eq!(current_parent.agent_ref, other_ref);
        assert_eq!(current_parent.agent_session_id, "provider-2");
        assert_eq!(
            fixture.manager.inner.store.list_sessions().unwrap().len(),
            1
        );
        assert_eq!(count_history_jsonl(&fixture.manager.inner.sessions_root), 1);

        fixture.shutdown().await;
    });
}

#[test]
fn branch_creation_rejects_parent_history_without_valid_meta() {
    run_case(async {
        let (fixture, _script) = new_fixture().await;
        let cwd = fixture._directory.path();
        let valid_meta = |session_id: &str| SessionMeta {
            schema_version: SCHEMA_VERSION,
            session_id: session_id.to_string(),
            workspace_id: "workspace".to_string(),
            agent_ref: AgentRef::parse(AGENT).unwrap(),
            agent_session_id: "provider-parent".to_string(),
            cwd: cwd.to_path_buf(),
        };
        let cases: Vec<(&str, Vec<HistoryLine>)> = vec![
            (
                "missing-meta",
                vec![
                    user_line(1, "question"),
                    assistant_line(2, "answer"),
                    turn_end_line(3),
                ],
            ),
            (
                "wrong-session-meta",
                vec![
                    HistoryLine::new(
                        RECORDED_AT,
                        0,
                        HistoryRecord::Meta(SessionMeta {
                            session_id: "another-session".to_string(),
                            ..valid_meta("wrong-session-meta")
                        }),
                    ),
                    user_line(1, "question"),
                    assistant_line(2, "answer"),
                    turn_end_line(3),
                ],
            ),
            (
                "wrong-workspace-meta",
                vec![
                    HistoryLine::new(
                        RECORDED_AT,
                        0,
                        HistoryRecord::Meta(SessionMeta {
                            workspace_id: "another-workspace".to_string(),
                            ..valid_meta("wrong-workspace-meta")
                        }),
                    ),
                    user_line(1, "question"),
                    assistant_line(2, "answer"),
                    turn_end_line(3),
                ],
            ),
            (
                "wrong-schema-meta",
                vec![
                    HistoryLine::new(
                        RECORDED_AT,
                        0,
                        HistoryRecord::Meta(SessionMeta {
                            schema_version: SCHEMA_VERSION + 1,
                            ..valid_meta("wrong-schema-meta")
                        }),
                    ),
                    user_line(1, "question"),
                    assistant_line(2, "answer"),
                    turn_end_line(3),
                ],
            ),
            (
                "late-meta",
                vec![
                    user_line(1, "question"),
                    HistoryLine::new(RECORDED_AT, 2, HistoryRecord::Meta(valid_meta("late-meta"))),
                    turn_end_line(3),
                ],
            ),
        ];
        for (index, (session_id, lines)) in cases.iter().enumerate() {
            let parent = seed_parent(&fixture, session_id, lines);
            let error = fixture
                .manager
                .branch_session(BranchSessionRequest {
                    session_id: parent.id.to_string(),
                    fork_from_seq: 4,
                    cutoff_seq: 4,
                    fork_kind: SessionForkKind::AfterTurn,
                    replacement_prompt: None,
                    model: None,
                })
                .await
                .unwrap_err();
            assert!(
                matches!(error.public_error(), PublicError::SessionHistoryDegraded(_)),
                "case {session_id} should be rejected as degraded history"
            );
            assert_eq!(
                fixture.manager.inner.store.list_sessions().unwrap().len(),
                index + 1
            );
        }
        assert_eq!(
            count_history_jsonl(&fixture.manager.inner.sessions_root),
            cases.len()
        );

        fixture.shutdown().await;
    });
}

#[test]
fn branch_creation_accepts_compatible_schema_one_parent_meta() {
    run_case(async {
        let (fixture, _script) = new_fixture().await;
        let parent = seed_parent(
            &fixture,
            "schema-one-parent",
            &[
                HistoryLine::new(
                    RECORDED_AT,
                    0,
                    HistoryRecord::Meta(SessionMeta {
                        schema_version: 1,
                        session_id: "schema-one-parent".to_string(),
                        workspace_id: "workspace".to_string(),
                        agent_ref: AgentRef::parse(AGENT).unwrap(),
                        agent_session_id: "provider-parent".to_string(),
                        cwd: fixture._directory.path().to_path_buf(),
                    }),
                ),
                user_line(1, "question"),
                assistant_line(2, "answer"),
                turn_end_line(3),
            ],
        );
        let created = fixture
            .manager
            .branch_session(BranchSessionRequest {
                session_id: parent.id.to_string(),
                fork_from_seq: 4,
                cutoff_seq: 4,
                fork_kind: SessionForkKind::AfterTurn,
                replacement_prompt: None,
                model: None,
            })
            .await
            .unwrap()
            .session;
        let child_history = ora_history::read_session_history(
            &fixture.manager.inner.sessions_root,
            created.id.as_ref(),
        )
        .unwrap();
        assert!(matches!(
            child_history.lines.first().map(|line| &line.record),
            Some(HistoryRecord::Meta(meta))
                if meta.schema_version == SCHEMA_VERSION
                    && meta.session_id == created.id
                    && meta.workspace_id == "workspace"
        ));

        fixture.shutdown().await;
    });
}

#[test]
fn branch_handoff_carries_across_restart_switch_and_no_output_failures() {
    run_case(async {
        let (fixture, script) = new_fixture().await;
        let parent = seed_parent(
            &fixture,
            "parent",
            &[
                meta_line("parent", "provider-parent", fixture._directory.path()),
                user_line(1, "old context"),
                assistant_line(2, "old answer"),
                turn_end_line(3),
            ],
        );
        let branch_request = |parent_id: &str| BranchSessionRequest {
            session_id: parent_id.to_string(),
            fork_from_seq: 4,
            cutoff_seq: 4,
            fork_kind: SessionForkKind::AfterTurn,
            replacement_prompt: None,
            model: None,
        };

        // Restart before the first prompt still injects the branch transcript, then settles it.
        let first_branch = fixture
            .manager
            .branch_session(branch_request(parent.id.as_ref()))
            .await
            .unwrap()
            .session;
        evict_actor(&fixture, first_branch.id.as_ref()).await;
        let (events, error) = send_prompt(&fixture, first_branch.id.as_ref(), "continue").await;
        assert!(error.is_none());
        assert!(events.iter().any(|event| matches!(
            event,
            PromptSessionEvent::PromptAccepted {
                handoff_settled: true,
                ..
            }
        )));
        assert!(script.last_prompt_text().contains("<ora_session_handoff>"));
        assert!(
            script
                .last_prompt_text()
                .contains("branched from an earlier point")
        );
        assert!(script.last_prompt_text().contains("old context"));
        let (_events, error) = send_prompt(&fixture, first_branch.id.as_ref(), "next").await;
        assert!(error.is_none());
        assert!(!script.last_prompt_text().contains("<ora_session_handoff>"));

        // No-output failures re-owe the branch transcript in memory, even consecutively, and
        // across a restart until a turn actually settles.
        let second_branch = fixture
            .manager
            .branch_session(branch_request(parent.id.as_ref()))
            .await
            .unwrap()
            .session;
        for _ in 0..5 {
            script.queue_reply(PromptReply::ErrorNoOutput("context overflow".to_string()));
        }
        for attempt in 0..2 {
            let (_events, error) = send_prompt(
                &fixture,
                second_branch.id.as_ref(),
                &format!("try {attempt}"),
            )
            .await;
            assert!(error.is_some(), "expected synthetic failure");
            assert!(
                script.last_prompt_text().contains("<ora_session_handoff>"),
                "attempt {attempt} must carry branch transcript"
            );
        }
        let (_events, error) = send_prompt(&fixture, second_branch.id.as_ref(), "retry").await;
        assert!(error.is_some());
        assert!(script.last_prompt_text().contains("<ora_session_handoff>"));

        evict_actor(&fixture, second_branch.id.as_ref()).await;
        let (_events, error) =
            send_prompt(&fixture, second_branch.id.as_ref(), "after restart").await;
        assert!(error.is_some());
        assert!(script.last_prompt_text().contains("<ora_session_handoff>"));
        let (_events, error) = send_prompt(&fixture, second_branch.id.as_ref(), "settle").await;
        assert!(error.is_none());
        assert!(script.last_prompt_text().contains("<ora_session_handoff>"));
        let (_events, error) =
            send_prompt(&fixture, second_branch.id.as_ref(), "settled next").await;
        assert!(error.is_none());
        assert!(!script.last_prompt_text().contains("<ora_session_handoff>"));

        // Switching agents before the first delivery keeps branch transcript rules.
        let switched_branch = fixture
            .manager
            .branch_session(branch_request(parent.id.as_ref()))
            .await
            .unwrap()
            .session;
        let other_ref = AgentRef::for_plugin(&PluginId::parse(OTHER_AGENT).unwrap());
        fixture
            .manager
            .inner
            .connections
            .supervisors
            .write()
            .unwrap()
            .insert(other_ref.clone(), fixture.supervisor.clone());
        fixture
            .manager
            .switch_agent(SwitchSessionAgentRequest {
                session_id: switched_branch.id.to_string(),
                agent_ref: OTHER_AGENT.to_string(),
                model: None,
            })
            .await
            .unwrap();
        let (_events, error) =
            send_prompt(&fixture, switched_branch.id.as_ref(), "after switch").await;
        assert!(error.is_none());
        let switched_prompt = script.last_prompt_text();
        assert!(switched_prompt.contains("branched from an earlier point"));
        assert!(!switched_prompt.contains("previously handled by a different coding agent"));

        fixture.shutdown().await;
    });
}

#[test]
fn check_session_branch_risk_reports_workspace_state_and_post_fork_tools() {
    run_case(async {
        let (fixture, _script) = new_fixture().await;
        let with_tool = seed_parent(
            &fixture,
            "with-tool",
            &[
                meta_line("with-tool", "provider-1", fixture._directory.path()),
                user_line(1, "hi"),
                turn_end_line(2),
                HistoryLine::new(
                    RECORDED_AT,
                    3,
                    HistoryRecord::Update {
                        update: Box::new(
                            agent_client_protocol_schema::v1::SessionUpdate::ToolCall(
                                agent_client_protocol_schema::v1::ToolCall::new(
                                    agent_client_protocol_schema::v1::ToolCallId::new("tool-1"),
                                    "Read file",
                                ),
                            ),
                        ),
                        tool_timing: None,
                    },
                ),
            ],
        );
        let without_tool = seed_parent(
            &fixture,
            "without-tool",
            &[
                meta_line("without-tool", "provider-2", fixture._directory.path()),
                user_line(1, "hi"),
                turn_end_line(2),
            ],
        );
        let risk = fixture
            .manager
            .check_session_branch_risk(CheckSessionBranchRiskRequest {
                session_id: with_tool.id.to_string(),
                cutoff_seq: 3,
            })
            .await
            .unwrap();
        assert_eq!(risk.workspace_status, BranchWorkspaceStatus::NotGit);
        assert!(risk.has_tools_after_fork);
        assert!(risk.requires_confirmation);

        let clean_risk = fixture
            .manager
            .check_session_branch_risk(CheckSessionBranchRiskRequest {
                session_id: without_tool.id.to_string(),
                cutoff_seq: 3,
            })
            .await
            .unwrap();
        assert_eq!(clean_risk.workspace_status, BranchWorkspaceStatus::NotGit);
        assert!(!clean_risk.has_tools_after_fork);
        assert!(!clean_risk.requires_confirmation);

        let git = std::process::Command::new("git")
            .arg("init")
            .arg(fixture._directory.path())
            .output()
            .expect("run git init");
        assert!(git.status.success());
        let add = std::process::Command::new("git")
            .current_dir(fixture._directory.path())
            .args(["add", "-A"])
            .output()
            .expect("run git add");
        assert!(add.status.success());
        let commit = std::process::Command::new("git")
            .current_dir(fixture._directory.path())
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-m",
                "init",
            ])
            .output()
            .expect("run git commit");
        assert!(commit.status.success());
        let clean_git = fixture
            .manager
            .check_session_branch_risk(CheckSessionBranchRiskRequest {
                session_id: without_tool.id.to_string(),
                cutoff_seq: 3,
            })
            .await
            .unwrap();
        assert_eq!(clean_git.workspace_status, BranchWorkspaceStatus::Clean);
        assert!(!clean_git.requires_confirmation);

        std::fs::write(fixture._directory.path().join("dirty.txt"), "dirty").unwrap();
        let dirty_git = fixture
            .manager
            .check_session_branch_risk(CheckSessionBranchRiskRequest {
                session_id: without_tool.id.to_string(),
                cutoff_seq: 3,
            })
            .await
            .unwrap();
        assert_eq!(dirty_git.workspace_status, BranchWorkspaceStatus::Dirty);
        assert!(dirty_git.requires_confirmation);

        fixture.shutdown().await;
    });
}

#[test]
fn branch_recovery_requires_own_reply_and_preserves_unknown_legacy_edits() {
    run_case(async {
        let (fixture, _) = new_fixture().await;
        let parent = parent_with_two_turns(&fixture, "parent");
        let template = fixture
            .manager
            .branch_session(BranchSessionRequest {
                session_id: parent.id.to_string(),
                fork_from_seq: 4,
                cutoff_seq: 4,
                fork_kind: SessionForkKind::Edit,
                replacement_prompt: Some(vec![ContentBlock::Text(TextContent::new("new"))]),
                model: None,
            })
            .await
            .unwrap()
            .session;
        let row = fixture.manager.find_session(template.id.as_ref()).unwrap();
        for (id, own, reply) in [
            ("answered", true, true),
            ("inherited", false, false),
            ("uncertain", true, false),
        ] {
            let mut legacy = row.clone();
            legacy.id = SessionId::new(id);
            legacy.edit_accepted = None;
            fixture.manager.inner.store.create_session(legacy).unwrap();
            let mut lines = vec![
                meta_line(id, &row.agent_session_id, fixture._directory.path()),
                user_line(1, "first"),
                assistant_line(2, "inherited answer"),
                turn_end_line(3),
            ];
            if own {
                lines.push(user_line(4, "new"));
            }
            if reply {
                lines.push(assistant_line(5, "own answer"));
            }
            write_history(&fixture, id, &lines);
            let result = fixture
                .manager
                .discard_unaccepted_branch(DiscardUnacceptedBranchRequest {
                    session_id: id.to_string(),
                })
                .await
                .unwrap();
            assert!(!result.discarded);
            assert_eq!(
                fixture.manager.find_session(id).unwrap().edit_accepted,
                reply.then_some(true)
            );
        }
        fixture.shutdown().await;
    });
}

#[test]
fn branch_entry_deletion_rejects_stale_members_and_stop_failure_before_commit() {
    run_case(async {
        let (fixture, _) = new_fixture().await;
        let parent = parent_with_two_turns(&fixture, "parent");
        let branch = |kind| BranchSessionRequest {
            session_id: parent.id.to_string(),
            fork_from_seq: 4,
            cutoff_seq: 4,
            replacement_prompt: matches!(kind, SessionForkKind::Edit)
                .then(|| vec![ContentBlock::Text(TextContent::new("edit"))]),
            fork_kind: kind,
            model: None,
        };
        let edit = fixture
            .manager
            .branch_session(branch(SessionForkKind::Edit))
            .await
            .unwrap()
            .session;
        let independent = fixture
            .manager
            .branch_session(branch(SessionForkKind::AfterTurn))
            .await
            .unwrap()
            .session;
        let mut members = vec![(parent.id.to_string(), false)];
        let key = SessionId::new(edit.id.to_string());
        // Observe stop requests and deliberately fail the command channel.
        let (tx, mut rx) = mpsc::unbounded_channel();
        let original = {
            let mut actors = fixture.manager.inner.actors.write().unwrap();
            std::mem::replace(&mut actors.get_mut(&key).unwrap().commands, tx)
        };
        rx.close();
        let err = fixture
            .manager
            .delete_entry("parent", members.clone())
            .await
            .unwrap_err();
        assert!(matches!(err.public_error(), PublicError::SessionBusy(_)));
        members.push((edit.id.to_string(), false));
        let err = fixture
            .manager
            .delete_entry("parent", members)
            .await
            .unwrap_err();
        assert!(matches!(
            err.public_error(),
            PublicError::AgentRuntimeUnavailable(_)
        ));
        fixture
            .manager
            .inner
            .actors
            .write()
            .unwrap()
            .get_mut(&key)
            .unwrap()
            .commands = original;
        for id in ["parent", edit.id.as_ref(), independent.id.as_ref()] {
            assert!(fixture.manager.find_session(id).is_ok());
            assert!(
                ora_history::history_path(&fixture.manager.inner.sessions_root, id)
                    .unwrap()
                    .exists()
            );
        }
        assert!(
            send_prompt(&fixture, independent.id.as_ref(), "continue")
                .await
                .1
                .is_none()
        );
        fixture.shutdown().await;
    });
}

#[test]
fn branch_only_root_first_edit_accepts_one_agent_title() {
    run_case(async {
        let (fixture, script) = new_fixture().await;
        let parent = parent_with_two_turns(&fixture, "parent");
        for (seq, expected) in [(1, "Agent first"), (4, "first question")] {
            let child = fixture
                .manager
                .branch_session(BranchSessionRequest {
                    session_id: parent.id.to_string(),
                    fork_from_seq: seq,
                    cutoff_seq: seq,
                    fork_kind: SessionForkKind::Edit,
                    replacement_prompt: Some(vec![ContentBlock::Text(TextContent::new("changed"))]),
                    model: None,
                })
                .await
                .unwrap()
                .session;
            script.queue_reply(PromptReply::Titles);
            assert!(
                send_prompt(&fixture, child.id.as_ref(), "changed")
                    .await
                    .1
                    .is_none()
            );
            assert_eq!(
                fixture
                    .manager
                    .find_session(child.id.as_ref())
                    .unwrap()
                    .title
                    .unwrap()
                    .as_str(),
                expected
            );
        }
        fixture.shutdown().await;
    });
}
