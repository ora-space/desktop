//! Hard-limit regression for the native session readers (root ADR D6).
//!
//! Each case builds a store that exceeds one declared limit and asserts the declared
//! degradation: list truncation keeps the newest rows, oversized JSONL transcripts read only
//! their tail window, and an oversized SQLite snapshot is refused without touching the store.

use std::fs;
use std::path::Path;

use ora_session_store::{
    ListTruncationReason, MAX_LIST_SCAN_FILE_BYTES, MAX_LIST_SCAN_TOTAL_BYTES,
    MAX_LIST_SCAN_WINDOW_BYTES, MAX_LIST_SESSIONS, MAX_SNAPSHOT_BYTES, MAX_TRANSCRIPT_FILE_BYTES,
    NativeSessionStore, NativeStore, SessionStoreError,
};
use pretty_assertions::assert_eq;

/// Writes one Claude session file with a single user line at the given fractional second.
fn write_claude_session(project: &Path, id: &str, fraction: u32) {
    let line = serde_json::json!({
        "type": "user", "cwd": "/tmp/proj", "sessionId": id,
        "timestamp": format!("2026-01-01T00:00:00.{fraction:09}Z"),
        "message": {"role": "user", "content": "q"}
    });
    fs::write(project.join(format!("{id}.jsonl")), format!("{line}\n")).unwrap();
}

/// A store with more than the list cap returns the newest rows and flags the truncation.
#[test]
fn list_keeps_only_the_newest_sessions_and_flags_truncation() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    for index in 0..=MAX_LIST_SESSIONS {
        write_claude_session(&project, &format!("s{index}"), index as u32);
    }
    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert!(read.truncated);
    assert_eq!(read.sessions.len(), MAX_LIST_SESSIONS);
    // Newest activity first: the newest file survives, the oldest is dropped.
    assert_eq!(
        read.sessions[0].native_session_id,
        format!("s{MAX_LIST_SESSIONS}")
    );
    assert!(
        read.sessions
            .iter()
            .all(|session| session.native_session_id != "s0")
    );
}

/// A list at or under the cap is not flagged.
#[test]
fn list_under_the_cap_is_not_truncated() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    write_claude_session(&project, "only", 0);
    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert!(!read.truncated);
    assert_eq!(read.sessions.len(), 1);
}

/// Exact boundary: `MAX_LIST_SESSIONS` (2000) sessions fit without truncation, whereas
/// `MAX_LIST_SESSIONS + 1` (tested above) truncates and sets `truncated = true`.
#[test]
fn list_at_exact_cap_is_not_truncated() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    for index in 0..MAX_LIST_SESSIONS {
        write_claude_session(&project, &format!("e{index}"), index as u32);
    }
    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert!(!read.truncated);
    assert_eq!(read.sessions.len(), MAX_LIST_SESSIONS);
}

/// Builds a JSONL file whose first line alone exceeds the transcript byte cap, followed by
/// two small complete lines. The tail window must start inside the huge line, drop that
/// fragment, and render only the small trailing records.
fn write_oversized_jsonl(path: &Path, huge_line: serde_json::Value, tail: &[serde_json::Value]) {
    let mut body = huge_line.to_string();
    assert!(body.len() as u64 > MAX_TRANSCRIPT_FILE_BYTES);
    body.push('\n');
    for line in tail {
        body.push_str(&line.to_string());
        body.push('\n');
    }
    fs::write(path, body).unwrap();
}

/// An oversized Claude transcript reads only its tail window and reports the truncation.
#[test]
fn oversized_claude_transcript_reads_the_tail_window() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    let huge = serde_json::json!({
        "type": "user", "cwd": "/tmp/proj", "sessionId": "big",
        "timestamp": "2026-01-01T00:00:00.000Z",
        "message": {"role": "user", "content": "x".repeat(MAX_TRANSCRIPT_FILE_BYTES as usize + 1024)}
    });
    let tail = [
        serde_json::json!({
            "type": "user", "cwd": "/tmp/proj", "sessionId": "big",
            "timestamp": "2026-01-01T00:00:01.000Z",
            "message": {"role": "user", "content": "recent question"}
        }),
        serde_json::json!({
            "type": "assistant", "sessionId": "big",
            "timestamp": "2026-01-01T00:00:02.000Z",
            "message": {"id": "m1", "model": "m", "content": [{"type": "text", "text": "recent answer"}]}
        }),
    ];
    write_oversized_jsonl(&project.join("big.jsonl"), huge, &tail);
    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };
    let read = store.read_transcript("big", 0, 50).unwrap();
    assert!(read.transcript.truncated);
    assert_eq!(read.transcript.entries.len(), 2);
    assert_eq!(
        read.transcript.entries[0].parts,
        vec![ora_session_store::NativePart::Text {
            text: "recent question".to_owned()
        }]
    );
}

/// A >8 MiB transcript written mostly in CJK has its 4 MiB tail window start inside a
/// multi-byte character. The list scan must skip that fragment by bytes and still summarize
/// the session instead of failing the whole harness as `read_failed`.
#[test]
fn cjk_tail_window_starting_mid_character_still_lists() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    let head = serde_json::json!({
        "type": "user", "cwd": "/tmp/proj", "sessionId": "cjk",
        "timestamp": "2026-01-01T00:00:00.000Z",
        "message": {"role": "user", "content": "head question"}
    });
    // Pad the head line by one ASCII byte when needed so the window cut lands mid-character.
    let build = |pad: usize| {
        let huge = serde_json::json!({
            "type": "assistant", "sessionId": "cjk",
            "timestamp": "2026-01-01T00:00:01.000Z",
            "message": {"id": "m_huge", "model": "m",
                "content": [{"type": "text", "text": format!("{}{}", " ".repeat(pad), "中".repeat(3 * 1024 * 1024))}],
                "usage": {"input_tokens": 1, "output_tokens": 1}}
        });
        let tail = serde_json::json!({
            "type": "assistant", "sessionId": "cjk",
            "timestamp": "2026-01-01T00:00:02.000Z",
            "message": {"id": "m_tail", "model": "m", "content": [{"type": "text", "text": "tail answer"}]}
        });
        format!("{head}\n{huge}\n{tail}\n")
    };
    let mut body = build(0);
    let run_start = |body: &str| body.find("中中中").unwrap();
    let cut = |body: &str| body.len() - MAX_LIST_SCAN_WINDOW_BYTES as usize;
    assert!(
        cut(&body) > run_start(&body),
        "window must start inside the CJK run"
    );
    // A cut at `run_start + 3k` falls on a character boundary; anything else splits one.
    let on_boundary = |body: &str| (cut(&body) - run_start(&body)) % 3 == 0;
    if on_boundary(&body) {
        body = build(1);
    }
    assert!(!on_boundary(&body), "window must start inside a character");
    assert!(body.len() > MAX_LIST_SCAN_FILE_BYTES as usize);
    fs::write(project.join("cjk.jsonl"), &body).unwrap();

    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    assert_eq!(
        read.sessions[0].first_prompt.as_deref(),
        Some("head question")
    );
    assert_eq!(
        read.sessions[0].updated_at.as_deref(),
        Some("2026-01-01T00:00:02Z")
    );
    assert!(read.sessions[0].stats_truncated);
}

/// A single corrupted (non-UTF-8) line inside a session file is skipped like a malformed
/// record: the harness list still loads and the session is still summarized.
#[test]
fn corrupted_line_in_one_session_does_not_fail_the_list() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    let first = serde_json::json!({
        "type": "user", "cwd": "/tmp/proj", "sessionId": "corrupt",
        "timestamp": "2026-01-01T00:00:00.000Z",
        "message": {"role": "user", "content": "first question"}
    });
    let last = serde_json::json!({
        "type": "assistant", "sessionId": "corrupt",
        "timestamp": "2026-01-01T00:00:02.000Z",
        "message": {"id": "m1", "model": "m", "content": [{"type": "text", "text": "last answer"}]}
    });
    let mut body = format!("{first}\n").into_bytes();
    body.extend_from_slice(&[0xFF, 0xFE, 0xFD, b'\n']);
    body.extend_from_slice(format!("{last}\n").as_bytes());
    fs::write(project.join("corrupt.jsonl"), &body).unwrap();

    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    assert_eq!(
        read.sessions[0].first_prompt.as_deref(),
        Some("first question")
    );
    assert_eq!(
        read.sessions[0].updated_at.as_deref(),
        Some("2026-01-01T00:00:02Z")
    );
    assert_eq!(read.sessions[0].message_count, 2);
    let transcript = store.read_transcript("corrupt", 0, 50).unwrap();
    assert_eq!(transcript.transcript.entries.len(), 2);
}

/// Skipped bad lines spend the list-scan budget (root ADR D6). A >8 MiB transcript whose
/// head window is mostly non-UTF-8 lines stops scanning at the 4 MiB budget instead of reading
/// on to the first decodable user line, which sits outside both windows and would otherwise
/// surface as the session's first prompt.
#[test]
fn skipped_bad_lines_spend_the_head_window_budget() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    let mut body = Vec::new();
    // Identity columns come from the first line, which is not a user prompt.
    body.extend_from_slice(
        serde_json::json!({
            "type": "assistant", "cwd": "/tmp/proj", "sessionId": "badlines",
            "timestamp": "2026-01-01T00:00:00.000Z",
            "message": {"id": "m0", "model": "m", "content": []}
        })
        .to_string()
        .as_bytes(),
    );
    body.push(b'\n');
    // Six MiB of bad lines: more than the head window, so the budget is spent before any
    // decodable line follows.
    for _ in 0..6 * 1024 {
        body.extend_from_slice(&[0xFF; 1023]);
        body.push(b'\n');
    }
    let user_line_at = body.len();
    body.extend_from_slice(
        serde_json::json!({
            "type": "user", "cwd": "/tmp/proj", "sessionId": "badlines",
            "timestamp": "2026-01-01T00:00:01.000Z",
            "message": {"role": "user", "content": "question outside both windows"}
        })
        .to_string()
        .as_bytes(),
    );
    body.push(b'\n');
    // Valid padding past the user line so it falls outside the tail window as well.
    for index in 0..96 {
        body.extend_from_slice(
            serde_json::json!({
                "type": "assistant", "sessionId": "badlines",
                "timestamp": "2026-01-01T00:00:02.000Z",
                "message": {"id": format!("m{index}"), "model": "m",
                    "content": [{"type": "text", "text": "p".repeat(64 * 1024)}]}
            })
            .to_string()
            .as_bytes(),
        );
        body.push(b'\n');
    }
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    assert!(
        user_line_at > MAX_LIST_SCAN_WINDOW_BYTES as usize,
        "the user line must lie outside the head window"
    );
    assert!(
        body.len() - user_line_at > MAX_LIST_SCAN_WINDOW_BYTES as usize,
        "the user line must lie outside the tail window"
    );
    fs::write(project.join("badlines.jsonl"), &body).unwrap();

    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    assert_eq!(read.sessions[0].cwd, "/tmp/proj");
    assert_eq!(read.sessions[0].first_prompt, None);
    assert!(read.sessions[0].stats_truncated);
}

/// An oversized Pi tree transcript rebuilds from the tail window: nodes whose parents fall
/// outside the window become roots, and the truncation is reported.
#[test]
fn oversized_pi_transcript_reads_the_tail_window() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("--C--repo--");
    fs::create_dir_all(&project).unwrap();
    let id = "01a2270e-d805-77e5-9ab7-daa76c9cab00";
    let huge = serde_json::json!({
        "type": "message", "id": "old", "parentId": null,
        "timestamp": "2026-01-01T00:00:00.000Z",
        "message": {"role": "user", "content": [{"type": "text", "text": "y".repeat(MAX_TRANSCRIPT_FILE_BYTES as usize + 1024)}]}
    });
    let tail = [
        serde_json::json!({
            "type": "message", "id": "u1", "parentId": "old",
            "timestamp": "2026-01-01T00:00:01.000Z",
            "message": {"role": "user", "content": [{"type": "text", "text": "recent pi question"}]}
        }),
        serde_json::json!({
            "type": "message", "id": "a1", "parentId": "u1",
            "timestamp": "2026-01-01T00:00:02.000Z",
            "message": {"role": "assistant", "model": "m", "content": [{"type": "text", "text": "recent pi answer"}]}
        }),
    ];
    write_oversized_jsonl(
        &project.join(format!("2026-01-01T00-00-00-000Z_{id}.jsonl")),
        huge,
        &tail,
    );
    let store = NativeStore::Pi {
        root: root.path().to_path_buf(),
    };
    let read = store.read_transcript(id, 0, 50).unwrap();
    assert!(read.transcript.truncated);
    // `u1`'s parent `old` is outside the window, so the branch starts at `u1`.
    assert_eq!(read.transcript.entries.len(), 2);
    assert_eq!(read.transcript.entries[0].role, "user");
    assert_eq!(read.transcript.entries[1].role, "assistant");
}

/// A database whose main file + WAL exceed the snapshot cap is refused without copying or
/// opening anything; the original files stay byte-for-byte untouched.
#[test]
fn oversized_sqlite_snapshot_is_refused_without_touching_the_store() {
    let root = tempfile::tempdir().unwrap();
    let database = root.path().join("opencode.db");
    rusqlite::Connection::open(&database)
        .unwrap()
        .execute_batch(
            "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT,
                title TEXT, time_created INTEGER, time_updated INTEGER, tokens_input INTEGER,
                tokens_output INTEGER, tokens_reasoning INTEGER, tokens_cache_read INTEGER,
                tokens_cache_write INTEGER, cost REAL, model TEXT);",
        )
        .unwrap();
    let db_before = fs::read(&database).unwrap();
    // A sparse WAL past the cap: only its metadata size matters to the refusal check.
    let wal = root.path().join("opencode.db-wal");
    let file = fs::File::create(&wal).unwrap();
    file.set_len(MAX_SNAPSHOT_BYTES + 1).unwrap();
    drop(file);

    let store = NativeStore::OpenCode {
        database: database.clone(),
    };
    let error = store
        .list_sessions()
        .expect_err("must refuse the oversized store");
    assert!(matches!(
        error,
        SessionStoreError::StoreTooLarge { limit_bytes, .. } if limit_bytes == MAX_SNAPSHOT_BYTES
    ));
    let error = store
        .read_transcript("ses_x", 0, 50)
        .expect_err("transcript must refuse too");
    assert!(matches!(error, SessionStoreError::StoreTooLarge { .. }));

    // Nothing was copied, opened, or written beside the original files.
    assert_eq!(fs::read(&database).unwrap(), db_before);
    let mut names: Vec<String> = fs::read_dir(root.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec!["opencode.db", "opencode.db-wal"]);
}
/// An oversized Claude session file is summarized from head/tail windows: identity from the
/// head, last activity from the tail, and stats flagged as lower bounds. Lines fully outside
/// both windows are not counted.
#[test]
fn oversized_claude_list_stats_use_head_and_tail_windows() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    let head = serde_json::json!({
        "type": "user", "cwd": "/tmp/proj", "sessionId": "win",
        "timestamp": "2026-01-01T00:00:00.000Z",
        "message": {"role": "user", "content": "head question"}
    });
    let huge = |id: &str| {
        serde_json::json!({
            "type": "assistant", "sessionId": "win",
            "timestamp": "2026-01-01T00:00:01.000Z",
            "message": {"id": id, "model": "m",
                "content": [{"type": "text", "text": "z".repeat(10 * 1024 * 1024)}],
                "usage": {"input_tokens": 1, "output_tokens": 1}}
        })
    };
    let tail_assistant = serde_json::json!({
        "type": "assistant", "sessionId": "win",
        "timestamp": "2026-01-01T00:00:02.000Z",
        "message": {"id": "m_tail", "model": "m",
            "content": [{"type": "text", "text": "tail answer"}],
            "usage": {"input_tokens": 7, "output_tokens": 9}}
    });
    let tail_user = serde_json::json!({
        "type": "user", "sessionId": "win",
        "timestamp": "2026-01-01T00:00:03.000Z",
        "message": {"role": "user", "content": "tail question"}
    });
    let mut body = String::new();
    for line in [
        head,
        huge("m_huge1"),
        huge("m_huge2"),
        tail_assistant,
        tail_user,
    ] {
        body.push_str(&line.to_string());
        body.push('\n');
    }
    fs::write(project.join("win.jsonl"), body).unwrap();

    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert!(!read.truncated);
    let summary = &read.sessions[0];
    assert!(summary.stats_truncated);
    assert_eq!(summary.cwd, "/tmp/proj");
    assert_eq!(summary.first_prompt.as_deref(), Some("head question"));
    assert_eq!(summary.created_at.as_deref(), Some("2026-01-01T00:00:00Z"));
    // Last activity comes from the tail window, not the head.
    assert_eq!(summary.updated_at.as_deref(), Some("2026-01-01T00:00:03Z"));
    // Head pass reads the user line and stops before reading the 10 MiB line (which exceeds
    // the 4 MiB head budget); the tail pass reads the two trailing lines. Both huge lines sit
    // outside the strict head/tail budgets and are not counted: 3 messages, usage from m_tail
    // only.
    assert_eq!(summary.message_count, 3);
    assert_eq!(summary.usage.input_tokens, 7);
    assert_eq!(summary.usage.output_tokens, 9);
}

/// Valid UTF-8 lines that do not deserialize as Pi `SummaryRecord` still spend the head window
/// budget after earlier valid lines have consumed part of it. This catches an unlimited head
/// budget; the remaining-budget arithmetic itself is covered by the unit test
/// `pi::tests::scan_window_charges_already_scanned_bytes_against_the_budget`.
#[test]
fn pi_non_summary_lines_spend_remaining_head_budget() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("--C--repo--");
    fs::create_dir_all(&project).unwrap();
    let id = "01a2270e-d805-77e5-9ab7-daa76c9cab99";
    let mut body = String::new();
    let header = serde_json::json!({
        "type": "session", "version": 3, "id": id,
        "timestamp": "2026-01-01T00:00:00Z", "cwd": "C:\\repo"
    });
    body.push_str(&header.to_string());
    body.push('\n');
    // Consume ~2 MiB of the 4 MiB head budget with a valid assistant line.
    let valid_assistant = serde_json::json!({
        "type": "message", "id": "a_head", "parentId": null,
        "timestamp": "2026-01-01T00:00:01Z",
        "message": {"role": "assistant", "model": "m",
            "content": [{"type": "text", "text": "a".repeat(2 * 1024 * 1024)}]}
    });
    body.push_str(&valid_assistant.to_string());
    body.push('\n');
    // Follow with ~3 MiB of valid-UTF-8 non-SummaryRecord lines (JSON arrays, not objects).
    // 3 MiB alone would fit in 4 MiB, but 2 MiB + 3 MiB = 5 MiB exceeds the 4 MiB head window.
    let non_record_line = format!("[{}]\n", "1,".repeat(500));
    let mut non_record_bytes = 0usize;
    while non_record_bytes < 3 * 1024 * 1024 {
        body.push_str(&non_record_line);
        non_record_bytes += non_record_line.len();
    }
    let user_line_at = body.len();
    let hidden_user = serde_json::json!({
        "type": "message", "id": "u_mid", "parentId": "a_head",
        "timestamp": "2026-01-01T00:00:02Z",
        "message": {"role": "user", "content": [{"type": "text", "text": "must not be reached"}]}
    });
    body.push_str(&hidden_user.to_string());
    body.push('\n');
    // Push the hidden user line outside the 4 MiB tail window as well.
    let tail_pad = serde_json::json!({
        "type": "message", "id": "a_pad", "parentId": "u_mid",
        "timestamp": "2026-01-01T00:00:03Z",
        "message": {"role": "assistant", "model": "m",
            "content": [{"type": "text", "text": "p".repeat(5 * 1024 * 1024)}]}
    });
    body.push_str(&tail_pad.to_string());
    body.push('\n');
    let tail_end = serde_json::json!({
        "type": "message", "id": "a_end", "parentId": "a_pad",
        "timestamp": "2026-01-01T00:00:04Z",
        "message": {"role": "assistant", "model": "m",
            "content": [{"type": "text", "text": "done"}]}
    });
    body.push_str(&tail_end.to_string());
    body.push('\n');
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    assert!(user_line_at > MAX_LIST_SCAN_WINDOW_BYTES as usize);
    assert!(body.len() - user_line_at > MAX_LIST_SCAN_WINDOW_BYTES as usize);
    fs::write(
        project.join(format!("2026-01-01T00-00-00-000Z_{id}.jsonl")),
        body,
    )
    .unwrap();

    let store = NativeStore::Pi {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let summary = &read.sessions[0];
    assert!(summary.stats_truncated);
    assert_eq!(summary.cwd, "C:\\repo");
    assert_eq!(summary.first_prompt, None);
}

/// An oversized Pi session file is summarized from head/tail windows with lower-bound stats.
#[test]
fn oversized_pi_list_stats_use_head_and_tail_windows() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("--C--repo--");
    fs::create_dir_all(&project).unwrap();
    let id = "01a2270e-d805-77e5-9ab7-daa76c9cab00";
    let header = serde_json::json!({
        "type": "session", "version": 3, "id": id,
        "timestamp": "2026-01-01T00:00:00.000Z", "cwd": "C:\\repo"
    });
    let huge = serde_json::json!({
        "type": "message", "id": "huge", "parentId": null,
        "timestamp": "2026-01-01T00:00:01.000Z",
        "message": {"role": "assistant", "model": "m",
            "content": [{"type": "text", "text": "z".repeat(10 * 1024 * 1024)}]}
    });
    let tail_user = serde_json::json!({
        "type": "message", "id": "u1", "parentId": "huge",
        "timestamp": "2026-01-01T00:00:02.000Z",
        "message": {"role": "user", "content": [{"type": "text", "text": "tail pi question"}]}
    });
    let tail_assistant = serde_json::json!({
        "type": "message", "id": "a1", "parentId": "u1",
        "timestamp": "2026-01-01T00:00:03.000Z",
        "message": {"role": "assistant", "model": "m",
            "content": [{"type": "text", "text": "tail pi answer"}],
            "usage": {"input": 5, "output": 6}}
    });
    let mut body = String::new();
    for line in [header, huge, tail_user, tail_assistant] {
        body.push_str(&line.to_string());
        body.push('\n');
    }
    fs::write(
        project.join(format!("2026-01-01T00-00-00-000Z_{id}.jsonl")),
        body,
    )
    .unwrap();

    let store = NativeStore::Pi {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    let summary = &read.sessions[0];
    assert!(summary.stats_truncated);
    assert_eq!(summary.cwd, "C:\\repo");
    assert_eq!(summary.updated_at.as_deref(), Some("2026-01-01T00:00:03Z"));
    // Branch leaves seen across the windows are a lower bound, never reported as exact.
    assert_eq!(summary.branch_count, 1);
}

/// A windowed Pi session with a single linear chain spanning head -> unread middle -> tail must
/// report `branch_count == 1` (`<= actual_branch_count`), never counting head-window boundary
/// nodes whose children sit in the unread middle as extra leaves.
#[test]
fn pi_windowed_branch_count_is_a_true_lower_bound() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("--C--repo--");
    fs::create_dir_all(&project).unwrap();
    let linear_id = "01a2270e-d805-77e5-9ab7-daa76c9cab11";
    let header = serde_json::json!({
        "type": "session", "version": 3, "id": linear_id,
        "timestamp": "2026-01-01T00:00:00Z", "cwd": "C:\\repo"
    });
    // Head entries: `u_head -> a_head` fit inside the 4 MiB head window; `a_head`'s child sits
    // inside the unread middle so head scanning cannot see it.
    let u_head = serde_json::json!({
        "type": "message", "id": "u_head", "parentId": null,
        "timestamp": "2026-01-01T00:00:01Z",
        "message": {"role": "user", "content": [{"type": "text", "text": "linear start"}]}
    });
    let a_head = serde_json::json!({
        "type": "message", "id": "a_head", "parentId": "u_head",
        "timestamp": "2026-01-01T00:00:02Z",
        "message": {"role": "assistant", "model": "m",
            "content": [{"type": "text", "text": "head reply"}]}
    });
    let mid_1 = serde_json::json!({
        "type": "message", "id": "mid_1", "parentId": "a_head",
        "timestamp": "2026-01-01T00:00:03Z",
        "message": {"role": "assistant", "model": "m",
            "content": [{"type": "text", "text": "m".repeat(5 * 1024 * 1024)}]}
    });
    let mid_2 = serde_json::json!({
        "type": "message", "id": "mid_2", "parentId": "mid_1",
        "timestamp": "2026-01-01T00:00:04Z",
        "message": {"role": "assistant", "model": "m",
            "content": [{"type": "text", "text": "n".repeat(5 * 1024 * 1024)}]}
    });
    let u_tail = serde_json::json!({
        "type": "message", "id": "u_tail", "parentId": "mid_2",
        "timestamp": "2026-01-01T00:00:05Z",
        "message": {"role": "user", "content": [{"type": "text", "text": "linear end"}]}
    });
    let a_tail = serde_json::json!({
        "type": "message", "id": "a_tail", "parentId": "u_tail",
        "timestamp": "2026-01-01T00:00:06Z",
        "message": {"role": "assistant", "model": "m",
            "content": [{"type": "text", "text": "tail reply"}]}
    });
    let mut body = String::new();
    for line in [header, u_head, a_head, mid_1, mid_2, u_tail, a_tail] {
        body.push_str(&line.to_string());
        body.push('\n');
    }
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(
        project.join(format!("2026-01-01T00-00-00-000Z_{linear_id}.jsonl")),
        body,
    )
    .unwrap();

    // Second oversized file with two real leaves in the tail window: lower bound == 2.
    let branched_id = "01a2270e-d805-77e5-9ab7-daa76c9cab22";
    let mut branched = String::new();
    for line in [
        serde_json::json!({
            "type": "session", "version": 3, "id": branched_id,
            "timestamp": "2026-01-01T00:00:00Z", "cwd": "C:\\repo"
        }),
        serde_json::json!({
            "type": "message", "id": "root", "parentId": null,
            "timestamp": "2026-01-01T00:00:01Z",
            "message": {"role": "user", "content": [{"type": "text", "text": "q"}]}
        }),
        serde_json::json!({
            "type": "message", "id": "pad", "parentId": "root",
            "timestamp": "2026-01-01T00:00:02Z",
            "message": {"role": "assistant", "model": "m",
                "content": [{"type": "text", "text": "x".repeat(9 * 1024 * 1024)}]}
        }),
        serde_json::json!({
            "type": "message", "id": "fork_base", "parentId": "pad",
            "timestamp": "2026-01-01T00:00:03Z",
            "message": {"role": "user", "content": [{"type": "text", "text": "fork"}]}
        }),
        serde_json::json!({
            "type": "message", "id": "leaf_a", "parentId": "fork_base",
            "timestamp": "2026-01-01T00:00:04Z",
            "message": {"role": "assistant", "model": "m",
                "content": [{"type": "text", "text": "branch a"}]}
        }),
        serde_json::json!({
            "type": "message", "id": "leaf_b", "parentId": "fork_base",
            "timestamp": "2026-01-01T00:00:05Z",
            "message": {"role": "assistant", "model": "m",
                "content": [{"type": "text", "text": "branch b"}]}
        }),
    ] {
        branched.push_str(&line.to_string());
        branched.push('\n');
    }
    fs::write(
        project.join(format!("2026-01-01T00-00-00-000Z_{branched_id}.jsonl")),
        branched,
    )
    .unwrap();

    let store = NativeStore::Pi {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    let linear = read
        .sessions
        .iter()
        .find(|s| s.native_session_id == linear_id)
        .expect("linear session");
    assert!(linear.stats_truncated);
    assert_eq!(linear.branch_count, 1);

    let two_branch = read
        .sessions
        .iter()
        .find(|s| s.native_session_id == branched_id)
        .expect("branched session");
    assert!(two_branch.stats_truncated);
    assert_eq!(two_branch.branch_count, 2);
}

/// The total scan budget keeps the newest-mtime files and flags the dropped remainder.
#[test]
fn total_scan_budget_keeps_newest_files_and_flags_truncation() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    let mut sizes = Vec::new();
    for index in 0..3 {
        let id = format!("b{index}");
        write_claude_session(&project, &id, index as u32);
        let path = project.join(format!("{id}.jsonl"));
        // Distinct modification times: b2 newest, b0 oldest.
        let modified =
            std::time::SystemTime::now() - std::time::Duration::from_secs(60 * (3 - index as u64));
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        sizes.push(fs::metadata(&path).unwrap().len());
    }
    // Budget covers exactly the two newest files (b2 + b1); b0 must be dropped.
    let budget = sizes[2] + sizes[1];
    let read = ora_session_store::claude_list_sessions_with_budget(root.path(), budget).unwrap();
    assert!(read.truncated);
    assert_eq!(read.sessions.len(), 2);
    assert!(read.sessions.iter().all(|s| s.native_session_id != "b0"));

    // A budget covering everything drops nothing.
    let full =
        ora_session_store::claude_list_sessions_with_budget(root.path(), sizes.iter().sum::<u64>())
            .unwrap();
    assert!(!full.truncated);
    assert_eq!(full.sessions.len(), 3);
}

/// When the row cap and the total scan budget both bite, the descriptor reports `scan_budget`
/// alone (root ADR D6): the scan stopped before reading every file, which is the stronger claim
/// about what the list is missing. The same store first proves the cap-only reason, so the
/// assertion pins the precedence rather than a constant.
#[test]
fn scan_budget_reason_wins_when_the_row_cap_also_truncates() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    for index in 0..=MAX_LIST_SESSIONS {
        write_claude_session(&project, &format!("cap{index}"), index as u32);
    }
    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };

    // Over the row cap but inside the scan budget: the cap is the only reason.
    let capped = store.list_sessions().unwrap();
    assert!(capped.truncated);
    assert_eq!(capped.sessions.len(), MAX_LIST_SESSIONS);
    assert_eq!(
        capped.truncation_reason,
        Some(ListTruncationReason::SessionCap)
    );

    // Older files whose combined charge exceeds the production scan budget. Each is a valid
    // session header extended to just past the per-file scan cap, so the scan reads its head and
    // tail windows and still charges the capped size; the extension stays sparse on disk.
    let oversized = MAX_LIST_SCAN_TOTAL_BYTES / MAX_LIST_SCAN_FILE_BYTES + 1;
    for index in 0..oversized {
        let id = format!("budget{index}");
        write_claude_session(&project, &id, index as u32);
        let path = project.join(format!("{id}.jsonl"));
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_len(MAX_LIST_SCAN_FILE_BYTES + 1).unwrap();
        // Older than every capped row, so the scan collects the rows before it runs out of bytes.
        file.set_times(std::fs::FileTimes::new().set_modified(
            std::time::SystemTime::now() - std::time::Duration::from_secs(3600 + index),
        ))
        .unwrap();
    }

    let both = store.list_sessions().unwrap();
    assert!(both.truncated);
    assert_eq!(both.sessions.len(), MAX_LIST_SESSIONS);
    assert_eq!(
        both.truncation_reason,
        Some(ListTruncationReason::ScanBudget)
    );
}

/// Pi's single-harness total scan budget keeps the newest-mtime files and flags truncation when
/// older files exceed the budget (root ADR D6).
#[test]
fn pi_total_scan_budget_keeps_newest_files_and_flags_truncation() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("--C--repo--");
    fs::create_dir_all(&project).unwrap();
    let mut sizes = Vec::new();
    for index in 0..3 {
        let id = format!("pi-b{index}");
        let path = project.join(format!("2026-01-01T00-00-0{index}Z_{id}.jsonl"));
        let header = serde_json::json!({
            "type": "session", "version": 3, "id": id,
            "timestamp": format!("2026-01-01T00:00:0{index}Z"), "cwd": "C:\\repo"
        });
        let msg = serde_json::json!({
            "type": "message", "id": format!("u{index}"), "parentId": null,
            "timestamp": format!("2026-01-01T00:00:1{index}Z"),
            "message": {"role": "user", "content": [{"type": "text", "text": "q"}]}
        });
        fs::write(&path, format!("{header}\n{msg}\n")).unwrap();
        let modified =
            std::time::SystemTime::now() - std::time::Duration::from_secs(60 * (3 - index as u64));
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        sizes.push(fs::metadata(&path).unwrap().len());
    }
    let budget = sizes[2] + sizes[1];
    let read = ora_session_store::pi_list_sessions_with_budget(root.path(), budget).unwrap();
    assert!(read.truncated);
    assert_eq!(read.sessions.len(), 2);
    assert!(read.sessions.iter().all(|s| s.native_session_id != "pi-b0"));

    let full =
        ora_session_store::pi_list_sessions_with_budget(root.path(), sizes.iter().sum::<u64>())
            .unwrap();
    assert!(!full.truncated);
    assert_eq!(full.sessions.len(), 3);
}

/// Every JSONL file in a Claude transcript carries its own 64 MiB cap: an oversized subagent file
/// loses only its own older entries, and neither the main file nor a newer subagent is dropped
/// (root ADR D6).
#[test]
fn oversized_subagent_file_reads_its_own_tail_window_without_dropping_siblings() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    let subagents = project.join("subcap").join("subagents");
    fs::create_dir_all(&subagents).unwrap();
    let main_line = serde_json::json!({
        "type": "user", "cwd": "/tmp/proj", "sessionId": "subcap",
        "timestamp": "2026-01-01T00:00:00Z",
        "message": {"role": "user", "content": "delegate"}
    });
    fs::write(project.join("subcap.jsonl"), format!("{main_line}\n")).unwrap();

    // The oldest subagent is oversized: only its own older entries are unavailable.
    let huge = serde_json::json!({
        "type": "assistant", "sessionId": "subcap",
        "timestamp": "2026-01-01T00:00:01Z",
        "message": {"id": "m_huge", "model": "m",
            "content": [{"type": "text", "text": "x".repeat(MAX_TRANSCRIPT_FILE_BYTES as usize + 1024)}]}
    });
    let tail = [serde_json::json!({
        "type": "assistant", "sessionId": "subcap",
        "timestamp": "2026-01-01T00:00:02Z",
        "message": {"id": "m_tail", "model": "m", "content": [{"type": "text", "text": "recent subagent answer"}]}
    })];
    write_oversized_jsonl(&subagents.join("agent-a1.jsonl"), huge, &tail);

    // A newer, small subagent must not be dropped because of its sibling's size.
    let newest = serde_json::json!({
        "type": "assistant", "sessionId": "subcap",
        "timestamp": "2026-01-01T00:00:03Z",
        "message": {"id": "m_new", "model": "m", "content": [{"type": "text", "text": "newest subagent answer"}]}
    });
    fs::write(subagents.join("agent-a2.jsonl"), format!("{newest}\n")).unwrap();

    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };
    let read = store.read_transcript("subcap", 0, 50).unwrap();
    assert!(read.transcript.truncated);
    assert_eq!(
        read.transcript
            .entries
            .iter()
            .map(|entry| entry.subagent_of.as_deref())
            .collect::<Vec<_>>(),
        vec![None, Some("agent-a1"), Some("agent-a2")]
    );
}

/// A windowed Claude session whose head window cannot reach any record stays listed: `cwd` falls
/// back to the tail window and the row is flagged `stats_truncated` instead of silently
/// disappearing (root ADR D6: truncation is an explicit state, never a silent drop).
#[test]
fn windowed_session_falls_back_to_tail_window_cwd() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    // The first record alone exceeds the 4 MiB head window, so the head pass reads nothing.
    let huge = serde_json::json!({
        "type": "user", "cwd": "/tmp/proj", "sessionId": "headless",
        "timestamp": "2026-01-01T00:00:00Z",
        "message": {"role": "user", "content": "x".repeat(MAX_LIST_SCAN_WINDOW_BYTES as usize + 1024)}
    });
    // Padding pushes the trailing records into the tail window only.
    let padding = serde_json::json!({
        "type": "assistant", "sessionId": "headless",
        "timestamp": "2026-01-01T00:00:01Z",
        "message": {"id": "m_pad", "model": "m",
            "content": [{"type": "text", "text": "p".repeat(5 * 1024 * 1024)}]}
    });
    let tail_user = serde_json::json!({
        "type": "user", "cwd": "/tmp/proj", "sessionId": "headless",
        "timestamp": "2026-01-01T00:00:02Z",
        "message": {"role": "user", "content": "tail question"}
    });
    let tail_assistant = serde_json::json!({
        "type": "assistant", "sessionId": "headless",
        "timestamp": "2026-01-01T00:00:03Z",
        "message": {"id": "m_tail", "model": "m", "content": [{"type": "text", "text": "tail answer"}]}
    });
    let mut body = String::new();
    for line in [huge, padding, tail_user, tail_assistant] {
        body.push_str(&line.to_string());
        body.push('\n');
    }
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("headless.jsonl"), body).unwrap();

    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let summary = &read.sessions[0];
    assert_eq!(summary.native_session_id, "headless");
    assert!(summary.stats_truncated);
    assert_eq!(summary.cwd, "/tmp/proj");
    assert_eq!(summary.updated_at.as_deref(), Some("2026-01-01T00:00:03Z"));
    // Identity columns that only the head window can supply stay unknown rather than guessed.
    assert_eq!(summary.first_prompt, None);
}

/// Even when no scanned record carries a `cwd`, a windowed session stays listed under its
/// file-name id with `stats_truncated`, because D6 forbids dropping a truncated session.
#[test]
fn windowed_session_without_any_cwd_still_lists() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    let huge = serde_json::json!({
        "type": "assistant", "sessionId": "nocwd",
        "timestamp": "2026-01-01T00:00:00Z",
        "message": {"id": "m_huge", "model": "m",
            "content": [{"type": "text", "text": "x".repeat(MAX_LIST_SCAN_WINDOW_BYTES as usize + 1024)}]}
    });
    let padding = serde_json::json!({
        "type": "assistant", "sessionId": "nocwd",
        "timestamp": "2026-01-01T00:00:01Z",
        "message": {"id": "m_pad", "model": "m",
            "content": [{"type": "text", "text": "p".repeat(5 * 1024 * 1024)}]}
    });
    let tail = serde_json::json!({
        "type": "assistant", "sessionId": "nocwd",
        "timestamp": "2026-01-01T00:00:02Z",
        "message": {"id": "m_tail", "model": "m", "content": [{"type": "text", "text": "tail answer"}]}
    });
    let mut body = String::new();
    for line in [huge, padding, tail] {
        body.push_str(&line.to_string());
        body.push('\n');
    }
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("nocwd.jsonl"), body).unwrap();

    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let summary = &read.sessions[0];
    assert_eq!(summary.native_session_id, "nocwd");
    assert!(summary.stats_truncated);
    assert_eq!(summary.cwd, "");
    assert_eq!(summary.updated_at.as_deref(), Some("2026-01-01T00:00:02Z"));
}

/// A >8 MiB Claude file consisting of one oversized record has no complete record in either
/// window, so its fields cannot be judged: the row stays listed with its file-name id,
/// `stats_truncated`, and unknown `created_at` rather than silently disappearing (root ADR D6).
#[test]
fn windowed_single_oversized_record_still_lists() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    let huge = serde_json::json!({
        "type": "user", "cwd": "/tmp/proj", "sessionId": "one-line",
        "timestamp": "2026-01-01T00:00:00Z",
        "message": {"role": "user", "content": "x".repeat(MAX_LIST_SCAN_FILE_BYTES as usize + 1024)}
    });
    let body = format!("{huge}\n");
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("one-line.jsonl"), body).unwrap();

    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let summary = &read.sessions[0];
    assert_eq!(summary.native_session_id, "one-line");
    assert!(summary.stats_truncated);
    assert_eq!(summary.created_at, None);
    assert_eq!(summary.cwd, "");
    // The same id still resolves its transcript, so this is a real session, not a stray file.
    let transcript = store.read_transcript("one-line", 0, 50).unwrap();
    assert_eq!(transcript.transcript.entries.len(), 1);
}

/// A >8 MiB Claude file whose head window yields no complete record and whose tail window
/// holds only bookkeeping records without timestamps still lists: typed transcript records are
/// evidence of a real session, so the row keeps its file-name id and explicit truncation.
#[test]
fn windowed_tail_bookkeeping_without_head_records_still_lists() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    // The first record alone exceeds the 4 MiB head window, so the head pass reads nothing.
    let huge = serde_json::json!({
        "type": "user", "cwd": "/tmp/proj", "sessionId": "bookkeeping",
        "timestamp": "2026-01-01T00:00:00Z",
        "message": {"role": "user", "content": "x".repeat(MAX_LIST_SCAN_WINDOW_BYTES as usize + 1024)}
    });
    let bookkeeping = format!(
        "{}\n",
        serde_json::json!({
            "type": "file-history-snapshot", "sessionId": "bookkeeping",
            "messageId": "m", "snapshot": {"trackedFileBackups": {}},
            "isSnapshotUpdate": false
        })
    );
    let mut body = format!("{huge}\n");
    while (body.len() as u64) <= MAX_LIST_SCAN_FILE_BYTES + MAX_LIST_SCAN_WINDOW_BYTES as u64 {
        body.push_str(&bookkeeping);
    }
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("bookkeeping.jsonl"), body).unwrap();

    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let summary = &read.sessions[0];
    assert_eq!(summary.native_session_id, "bookkeeping");
    assert!(summary.stats_truncated);
    assert_eq!(summary.created_at, None);
    assert_eq!(summary.updated_at, None);
    assert_eq!(summary.cwd, "");
}

/// A >8 MiB JSONL file that carries no session signal at all is not a transcript: it is skipped
/// instead of being listed as an empty fallback row.
#[test]
fn windowed_non_session_jsonl_is_skipped() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    let line = format!(
        "{{\"kind\":\"not-a-session\",\"payload\":\"{}\"}}\n",
        "x".repeat(1024)
    );
    let mut body = String::new();
    while (body.len() as u64) <= MAX_LIST_SCAN_FILE_BYTES {
        body.push_str(&line);
    }
    fs::write(project.join("stray.jsonl"), body).unwrap();
    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions, Vec::new());
}

/// A windowed session whose only `cwd` sits in an oversized first line that neither window can
/// parse is still listed with `cwd` empty and `created_at` unknown (`None`), never with guessed
/// identity values; `stats_truncated` marks the metadata as incomplete.
#[test]
fn windowed_session_with_unreadable_first_line_keeps_unknown_identity() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    let huge = serde_json::json!({
        "type": "user", "cwd": "/hidden/proj", "sessionId": "hidden-cwd",
        "timestamp": "2026-01-01T00:00:00Z",
        "message": {"role": "user", "content": "x".repeat(MAX_LIST_SCAN_WINDOW_BYTES as usize + 1024)}
    });
    let padding = serde_json::json!({
        "type": "assistant", "sessionId": "hidden-cwd",
        "timestamp": "2026-01-01T00:00:01Z",
        "message": {"id": "m_pad", "model": "m",
            "content": [{"type": "text", "text": "p".repeat(5 * 1024 * 1024)}]}
    });
    let tail_user = serde_json::json!({
        "type": "user", "sessionId": "hidden-cwd",
        "timestamp": "2026-01-01T00:00:02Z",
        "message": {"role": "user", "content": "tail question"}
    });
    let tail_assistant = serde_json::json!({
        "type": "assistant", "sessionId": "hidden-cwd",
        "timestamp": "2026-01-01T00:00:03Z",
        "message": {"id": "m_tail", "model": "m", "content": [{"type": "text", "text": "tail answer"}]}
    });
    let mut body = String::new();
    for line in [huge, padding, tail_user, tail_assistant] {
        body.push_str(&line.to_string());
        body.push('\n');
    }
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("hidden-cwd.jsonl"), body).unwrap();

    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let summary = &read.sessions[0];
    assert_eq!(summary.native_session_id, "hidden-cwd");
    assert!(summary.stats_truncated);
    assert_eq!(summary.cwd, "");
    assert_eq!(summary.created_at, None);
    assert_eq!(summary.updated_at.as_deref(), Some("2026-01-01T00:00:03Z"));
    assert_eq!(summary.message_count, 2);
}

/// A timestamp whose UTC conversion leaves the supported range still lists: normalization falls
/// back to the raw string instead of panicking, because one such record would otherwise fail
/// every harness list at once.
#[test]
fn out_of_range_timestamp_still_lists() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    // One hour before year 10000 in UTC: valid RFC 3339, but `to_offset(UtcOffset::UTC)` panics.
    let far_future = serde_json::json!({
        "type": "user", "cwd": "/tmp/proj", "sessionId": "far-future",
        "timestamp": "9999-12-31T23:59:59-01:00",
        "message": {"role": "user", "content": "q"}
    });
    fs::write(project.join("far-future.jsonl"), format!("{far_future}\n")).unwrap();
    write_claude_session(&project, "ordinary", 0);

    let store = NativeStore::Claude {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(
        read.sessions
            .iter()
            .map(|session| (
                session.native_session_id.as_str(),
                session.updated_at.as_deref()
            ))
            .collect::<Vec<_>>(),
        vec![
            ("far-future", Some("9999-12-31T23:59:59-01:00")),
            ("ordinary", Some("2026-01-01T00:00:00Z")),
        ],
        "the raw string survives normalization and still sorts as the newest instant"
    );
}

/// Writes one CodeAgentCLI session file with a single prompt line at the given second.
fn write_codeagent_session(project: &Path, id: &str, second: u32) {
    let line = serde_json::json!({
        "type": "user", "cwd": "C:\\Users\\dev", "sessionId": id,
        "timestamp": format!("2026-12-14T07:00:{second:02}Z"),
        "isUserPrompt": true,
        "message": {"role": "user", "content": "hello"}
    });
    fs::write(project.join(format!("{id}.jsonl")), format!("{line}\n")).unwrap();
}

/// Small bookkeeping lines totaling at least `bytes`, so a tail window starts inside padding
/// (a one-line fragment) instead of inside the huge line.
fn padding_lines(bytes: usize) -> String {
    let line = "{\"type\":\"file-history-snapshot\",\"messageId\":\"m\",\"snapshot\":{\"trackedFileBackups\":{}},\"isSnapshotUpdate\":false}\n";
    line.repeat(bytes / line.len() + 1)
}

/// An oversized CodeAgentCLI transcript reads only its tail window and reports the truncation.
#[test]
fn oversized_codeagent_transcript_reads_the_tail_window() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-dev");
    fs::create_dir_all(&project).unwrap();
    let huge = serde_json::json!({
        "type": "user", "cwd": "C:\\Users\\dev", "sessionId": "big",
        "timestamp": "2026-12-14T15:00:00+08:00", "isUserPrompt": true,
        "message": {"role": "user", "content": "x".repeat(MAX_TRANSCRIPT_FILE_BYTES as usize + 1024)}
    });
    let tail = [
        serde_json::json!({
            "type": "user", "cwd": "C:\\Users\\dev", "sessionId": "big",
            "timestamp": "2026-12-14T15:00:01+08:00", "isUserPrompt": true,
            "message": {"role": "user", "content": "recent question"}
        }),
        serde_json::json!({
            "type": "assistant", "sessionId": "big",
            "timestamp": "2026-12-14T07:00:02Z", "_cac_modelId": "m",
            "message": {"id": "m1", "role": "assistant", "content": [{"type": "text", "text": "recent answer"}],
                "usage": {"input_tokens": 7, "output_tokens": 3}}
        }),
    ];
    // Padding keeps the tail window's initial fragment to one small line, leaving the whole
    // trailing record budget for the tail itself (the fragment is charged, root ADR D6).
    let mut body = huge.to_string();
    body.push('\n');
    body.push_str(&padding_lines(MAX_TRANSCRIPT_FILE_BYTES as usize));
    for line in &tail {
        body.push_str(&line.to_string());
        body.push('\n');
    }
    fs::write(project.join("big.jsonl"), body).unwrap();
    let store = NativeStore::CodeAgentCli {
        root: root.path().to_path_buf(),
    };
    let read = store.read_transcript("big", 0, 50).unwrap();
    assert!(read.transcript.truncated);
    assert_eq!(read.transcript.entries.len(), 2);
    assert_eq!(
        read.transcript.entries[0].parts,
        vec![ora_session_store::NativePart::Text {
            text: "recent question".to_owned()
        }]
    );
    assert_eq!(read.transcript.usage.input_tokens, 7);
}

/// CodeAgentCLI's total scan budget keeps the newest-mtime files and flags the dropped remainder.
#[test]
fn codeagent_total_scan_budget_keeps_newest_files_and_flags_truncation() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-dev");
    fs::create_dir_all(&project).unwrap();
    let mut sizes = Vec::new();
    for index in 0..3 {
        let id = format!("b{index}");
        write_codeagent_session(&project, &id, index as u32);
        let path = project.join(format!("{id}.jsonl"));
        // Distinct modification times: b2 newest, b0 oldest.
        let modified =
            std::time::SystemTime::now() - std::time::Duration::from_secs(60 * (3 - index as u64));
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        sizes.push(fs::metadata(&path).unwrap().len());
    }
    // Budget covers exactly the two newest files (b2 + b1); b0 must be dropped.
    let budget = sizes[2] + sizes[1];
    let read = ora_session_store::codeagent_list_sessions_with_budget(root.path(), budget).unwrap();
    assert!(read.truncated);
    assert_eq!(
        read.truncation_reason,
        Some(ListTruncationReason::ScanBudget)
    );
    assert_eq!(read.sessions.len(), 2);
    assert!(read.sessions.iter().all(|s| s.native_session_id != "b0"));

    // A budget covering everything drops nothing.
    let full = ora_session_store::codeagent_list_sessions_with_budget(
        root.path(),
        sizes.iter().sum::<u64>(),
    )
    .unwrap();
    assert!(!full.truncated);
    assert_eq!(full.sessions.len(), 3);
}

/// The last usage chunk wins even when the first (zero-usage) chunk sits in the head window and
/// the real last chunk sits in the tail window — the real-machine streaming shape (circus#1726).
/// The unread middle's usage is a lower-bound loss, never double counted.
#[test]
fn windowed_codeagent_usage_takes_the_last_chunk_across_windows() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-dev");
    fs::create_dir_all(&project).unwrap();
    let head_prompt = serde_json::json!({
        "type": "user", "cwd": "C:\\Users\\dev", "sessionId": "w",
        "timestamp": "2026-12-14T15:00:00+08:00", "isUserPrompt": true,
        "message": {"role": "user", "content": "hello"}
    });
    let first_chunk = serde_json::json!({
        "type": "assistant", "sessionId": "w", "timestamp": "2026-12-14T07:00:01Z",
        "message": {"id": "m1", "role": "assistant",
            "content": [{"type": "thinking", "thinking": "start"}],
            "usage": {"input_tokens": 0, "output_tokens": 0}}
    });
    let huge = serde_json::json!({
        "type": "assistant", "sessionId": "w", "timestamp": "2026-12-14T07:00:02Z",
        "message": {"id": "m_huge", "role": "assistant",
            "content": [{"type": "text", "text": "x".repeat(MAX_LIST_SCAN_FILE_BYTES as usize + 1024)}],
            "usage": {"input_tokens": 999, "output_tokens": 999}}
    });
    let last_chunk = serde_json::json!({
        "type": "assistant", "sessionId": "w", "timestamp": "2026-12-14T07:00:03Z",
        "message": {"id": "m1", "role": "assistant",
            "content": [{"type": "text", "text": "done"}],
            "usage": {"input_tokens": 500, "output_tokens": 40,
                "cache_read_input_tokens": 100, "cache_creation_input_tokens": 10}}
    });
    let pad = padding_lines(MAX_LIST_SCAN_WINDOW_BYTES as usize);
    let body = format!("{head_prompt}\n{first_chunk}\n{huge}\n{pad}{last_chunk}\n");
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("w.jsonl"), body).unwrap();

    let store = NativeStore::CodeAgentCli {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let session = &read.sessions[0];
    assert!(session.stats_truncated);
    // m1's zero first chunk is in the head window; its real last chunk is in the tail window.
    assert_eq!(session.usage.input_tokens, 500);
    assert_eq!(session.usage.output_tokens, 40);
    assert_eq!(session.usage.cache_read_tokens, 100);
    assert_eq!(session.usage.cache_write_tokens, 10);
    // One prompt plus m1; the unread middle's m_huge is not counted.
    assert_eq!(session.message_count, 2);
}

/// A windowed CodeAgentCLI file's title is head-window identity (root ADR D6): an `ai-title`
/// that sits only in the scanned tail never names the row; counts and usage stay declared
/// lower bounds.
#[test]
fn windowed_codeagent_tail_title_never_names_the_row() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-dev");
    fs::create_dir_all(&project).unwrap();
    let head_prompt = serde_json::json!({
        "type": "user", "cwd": "C:\\Users\\dev", "sessionId": "t",
        "timestamp": "2026-12-14T15:00:00+08:00", "isUserPrompt": true,
        "message": {"role": "user", "content": "head question"}
    });
    let huge = serde_json::json!({
        "type": "assistant", "sessionId": "t", "timestamp": "2026-12-14T07:00:01Z",
        "message": {"id": "m_huge", "role": "assistant",
            "content": [{"type": "text", "text": "x".repeat(MAX_LIST_SCAN_FILE_BYTES as usize + 1024)}],
            "usage": {"input_tokens": 999, "output_tokens": 999}}
    });
    let tail_title = serde_json::json!({
        "type": "ai-title", "aiTitle": "Tail title", "sessionId": "t"
    });
    let tail_answer = serde_json::json!({
        "type": "assistant", "sessionId": "t", "timestamp": "2026-12-14T07:00:03Z",
        "message": {"id": "m_tail", "role": "assistant",
            "content": [{"type": "text", "text": "tail answer"}],
            "usage": {"input_tokens": 7, "output_tokens": 3}}
    });
    let pad = padding_lines(MAX_LIST_SCAN_WINDOW_BYTES as usize);
    let body = format!("{head_prompt}\n{huge}\n{pad}{tail_title}\n{tail_answer}\n");
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("t.jsonl"), body).unwrap();

    let store = NativeStore::CodeAgentCli {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let session = &read.sessions[0];
    assert!(session.stats_truncated);
    assert_eq!(session.title, None);
    assert_eq!(session.first_prompt.as_deref(), Some("head question"));
    assert_eq!(session.updated_at.as_deref(), Some("2026-12-14T07:00:03Z"));
    // The unread middle's m_huge usage is lost; the tail's m_tail counters survive.
    assert_eq!(session.usage.input_tokens, 7);
}

/// Identity comes from every line of the scanned head window: a genuine prompt past the 400th
/// line but inside the head bytes is still extracted (the byte window bounds the work, not an
/// arbitrary line count).
#[test]
fn windowed_codeagent_identity_uses_the_full_head_window() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-dev");
    fs::create_dir_all(&project).unwrap();
    let mut body = String::new();
    let init = serde_json::json!({
        "type": "system", "subtype": "init", "cwd": "C:\\Users\\dev", "sessionId": "h",
        "timestamp": "2026-12-14T15:00:00+08:00"
    });
    body.push_str(&init.to_string());
    body.push('\n');
    let bookkeeping = serde_json::json!({
        "type": "file-history-snapshot", "messageId": "m",
        "snapshot": {"trackedFileBackups": {}}, "isSnapshotUpdate": false
    });
    for _ in 0..401 {
        body.push_str(&bookkeeping.to_string());
        body.push('\n');
    }
    let prompt = serde_json::json!({
        "type": "user", "cwd": "C:\\Users\\dev", "sessionId": "h",
        "timestamp": "2026-12-14T15:01:00+08:00", "isUserPrompt": true,
        "message": {"role": "user", "content": "prompt past line 400"}
    });
    body.push_str(&prompt.to_string());
    body.push('\n');
    let huge = serde_json::json!({
        "type": "assistant", "sessionId": "h", "timestamp": "2026-12-14T07:01:01Z",
        "message": {"id": "m_huge", "role": "assistant",
            "content": [{"type": "text", "text": "x".repeat(MAX_LIST_SCAN_FILE_BYTES as usize + 1024)}],
            "usage": {"input_tokens": 999, "output_tokens": 999}}
    });
    body.push_str(&huge.to_string());
    body.push('\n');
    body.push_str(&padding_lines(MAX_LIST_SCAN_WINDOW_BYTES as usize));
    let tail = serde_json::json!({
        "type": "assistant", "sessionId": "h", "timestamp": "2026-12-14T07:01:02Z",
        "message": {"id": "m_tail", "role": "assistant",
            "content": [{"type": "text", "text": "tail"}],
            "usage": {"input_tokens": 7, "output_tokens": 3}}
    });
    body.push_str(&tail.to_string());
    body.push('\n');
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("h.jsonl"), body).unwrap();

    let store = NativeStore::CodeAgentCli {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let session = &read.sessions[0];
    assert!(session.stats_truncated);
    assert_eq!(
        session.first_prompt.as_deref(),
        Some("prompt past line 400")
    );
    assert_eq!(session.usage.input_tokens, 7);
}

/// A genuine prompt in the scanned tail never names a windowed row (root ADR D6 head-window
/// identity): the head's unmarked user fallback keeps naming it, while the tail prompt still
/// counts as a conversation message.
#[test]
fn windowed_codeagent_tail_prompt_never_names_the_row() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-dev");
    fs::create_dir_all(&project).unwrap();
    let injected = serde_json::json!({
        "type": "user", "cwd": "C:\\Users\\dev", "sessionId": "p",
        "timestamp": "2026-12-14T15:00:00+08:00",
        "message": {"role": "user", "content": "injected context"}
    });
    let huge = serde_json::json!({
        "type": "assistant", "sessionId": "p", "timestamp": "2026-12-14T07:00:01Z",
        "message": {"id": "m_huge", "role": "assistant",
            "content": [{"type": "text", "text": "x".repeat(MAX_LIST_SCAN_FILE_BYTES as usize + 1024)}],
            "usage": {"input_tokens": 999, "output_tokens": 999}}
    });
    let pad = padding_lines(MAX_LIST_SCAN_WINDOW_BYTES as usize);
    let genuine = serde_json::json!({
        "type": "user", "cwd": "C:\\Users\\dev", "sessionId": "p",
        "timestamp": "2026-12-14T15:01:00+08:00", "isUserPrompt": true,
        "message": {"role": "user", "content": "real question"}
    });
    let answer = serde_json::json!({
        "type": "assistant", "sessionId": "p", "timestamp": "2026-12-14T07:01:02Z",
        "message": {"id": "m_tail", "role": "assistant",
            "content": [{"type": "text", "text": "answer"}],
            "usage": {"input_tokens": 7, "output_tokens": 3}}
    });
    let body = format!("{injected}\n{huge}\n{pad}{genuine}\n{answer}\n");
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("p.jsonl"), body).unwrap();

    let store = NativeStore::CodeAgentCli {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let session = &read.sessions[0];
    assert!(session.stats_truncated);
    assert_eq!(session.first_prompt.as_deref(), Some("injected context"));
    assert_eq!(session.message_count, 2);
}

/// Plain unmarked user text in the scanned tail is NOT a first-prompt fallback for a windowed
/// file (root ADR D6 head-window identity): with no user record in the head, the row keeps no
/// first prompt but is still listed.
#[test]
fn windowed_codeagent_tail_plain_user_is_not_a_fallback() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-dev");
    fs::create_dir_all(&project).unwrap();
    let huge = serde_json::json!({
        "type": "assistant", "cwd": "C:\\Users\\dev", "sessionId": "q",
        "timestamp": "2026-12-14T07:00:01Z",
        "message": {"id": "m_huge", "role": "assistant",
            "content": [{"type": "text", "text": "x".repeat(MAX_LIST_SCAN_FILE_BYTES as usize + 1024)}],
            "usage": {"input_tokens": 999, "output_tokens": 999}}
    });
    let pad = padding_lines(MAX_LIST_SCAN_WINDOW_BYTES as usize);
    let plain = serde_json::json!({
        "type": "user", "cwd": "C:\\Users\\dev", "sessionId": "q",
        "timestamp": "2026-12-14T15:01:00+08:00",
        "message": {"role": "user", "content": "tail plain question"}
    });
    let answer = serde_json::json!({
        "type": "assistant", "sessionId": "q", "timestamp": "2026-12-14T07:01:02Z",
        "message": {"id": "m_tail", "role": "assistant",
            "content": [{"type": "text", "text": "answer"}],
            "usage": {"input_tokens": 7, "output_tokens": 3}}
    });
    let body = format!("{huge}\n{pad}{plain}\n{answer}\n");
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("q.jsonl"), body).unwrap();

    let store = NativeStore::CodeAgentCli {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let session = &read.sessions[0];
    assert!(session.stats_truncated);
    assert_eq!(session.first_prompt, None);
}

/// A windowed file whose head window carries no identity at all (no cwd, no timestamp, no
/// prompt) is still listed with its file-name id and `stats_truncated` (root ADR D6): the
/// no-identity drop rule applies only to fully scanned files. `cwd` may fall back to the tail.
#[test]
fn windowed_codeagent_without_head_identity_keeps_the_row() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-dev");
    fs::create_dir_all(&project).unwrap();
    // Head and most of the tail are bookkeeping lines without cwd or timestamp.
    let mut body = padding_lines(MAX_LIST_SCAN_FILE_BYTES as usize + 1024);
    let tail = serde_json::json!({
        "type": "assistant", "cwd": "C:\\Users\\dev", "sessionId": "noid",
        "timestamp": "2026-12-14T07:00:01Z",
        "message": {"id": "m1", "role": "assistant",
            "content": [{"type": "text", "text": "tail only"}],
            "usage": {"input_tokens": 7, "output_tokens": 3}}
    });
    body.push_str(&tail.to_string());
    body.push('\n');
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("noid.jsonl"), body).unwrap();
    let store = NativeStore::CodeAgentCli {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let session = &read.sessions[0];
    assert_eq!(session.native_session_id, "noid");
    assert!(session.stats_truncated);
    assert_eq!(session.created_at, None);
    assert_eq!(session.title, None);
    assert_eq!(session.first_prompt, None);
    // cwd is the one identity column allowed to fall back to the tail window.
    assert_eq!(session.cwd, "C:\\Users\\dev");
    assert_eq!(session.usage.input_tokens, 7);
}

/// A windowed file with no `cwd` anywhere (head AND tail) and no head-window timestamp is
/// still listed with its file-name id: the no-identity drop rule applies only to fully
/// scanned files (root ADR D6). Pins the `!windowed &&` guard — dropping it discards this
/// row (circus#1960 review).
#[test]
fn windowed_codeagent_without_any_cwd_keeps_the_row() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-dev");
    fs::create_dir_all(&project).unwrap();
    // Bookkeeping lines only: neither window carries cwd, timestamp or prompt, so both
    // drop-rule inputs (empty cwd, no created_at) hold and only the windowed guard keeps
    // the row.
    let body = padding_lines(MAX_LIST_SCAN_FILE_BYTES as usize + 1024);
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("nocwd.jsonl"), body).unwrap();
    let store = NativeStore::CodeAgentCli {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let session = &read.sessions[0];
    assert_eq!(session.native_session_id, "nocwd");
    assert!(session.stats_truncated);
    assert!(session.cwd.is_empty());
    assert_eq!(session.created_at, None);
    assert_eq!(session.first_prompt, None);
}

/// A windowed file charges the full per-file budget including the tail window's discarded
/// starting fragment: with a total budget of exactly one file budget, a second (older, small)
/// file must be dropped. Undercharging the fragment would admit it (review P2-2/P2-4).
#[test]
fn windowed_codeagent_charges_the_tail_fragment_into_the_total_budget() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-dev");
    fs::create_dir_all(&project).unwrap();
    // The small older file is written first and given an older mtime.
    write_codeagent_session(&project, "small", 0);
    let small_path = project.join("small.jsonl");
    let small_len = fs::metadata(&small_path).unwrap().len();
    std::fs::File::options()
        .write(true)
        .open(&small_path)
        .unwrap()
        .set_times(
            std::fs::FileTimes::new()
                .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(120)),
        )
        .unwrap();
    let head_prompt = serde_json::json!({
        "type": "user", "cwd": "C:\\Users\\dev", "sessionId": "w",
        "timestamp": "2026-12-14T15:00:00+08:00", "isUserPrompt": true,
        "message": {"role": "user", "content": "hello"}
    });
    let huge = serde_json::json!({
        "type": "assistant", "sessionId": "w", "timestamp": "2026-12-14T07:00:01Z",
        "message": {"id": "m_huge", "role": "assistant",
            "content": [{"type": "text", "text": "x".repeat(MAX_LIST_SCAN_FILE_BYTES as usize + 1024)}],
            "usage": {"input_tokens": 999, "output_tokens": 999}}
    });
    let last_chunk = serde_json::json!({
        "type": "assistant", "sessionId": "w", "timestamp": "2026-12-14T07:00:03Z",
        "message": {"id": "m1", "role": "assistant",
            "content": [{"type": "text", "text": "done"}],
            "usage": {"input_tokens": 500, "output_tokens": 40}}
    });
    // Build the padding from a known line so the window start is provably mid-line.
    let pad_line = "{\"type\":\"file-history-snapshot\",\"messageId\":\"m\",\"snapshot\":{\"trackedFileBackups\":{}},\"isSnapshotUpdate\":false}\n";
    let pad = pad_line.repeat(MAX_LIST_SCAN_WINDOW_BYTES as usize / pad_line.len() + 1);
    let last = format!("{last_chunk}\n");
    let tail_region = pad.len() + last.len();
    assert!(tail_region > MAX_LIST_SCAN_WINDOW_BYTES as usize);
    let offset_in_pad = tail_region - MAX_LIST_SCAN_WINDOW_BYTES as usize;
    assert_ne!(
        offset_in_pad % pad_line.len(),
        0,
        "the tail window must start inside a padding line, not on a boundary"
    );
    let body = format!("{head_prompt}\n{huge}\n{pad}{last}");
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("w.jsonl"), body).unwrap();

    // Exactly one file budget: the windowed file consumes all of it (head window + discarded
    // fragment + tail scan), so the small older file is dropped and the read flags truncation.
    let read = ora_session_store::codeagent_list_sessions_with_budget(
        root.path(),
        MAX_LIST_SCAN_FILE_BYTES,
    )
    .unwrap();
    assert!(read.truncated);
    assert_eq!(read.sessions.len(), 1);
    assert_eq!(read.sessions[0].native_session_id, "w");
    assert!(read.sessions[0].stats_truncated);

    // Even one byte short of admitting the older file must still exclude it. Omitting the
    // discarded fragment from the charge would free enough budget to admit it (P2-6): the
    // fragment is smaller than the small file, so the exact-budget assertion alone is not
    // tight enough to catch an undercharge.
    let almost = ora_session_store::codeagent_list_sessions_with_budget(
        root.path(),
        MAX_LIST_SCAN_FILE_BYTES + small_len - 1,
    )
    .unwrap();
    assert!(almost.truncated);
    assert_eq!(almost.sessions.len(), 1);

    // One small-file budget more admits both: admission follows the actual charge.
    let read = ora_session_store::codeagent_list_sessions_with_budget(
        root.path(),
        MAX_LIST_SCAN_FILE_BYTES + small_len,
    )
    .unwrap();
    assert!(!read.truncated);
    assert_eq!(read.sessions.len(), 2);
}

/// A windowed file's `last-prompt` cache is head-window identity too (root ADR D6): a cache
/// record sitting only in the scanned tail never names the row.
#[test]
fn windowed_codeagent_tail_last_prompt_never_names_the_row() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-dev");
    fs::create_dir_all(&project).unwrap();
    let head = serde_json::json!({
        "type": "assistant", "cwd": "C:\\Users\\dev", "sessionId": "c",
        "timestamp": "2026-12-14T07:00:01Z",
        "message": {"id": "m_head", "role": "assistant",
            "content": [{"type": "text", "text": "head answer"}],
            "usage": {"input_tokens": 1, "output_tokens": 1}}
    });
    let huge = serde_json::json!({
        "type": "assistant", "sessionId": "c", "timestamp": "2026-12-14T07:00:02Z",
        "message": {"id": "m_huge", "role": "assistant",
            "content": [{"type": "text", "text": "x".repeat(MAX_LIST_SCAN_FILE_BYTES as usize + 1024)}],
            "usage": {"input_tokens": 999, "output_tokens": 999}}
    });
    let pad = padding_lines(MAX_LIST_SCAN_WINDOW_BYTES as usize);
    let tail_cache = serde_json::json!({
        "type": "last-prompt", "lastPrompt": "Tail cache", "sessionId": "c"
    });
    let body = format!("{head}\n{huge}\n{pad}{tail_cache}\n");
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("c.jsonl"), body).unwrap();
    let store = NativeStore::CodeAgentCli {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let session = &read.sessions[0];
    assert!(session.stats_truncated);
    assert_eq!(session.first_prompt, None);
    assert_eq!(session.title, None);
}

/// The per-file boundary is inclusive: a file of exactly MAX_LIST_SCAN_FILE_BYTES is scanned
/// whole (not windowed), so identity past the head window is still extracted. The budget ends
/// precisely at the file's end, which is conservatively a budget stop (lower-bound stats,
/// provisional usage discarded) rather than a probe read past the budget.
#[test]
fn codeagent_file_exactly_at_the_per_file_budget_is_scanned_whole() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-dev");
    fs::create_dir_all(&project).unwrap();
    let prompt = serde_json::json!({
        "type": "user", "cwd": "C:\\Users\\dev", "sessionId": "b",
        "timestamp": "2026-12-14T15:00:00+08:00", "isUserPrompt": true,
        "message": {"role": "user", "content": "hello"}
    });
    let answer = serde_json::json!({
        "type": "assistant", "sessionId": "b", "timestamp": "2026-12-14T07:00:01Z",
        "message": {"id": "m1", "role": "assistant",
            "content": [{"type": "text", "text": "hi"}],
            "usage": {"input_tokens": 10, "output_tokens": 2}}
    });
    // The title sits past the 4 MiB head window but inside the 8 MiB file budget.
    let pad_before = padding_lines(MAX_LIST_SCAN_WINDOW_BYTES as usize + 1024);
    let title = "{\"type\":\"ai-title\",\"aiTitle\":\"Named later\",\"sessionId\":\"b\"}\n";
    let mut body = format!("{prompt}\n{pad_before}{title}{answer}\n");
    // A final bookkeeping line sized to land the file on exactly the per-file budget.
    let filler_prefix = "{\"type\":\"file-history-snapshot\",\"pad\":\"";
    let filler_suffix = "\"}\n";
    let remaining =
        MAX_LIST_SCAN_FILE_BYTES as usize - body.len() - filler_prefix.len() - filler_suffix.len();
    body.push_str(&format!(
        "{filler_prefix}{}{filler_suffix}",
        "x".repeat(remaining)
    ));
    assert_eq!(body.len() as u64, MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("b.jsonl"), body).unwrap();
    let store = NativeStore::CodeAgentCli {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let session = &read.sessions[0];
    // Whole-file scan: identity from every line, including the title past the head window.
    assert_eq!(session.title.as_deref(), Some("Named later"));
    assert_eq!(session.first_prompt.as_deref(), Some("hello"));
    assert_eq!(session.message_count, 2);
    // Conservative exact-fit budget stop: lower-bound stats, provisional usage discarded.
    assert!(session.stats_truncated);
    assert_eq!(session.usage.input_tokens, 0);
}

/// The composition where the tail window's discarded fragment consumes the ENTIRE tail
/// window: the last 4 MiB are one still-unterminated line, so the open skips the whole
/// window, the tail scan gets a zero budget and yields nothing, and the row keeps only its
/// head-window identity with lower-bound stats (root ADR D6).
#[test]
fn windowed_codeagent_tail_window_entirely_inside_one_unterminated_line() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-dev");
    fs::create_dir_all(&project).unwrap();
    let prompt = serde_json::json!({
        "type": "user", "cwd": "C:\\Users\\dev", "sessionId": "f",
        "timestamp": "2026-12-14T15:00:00+08:00", "isUserPrompt": true,
        "message": {"role": "user", "content": "hello"}
    });
    // Head: prompt plus padding past the head window; tail: one huge line with NO newline,
    // larger than the tail window, so the window lies entirely inside the fragment.
    let pad = padding_lines(MAX_LIST_SCAN_WINDOW_BYTES as usize + 1024);
    let huge_tail = "x".repeat(MAX_LIST_SCAN_WINDOW_BYTES as usize + 1024 * 1024);
    let body = format!("{prompt}\n{pad}{huge_tail}");
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    assert!(!body.ends_with('\n'));
    fs::write(project.join("f.jsonl"), body).unwrap();
    let store = NativeStore::CodeAgentCli {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let session = &read.sessions[0];
    assert!(session.stats_truncated);
    // Only the head window contributed: the prompt counts, no usage is collected.
    assert_eq!(session.message_count, 1);
    assert_eq!(session.first_prompt.as_deref(), Some("hello"));
    assert_eq!(session.usage.input_tokens, 0);
}

/// Windowed usage is a true lower bound even for decreasing counters: a message whose final
/// (lower) chunk sits in the unread middle contributes nothing from its provisional head
/// observation, while the full transcript reports the true final value.
#[test]
fn windowed_codeagent_usage_never_exceeds_the_true_total() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-dev");
    fs::create_dir_all(&project).unwrap();
    let prompt = serde_json::json!({
        "type": "user", "cwd": "C:\\Users\\dev", "sessionId": "u",
        "timestamp": "2026-12-14T15:00:00+08:00", "isUserPrompt": true,
        "message": {"role": "user", "content": "hello"}
    });
    let head_chunk = serde_json::json!({
        "type": "assistant", "sessionId": "u", "timestamp": "2026-12-14T07:00:01Z",
        "message": {"id": "m1", "role": "assistant",
            "content": [{"type": "thinking", "thinking": "start"}],
            "usage": {"input_tokens": 120, "output_tokens": 5}}
    });
    // One ~4 MiB bookkeeping line pushes m1's final chunk past the head window.
    let middle_pad = serde_json::json!({
        "type": "file-history-snapshot", "messageId": "m",
        "snapshot": {"trackedFileBackups": {}, "pad": "x".repeat(MAX_LIST_SCAN_WINDOW_BYTES as usize)},
        "isSnapshotUpdate": false
    });
    let final_chunk = serde_json::json!({
        "type": "assistant", "sessionId": "u", "timestamp": "2026-12-14T07:00:02Z",
        "message": {"id": "m1", "role": "assistant",
            "content": [{"type": "text", "text": "done"}],
            "usage": {"input_tokens": 100, "output_tokens": 20}}
    });
    let huge = serde_json::json!({
        "type": "assistant", "sessionId": "u", "timestamp": "2026-12-14T07:00:03Z",
        "message": {"id": "m_huge", "role": "assistant",
            "content": [{"type": "text", "text": "x".repeat(MAX_LIST_SCAN_FILE_BYTES as usize + 1024)}],
            "usage": {"input_tokens": 999, "output_tokens": 999}}
    });
    let pad = padding_lines(MAX_LIST_SCAN_WINDOW_BYTES as usize);
    let tail_answer = serde_json::json!({
        "type": "assistant", "sessionId": "u", "timestamp": "2026-12-14T07:00:04Z",
        "message": {"id": "m_tail", "role": "assistant",
            "content": [{"type": "text", "text": "tail"}],
            "usage": {"input_tokens": 7, "output_tokens": 3}}
    });
    let body = format!(
        "{prompt}\n{head_chunk}\n{middle_pad}\n{final_chunk}\n{huge}\n{pad}{tail_answer}\n"
    );
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("u.jsonl"), body).unwrap();

    let store = NativeStore::CodeAgentCli {
        root: root.path().to_path_buf(),
    };
    let read = store.list_sessions().unwrap();
    assert_eq!(read.sessions.len(), 1);
    let session = &read.sessions[0];
    assert!(session.stats_truncated);
    // m1's provisional head value (120) must not leak into the lower-bound total: only the
    // tail's m_tail (7) contributes; m1's true final (100) is in the unread middle.
    assert_eq!(session.usage.input_tokens, 7);
    assert_eq!(session.message_count, 3);

    // The full transcript reads the true final values: m1=100, m_huge=999, m_tail=7.
    let transcript = store.read_transcript("u", 0, 50).unwrap();
    assert_eq!(transcript.transcript.usage.input_tokens, 1106);
}

/// An oversized main transcript keeps truncated=true even when every subagent file is small:
/// the subagent flags OR into the main flag, never overwrite it.
#[test]
fn oversized_codeagent_main_with_small_subagent_stays_truncated() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-dev");
    let subagents = project.join("big").join("subagents");
    fs::create_dir_all(&subagents).unwrap();
    let huge = serde_json::json!({
        "type": "user", "cwd": "C:\\Users\\dev", "sessionId": "big",
        "timestamp": "2026-12-14T15:00:00+08:00", "isUserPrompt": true,
        "message": {"role": "user", "content": "x".repeat(MAX_TRANSCRIPT_FILE_BYTES as usize + 1024)}
    });
    let tail = serde_json::json!({
        "type": "assistant", "sessionId": "big", "timestamp": "2026-12-14T07:00:01Z",
        "message": {"id": "m1", "role": "assistant",
            "content": [{"type": "text", "text": "recent answer"}],
            "usage": {"input_tokens": 7, "output_tokens": 3}}
    });
    let mut body = huge.to_string();
    body.push('\n');
    body.push_str(&tail.to_string());
    body.push('\n');
    fs::write(project.join("big.jsonl"), body).unwrap();
    let sub = serde_json::json!({
        "type": "assistant", "uuid": "sa1", "isSidechain": true, "agentId": "x",
        "timestamp": "2026-12-14T07:00:02Z",
        "message": {"id": "sm1", "role": "assistant",
            "content": [{"type": "text", "text": "small sub"}],
            "usage": {"input_tokens": 2, "output_tokens": 1}}
    });
    fs::write(subagents.join("agent-x.jsonl"), format!("{sub}\n")).unwrap();

    let store = NativeStore::CodeAgentCli {
        root: root.path().to_path_buf(),
    };
    let read = store.read_transcript("big", 0, 50).unwrap();
    assert!(read.transcript.truncated);
    assert_eq!(read.transcript.entries.len(), 2);
    assert_eq!(read.transcript.usage.input_tokens, 9);
}

/// An oversized CodeAgentCLI subagent transcript reads only its own tail window: the main file
/// and a smaller sibling subagent are never dropped (root ADR D6 per-file caps).
#[test]
fn oversized_codeagent_subagent_reads_its_own_tail_window_without_dropping_siblings() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-dev");
    let subagents = project.join("s1").join("subagents");
    fs::create_dir_all(&subagents).unwrap();
    let prompt = serde_json::json!({
        "type": "user", "cwd": "C:\\Users\\dev", "sessionId": "s1",
        "timestamp": "2026-12-14T15:00:00+08:00", "isUserPrompt": true,
        "message": {"role": "user", "content": "hello"}
    });
    let main_answer = serde_json::json!({
        "type": "assistant", "sessionId": "s1", "timestamp": "2026-12-14T07:00:01Z",
        "message": {"id": "m1", "role": "assistant",
            "content": [{"type": "text", "text": "main answer"}],
            "usage": {"input_tokens": 7, "output_tokens": 3}}
    });
    fs::write(
        project.join("s1.jsonl"),
        format!("{prompt}\n{main_answer}\n"),
    )
    .unwrap();
    let huge = serde_json::json!({
        "type": "user", "cwd": "C:\\Users\\dev", "sessionId": "s1",
        "timestamp": "2026-12-14T15:00:02+08:00", "isUserPrompt": true,
        "message": {"role": "user", "content": "x".repeat(MAX_TRANSCRIPT_FILE_BYTES as usize + 1024)}
    });
    let big_tail = serde_json::json!({
        "type": "assistant", "uuid": "ba1", "isSidechain": true, "agentId": "big",
        "timestamp": "2026-12-14T07:00:03Z",
        "message": {"id": "bm1", "role": "assistant",
            "content": [{"type": "text", "text": "big tail"}],
            "usage": {"input_tokens": 5, "output_tokens": 2}}
    });
    fs::write(
        subagents.join("agent-big.jsonl"),
        format!("{huge}\n{big_tail}\n"),
    )
    .unwrap();
    let small = serde_json::json!({
        "type": "assistant", "uuid": "sa1", "isSidechain": true, "agentId": "small",
        "timestamp": "2026-12-14T07:00:02Z",
        "message": {"id": "sm1", "role": "assistant",
            "content": [{"type": "text", "text": "small sub"}],
            "usage": {"input_tokens": 2, "output_tokens": 1}}
    });
    fs::write(subagents.join("agent-small.jsonl"), format!("{small}\n")).unwrap();

    let store = NativeStore::CodeAgentCli {
        root: root.path().to_path_buf(),
    };
    let read = store.read_transcript("s1", 0, 50).unwrap();
    assert!(read.transcript.truncated);
    // main prompt + main answer + small sub + big sub's tail record.
    assert_eq!(read.transcript.entries.len(), 4);
    assert_eq!(read.transcript.usage.input_tokens, 14);
    assert!(read.transcript.entries.iter().any(|e| {
        e.parts.iter().any(
            |p| matches!(p, ora_session_store::NativePart::Text { text } if text == "big tail"),
        )
    }));
}

/// A windowed Claude file charges the full per-file budget including the tail window's
/// discarded starting fragment, so a total budget of exactly one file budget excludes an older
/// small file and undercharging the fragment cannot admit it.
#[test]
fn windowed_claude_charges_the_tail_fragment_into_the_total_budget() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-tmp-proj");
    fs::create_dir_all(&project).unwrap();
    write_claude_session(&project, "small", 0);
    let small_path = project.join("small.jsonl");
    let small_len = fs::metadata(&small_path).unwrap().len();
    std::fs::File::options()
        .write(true)
        .open(&small_path)
        .unwrap()
        .set_times(
            std::fs::FileTimes::new()
                .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(120)),
        )
        .unwrap();
    let head = serde_json::json!({
        "type": "user", "cwd": "/tmp/proj", "sessionId": "w",
        "timestamp": "2026-01-01T00:00:00Z",
        "message": {"role": "user", "content": "hello"}
    });
    let huge = serde_json::json!({
        "type": "assistant", "sessionId": "w",
        "timestamp": "2026-01-01T00:00:01Z",
        "message": {"id": "m_huge", "model": "m",
            "content": [{"type": "text", "text": "x".repeat(MAX_LIST_SCAN_FILE_BYTES as usize + 1024)}],
            "usage": {"input_tokens": 999, "output_tokens": 999}}
    });
    let tail = serde_json::json!({
        "type": "assistant", "sessionId": "w",
        "timestamp": "2026-01-01T00:00:03Z",
        "message": {"id": "m_tail", "model": "m", "content": [{"type": "text", "text": "done"}],
            "usage": {"input_tokens": 7, "output_tokens": 2}}
    });
    let body = format!("{head}\n{huge}\n{tail}\n");
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("w.jsonl"), body).unwrap();

    let read =
        ora_session_store::claude_list_sessions_with_budget(root.path(), MAX_LIST_SCAN_FILE_BYTES)
            .unwrap();
    assert!(read.truncated);
    assert_eq!(read.sessions.len(), 1);
    assert_eq!(read.sessions[0].native_session_id, "w");
    assert!(read.sessions[0].stats_truncated);

    let almost = ora_session_store::claude_list_sessions_with_budget(
        root.path(),
        MAX_LIST_SCAN_FILE_BYTES + small_len - 1,
    )
    .unwrap();
    assert!(almost.truncated);
    assert_eq!(almost.sessions.len(), 1);

    let both = ora_session_store::claude_list_sessions_with_budget(
        root.path(),
        MAX_LIST_SCAN_FILE_BYTES + small_len,
    )
    .unwrap();
    assert!(!both.truncated);
    assert_eq!(both.sessions.len(), 2);
}

/// A windowed Pi file charges the full per-file budget including the tail window's discarded
/// starting fragment, matching Claude and CodeAgentCLI budget accounting.
#[test]
fn windowed_pi_charges_the_tail_fragment_into_the_total_budget() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("--C--repo--");
    fs::create_dir_all(&project).unwrap();
    let small_id = "small";
    fs::write(
        project.join(format!("2026-01-01T00-00-00-000Z_{small_id}.jsonl")),
        concat!(
            r#"{"type":"session","version":3,"id":"small","timestamp":"2026-01-01T00:00:00Z","cwd":"C:\repo"}"#,
            "\n",
            r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-01-01T00:00:01Z","message":{"role":"user","content":[{"type":"text","text":"hi"}]}}"#,
            "\n",
        ),
    )
    .unwrap();
    let small_path = project.join(format!("2026-01-01T00-00-00-000Z_{small_id}.jsonl"));
    let small_len = fs::metadata(&small_path).unwrap().len();
    std::fs::File::options()
        .write(true)
        .open(&small_path)
        .unwrap()
        .set_times(
            std::fs::FileTimes::new()
                .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(120)),
        )
        .unwrap();
    let header = serde_json::json!({
        "type": "session", "version": 3, "id": "w",
        "timestamp": "2026-01-01T00:00:00Z", "cwd": "C:\\repo"
    });
    let huge = serde_json::json!({
        "type": "message", "id": "m_huge", "parentId": "m_head",
        "timestamp": "2026-01-01T00:00:01Z",
        "message": {"role": "assistant", "model": "m",
            "content": [{"type": "text", "text": "x".repeat(MAX_LIST_SCAN_FILE_BYTES as usize + 1024)}]}
    });
    let tail = serde_json::json!({
        "type": "message", "id": "m_tail", "parentId": "m_huge",
        "timestamp": "2026-01-01T00:00:03Z",
        "message": {"role": "assistant", "model": "m",
            "content": [{"type": "text", "text": "done"}],
            "usage": {"input": 7, "output": 2}}
    });
    let body = format!("{header}\n{huge}\n{tail}\n");
    assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
    fs::write(project.join("2026-01-01T00-00-00-000Z_w.jsonl"), body).unwrap();

    let read =
        ora_session_store::pi_list_sessions_with_budget(root.path(), MAX_LIST_SCAN_FILE_BYTES)
            .unwrap();
    assert!(read.truncated);
    assert_eq!(read.sessions.len(), 1);
    assert_eq!(read.sessions[0].native_session_id, "w");
    assert!(read.sessions[0].stats_truncated);

    let almost = ora_session_store::pi_list_sessions_with_budget(
        root.path(),
        MAX_LIST_SCAN_FILE_BYTES + small_len - 1,
    )
    .unwrap();
    assert!(almost.truncated);
    assert_eq!(almost.sessions.len(), 1);

    let both = ora_session_store::pi_list_sessions_with_budget(
        root.path(),
        MAX_LIST_SCAN_FILE_BYTES + small_len,
    )
    .unwrap();
    assert!(!both.truncated);
    assert_eq!(both.sessions.len(), 2);
}
