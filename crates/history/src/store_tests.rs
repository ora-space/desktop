use crate::assembler::AssembledRecord;
use crate::clock::FixedHistoryClock;
use crate::error::HistoryError;
use crate::path::history_path;
use crate::reader::{HistoryIntegrity, read_session_history, read_session_history_up_to};
use crate::record::{HistoryLine, HistoryRecord, SCHEMA_VERSION, SessionMeta, ToolCallTiming};
use crate::writer::{HistoryWriter, remove_session_history};
use agent_client_protocol_schema::v1::StopReason;
use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use agent_client_protocol_schema::v1::{ContentChunk, SessionUpdate, ToolCall, ToolCallStatus};
use ora_domain::AgentRef;
use pretty_assertions::assert_eq;
use std::path::{Path, PathBuf};
use time::OffsetDateTime;
use time::macros::datetime;

const SESSION_ID: &str = "6f1e2d3c-4b5a-6978-8a9b-0c1d2e3f4a5b";

fn clock() -> FixedHistoryClock {
    FixedHistoryClock::new(datetime!(2026-08-03 14:22:31.418 +08:00))
}

fn expected_timestamp() -> &'static str {
    "2026-08-03T14:22:31.418+08:00"
}

fn writer(root: &Path) -> HistoryWriter<FixedHistoryClock> {
    HistoryWriter::open(root, SESSION_ID, clock()).expect("open history writer")
}

#[test]
fn reads_v1_updates_without_tool_timing_and_round_trips_v2_timing() {
    let old: HistoryLine = serde_json::from_str(
        r#"{"at":"2026-08-03T14:22:31.418+08:00","seq":0,"type":"update","update":{"sessionUpdate":"tool_call","toolCallId":"t1","title":"Run","status":"completed","content":[],"locations":[]}}"#,
    )
    .expect("read v1 update");
    let HistoryRecord::Update { tool_timing, .. } = old.record else {
        panic!("expected update");
    };
    assert_eq!(tool_timing, None);

    let timed = HistoryLine::new(
        expected_timestamp(),
        1,
        HistoryRecord::Update {
            update: Box::new(SessionUpdate::ToolCall(
                ToolCall::new("t2", "Test").status(ToolCallStatus::Completed),
            )),
            tool_timing: Some(ToolCallTiming {
                started_at: "2026-08-03T14:22:20+08:00".to_string(),
                duration_ms: Some(11_418),
            }),
        },
    );
    let json = serde_json::to_string(&timed).expect("serialize v2 update");
    let restored: HistoryLine = serde_json::from_str(&json).expect("deserialize v2 update");

    assert_eq!(restored, timed);
    assert_eq!(SCHEMA_VERSION, 2);
}

fn message(text: &str) -> HistoryRecord {
    HistoryRecord::Update {
        update: Box::new(SessionUpdate::AgentMessageChunk(ContentChunk::new(
            ContentBlock::Text(TextContent::new(text)),
        ))),
        tool_timing: None,
    }
}

#[test]
fn derives_a_two_level_shard_from_the_session_identifier() {
    let path = history_path(Path::new("/data/sessions"), SESSION_ID).expect("derive path");

    assert_eq!(
        path,
        PathBuf::from("/data/sessions")
            .join("6f")
            .join("1e")
            .join(format!("{SESSION_ID}.jsonl")),
    );
}

#[test]
fn refuses_an_identifier_that_would_escape_the_history_root() {
    let error = history_path(Path::new("/data/sessions"), "../../etc/passwd");

    assert!(matches!(error, Err(HistoryError::InvalidSessionId { .. })));
}

#[test]
fn reports_an_empty_history_for_a_session_that_was_never_written() {
    let root = tempfile::tempdir().expect("create history root");

    let history = read_session_history(root.path(), SESSION_ID).expect("read history");

    assert_eq!(history.lines, vec![]);
    assert_eq!(history.next_seq, 0);
    assert_eq!(history.integrity, HistoryIntegrity::Complete);
}

#[test]
fn reads_only_the_durable_prefix_up_to_a_byte_cutoff() {
    let root = tempfile::tempdir().expect("create history root");
    let writer = writer(root.path());
    writer
        .append_record(0, message("first"))
        .expect("append first");
    let cutoff = writer.durable_bytes();
    writer
        .append_record(1, message("second"))
        .expect("append second");

    // Reading up to the cutoff returns only the first record, not the later append.
    let prefix = read_session_history_up_to(root.path(), SESSION_ID, cutoff).expect("read prefix");
    assert_eq!(prefix.lines.len(), 1);
    assert_eq!(prefix.next_seq, 1);

    // Reading the whole file returns both.
    let full = read_session_history(root.path(), SESSION_ID).expect("read full");
    assert_eq!(full.lines.len(), 2);
    assert_eq!(full.next_seq, 2);
}

/// Verifies a batch append reports exactly the lines it put in the file, so a host mirroring
/// the history elsewhere carries the same timestamps and positions the file does.
#[test]
fn round_trips_appended_records_in_conversation_order() {
    let root = tempfile::tempdir().expect("create history root");
    let writer = writer(root.path());
    let meta = HistoryRecord::Meta(SessionMeta {
        schema_version: SCHEMA_VERSION,
        session_id: SESSION_ID.to_string(),
        workspace_id: "workspace-1".to_string(),
        agent_ref: AgentRef::parse("ora-space.nga").expect("agent identity"),
        agent_session_id: "provider-1".to_string(),
        cwd: PathBuf::from("/repo"),
    });

    writer.append_record(0, meta.clone()).expect("append meta");
    let appended = writer
        .append(&[
            AssembledRecord {
                seq: 1,
                record: message("hello"),
            },
            AssembledRecord {
                seq: 2,
                record: HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            },
        ])
        .expect("append turn");

    let history = read_session_history(root.path(), SESSION_ID).expect("read history");

    assert_eq!(appended, history.lines[1..].to_vec());
    assert_eq!(
        history.lines,
        vec![
            HistoryLine::new(expected_timestamp(), 0, meta),
            HistoryLine::new(expected_timestamp(), 1, message("hello")),
            HistoryLine::new(
                expected_timestamp(),
                2,
                HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            ),
        ],
    );
    assert_eq!(history.next_seq, 3);
}

#[test]
fn restores_the_timeline_when_records_were_written_out_of_order() {
    let root = tempfile::tempdir().expect("create history root");
    let writer = writer(root.path());

    // A tool call that opened first but settled last is appended last.
    writer.append_record(1, message("later")).expect("append");
    writer.append_record(0, message("earlier")).expect("append");

    let history = read_session_history(root.path(), SESSION_ID).expect("read history");

    assert_eq!(
        history.lines,
        vec![
            HistoryLine::new(expected_timestamp(), 0, message("earlier")),
            HistoryLine::new(expected_timestamp(), 1, message("later")),
        ],
    );
}

#[test]
fn keeps_the_last_record_written_for_a_repeated_position() {
    let root = tempfile::tempdir().expect("create history root");
    let writer = writer(root.path());

    writer.append_record(0, message("first")).expect("append");
    writer
        .append_record(0, message("corrected"))
        .expect("append");

    let history = read_session_history(root.path(), SESSION_ID).expect("read history");

    assert_eq!(
        history.lines,
        vec![HistoryLine::new(
            expected_timestamp(),
            0,
            message("corrected"),
        )],
    );
    assert_eq!(history.next_seq, 1);
}

#[test]
fn discards_a_final_line_left_unfinished_by_an_interrupted_write() {
    let root = tempfile::tempdir().expect("create history root");
    let writer = writer(root.path());
    writer
        .append_record(0, message("complete"))
        .expect("append");
    // Emulate a process killed mid-append: a partial line with no terminator,
    // ending inside a multi-byte character.
    let mut torn = std::fs::read(writer.path()).expect("read history file");
    torn.extend_from_slice(b"{\"at\":\"2026\",\"seq\":1,\"type\":\"update\",\"upda\xe4\xbd");
    std::fs::write(writer.path(), torn).expect("write torn history file");

    let history = read_session_history(root.path(), SESSION_ID).expect("read history");

    assert_eq!(
        history.lines,
        vec![HistoryLine::new(
            expected_timestamp(),
            0,
            message("complete"),
        )],
    );
    assert_eq!(history.integrity, HistoryIntegrity::Complete);
}

/// Verifies an append after a crash-cut trailing line starts a fresh line, so the new record stays
/// readable and the torn bytes do not turn the history `Damaged`.
#[test]
fn appends_after_a_torn_line_without_merging_it_into_the_new_record() {
    let root = tempfile::tempdir().expect("create history root");
    let first = writer(root.path());
    first
        .append_record(0, message("before crash"))
        .expect("append first");
    let path = first.path().to_path_buf();
    let durable_after_first = first.durable_bytes();
    drop(first);
    // Emulate a process killed midway through the second line, cutting it inside
    // a multi-byte character so the trailing segment cannot decode.
    let mut torn = std::fs::read(&path).expect("read history file");
    torn.extend_from_slice(
        b"{\"at\":\"2026-08-03T14:22:31.418+08:00\",\"seq\":1,\"type\":\"update\",\"upd\xe4\xbd",
    );
    std::fs::write(&path, torn).expect("write torn history file");

    let writer = writer(root.path());
    // The torn bytes were never a durable record, so the cutoff stays at the last complete line.
    assert_eq!(writer.durable_bytes(), durable_after_first);
    writer
        .append_record(1, message("after crash"))
        .expect("append after torn line");

    let history = read_session_history(root.path(), SESSION_ID).expect("read history");
    assert_eq!(
        history.lines,
        vec![
            HistoryLine::new(expected_timestamp(), 0, message("before crash")),
            HistoryLine::new(expected_timestamp(), 1, message("after crash")),
        ],
    );
    assert_eq!(history.integrity, HistoryIntegrity::Complete);
    assert_eq!(history.next_seq, 2);

    let bytes = std::fs::read(&path).expect("read history file");
    let raw_lines: Vec<&[u8]> = bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(raw_lines.len(), 2);
    for line in raw_lines {
        serde_json::from_slice::<HistoryLine>(line).expect("every line is a complete record");
    }
    assert_eq!(writer.durable_bytes(), bytes.len() as u64);
    let durable = read_session_history_up_to(root.path(), SESSION_ID, writer.durable_bytes())
        .expect("read durable prefix");
    assert_eq!(durable.lines, history.lines);
    assert_eq!(durable.integrity, HistoryIntegrity::Complete);
}

/// Verifies a fully written record that lost only its terminating newline is kept and terminated
/// before the next append instead of becoming one line with it.
#[test]
fn terminates_a_complete_final_line_missing_its_newline_before_appending() {
    let root = tempfile::tempdir().expect("create history root");
    let first = writer(root.path());
    first
        .append_record(0, message("kept"))
        .expect("append first");
    let path = first.path().to_path_buf();
    drop(first);
    let mut bytes = std::fs::read(&path).expect("read history file");
    assert_eq!(bytes.pop(), Some(b'\n'));
    std::fs::write(&path, &bytes).expect("write unterminated history file");

    let writer = writer(root.path());
    assert_eq!(writer.durable_bytes(), bytes.len() as u64);
    writer
        .append_record(1, message("after"))
        .expect("append after missing newline");

    let history = read_session_history(root.path(), SESSION_ID).expect("read history");
    assert_eq!(
        history.lines,
        vec![
            HistoryLine::new(expected_timestamp(), 0, message("kept")),
            HistoryLine::new(expected_timestamp(), 1, message("after")),
        ],
    );
    assert_eq!(history.integrity, HistoryIntegrity::Complete);
    assert_eq!(history.next_seq, 2);

    let bytes = std::fs::read(&path).expect("read history file");
    let raw_lines: Vec<&[u8]> = bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(raw_lines.len(), 2);
    for line in raw_lines {
        serde_json::from_slice::<HistoryLine>(line).expect("every line is a complete record");
    }
    assert_eq!(writer.durable_bytes(), bytes.len() as u64);
}

#[test]
fn counts_a_damaged_line_that_is_not_the_interrupted_tail() {
    let root = tempfile::tempdir().expect("create history root");
    let writer = writer(root.path());
    writer.append_record(0, message("before")).expect("append");
    let mut damaged = std::fs::read(writer.path()).expect("read history file");
    damaged.extend_from_slice(b"{ not json }\n");
    std::fs::write(writer.path(), damaged).expect("write damaged history file");
    writer.append_record(1, message("after")).expect("append");

    let history = read_session_history(root.path(), SESSION_ID).expect("read history");

    assert_eq!(
        history.lines,
        vec![
            HistoryLine::new(expected_timestamp(), 0, message("before")),
            HistoryLine::new(expected_timestamp(), 1, message("after")),
        ],
    );
    assert_eq!(
        history.integrity,
        HistoryIntegrity::Damaged {
            unreadable_lines: std::num::NonZeroUsize::new(1).expect("one is non-zero"),
        },
    );
}

#[test]
fn removing_history_is_satisfied_by_a_file_that_never_existed() {
    let root = tempfile::tempdir().expect("create history root");
    let writer = writer(root.path());
    writer.append_record(0, message("hello")).expect("append");

    remove_session_history(root.path(), SESSION_ID).expect("remove history");
    remove_session_history(root.path(), SESSION_ID).expect("remove missing history");

    let history = read_session_history(root.path(), SESSION_ID).expect("read history");
    assert_eq!(history.lines, vec![]);
}

#[test]
fn stamps_every_line_with_the_local_time_the_clock_reported() {
    let root = tempfile::tempdir().expect("create history root");
    let at: OffsetDateTime = datetime!(2026-08-03 14:22:31.418 +08:00);
    let writer =
        HistoryWriter::open(root.path(), SESSION_ID, FixedHistoryClock::new(at)).expect("open");

    writer.append_record(0, message("hello")).expect("append");

    let history = read_session_history(root.path(), SESSION_ID).expect("read history");
    assert_eq!(
        history.lines.first().map(|line| line.at.clone()),
        Some(expected_timestamp().to_string()),
    );
}

/// Every update is visible immediately, while an earlier follower keeps its original cutoff.
#[test]
fn dense_updates_preserve_each_cutoff_and_release_the_file_at_turn_end()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let writer = writer(root.path());
    let mut cutoffs = Vec::new();
    for seq in 0..32 {
        writer.append_record(seq, message(&seq.to_string()))?;
        let cutoff = writer.durable_bytes();
        assert_eq!(std::fs::metadata(writer.path())?.len(), cutoff);
        cutoffs.push(cutoff);
    }
    writer.append_record(
        32,
        HistoryRecord::TurnEnded {
            stop_reason: StopReason::EndTurn,
            ended_by: None,
            failure: None,
        },
    )?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(writer.path())?;
    }
    for (i, cutoff) in cutoffs.into_iter().enumerate() {
        let prefix = read_session_history_up_to(root.path(), SESSION_ID, cutoff)?;
        assert_eq!(prefix.lines.len(), i + 1);
        assert_eq!(prefix.lines[i].record, message(&i.to_string()));
    }
    Ok(())
}

/// A writer must not acknowledge a write to a detached file after the path changes.
#[test]
fn a_replaced_history_receives_updates_and_a_failed_append_keeps_the_cutoff()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let writer = writer(root.path());
    writer.append_record(0, message("original"))?;
    let moved = writer.path().with_extension("moved");
    std::fs::rename(writer.path(), &moved)?;
    let original = std::fs::read(&moved)?;
    std::fs::write(
        writer.path(),
        String::from_utf8(original.clone())?.replace("original", "replaced"),
    )?;
    writer.append_record(1, message("second"))?;
    assert_eq!(std::fs::read(&moved)?, original);
    let history = read_session_history(root.path(), SESSION_ID)?;
    assert_eq!(
        history
            .lines
            .into_iter()
            .map(|l| l.record)
            .collect::<Vec<_>>(),
        vec![message("replaced"), message("second")]
    );
    let cutoff = writer.durable_bytes();
    std::fs::remove_file(writer.path())?;
    std::fs::create_dir(writer.path())?;
    assert!(writer.append_record(2, message("third")).is_err());
    assert_eq!(writer.durable_bytes(), cutoff);
    Ok(())
}

/// A cached writer must honor a newly read-only path and retry only after it is writable again.
#[cfg(windows)]
#[test]
fn read_only_history_rejects_a_cached_update_without_advancing_the_cutoff()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let writer = writer(root.path());
    writer.append_record(0, message("first"))?;
    let cutoff = writer.durable_bytes();
    let original = std::fs::metadata(writer.path())?.permissions();
    let mut protected = original.clone();
    protected.set_readonly(true);
    std::fs::set_permissions(writer.path(), protected)?;
    let result = writer.append_record(1, message("rejected"));
    std::fs::set_permissions(writer.path(), original)?;
    assert!(result.is_err());
    assert_eq!(writer.durable_bytes(), cutoff);
    writer.append_record(1, message("accepted"))?;
    let history = read_session_history(root.path(), SESSION_ID)?;
    assert_eq!(history.lines.len(), 2);
    assert_eq!(history.lines[1].record, message("accepted"));
    Ok(())
}
