//! Core "never writes" guarantee for every native session store reader.
//!
//! Asserts that listing, single-session lookup, and transcript reads leave the original store
//! directory's file set and every file's byte-for-byte contents completely unchanged, including
//! sibling credential sentinel files, across OpenCode's private WAL snapshot path and its
//! `immutable=1` (no-WAL) path as well as Claude Code and Pi Agent JSONL stores.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use ora_session_store::{NativeSessionStore, NativeStore, resolve_stores};
use pretty_assertions::assert_eq;
use rusqlite::Connection;

const T0: i64 = 1_767_225_600_000;

/// Captures every file relative to `root` and its exact byte contents so any created sidecar,
/// removed file, or mutated byte fails the assertion.
fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    collect_tree(root, root, &mut files);
    files
}

fn collect_tree(base: &Path, current: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
    let mut entries: Vec<PathBuf> = fs::read_dir(current)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.file_type().is_dir() {
            collect_tree(base, &path, out);
        } else {
            let rel = path.strip_prefix(base).unwrap().to_path_buf();
            out.insert(rel, fs::read(&path).unwrap());
        }
    }
}

/// Populates a minimal OpenCode 2.x schema and one parent session.
fn seed_opencode_v2(path: &Path) {
    Connection::open(path)
        .unwrap()
        .execute_batch(&format!(
            "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT,
                title TEXT, time_created INTEGER, time_updated INTEGER, tokens_input INTEGER,
                tokens_output INTEGER, tokens_reasoning INTEGER, tokens_cache_read INTEGER,
                tokens_cache_write INTEGER, cost REAL, model TEXT);
             CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT,
                seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT);
             INSERT INTO session_v2 VALUES ('ses_base', NULL, '/repo', 'Base', {T0}, {T0},
                10, 5, 0, 0, 0, NULL, NULL);
             INSERT INTO session_message VALUES ('m1', 'ses_base', 'user', 0, {T0}, {T0},
                '{{\"text\":\"hello\"}}');"
        ))
        .unwrap();
}

/// Both OpenCode's WAL snapshot path and its `immutable=1` no-WAL path leave the original store
/// directory's file set and every byte (including a sibling credential sentinel) untouched.
#[test]
fn opencode_never_writes_on_wal_snapshot_or_immutable_paths() {
    // 1. WAL snapshot path: create a real WAL-mode DB + live uncheckpointed row in staging,
    //    then copy only `opencode.db` and `opencode.db-wal` (no `-shm`) into the store dir.
    let staging = tempfile::tempdir().unwrap();
    let staged_db = staging.path().join("opencode.db");
    seed_opencode_v2(&staged_db);
    let writer = Connection::open(&staged_db).unwrap();
    writer
        .pragma_update(/*schema_name*/ None, "journal_mode", "WAL")
        .unwrap();
    writer
        .execute_batch(&format!(
            "PRAGMA wal_checkpoint(TRUNCATE);
             INSERT INTO session_v2 VALUES ('ses_wal', NULL, '/repo', 'WAL row', {T0}, {T0},
                0, 0, 0, 0, 0, NULL, NULL);
             INSERT INTO session_message VALUES ('m2', 'ses_wal', 'user', 0, {T0}, {T0},
                '{{\"text\":\"from wal\"}}');"
        ))
        .unwrap();

    let wal_root = tempfile::tempdir().unwrap();
    let wal_db = wal_root.path().join("opencode.db");
    fs::copy(&staged_db, &wal_db).unwrap();
    fs::copy(
        staging.path().join("opencode.db-wal"),
        wal_root.path().join("opencode.db-wal"),
    )
    .unwrap();
    fs::write(
        wal_root.path().join(".credentials.json"),
        b"{\"token\":\"do-not-touch\"}",
    )
    .unwrap();
    drop(writer);

    let wal_before = snapshot_tree(wal_root.path());
    let wal_store = NativeStore::OpenCode { database: wal_db };
    let listed = wal_store.list_sessions().unwrap();
    assert_eq!(listed.sessions.len(), 2);
    assert!(wal_store.session_summary("ses_wal").unwrap().is_some());
    let transcript = wal_store.read_transcript("ses_wal", 0, 50).unwrap();
    assert_eq!(transcript.transcript.entries.len(), 1);
    assert_eq!(snapshot_tree(wal_root.path()), wal_before);

    // 2. `immutable=1` (no-WAL) path: plain rollback-journal DB without any WAL sidecar.
    let imm_root = tempfile::tempdir().unwrap();
    let imm_db = imm_root.path().join("opencode.db");
    seed_opencode_v2(&imm_db);
    fs::write(
        imm_root.path().join(".credentials.json"),
        b"{\"token\":\"do-not-touch\"}",
    )
    .unwrap();

    let imm_before = snapshot_tree(imm_root.path());
    let imm_store = NativeStore::OpenCode { database: imm_db };
    let listed = imm_store.list_sessions().unwrap();
    assert_eq!(listed.sessions.len(), 1);
    assert!(imm_store.session_summary("ses_base").unwrap().is_some());
    let transcript = imm_store.read_transcript("ses_base", 0, 50).unwrap();
    assert_eq!(transcript.transcript.entries.len(), 1);
    assert_eq!(snapshot_tree(imm_root.path()), imm_before);
}

/// Claude Code and Pi Agent stores (including sibling credential sentinel files) stay
/// byte-for-byte unchanged across store discovery, listing, lookup, and transcript reads.
#[test]
fn claude_and_pi_never_write_or_touch_credential_sentinels() {
    let root = tempfile::tempdir().unwrap();
    let claude_cfg = root.path().join("claude");
    let claude_proj = claude_cfg.join("projects").join("-repo");
    fs::create_dir_all(claude_proj.join("s1").join("subagents")).unwrap();
    fs::write(
        claude_cfg.join(".credentials.json"),
        b"{\"claudeAiOauth\":\"secret\"}",
    )
    .unwrap();
    fs::write(
        claude_proj.join("s1.jsonl"),
        concat!(
            r#"{"type":"user","cwd":"/repo","timestamp":"2026-01-01T00:00:00Z","message":{"content":"hi"}}"#,
            "\n"
        ),
    )
    .unwrap();
    fs::write(
        claude_proj
            .join("s1")
            .join("subagents")
            .join("agent-a1.jsonl"),
        concat!(
            r#"{"type":"assistant","timestamp":"2026-01-01T00:00:01Z","message":{"content":"sub"}}"#,
            "\n"
        ),
    )
    .unwrap();

    let pi_agent = root.path().join("pi-agent");
    let pi_sessions = pi_agent.join("sessions");
    let pi_proj = pi_sessions.join("--repo--");
    fs::create_dir_all(&pi_proj).unwrap();
    fs::write(pi_agent.join("auth.json"), b"{\"apiKey\":\"secret\"}").unwrap();
    fs::write(
        pi_proj.join("2026-01-01T00-00-00Z_p1.jsonl"),
        concat!(
            r#"{"type":"session","version":3,"id":"p1","timestamp":"2026-01-01T00:00:00Z","cwd":"/repo"}"#,
            "\n",
            r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-01-01T00:00:01Z","message":{"role":"user","content":"hello"}}"#,
            "\n"
        ),
    )
    .unwrap();

    let before = snapshot_tree(root.path());
    let stores = resolve_stores(&|name| match name {
        "CLAUDE_CONFIG_DIR" => Some(claude_cfg.as_os_str().to_os_string()),
        "PI_CODING_AGENT_DIR" => Some(pi_agent.as_os_str().to_os_string()),
        _ => None,
    });
    assert_eq!(stores.len(), 2);
    for store in &stores {
        let listed = store.list_sessions().unwrap();
        assert_eq!(listed.sessions.len(), 1);
        let id = &listed.sessions[0].native_session_id;
        assert!(store.session_summary(id).unwrap().is_some());
        let transcript = store.read_transcript(id, 0, 50).unwrap();
        assert!(!transcript.transcript.entries.is_empty());
    }
    assert_eq!(snapshot_tree(root.path()), before);
}

/// The CodeAgentCLI store (including credential sentinels, top-level history, project memory
/// dirs, and spilled tool outputs) stays byte-for-byte unchanged across discovery, listing,
/// single-session lookup, and transcript reads.
#[test]
fn codeagent_never_writes_or_touches_credential_sentinels() {
    let root = tempfile::tempdir().unwrap();
    let cac = root.path().join("cac");
    let project = cac.join("projects").join("C--repo");
    fs::create_dir_all(project.join("s1").join("subagents")).unwrap();
    fs::create_dir_all(project.join("s1").join("tool-results")).unwrap();
    fs::create_dir_all(project.join("memory")).unwrap();
    fs::write(
        cac.join(".credentials.json"),
        b"{\"xAuthToken\":\"secret\"}",
    )
    .unwrap();
    fs::write(cac.join("history.jsonl"), b"{\"prompt\":\"secret\"}\n").unwrap();
    fs::write(
        project.join("s1").join("tool-results").join("spill.txt"),
        b"full output",
    )
    .unwrap();
    fs::write(
        project.join("s1.jsonl"),
        concat!(
            r#"{"type":"user","uuid":"u1","cwd":"C:\\repo","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hi"}}"#,
            "\n",
            r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","_cac_modelId":"m","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"hello"}],"usage":{"input_tokens":0,"output_tokens":0}}}"#,
            "\n",
            r#"{"type":"assistant","uuid":"a2","timestamp":"2026-12-14T07:00:02Z","_cac_modelId":"m","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"done"}],"usage":{"input_tokens":10,"output_tokens":3}}}"#,
            "\n"
        ),
    )
    .unwrap();
    fs::write(
        project.join("s1").join("subagents").join("agent-a1.jsonl"),
        concat!(
            r#"{"type":"assistant","uuid":"sa1","isSidechain":true,"agentId":"a1","timestamp":"2026-12-14T07:00:03Z","message":{"id":"sm1","role":"assistant","content":[{"type":"text","text":"sub"}],"usage":{"input_tokens":2,"output_tokens":1}}}"#,
            "\n"
        ),
    )
    .unwrap();
    fs::write(
        project
            .join("s1")
            .join("subagents")
            .join("agent-a1.meta.json"),
        b"{\"status\":\"completed\"}",
    )
    .unwrap();

    let before = snapshot_tree(root.path());
    let stores = resolve_stores(&|name| match name {
        "CODEAGENT3_CONFIG_DIR" => Some(cac.as_os_str().to_os_string()),
        _ => None,
    });
    assert_eq!(stores.len(), 1);
    let store = &stores[0];
    let listed = store.list_sessions().unwrap();
    assert_eq!(listed.sessions.len(), 1);
    // List usage is the main file's last-chunk total; the subagent joins in the transcript.
    assert_eq!(listed.sessions[0].usage.input_tokens, 10);
    let id = &listed.sessions[0].native_session_id;
    assert!(store.session_summary(id).unwrap().is_some());
    let transcript = store.read_transcript(id, 0, 50).unwrap();
    assert_eq!(transcript.transcript.entries.len(), 3);
    assert_eq!(transcript.transcript.usage.input_tokens, 12);
    assert_eq!(snapshot_tree(root.path()), before);
}

/// Credential sentinels cannot be read during store discovery, listing, lookup, or transcript
/// reads: making every store's sentinel unreadable (deny-share handle on Windows, mode 000 on
/// Unix) still leaves all four queries successful and the store bytes unchanged, so a reader
/// that opened a credential file and propagated the failure would be observed immediately.
///
/// Observation boundary: a reader that opened the sentinel and silently ignored the read error
/// would not be caught by this probe; the before/after byte snapshot still catches any mutation.
#[test]
fn credential_sentinels_are_not_read_during_queries() {
    let root = tempfile::tempdir().unwrap();
    let claude_cfg = root.path().join("claude");
    let claude_proj = claude_cfg.join("projects").join("-repo");
    fs::create_dir_all(&claude_proj).unwrap();
    let claude_sentinel = claude_cfg.join(".credentials.json");
    fs::write(&claude_sentinel, b"{\"claudeAiOauth\":\"secret\"}").unwrap();
    fs::write(
        claude_proj.join("s1.jsonl"),
        concat!(
            r#"{"type":"user","cwd":"/repo","timestamp":"2026-01-01T00:00:00Z","message":{"content":"hi"}}"#,
            "\n"
        ),
    )
    .unwrap();

    let opencode_dir = root.path().join("data").join("opencode");
    fs::create_dir_all(&opencode_dir).unwrap();
    let opencode_sentinel = opencode_dir.join(".credentials.json");
    fs::write(&opencode_sentinel, b"{\"token\":\"secret\"}").unwrap();
    seed_opencode_v2(&opencode_dir.join("opencode.db"));

    let pi_agent = root.path().join("pi-agent");
    let pi_proj = pi_agent.join("sessions").join("--repo--");
    fs::create_dir_all(&pi_proj).unwrap();
    let pi_sentinel = pi_agent.join("auth.json");
    fs::write(&pi_sentinel, b"{\"apiKey\":\"secret\"}").unwrap();
    fs::write(
        pi_proj.join("2026-01-01T00-00-00Z_p1.jsonl"),
        concat!(
            r#"{"type":"session","version":3,"id":"p1","timestamp":"2026-01-01T00:00:00Z","cwd":"/repo"}"#,
            "\n",
            r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-01-01T00:00:01Z","message":{"role":"user","content":"hello"}}"#,
            "\n"
        ),
    )
    .unwrap();

    let cac = root.path().join("cac");
    let cac_project = cac.join("projects").join("C--repo");
    fs::create_dir_all(&cac_project).unwrap();
    let codeagent_sentinel = cac.join(".credentials.json");
    fs::write(&codeagent_sentinel, b"{\"xAuthToken\":\"secret\"}").unwrap();
    fs::write(cac.join("history.jsonl"), b"{\"prompt\":\"secret\"}\n").unwrap();
    fs::write(
        cac_project.join("ca1.jsonl"),
        concat!(
            r#"{"type":"user","uuid":"u1","cwd":"C:\\repo","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hi"}}"#,
            "\n"
        ),
    )
    .unwrap();

    let before = snapshot_tree(root.path());
    let sentinels = [
        claude_sentinel.clone(),
        opencode_sentinel.clone(),
        pi_sentinel.clone(),
        codeagent_sentinel.clone(),
    ];

    #[cfg(windows)]
    let _locks = {
        use std::os::windows::fs::OpenOptionsExt;
        let locks = sentinels
            .iter()
            .map(|sentinel| {
                fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .share_mode(0)
                    .open(sentinel)
                    .unwrap()
            })
            .collect::<Vec<_>>();
        for sentinel in &sentinels {
            assert!(
                fs::read(sentinel).is_err(),
                "the sentinel must deny reads while locked"
            );
        }
        locks
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for sentinel in &sentinels {
            fs::set_permissions(sentinel, fs::Permissions::from_mode(0o000)).unwrap();
        }
        if fs::read(&claude_sentinel).is_ok() {
            // A privileged host (root) bypasses file permissions; skip the unreadable probe.
            for sentinel in &sentinels {
                fs::set_permissions(sentinel, fs::Permissions::from_mode(0o644)).unwrap();
            }
            return;
        }
    }

    let stores = resolve_stores(&|name| match name {
        "CLAUDE_CONFIG_DIR" => Some(claude_cfg.as_os_str().to_os_string()),
        "XDG_DATA_HOME" => Some(root.path().join("data").as_os_str().to_os_string()),
        "PI_CODING_AGENT_DIR" => Some(pi_agent.as_os_str().to_os_string()),
        "CODEAGENT3_CONFIG_DIR" => Some(cac.as_os_str().to_os_string()),
        _ => None,
    });
    assert_eq!(stores.len(), 4);
    for store in &stores {
        let listed = store.list_sessions().unwrap();
        assert_eq!(listed.sessions.len(), 1);
        let id = &listed.sessions[0].native_session_id;
        assert!(store.session_summary(id).unwrap().is_some());
        assert!(
            !store
                .read_transcript(id, 0, 50)
                .unwrap()
                .transcript
                .entries
                .is_empty()
        );
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for sentinel in &sentinels {
            fs::set_permissions(sentinel, fs::Permissions::from_mode(0o644)).unwrap();
        }
    }
    #[cfg(windows)]
    drop(_locks);
    assert_eq!(snapshot_tree(root.path()), before);
}
