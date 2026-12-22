use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, SystemTime};

use pretty_assertions::assert_eq;

use super::{NativeSessionClock, NativeSessionReader, NativeSessionReaderConfig};
use crate::transcript_budget::TranscriptLimits;
use crate::transcript_cache::TranscriptCachePolicy;
use crate::{
    HARNESS_CLAUDE_CODE, NativePart, NativeSessionStore, NativeStore, SessionStoreError,
    SnapshotCachePolicy,
};

#[derive(Debug)]
struct FakeClock {
    now: Mutex<Duration>,
}

impl FakeClock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            now: Mutex::new(Duration::ZERO),
        })
    }

    fn advance(&self, duration: Duration) {
        let mut now = self.now.lock().unwrap();
        *now += duration;
    }
}

impl NativeSessionClock for FakeClock {
    fn elapsed(&self) -> Duration {
        *self.now.lock().unwrap()
    }
}

fn test_reader_config(
    root: &Path,
    clock: Arc<FakeClock>,
    limits: TranscriptLimits,
    cache_policy: TranscriptCachePolicy,
) -> NativeSessionReaderConfig {
    let mut config = NativeSessionReaderConfig::production();
    config.transcript_limits = limits;
    config.transcript_cache = cache_policy;
    config.snapshot_cache = SnapshotCachePolicy::PRODUCTION;
    config.snapshot_root = Some(root.join("native-session-snapshots"));
    config.clock = clock;
    config.sweep_interval = None;
    config.parse_observer = None;
    config
}

fn write_file(path: &Path, lines: &[&str]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut body = lines.join("\n");
    body.push('\n');
    fs::write(path, body).unwrap();
}

fn claude_user_line(content: &str) -> String {
    serde_json::json!({
        "type": "user", "cwd": "/repo", "timestamp": "2026-01-01T00:00:00Z",
        "message": {"role": "user", "content": content}
    })
    .to_string()
}

fn claude_assistant_line(content: &str) -> String {
    serde_json::json!({
        "type": "assistant", "timestamp": "2026-01-01T00:00:01Z",
        "message": {"id": format!("m-{content}"), "model": "m",
            "content": [{"type": "text", "text": content}]}
    })
    .to_string()
}

fn claude_min_user(content: &str) -> String {
    serde_json::json!({"type": "user", "message": {"role": "user", "content": content}}).to_string()
}

fn claude_min_assistant(content: &str) -> String {
    serde_json::json!({
        "type": "assistant",
        "message": {"content": [{"type": "text", "text": content}]}
    })
    .to_string()
}

fn codeagent_user_line(content: &str) -> String {
    serde_json::json!({
        "type": "user", "uuid": "u", "cwd": "C:\\repo",
        "timestamp": "2026-12-14T15:00:00+08:00", "isUserPrompt": true,
        "message": {"role": "user", "content": content}
    })
    .to_string()
}

fn codeagent_assistant_line(content: &str) -> String {
    serde_json::json!({
        "type": "assistant", "uuid": format!("a-{content}"), "isSidechain": true,
        "agentId": "x", "timestamp": "2026-12-14T07:00:01Z",
        "message": {"id": format!("m-{content}"), "role": "assistant",
            "content": [{"type": "text", "text": content}],
            "usage": {"input_tokens": 2, "output_tokens": 1}}
    })
    .to_string()
}

fn texts(read: &crate::TranscriptRead) -> Vec<String> {
    read.transcript
        .entries
        .iter()
        .flat_map(|entry| entry.parts.iter())
        .filter_map(|part| match part {
            NativePart::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// Creates a Claude fixture with a main file and given subagent files (name, lines).
fn claude_fixture(
    root: &Path,
    id: &str,
    main_lines: &[String],
    subagents: &[(&str, &[String])],
) -> (NativeStore, PathBuf) {
    let project = root
        .join("stores")
        .join("claude")
        .join("projects")
        .join("-repo");
    let main = project.join(format!("{id}.jsonl"));
    let main_refs = main_lines.iter().map(String::as_str).collect::<Vec<_>>();
    write_file(&main, &main_refs);
    for (name, lines) in subagents {
        let path = project
            .join(id)
            .join("subagents")
            .join(format!("{name}.jsonl"));
        let refs = lines.iter().map(String::as_str).collect::<Vec<_>>();
        write_file(&path, &refs);
    }
    (
        NativeStore::Claude {
            root: root.join("stores").join("claude").join("projects"),
        },
        main,
    )
}

/// Creates a CodeAgentCLI fixture with one main file and given subagent files.
fn codeagent_fixture(
    root: &Path,
    id: &str,
    main_lines: &[String],
    subagents: &[(&str, &[String])],
) -> (NativeStore, PathBuf) {
    let project = root
        .join("stores")
        .join("cac")
        .join("projects")
        .join("C--repo");
    let main = project.join(format!("{id}.jsonl"));
    let refs = main_lines.iter().map(String::as_str).collect::<Vec<_>>();
    write_file(&main, &refs);
    for (name, lines) in subagents {
        let path = project
            .join(id)
            .join("subagents")
            .join(format!("{name}.jsonl"));
        let refs = lines.iter().map(String::as_str).collect::<Vec<_>>();
        write_file(&path, &refs);
    }
    (
        NativeStore::CodeAgentCli {
            root: root.join("stores").join("cac").join("projects"),
        },
        main,
    )
}

/// Creates a Pi fixture with one session file.
fn pi_fixture(root: &Path, id: &str, lines: &[String]) -> (NativeStore, PathBuf) {
    let project = root.join("stores").join("pi").join("--repo--");
    let path = project.join(format!("2026-01-01T00-00-00-000Z_{id}.jsonl"));
    let refs = lines.iter().map(String::as_str).collect::<Vec<_>>();
    write_file(&path, &refs);
    (
        NativeStore::Pi {
            root: root.join("stores").join("pi"),
        },
        path,
    )
}

fn pi_lines(message: &str) -> Vec<String> {
    vec![
        serde_json::json!({
            "type": "session", "version": 3, "id": "p1",
            "timestamp": "2026-01-01T00:00:00Z", "cwd": "/repo"
        })
        .to_string(),
        serde_json::json!({
            "type": "message", "id": "u1", "parentId": null,
            "timestamp": "2026-01-01T00:00:01Z",
            "message": {"role": "user", "content": message}
        })
        .to_string(),
    ]
}

/// Cache hits return exactly what an uncached parse returns across all three JSONL harnesses,
/// including CodeAgentCLI sidecar labels read freshly on every response.
#[test]
fn cache_hits_match_uncached_reads_for_all_three_jsonl_harnesses() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let cache_policy = TranscriptCachePolicy {
        max_bytes: 1024 * 1024,
        ..TranscriptCachePolicy::PRODUCTION
    };

    let (claude_store, _) = claude_fixture(
        root.path(),
        "c1",
        &[claude_user_line("q"), claude_assistant_line("a")],
        &[("agent-x", &[claude_assistant_line("sub")])],
    );
    let (codeagent_store, _) = codeagent_fixture(
        root.path(),
        "ca1",
        &[codeagent_user_line("q"), codeagent_assistant_line("a")],
        &[("agent-x", &[codeagent_assistant_line("sub")])],
    );
    let (pi_store, _) = pi_fixture(root.path(), "p1", &pi_lines("hello"));

    let parses = Arc::new(AtomicUsize::new(0));
    let parse_counter = Arc::clone(&parses);
    let mut config = test_reader_config(
        root.path(),
        Arc::clone(&clock),
        TranscriptLimits::PRODUCTION,
        cache_policy,
    );
    config.parse_observer = Some(Arc::new(move |_| {
        parse_counter.fetch_add(1, Ordering::SeqCst);
    }));
    let reader = NativeSessionReader::with_config(config);
    for store in [&claude_store, &codeagent_store, &pi_store] {
        let id = match store {
            NativeStore::Claude { .. } => "c1",
            NativeStore::CodeAgentCli { .. } => "ca1",
            NativeStore::Pi { .. } => "p1",
            _ => unreachable!(),
        };
        let uncached = store.read_transcript(id, 0, 50).unwrap();
        let cold = reader.read_transcript(store, id, 0, 50).unwrap();
        assert_eq!(cold.transcript, uncached.transcript);
        assert_eq!(cold.generation, uncached.generation);
        assert_eq!(cold.has_more, uncached.has_more);
        assert_eq!(cold.next_offset, uncached.next_offset);
        let cached = reader.read_transcript(store, id, 0, 50).unwrap();
        assert_eq!(cached.transcript, uncached.transcript);
        assert_eq!(cached.generation, uncached.generation);
    }

    // CodeAgentCLI sidecar labels are re-read on every response and are never cached.
    assert_eq!(
        parses.load(Ordering::SeqCst),
        3,
        "one parse per harness before the hit"
    );
    let codeagent_subagents = root
        .path()
        .join("stores/cac/projects/C--repo/ca1/subagents");
    let meta = codeagent_subagents.join("agent-x.meta.json");
    fs::write(&meta, r#"{"description":"First label"}"#).unwrap();
    let first = reader
        .read_transcript(&codeagent_store, "ca1", 0, 50)
        .unwrap();
    assert_eq!(
        first
            .transcript
            .entries
            .last()
            .unwrap()
            .subagent_label
            .as_deref(),
        Some("First label")
    );
    assert_eq!(
        parses.load(Ordering::SeqCst),
        3,
        "sidecar change must not force reparse"
    );
    fs::write(&meta, r#"{"description":"Second label"}"#).unwrap();
    let changed = reader
        .read_transcript(&codeagent_store, "ca1", 0, 50)
        .unwrap();
    assert_eq!(
        changed
            .transcript
            .entries
            .last()
            .unwrap()
            .subagent_label
            .as_deref(),
        Some("Second label")
    );
    assert_eq!(
        parses.load(Ordering::SeqCst),
        3,
        "cached hit with new sidecar label"
    );
    let uncached_changed = codeagent_store.read_transcript("ca1", 0, 50).unwrap();
    assert_eq!(changed.transcript, uncached_changed.transcript);
    fs::remove_file(&meta).unwrap();
    let removed = reader
        .read_transcript(&codeagent_store, "ca1", 0, 50)
        .unwrap();
    assert_eq!(
        removed
            .transcript
            .entries
            .last()
            .unwrap()
            .subagent_label
            .as_deref(),
        Some("agent-x")
    );
    assert_eq!(
        parses.load(Ordering::SeqCst),
        3,
        "deleted sidecar falls back without reparse"
    );
    let uncached_removed = codeagent_store.read_transcript("ca1", 0, 50).unwrap();
    assert_eq!(removed.transcript, uncached_removed.transcript);
}

/// Exact byte accounting: a file's whole source length (bad lines and in-flight tails included)
/// is charged, while budget-dropped older subagents cost zero bytes.
#[test]
fn cache_charge_counts_every_read_byte_and_zeroes_dropped_subagents() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let project = root.path().join("stores/claude/projects/-repo");
    let main = project.join("s1.jsonl");
    fs::create_dir_all(&project).unwrap();
    // Main contains one valid line plus malformed bytes and an in-flight tail; every byte counts.
    let mut main_bytes = claude_min_user("m").into_bytes();
    main_bytes.push(b'\n');
    main_bytes.extend_from_slice(&[0xff, 0xfe]);
    main_bytes.push(b'\n');
    main_bytes.extend_from_slice(b"partial");
    fs::write(&main, &main_bytes).unwrap();
    let main_len = main_bytes.len() as u64;

    let subagents = project.join("s1/subagents");
    fs::create_dir_all(&subagents).unwrap();
    let new_sub = subagents.join("agent-new.jsonl");
    let new_body = format!("{}\n", claude_min_assistant("n"));
    let new_len = new_body.len() as u64;
    fs::write(&new_sub, &new_body).unwrap();
    let old_sub = subagents.join("agent-old.jsonl");
    fs::write(&old_sub, format!("{}\n", claude_min_assistant("old"))).unwrap();
    // Explicit mtimes make agent-new the newer subagent.
    let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    fs::OpenOptions::new()
        .write(true)
        .open(&new_sub)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(base + Duration::from_secs(20)))
        .unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&old_sub)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(base))
        .unwrap();

    // Main charges its whole length; the remaining budget admits the newer subagent whole and
    // reaches zero exactly, dropping the older subagent with zero charge.
    let limits = TranscriptLimits {
        max_file_bytes: 512,
        max_session_bytes: main_len + new_len,
    };
    let reader = NativeSessionReader::with_config(test_reader_config(
        root.path(),
        clock,
        limits,
        TranscriptCachePolicy {
            max_bytes: 1024,
            ..TranscriptCachePolicy::PRODUCTION
        },
    ));
    let store = NativeStore::Claude {
        root: root.path().join("stores/claude/projects"),
    };
    let read = reader.read_transcript(&store, "s1", 0, 50).unwrap();
    assert!(read.transcript.truncated);
    assert_eq!(
        read.transcript
            .entries
            .iter()
            .filter_map(|entry| entry.subagent_of.as_deref())
            .collect::<Vec<_>>(),
        vec!["agent-new"]
    );
    assert_eq!(reader.transcript_cache().total_bytes(), main_len + new_len);
    assert!(!texts(&read).iter().any(|text| text == "old"));
}

/// Builds a single-line Claude session whose file length is exactly `target`.
fn write_exact_claude_session(project: &Path, id: &str, target: usize) -> usize {
    let base = serde_json::json!({
        "type": "user", "cwd": "/repo", "timestamp": "2026-01-01T00:00:00Z",
        "message": {"role": "user", "content": ""}
    })
    .to_string();
    let base_len = base.len() + 1;
    assert!(
        target >= base_len,
        "target {target} below JSON overhead {base_len}"
    );
    let content = "x".repeat(target - base_len);
    let line = serde_json::json!({
        "type": "user", "cwd": "/repo", "timestamp": "2026-01-01T00:00:00Z",
        "message": {"role": "user", "content": content}
    })
    .to_string();
    let body = format!("{line}\n");
    assert_eq!(
        body.len(),
        target,
        "sized fixture must match the requested byte count"
    );
    let path = project.join(format!("{id}.jsonl"));
    fs::create_dir_all(project).unwrap();
    fs::write(&path, body).unwrap();
    target
}

/// Byte cap LRU: inserting past the cap evicts the least recently used entry, exactly filling
/// the cap does not evict, and hit/eviction order drives recency.
#[test]
fn cache_lru_evicts_least_recently_used_and_keeps_exact_cap() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let project = root.path().join("stores/claude/projects/-repo");
    let len = write_exact_claude_session(&project, "a", 200);
    let _ = write_exact_claude_session(&project, "b", len);
    let _ = write_exact_claude_session(&project, "c", len);
    let store = NativeStore::Claude {
        root: root.path().join("stores/claude/projects"),
    };
    let policy = TranscriptCachePolicy {
        max_bytes: (len * 2) as u64,
        ..TranscriptCachePolicy::PRODUCTION
    };
    let reader = NativeSessionReader::with_config(test_reader_config(
        root.path(),
        Arc::clone(&clock),
        TranscriptLimits::PRODUCTION,
        policy,
    ));
    let key_a = super::TranscriptCacheKey {
        harness: HARNESS_CLAUDE_CODE,
        root: root.path().join("stores/claude/projects"),
        native_session_id: "a".to_owned(),
        limits: TranscriptLimits::PRODUCTION,
    };
    let key_b = super::TranscriptCacheKey {
        native_session_id: "b".to_owned(),
        ..key_a.clone()
    };
    let key_c = super::TranscriptCacheKey {
        native_session_id: "c".to_owned(),
        ..key_a.clone()
    };

    reader.read_transcript(&store, "a", 0, 10).unwrap();
    reader.read_transcript(&store, "b", 0, 10).unwrap();
    assert_eq!(reader.transcript_cache().len(), 2);
    assert_eq!(reader.transcript_cache().total_bytes(), (len * 2) as u64);
    assert!(reader.transcript_cache().contains(&key_a));
    assert!(reader.transcript_cache().contains(&key_b));

    // Touch A so B becomes least recently used; inserting C evicts B only.
    clock.advance(Duration::from_secs(1));
    reader.read_transcript(&store, "a", 0, 10).unwrap();
    clock.advance(Duration::from_secs(1));
    reader.read_transcript(&store, "c", 0, 10).unwrap();
    assert_eq!(reader.transcript_cache().len(), 2);
    assert!(reader.transcript_cache().contains(&key_a));
    assert!(reader.transcript_cache().contains(&key_c));
    assert!(!reader.transcript_cache().contains(&key_b));
    assert_eq!(reader.transcript_cache().total_bytes(), (len * 2) as u64);
}

/// Readability is revalidated on every hit: revoking read permission on an included file with
/// unchanged `(path, len, mtime)` removes the entry and returns the uncached read error instead
/// of serving cached content. A dropped (not included) old subagent does not block a hit.
#[test]
fn cache_hit_revalidates_included_file_readability() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let limits = TranscriptLimits {
        max_file_bytes: 100,
        max_session_bytes: 120,
    };
    let (store, _main) = claude_fixture(
        root.path(),
        "r1",
        &[claude_user_line("main")],
        &[
            ("agent-new", &[claude_assistant_line("new")]),
            ("agent-old", &[claude_assistant_line("old")]),
        ],
    );
    let project = root.path().join("stores/claude/projects/-repo");
    let subagents = project.join("r1/subagents");
    let new_sub = subagents.join("agent-new.jsonl");
    let old_sub = subagents.join("agent-old.jsonl");
    // Force the old subagent to be dropped by the session budget.
    let old_body = format!("{}\n", claude_assistant_line("old-old-old-old-old-old-old"));
    fs::write(&old_sub, &old_body).unwrap();
    let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    fs::OpenOptions::new()
        .write(true)
        .open(&new_sub)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(base + Duration::from_secs(10)))
        .unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&old_sub)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(base))
        .unwrap();

    let reader = NativeSessionReader::with_config(test_reader_config(
        root.path(),
        Arc::clone(&clock),
        limits,
        TranscriptCachePolicy {
            max_bytes: 1024,
            ..TranscriptCachePolicy::PRODUCTION
        },
    ));
    let first = reader.read_transcript(&store, "r1", 0, 50).unwrap();
    assert!(first.transcript.truncated);
    let cached_before = reader.transcript_cache().len();
    assert_eq!(cached_before, 1);

    // Dropping (revoking read access to) an old subagent that was already budget-dropped does
    // not invalidate the entry, because it is not in the included file set.
    let restore_old = deny_read(&old_sub);
    let hit = reader.read_transcript(&store, "r1", 0, 50).unwrap();
    assert_eq!(hit.transcript, first.transcript);
    assert_eq!(reader.transcript_cache().len(), 1);
    drop(restore_old);

    // Revoking read access to an included file with identical path/len/mtime must not hit.
    let restore_new = deny_read(&new_sub);
    if fs::File::open(&new_sub).is_ok() {
        // A privileged host (for example root on Unix) bypasses file permissions; skip the
        // unreadable probe, matching the existing credential-sentinel test convention.
        drop(restore_new);
        return;
    }
    let uncached_error = store.read_transcript("r1", 0, 50).unwrap_err();
    let error = reader.read_transcript(&store, "r1", 0, 50).unwrap_err();
    assert!(matches!(error, SessionStoreError::Io { .. }));
    assert_eq!(
        std::mem::discriminant(&error),
        std::mem::discriminant(&uncached_error)
    );
    assert_eq!(reader.transcript_cache().len(), 0);
    drop(restore_new);
    let recovered = reader.read_transcript(&store, "r1", 0, 50).unwrap();
    assert_eq!(recovered.transcript, first.transcript);
    assert_eq!(reader.transcript_cache().len(), 1);
}

/// Platform helper that makes `path` unreadable while preserving its metadata, returning a
/// guard that restores readability on drop.
fn deny_read(path: &Path) -> DenyReadGuard {
    let previous = fs::metadata(path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let original = previous.permissions();
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
        DenyReadGuard::Unix(path.to_path_buf(), original)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let _ = previous;
        let handle = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(path)
            .unwrap();
        DenyReadGuard::Windows(handle)
    }
}

enum DenyReadGuard {
    #[cfg(unix)]
    Unix(PathBuf, fs::Permissions),
    #[cfg(windows)]
    Windows(fs::File),
}

impl Drop for DenyReadGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Self::Unix(path, permissions) = self {
            let _ = fs::set_permissions(path, permissions.clone());
        }
        #[cfg(windows)]
        let Self::Windows(_handle) = self;
    }
}

/// Any candidate change (including only mtime, and a budget-dropped old subagent) invalidates
/// the cache, re-parses, changes the discarded subagent's generation contribution, and gets
/// re-cached under the new fingerprint.
#[test]
fn candidate_changes_invalidate_cache_including_mtime_and_dropped_subagents() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let count = Arc::new(AtomicUsize::new(0));
    let (store, main) = claude_fixture(
        root.path(),
        "m1",
        &[claude_min_user("main")],
        &[
            ("agent-new", &[claude_min_assistant("new")]),
            ("agent-old", &[claude_min_assistant("old")]),
        ],
    );
    let project = root.path().join("stores/claude/projects/-repo");
    let new_sub = project.join("m1/subagents/agent-new.jsonl");
    let old_sub = project.join("m1/subagents/agent-old.jsonl");
    fs::write(
        &old_sub,
        format!("{}\n", claude_min_assistant("old-old-old-old-old-old-old")),
    )
    .unwrap();
    let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    fs::OpenOptions::new()
        .write(true)
        .open(&new_sub)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(base + Duration::from_secs(10)))
        .unwrap();
    let old_file = fs::OpenOptions::new().write(true).open(&old_sub).unwrap();
    old_file
        .set_times(fs::FileTimes::new().set_modified(base))
        .unwrap();
    drop(old_file);
    let main_len = fs::metadata(&main).unwrap().len();
    let new_len = fs::metadata(&new_sub).unwrap().len();
    let limits = TranscriptLimits {
        max_file_bytes: 512,
        max_session_bytes: main_len + new_len,
    };
    let counter = Arc::clone(&count);
    let mut config = test_reader_config(
        root.path(),
        clock,
        limits,
        TranscriptCachePolicy {
            max_bytes: 1024,
            ..TranscriptCachePolicy::PRODUCTION
        },
    );
    config.parse_observer = Some(Arc::new(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    let reader = NativeSessionReader::with_config(config);

    let first = reader.read_transcript(&store, "m1", 0, 50).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert!(
        !first
            .transcript
            .entries
            .iter()
            .any(|entry| { entry.subagent_of.as_deref() == Some("agent-old") })
    );
    assert!(first.generation.contains("agent-old="));
    assert!(first.transcript.truncated);

    // Only the dropped old subagent's mtime changes: same content, but the candidate list
    // changes, the generation changes, and the cache must miss and reparse.
    fs::OpenOptions::new()
        .write(true)
        .open(&old_sub)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(base + Duration::from_secs(5)))
        .unwrap();
    let second = reader.read_transcript(&store, "m1", 0, 50).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert_ne!(second.generation, first.generation);

    // Only the main file's mtime changes: same content, new fingerprint -> reparse.
    fs::OpenOptions::new()
        .write(true)
        .open(&main)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(base + Duration::from_secs(20)))
        .unwrap();
    let third = reader.read_transcript(&store, "m1", 0, 50).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 3);
    assert_ne!(third.generation, second.generation);

    // Rewriting the main file also invalidates the entry and re-parses.
    write_file(&main, &[&claude_min_user("main-changed")]);
    let fourth = reader.read_transcript(&store, "m1", 0, 50).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 4);
    assert!(texts(&fourth).iter().any(|text| text == "main-changed"));

    // Adding a new subagent invalidates too.
    write_file(
        &project.join("m1/subagents/agent-extra.jsonl"),
        &[&claude_min_assistant("extra")],
    );
    let fifth = reader.read_transcript(&store, "m1", 0, 50).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 5);
    assert!(fifth.generation.contains("agent-extra="));
    // Deleting the new subagent invalidates again.
    fs::remove_file(project.join("m1/subagents/agent-extra.jsonl")).unwrap();
    let sixth = reader.read_transcript(&store, "m1", 0, 50).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 6);
    assert!(!sixth.generation.contains("agent-extra="));
}

/// A source change during parsing still returns that parse's result but never writes it into
/// the cache; the next read parses the new source fingerprint.
#[test]
fn source_change_during_parse_returns_result_but_does_not_cache() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let count = Arc::new(AtomicUsize::new(0));
    let (store, main) = claude_fixture(root.path(), "race", &[claude_user_line("one")], &[]);
    let counter = Arc::clone(&count);
    let main_for_hook = main.clone();
    let mut config = test_reader_config(
        root.path(),
        clock,
        TranscriptLimits::PRODUCTION,
        TranscriptCachePolicy::PRODUCTION,
    );
    config.parse_observer = Some(Arc::new(move |_| {
        let call = counter.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            // Append and add a new subagent between stamps and parse.
            let mut body = fs::read_to_string(&main_for_hook).unwrap();
            body.push_str(&claude_user_line("late"));
            body.push('\n');
            fs::write(&main_for_hook, body).unwrap();
            let late_sub = main_for_hook
                .parent()
                .unwrap()
                .join("race")
                .join("subagents")
                .join("agent-late.jsonl");
            write_file(&late_sub, &[&claude_assistant_line("late-sub")]);
        }
    }));
    let reader = NativeSessionReader::with_config(config);
    let first = reader.read_transcript(&store, "race", 0, 50).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    // The first parse observed the appended main entry, but its generation pins pre-read stamps
    // and the newly created subagent is not part of that read.
    assert!(texts(&first).iter().any(|text| text == "late"));
    assert!(!first.generation.contains("agent-late"));
    assert_eq!(
        reader.transcript_cache().len(),
        0,
        "unstable parse must not be cached"
    );

    let second = reader.read_transcript(&store, "race", 0, 50).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert!(second.generation.contains("agent-late"));
    assert_ne!(second.generation, first.generation);
    assert_eq!(reader.transcript_cache().len(), 1);
}

/// A parse failure is not cached; once the source is readable again a fresh parse succeeds.
#[test]
fn parse_failures_are_not_cached() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let (store, main) = claude_fixture(root.path(), "fail", &[claude_user_line("ok")], &[]);
    let count = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&count);
    let main_for_hook = main.clone();
    let mut config = test_reader_config(
        root.path(),
        clock,
        TranscriptLimits::PRODUCTION,
        TranscriptCachePolicy::PRODUCTION,
    );
    config.parse_observer = Some(Arc::new(move |_| {
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            fs::remove_file(&main_for_hook).unwrap();
        }
    }));
    let reader = NativeSessionReader::with_config(config);
    let error = reader.read_transcript(&store, "fail", 0, 50).unwrap_err();
    assert!(matches!(error, SessionStoreError::Io { .. }));
    assert_eq!(reader.transcript_cache().len(), 0);
    // Restore the source; a new read succeeds and caches.
    fs::write(&main, format!("{}\n", claude_user_line("ok"))).unwrap();
    let recovered = reader.read_transcript(&store, "fail", 0, 50).unwrap();
    assert_eq!(texts(&recovered), vec!["ok".to_owned()]);
    assert_eq!(reader.transcript_cache().len(), 1);
}

/// Idle expiry: an entry is removed by the active sweep at exactly 30 seconds without any read,
/// while hits refresh the idle timer (and <30 s gaps keep it alive).
#[test]
fn cache_idle_expiry_is_active_and_refreshed_by_hits() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let count = Arc::new(AtomicUsize::new(0));
    let (store, _) = claude_fixture(root.path(), "idle", &[claude_user_line("q")], &[]);
    let counter = Arc::clone(&count);
    let mut config = test_reader_config(
        root.path(),
        Arc::clone(&clock),
        TranscriptLimits::PRODUCTION,
        TranscriptCachePolicy::PRODUCTION,
    );
    config.parse_observer = Some(Arc::new(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    let reader = NativeSessionReader::with_config(config);
    let _ = reader.read_transcript(&store, "idle", 0, 50).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);

    clock.advance(Duration::from_secs(29));
    let _ = reader.read_transcript(&store, "idle", 0, 50).unwrap();
    assert_eq!(
        count.load(Ordering::SeqCst),
        1,
        "cache hit refreshes idle timer"
    );
    assert_eq!(reader.sweep_expired(), 0);

    // 29 seconds later (58 s after write, 29 s idle) the entry is still alive.
    clock.advance(Duration::from_secs(29));
    assert_eq!(reader.sweep_expired(), 0);
    assert_eq!(reader.transcript_cache().len(), 1);

    // At 30 seconds idle the explicit sweep removes it with no read.
    clock.advance(Duration::from_secs(1));
    assert_eq!(reader.sweep_expired(), 1);
    assert_eq!(reader.transcript_cache().len(), 0);
    let _ = reader.read_transcript(&store, "idle", 0, 50).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

/// Absolute expiry: hits every 20 seconds keep the idle timer fresh but never extend the
/// 120-second absolute lifetime; at exactly 120 s the entry is expired even with a recent hit.
#[test]
fn cache_absolute_expiry_is_not_extended_by_hits() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let count = Arc::new(AtomicUsize::new(0));
    let (store, _) = claude_fixture(root.path(), "abs", &[claude_user_line("q")], &[]);
    let counter = Arc::clone(&count);
    let mut config = test_reader_config(
        root.path(),
        Arc::clone(&clock),
        TranscriptLimits::PRODUCTION,
        TranscriptCachePolicy::PRODUCTION,
    );
    config.parse_observer = Some(Arc::new(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    let reader = NativeSessionReader::with_config(config);
    let _ = reader.read_transcript(&store, "abs", 0, 50).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    for _ in 0..5 {
        clock.advance(Duration::from_secs(20));
        let _ = reader.read_transcript(&store, "abs", 0, 50).unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(reader.sweep_expired(), 0);
    }
    // t = 100 s; last hit just happened. Advance to t = 119 s: still valid.
    clock.advance(Duration::from_secs(19));
    let _ = reader.read_transcript(&store, "abs", 0, 50).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    // t = 120 s: absolute age reached; idle is only 19 s, yet the entry must expire.
    clock.advance(Duration::from_secs(1));
    assert_eq!(reader.sweep_expired(), 1);
    assert_eq!(reader.transcript_cache().len(), 0);
    let _ = reader.read_transcript(&store, "abs", 0, 50).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

/// The lifecycle object's background sweeper actively clears expired entries without reads,
/// and shutdown stops it, clears the cache, and leaves a fresh reader empty.
#[test]
fn lifecycle_sweeper_clears_without_reads_and_shutdown_stops_it() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let (store, _) = claude_fixture(root.path(), "live", &[claude_user_line("q")], &[]);
    let mut config = test_reader_config(
        root.path(),
        Arc::clone(&clock),
        TranscriptLimits::PRODUCTION,
        TranscriptCachePolicy {
            max_bytes: 1024 * 1024,
            ..TranscriptCachePolicy::PRODUCTION
        },
    );
    config.sweep_interval = Some(Duration::from_millis(5));
    let reader = NativeSessionReader::with_config(config);
    let _ = reader.read_transcript(&store, "live", 0, 50).unwrap();
    assert_eq!(reader.transcript_cache().len(), 1);
    clock.advance(Duration::from_secs(30));
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while reader.transcript_cache().len() != 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "background sweep did not run"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    reader.shutdown();
    assert!(reader.inner.sweeper.lock().unwrap().is_none());
    assert_eq!(reader.transcript_cache().len(), 0);
    // A new reader starts empty; cache is in memory only and never restarts populated.
    let fresh = NativeSessionReader::with_config(test_reader_config(
        root.path(),
        clock,
        TranscriptLimits::PRODUCTION,
        TranscriptCachePolicy::PRODUCTION,
    ));
    assert_eq!(fresh.transcript_cache().len(), 0);
}

/// An in-flight read is not interrupted by a concurrent cache clear/shutdown; the response is
/// still returned, while the closed cache refuses to retain it.
#[test]
fn inflight_read_survives_shutdown_clear() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let (store, _) = claude_fixture(root.path(), "flight", &[claude_user_line("q")], &[]);
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let entered_hook = Arc::clone(&entered);
    let release_hook = Arc::clone(&release);
    let mut config = test_reader_config(
        root.path(),
        clock,
        TranscriptLimits::PRODUCTION,
        TranscriptCachePolicy::PRODUCTION,
    );
    config.parse_observer = Some(Arc::new(move |_| {
        entered_hook.wait();
        release_hook.wait();
    }));
    let reader = NativeSessionReader::with_config(config);
    let worker = reader.clone();
    let store_clone = store.clone();
    let handle = std::thread::spawn(move || {
        worker
            .read_transcript(&store_clone, "flight", 0, 50)
            .unwrap()
    });
    entered.wait();
    reader.shutdown();
    release.wait();
    let result = handle.join().unwrap();
    assert_eq!(texts(&result), vec!["q".to_owned()]);
    assert_eq!(reader.transcript_cache().len(), 0);
}

/// Concurrent misses for the same session key merge into one parse and every caller gets the
/// same response; a source changed while waiters were blocked is retried under the new
/// fingerprint and the cache only ever holds the fresh entry.
#[test]
fn same_key_concurrent_misses_merge_and_retry_on_change() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let count = Arc::new(AtomicUsize::new(0));
    let (store, _) = claude_fixture(root.path(), "same", &[claude_user_line("q")], &[]);
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let counter = Arc::clone(&count);
    let entered_hook = Arc::clone(&entered);
    let release_hook = Arc::clone(&release);
    let mut config = test_reader_config(
        root.path(),
        clock,
        TranscriptLimits::PRODUCTION,
        TranscriptCachePolicy::PRODUCTION,
    );
    config.parse_observer = Some(Arc::new(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        entered_hook.wait();
        release_hook.wait();
    }));
    let reader = NativeSessionReader::with_config(config);
    let start = Arc::new(Barrier::new(5));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let worker = reader.clone();
        let store = store.clone();
        let barrier = Arc::clone(&start);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            worker.read_transcript(&store, "same", 0, 50).unwrap()
        }));
    }
    start.wait();
    entered.wait();
    // Give every other worker time to reach the per-key flight gate before the leader finishes.
    std::thread::sleep(Duration::from_millis(80));
    release.wait();
    let results = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        count.load(Ordering::SeqCst),
        1,
        "same-key misses must parse once"
    );
    for result in &results {
        assert_eq!(result.generation, results[0].generation);
        assert_eq!(result.transcript, results[0].transcript);
    }

    // Now change the source while the first parse is in flight: the changed source is not
    // cached under the pre-parse fingerprint and the next caller retries under the new
    // fingerprint. The mutation completes before the second caller starts and the leader stays
    // parked until it has started, so no thread reads a half-written file and either scheduling
    // order produces the same result.
    let root2 = tempfile::tempdir().unwrap();
    let count2 = Arc::new(AtomicUsize::new(0));
    let (store2, main2) = claude_fixture(root2.path(), "retry", &[claude_user_line("old")], &[]);
    let counter2 = Arc::clone(&count2);
    let main_hook = main2.clone();
    let mutated = Arc::new(Barrier::new(2));
    let release_first = Arc::new(Barrier::new(2));
    let mutated_hook = Arc::clone(&mutated);
    let release_hook = Arc::clone(&release_first);
    let mut config2 = test_reader_config(
        root2.path(),
        FakeClock::new(),
        TranscriptLimits::PRODUCTION,
        TranscriptCachePolicy::PRODUCTION,
    );
    config2.parse_observer = Some(Arc::new(move |_| {
        let call = counter2.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            let mut body = fs::read_to_string(&main_hook).unwrap();
            body.push_str(&claude_user_line("new"));
            body.push('\n');
            fs::write(&main_hook, body).unwrap();
            mutated_hook.wait();
            release_hook.wait();
        }
    }));
    let reader2 = NativeSessionReader::with_config(config2);
    let first_reader = reader2.clone();
    let first_store = store2.clone();
    let first = std::thread::spawn(move || {
        first_reader
            .read_transcript(&first_store, "retry", 0, 50)
            .unwrap()
    });
    mutated.wait();
    let second_reader = reader2.clone();
    let second_store = store2.clone();
    let second = std::thread::spawn(move || {
        second_reader
            .read_transcript(&second_store, "retry", 0, 50)
            .unwrap()
    });
    release_first.wait();
    let retried = vec![first.join().unwrap(), second.join().unwrap()];
    assert_eq!(count2.load(Ordering::SeqCst), 2);
    let cached = reader2.read_transcript(&store2, "retry", 0, 50).unwrap();
    assert_eq!(count2.load(Ordering::SeqCst), 2);
    for result in &retried {
        assert_eq!(texts(result), vec!["old".to_owned(), "new".to_owned()]);
    }
    // The cached entry matches the current source fingerprint and includes both entries.
    assert_eq!(texts(&cached), vec!["old".to_owned(), "new".to_owned()]);
    assert!(!cached.generation.is_empty());
}

/// A different session key parses independently and is accounted separately under the byte cap.
#[test]
fn different_keys_parse_independently_and_each_charge_bytes() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let count = Arc::new(AtomicUsize::new(0));
    let (store, _) = claude_fixture(root.path(), "k1", &[claude_user_line("q")], &[]);
    let project = root.path().join("stores/claude/projects/-repo");
    // A different line length guarantees distinct generation tokens even when the two files
    // share an mtime; generation deliberately carries no path component.
    write_file(
        &project.join("k2.jsonl"),
        &[&claude_user_line("second-key")],
    );
    let counter = Arc::clone(&count);
    let mut config = test_reader_config(
        root.path(),
        clock,
        TranscriptLimits::PRODUCTION,
        TranscriptCachePolicy {
            max_bytes: 1024 * 1024,
            ..TranscriptCachePolicy::PRODUCTION
        },
    );
    config.parse_observer = Some(Arc::new(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    let reader = NativeSessionReader::with_config(config);
    let first = reader.read_transcript(&store, "k1", 0, 50).unwrap();
    let second = reader.read_transcript(&store, "k2", 0, 50).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert_eq!(reader.transcript_cache().len(), 2);
    assert_eq!(texts(&first), vec!["q".to_owned()]);
    assert_eq!(texts(&second), vec!["second-key".to_owned()]);
    assert_eq!(reader.transcript_cache().total_bytes(), {
        let a = fs::metadata(project.join("k1.jsonl")).unwrap().len();
        let b = fs::metadata(project.join("k2.jsonl")).unwrap().len();
        a + b
    });
    assert_ne!(first.generation, second.generation);
}

/// Concurrent misses for different keys parse independently and are both cached under the
/// byte cap.
#[test]
fn concurrent_different_keys_parse_independently() {
    let root = tempfile::tempdir().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let (store, _) = claude_fixture(root.path(), "a", &[claude_min_user("q")], &[]);
    let project = root.path().join("stores/claude/projects/-repo");
    write_file(&project.join("b.jsonl"), &[&claude_min_user("q2")]);
    let counter = Arc::clone(&count);
    let entered = Arc::new(Barrier::new(3));
    let release = Arc::new(Barrier::new(3));
    let entered_hook = Arc::clone(&entered);
    let release_hook = Arc::clone(&release);
    let mut config = test_reader_config(
        root.path(),
        FakeClock::new(),
        TranscriptLimits::PRODUCTION,
        TranscriptCachePolicy {
            max_bytes: 1024 * 1024,
            ..TranscriptCachePolicy::PRODUCTION
        },
    );
    config.parse_observer = Some(Arc::new(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        entered_hook.wait();
        release_hook.wait();
    }));
    let reader = NativeSessionReader::with_config(config);
    let start = Arc::new(Barrier::new(3));
    let mut handles = Vec::new();
    for id in ["a", "b"] {
        let worker = reader.clone();
        let store = store.clone();
        let barrier = Arc::clone(&start);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            worker.read_transcript(&store, id, 0, 50).unwrap()
        }));
    }
    start.wait();
    // Both leaders enter their parse observer concurrently before either finishes.
    entered.wait();
    release.wait();
    let results = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert_eq!(reader.transcript_cache().len(), 2);
    assert_ne!(results[0].generation, results[1].generation);
}

/// A windowed file is charged its whole allocated window, including the skipped half-line
/// fragment at the window start, not just the bytes that parsed into records.
#[test]
fn cache_charge_of_windowed_file_equals_full_window_including_fragment() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("stores/claude/projects/-repo");
    fs::create_dir_all(&project).unwrap();
    let line1 = format!("{}\n", "x".repeat(150));
    let line2 =
        serde_json::json!({"type": "assistant", "message": {"content": "tail"}}).to_string() + "\n";
    let body = format!("{line1}{line2}");
    let path = project.join("win.jsonl");
    fs::write(&path, &body).unwrap();
    let limits = TranscriptLimits {
        max_file_bytes: 64,
        max_session_bytes: 128,
    };
    let reader = NativeSessionReader::with_config(test_reader_config(
        root.path(),
        FakeClock::new(),
        limits,
        TranscriptCachePolicy {
            max_bytes: 1024,
            ..TranscriptCachePolicy::PRODUCTION
        },
    ));
    let store = NativeStore::Claude {
        root: root.path().join("stores/claude/projects"),
    };
    let read = reader.read_transcript(&store, "win", 0, 50).unwrap();
    // The 64-byte tail window starts inside line1 (151 bytes); the skipped fragment plus the
    // parsed tail record exactly fill the window and are all charged.
    assert_eq!(read.transcript.truncated, true);
    assert_eq!(texts(&read), vec!["tail".to_owned()]);
    assert_eq!(reader.transcript_cache().total_bytes(), 64);
    assert_eq!(reader.transcript_cache().len(), 1);
}

/// The production policy constants match the ADR contract values.
#[test]
fn production_cache_policy_matches_contract() {
    assert_eq!(
        TranscriptCachePolicy::PRODUCTION.max_bytes,
        128 * 1024 * 1024
    );
    assert_eq!(
        TranscriptCachePolicy::PRODUCTION.idle_ttl,
        Duration::from_secs(30)
    );
    assert_eq!(
        TranscriptCachePolicy::PRODUCTION.absolute_ttl,
        Duration::from_secs(120)
    );
    assert_eq!(SnapshotCachePolicy::PRODUCTION.max_bytes, 256 * 1024 * 1024);
    assert_eq!(SnapshotCachePolicy::PRODUCTION.max_entries, 4);
    assert_eq!(
        SnapshotCachePolicy::PRODUCTION.idle_ttl,
        Duration::from_secs(15)
    );
    assert_eq!(
        SnapshotCachePolicy::PRODUCTION.absolute_ttl,
        Duration::from_secs(60)
    );
    assert_eq!(crate::NATIVE_SESSION_SWEEP_INTERVAL, Duration::from_secs(5));
}
