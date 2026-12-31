use crate::branch::{
    BRANCH_TRANSCRIPT_MAX_BYTES, BranchError, BranchForkKind, SourceRange, create_branch_snapshot,
    has_tool_calls_after_seq, mark_branch_snapshot_committed, render_branch_transcript,
    render_branch_transcript_with, resolve_origin_session, user_message_blocks_at,
    validate_branch_anchor,
};
use crate::clock::FixedHistoryClock;
use crate::handoff::{HandoffReason, pending_handoff_reason_for_session};
use crate::reader::{HistoryIntegrity, SessionHistory, read_session_history};
use crate::record::{
    AgentSwitch, HistoryLine, HistoryRecord, SCHEMA_VERSION, SessionMeta, TurnFailure,
    TurnFailureCode,
};
use agent_client_protocol_schema::v1::{
    ContentBlock, ContentChunk, SessionUpdate, StopReason, TextContent, ToolCall, ToolCallId,
};
use ora_domain::AgentRef;
use pretty_assertions::assert_eq;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

fn agent_ref() -> AgentRef {
    AgentRef::parse("ora-space.nga").expect("valid agent ref")
}

fn unique_temp_dir(label: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("ora-history-{label}-{}-{id}", std::process::id()))
}

fn meta(session_id: &str, agent_session_id: &str) -> HistoryLine {
    HistoryLine::new(
        "2026-12-25T10:00:00+08:00",
        0,
        HistoryRecord::Meta(SessionMeta {
            schema_version: SCHEMA_VERSION,
            session_id: session_id.to_string(),
            workspace_id: "ws-1".to_string(),
            agent_ref: agent_ref(),
            agent_session_id: agent_session_id.to_string(),
            cwd: PathBuf::from("/tmp/ws"),
        }),
    )
}

fn user_chunk(seq: u32, text: &str) -> HistoryLine {
    HistoryLine::new(
        "2026-12-25T10:00:00+08:00",
        seq,
        HistoryRecord::Update {
            update: Box::new(SessionUpdate::UserMessageChunk(ContentChunk::new(
                ContentBlock::Text(TextContent::new(text)),
            ))),
            tool_timing: None,
        },
    )
}

fn assistant_chunk(seq: u32, text: &str) -> HistoryLine {
    HistoryLine::new(
        "2026-12-25T10:00:00+08:00",
        seq,
        HistoryRecord::Update {
            update: Box::new(SessionUpdate::AgentMessageChunk(ContentChunk::new(
                ContentBlock::Text(TextContent::new(text)),
            ))),
            tool_timing: None,
        },
    )
}

fn tool_call(seq: u32, id: &str) -> HistoryLine {
    HistoryLine::new(
        "2026-12-25T10:00:00+08:00",
        seq,
        HistoryRecord::Update {
            update: Box::new(SessionUpdate::ToolCall(ToolCall::new(
                ToolCallId::new(id),
                "Read file",
            ))),
            tool_timing: None,
        },
    )
}

fn turn_end(seq: u32) -> HistoryLine {
    turn_end_with(seq, None)
}

fn turn_end_with(seq: u32, failure: Option<TurnFailure>) -> HistoryLine {
    HistoryLine::new(
        "2026-12-25T10:00:00+08:00",
        seq,
        HistoryRecord::TurnEnded {
            stop_reason: if failure.is_some() {
                StopReason::Cancelled
            } else {
                StopReason::EndTurn
            },
            ended_by: None,
            failure,
        },
    )
}

fn sample_history() -> SessionHistory {
    SessionHistory {
        lines: vec![
            meta("parent", "provider-parent"),
            user_chunk(1, "hello"),
            assistant_chunk(2, "hi there"),
            turn_end(3),
            user_chunk(4, "second question"),
            tool_call(5, "tool-1"),
            assistant_chunk(6, "second answer"),
            turn_end(7),
        ],
        next_seq: 8,
        integrity: HistoryIntegrity::Complete,
    }
}

#[test]
fn validates_turn_boundary_and_first_user_message_cutoffs() {
    let history = sample_history();
    assert_eq!(
        validate_branch_anchor(&history, 4, BranchForkKind::AfterTurn),
        Ok(())
    );
    assert_eq!(
        validate_branch_anchor(&history, 3, BranchForkKind::AfterTurn),
        Err(BranchError::InvalidBranchAnchor { cutoff_seq: 3 })
    );
    assert_eq!(
        validate_branch_anchor(&history, 1, BranchForkKind::Edit),
        Ok(())
    );
    assert_eq!(
        validate_branch_anchor(&history, 4, BranchForkKind::Edit),
        Ok(())
    );
    assert_eq!(
        validate_branch_anchor(&history, 2, BranchForkKind::Edit),
        Err(BranchError::InvalidEditAnchor { cutoff_seq: 2 })
    );
    let blocks = user_message_blocks_at(&history, 4).expect("user message blocks");
    assert_eq!(
        blocks,
        vec![ContentBlock::Text(TextContent::new("second question"))]
    );
}

#[test]
fn snapshot_copies_prefix_without_parent_bindings_and_keeps_child_meta() {
    let root = unique_temp_dir("branch");
    let parent = SessionMeta {
        schema_version: SCHEMA_VERSION,
        session_id: "parent".to_string(),
        workspace_id: "ws-1".to_string(),
        agent_ref: agent_ref(),
        agent_session_id: "provider-parent".to_string(),
        cwd: PathBuf::from("/tmp/ws"),
    };
    let child = SessionMeta {
        session_id: "child".to_string(),
        agent_session_id: "provider-child".to_string(),
        ..parent.clone()
    };
    let parent_path = crate::path::history_path(&root, "parent").unwrap();
    std::fs::create_dir_all(parent_path.parent().unwrap()).unwrap();
    let parent_lines = vec![
        meta("parent", "provider-parent"),
        user_chunk(1, "hello"),
        assistant_chunk(2, "hi"),
        HistoryLine::new(
            "2026-12-25T10:00:00+08:00",
            3,
            HistoryRecord::AgentSwitched(AgentSwitch {
                from: AgentRef::parse("a").expect("agent ref"),
                to: AgentRef::parse("b").expect("agent ref"),
                agent_session_id: "provider-switched".into(),
            }),
        ),
        HistoryLine::new(
            "2026-12-25T10:00:00+08:00",
            4,
            HistoryRecord::HandoffDelivered {
                agent_session_id: "provider-switched".into(),
            },
        ),
        turn_end(5),
        user_chunk(6, "after fork"),
    ];
    let mut content = String::new();
    for line in &parent_lines {
        content.push_str(&serde_json::to_string(line).unwrap());
        content.push('\n');
    }
    std::fs::write(&parent_path, content).unwrap();

    let snapshot = create_branch_snapshot(
        &root,
        &child,
        "parent",
        &[],
        6,
        FixedHistoryClock::new(time::OffsetDateTime::from_unix_timestamp(0).unwrap()),
    )
    .expect("snapshot succeeds");
    assert_eq!(snapshot.copied_records, 3);
    assert!(snapshot.has_prefix);
    assert_eq!(snapshot.prefix_end_seq, 5);
    assert_eq!(snapshot.next_seq, 6);
    assert!(!snapshot.supplemented_gap);
    assert_eq!(
        snapshot.source_ranges,
        vec![SourceRange {
            source_session_id: "parent".to_string(),
            start_seq: 1,
            end_seq: 6,
        }]
    );
    let restored = read_session_history(&root, "child").unwrap();
    assert_eq!(restored.lines.len(), 4);
    assert_eq!(restored.lines[0].record, HistoryRecord::Meta(child.clone()));
    assert!(restored.lines[1..].iter().all(|line| {
        !matches!(
            line.record,
            HistoryRecord::Meta(_)
                | HistoryRecord::AgentSwitched(_)
                | HistoryRecord::HandoffDelivered { .. }
        )
    }));

    // Branch with inherited prefix owes Branch handoff until a recorded delivery settles.
    assert_eq!(
        pending_handoff_reason_for_session(&restored, true),
        Some(HandoffReason::Branch)
    );
    let mut delivered = SessionHistory {
        lines: restored.lines.clone(),
        next_seq: restored.next_seq,
        integrity: restored.integrity,
    };
    delivered.lines.extend([
        user_chunk(6, "new branch question"),
        HistoryLine::new(
            "2026-12-25T10:02:00+08:00",
            7,
            HistoryRecord::HandoffDelivered {
                agent_session_id: "provider-child".to_string(),
            },
        ),
        assistant_chunk(8, "answer"),
        turn_end(9),
    ]);
    assert_eq!(pending_handoff_reason_for_session(&delivered, true), None);

    // A delivery followed by a no-output failure reopens the branch debt.
    let mut failed = SessionHistory {
        lines: restored.lines.clone(),
        next_seq: restored.next_seq,
        integrity: restored.integrity,
    };
    failed.lines.extend([
        user_chunk(6, "new branch question"),
        HistoryLine::new(
            "2026-12-25T10:02:00+08:00",
            7,
            HistoryRecord::HandoffDelivered {
                agent_session_id: "provider-child".to_string(),
            },
        ),
        turn_end_with(
            8,
            Some(TurnFailure {
                code: TurnFailureCode::AgentUnavailable,
                acp_code: None,
                message: None,
                message_truncated: None,
                attempts: None,
                answer: None,
            }),
        ),
    ]);
    assert_eq!(
        pending_handoff_reason_for_session(&failed, true),
        Some(HandoffReason::Branch)
    );

    // A user-cancelled turn without failure still settles the delivery.
    let mut cancelled = SessionHistory {
        lines: restored.lines.clone(),
        next_seq: restored.next_seq,
        integrity: restored.integrity,
    };
    cancelled.lines.extend([
        user_chunk(6, "new branch question"),
        HistoryLine::new(
            "2026-12-25T10:02:00+08:00",
            7,
            HistoryRecord::HandoffDelivered {
                agent_session_id: "provider-child".to_string(),
            },
        ),
        turn_end(8),
    ]);
    assert_eq!(pending_handoff_reason_for_session(&cancelled, true), None);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn snapshot_appends_gap_for_damaged_parent_without_covering_existing_seq() {
    let root = unique_temp_dir("branch-damaged");
    let parent = SessionMeta {
        schema_version: SCHEMA_VERSION,
        session_id: "parent".to_string(),
        workspace_id: "ws-1".to_string(),
        agent_ref: agent_ref(),
        agent_session_id: "provider-parent".to_string(),
        cwd: PathBuf::from("/tmp/ws"),
    };
    let child = SessionMeta {
        session_id: "child".to_string(),
        agent_session_id: "provider-child".to_string(),
        ..parent.clone()
    };
    let parent_path = crate::path::history_path(&root, "parent").unwrap();
    std::fs::create_dir_all(parent_path.parent().unwrap()).unwrap();
    let content = format!(
        "{}\n{}\nnot-json\n",
        serde_json::to_string(&user_chunk(1, "hello")).unwrap(),
        serde_json::to_string(&turn_end(2)).unwrap()
    );
    std::fs::write(&parent_path, content).unwrap();

    let snapshot = create_branch_snapshot(
        &root,
        &child,
        "parent",
        &[SourceRange {
            source_session_id: "ancestor".to_string(),
            start_seq: 1,
            end_seq: 3,
        }],
        3,
        FixedHistoryClock::new(time::OffsetDateTime::from_unix_timestamp(0).unwrap()),
    )
    .expect("snapshot succeeds with gap");
    assert_eq!(snapshot.copied_records, 3);
    assert!(snapshot.supplemented_gap);
    assert!(snapshot.has_prefix);
    assert_eq!(snapshot.prefix_end_seq, 3);
    assert_eq!(snapshot.next_seq, 4);
    assert_eq!(
        snapshot.source_ranges,
        vec![
            SourceRange {
                source_session_id: "ancestor".to_string(),
                start_seq: 1,
                end_seq: 3,
            },
            SourceRange {
                source_session_id: "parent".to_string(),
                start_seq: 3,
                end_seq: 4,
            },
        ]
    );

    let restored = read_session_history(&root, "child").unwrap();
    assert!(restored.lines.iter().any(|line| {
        line.seq == 3
            && matches!(
                &line.record,
                HistoryRecord::Gap { reason } if reason.contains("1 parent history record")
            )
    }));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn source_ranges_preserve_ancestor_origins_without_gaps() {
    let ranges = [
        SourceRange {
            source_session_id: "a".to_string(),
            start_seq: 1,
            end_seq: 4,
        },
        SourceRange {
            source_session_id: "root".to_string(),
            start_seq: 5,
            end_seq: 7,
        },
    ];
    assert_eq!(resolve_origin_session("b", &ranges, 2), "a");
    assert_eq!(resolve_origin_session("b", &ranges, 5), "root");
    assert_eq!(resolve_origin_session("b", &ranges, 4), "b");
    assert_eq!(resolve_origin_session("b", &ranges, 7), "b");
}

#[test]
fn branch_transcript_converges_old_turns_with_explicit_range() {
    assert_eq!(BRANCH_TRANSCRIPT_MAX_BYTES, 128 * 1024);
    let mut history = sample_history();
    history.lines[1] = user_chunk(1, &"a".repeat(400));
    history.lines[2] = assistant_chunk(2, &"b".repeat(400));
    let full = render_branch_transcript(&history, BRANCH_TRANSCRIPT_MAX_BYTES)
        .expect("fits")
        .expect("transcript");
    assert_eq!(full.total_turns, 2);
    assert_eq!(full.kept_turns, 2);
    assert_eq!(full.omitted_turns, 0);
    assert!(full.text.contains("<ora_session_handoff>"));
    assert!(
        full.text
            .contains("workspace uses its current files on disk")
    );

    let only_latest = render_branch_transcript(&history, full.text.len() - 200)
        .expect("fits latest")
        .expect("transcript");
    assert_eq!(only_latest.total_turns, 2);
    assert_eq!(only_latest.kept_turns, 1);
    assert!(only_latest.omitted_turns + only_latest.summarized_turns == 1);
    assert!(only_latest.text.contains("## Turn 2"));
    assert!(!only_latest.text.contains("## Turn 1\n"));

    assert!(render_branch_transcript(&history, 100).is_err());
}

#[test]
fn branch_transcript_converges_using_rewritten_skill_mentions() {
    let mut history = sample_history();
    history.lines[1] = user_chunk(1, &format!("$review {}", "a".repeat(2000)));
    history.lines[2] = assistant_chunk(2, &"b".repeat(2000));
    let identity = render_branch_transcript(&history, BRANCH_TRANSCRIPT_MAX_BYTES)
        .expect("fits")
        .expect("transcript");
    assert_eq!(identity.kept_turns, 2);

    // Rewriting `$review` adds 7 bytes; using the un-rewritten byte count as the budget must
    // converge older turns instead of rejecting after the send-side rewrite.
    let rewritten = render_branch_transcript_with(&history, identity.text.len(), |text| {
        text.replace("$review", "[skill: review]")
    })
    .expect("rewritten transcript fits within budget")
    .expect("transcript");
    assert!(rewritten.text.len() <= identity.text.len());
    assert!(rewritten.text.contains("[skill: review]"));
    assert_eq!(rewritten.kept_turns, 1);
    assert_eq!(rewritten.summarized_turns, 1);
    assert!(rewritten.text.contains("(summary)"));
}

#[test]
fn detects_tool_calls_after_fork_seq() {
    let root = unique_temp_dir("risk");
    let path = crate::path::history_path(&root, "s1").unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let lines = [
        meta("s1", "provider"),
        user_chunk(1, "hi"),
        turn_end(2),
        tool_call(3, "tool-1"),
    ];
    let content: String = lines
        .iter()
        .map(|line| format!("{}\n", serde_json::to_string(line).unwrap()))
        .collect();
    std::fs::write(&path, content).unwrap();
    assert!(!has_tool_calls_after_seq(&root, "s1", 4).unwrap());
    assert!(has_tool_calls_after_seq(&root, "s1", 3).unwrap());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn branch_snapshot_pending_marker_tracks_commit_and_removal() {
    let root = unique_temp_dir("pending");
    let parent_path = crate::path::history_path(&root, "parent-pending").unwrap();
    std::fs::create_dir_all(parent_path.parent().unwrap()).unwrap();
    let lines = [
        meta("parent-pending", "provider"),
        user_chunk(1, "hello"),
        turn_end(2),
    ];
    let content: String = lines
        .iter()
        .map(|line| format!("{}\n", serde_json::to_string(line).unwrap()))
        .collect();
    std::fs::write(&parent_path, content).unwrap();
    let child_meta = |child_id: &str| SessionMeta {
        schema_version: SCHEMA_VERSION,
        session_id: child_id.to_string(),
        workspace_id: "ws-1".to_string(),
        agent_ref: agent_ref(),
        agent_session_id: "provider-child".to_string(),
        cwd: PathBuf::from("/tmp/ws"),
    };
    let clock = FixedHistoryClock::new(time::OffsetDateTime::from_unix_timestamp(0).unwrap());

    let first_meta = child_meta("child-pending-first");
    create_branch_snapshot(&root, &first_meta, "parent-pending", &[], 3, clock)
        .expect("snapshot succeeds");
    let first_path = crate::path::history_path(&root, "child-pending-first").unwrap();
    let first_marker = first_path.with_extension("jsonl.pending");
    assert!(first_path.is_file(), "snapshot must be renamed into place");
    assert!(
        first_marker.is_file(),
        "snapshot must stay pending until its row commits"
    );
    crate::writer::remove_session_history(&root, "child-pending-first")
        .expect("remove pending snapshot");
    assert!(!first_path.exists(), "pending snapshot must be removed");
    assert!(!first_marker.exists(), "pending marker must be removed");

    let second_meta = child_meta("child-pending-second");
    create_branch_snapshot(&root, &second_meta, "parent-pending", &[], 3, clock)
        .expect("snapshot succeeds");
    let second_path = crate::path::history_path(&root, "child-pending-second").unwrap();
    let second_marker = second_path.with_extension("jsonl.pending");
    mark_branch_snapshot_committed(&root, "child-pending-second").expect("mark snapshot committed");
    assert!(
        !second_marker.exists(),
        "commit must clear the pending marker"
    );
    assert!(
        second_path.is_file(),
        "commit must keep the committed snapshot"
    );
    crate::writer::remove_session_history(&root, "child-pending-second")
        .expect("remove committed snapshot");
    assert!(
        !second_path.exists(),
        "committed snapshot must be removable"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn damaged_history_marks_integrity_damaged_for_handoff_reason() {
    let damaged = SessionHistory {
        lines: vec![meta("s", "p")],
        next_seq: 1,
        integrity: HistoryIntegrity::Damaged {
            unreadable_lines: NonZeroUsize::new(1).unwrap(),
        },
    };
    assert_eq!(pending_handoff_reason_for_session(&damaged, false), None);
    assert_eq!(
        pending_handoff_reason_for_session(&damaged, true),
        Some(HandoffReason::Branch)
    );
}

#[test]
fn confirmed_guidance_is_ordered_and_never_an_edit_anchor() {
    let mut history = sample_history();
    let mut guidance = user_chunk(3, "change direction");
    if let HistoryRecord::Update { update, .. } = &mut guidance.record
        && let SessionUpdate::UserMessageChunk(chunk) = update.as_mut()
    {
        chunk.message_id = Some(agent_client_protocol_schema::v1::MessageId::new(
            "ora.steer.v1/[]",
        ));
    }
    history.lines = vec![
        meta("parent", "provider-parent"),
        user_chunk(1, "initial"),
        assistant_chunk(2, "before guidance"),
        guidance.clone(),
        assistant_chunk(4, "after guidance"),
        turn_end(5),
    ];
    history.next_seq = 6;
    assert_eq!(crate::branch::user_message_start_seqs(&history), vec![1]);
    assert!(user_message_blocks_at(&history, 3).is_none());
    let transcript = render_branch_transcript(&history, BRANCH_TRANSCRIPT_MAX_BYTES)
        .unwrap()
        .unwrap()
        .text;
    assert!(
        transcript.find("before guidance").unwrap() < transcript.find("change direction").unwrap()
    );
    assert!(
        transcript.find("change direction").unwrap() < transcript.find("after guidance").unwrap()
    );
    history.lines.remove(2);
    assert_eq!(user_message_blocks_at(&history, 1).unwrap().len(), 1);
}
