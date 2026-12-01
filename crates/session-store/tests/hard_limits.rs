//! Hard-limit regression for the native session readers (root ADR D6).
//!
//! Each case builds a store that exceeds one declared limit and asserts the declared
//! degradation: list truncation keeps the newest rows, oversized JSONL transcripts read only
//! their tail window, and an oversized SQLite snapshot is refused without touching the store.

use std::fs;
use std::path::Path;

use ora_session_store::{
    MAX_LIST_SESSIONS, MAX_SNAPSHOT_BYTES, MAX_TRANSCRIPT_FILE_BYTES, NativeSessionStore,
    NativeStore, SessionStoreError,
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
