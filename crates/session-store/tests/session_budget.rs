//! Session-level transcript budget regression tests (follow-up ADR D1).
//!
//! Builds real 60–128 MiB JSONL fixtures with sparse zero prefixes and valid tail records so
//! the production 64 MiB per-file and 128 MiB per-session limits are exercised without parsing
//! millions of records. Every boundary example from D1 is asserted for both Claude Code and
//! CodeAgentCLI.

use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ora_session_store::{NativePart, NativeSessionStore, NativeStore, TranscriptRead};
use pretty_assertions::assert_eq;

const MIB: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Harness {
    Claude,
    CodeAgentCli,
}

fn claude_line(role: &str, marker: &str) -> String {
    if role == "user" {
        serde_json::json!({
            "type": "user", "cwd": "/repo", "timestamp": "2026-01-01T00:00:00Z",
            "message": {"role": "user", "content": marker}
        })
        .to_string()
    } else {
        serde_json::json!({
            "type": "assistant", "timestamp": "2026-01-01T00:00:01Z",
            "message": {"content": [{"type": "text", "text": marker}]}
        })
        .to_string()
    }
}

fn codeagent_line(role: &str, marker: &str) -> String {
    if role == "user" {
        serde_json::json!({
            "type": "user", "uuid": "u", "cwd": "C:\\repo",
            "timestamp": "2026-12-14T15:00:00+08:00", "isUserPrompt": true,
            "message": {"role": "user", "content": marker}
        })
        .to_string()
    } else {
        serde_json::json!({
            "type": "assistant", "uuid": "a", "isSidechain": true, "agentId": "x",
            "timestamp": "2026-12-14T07:00:01Z",
            "message": {"id": "m", "role": "assistant",
                "content": [{"type": "text", "text": marker}],
                "usage": {"input_tokens": 1, "output_tokens": 1}}
        })
        .to_string()
    }
}

fn line_for(harness: Harness, role: &str, marker: &str) -> String {
    match harness {
        Harness::Claude => claude_line(role, marker),
        Harness::CodeAgentCli => codeagent_line(role, marker),
    }
}

/// Writes one JSONL file of exactly `total_len` bytes: a sparse zero prefix line, then the
/// newline-terminated tail records. Reading the whole file skips the invalid zero line; a
/// 64 MiB tail window starts inside it and the fragment skip charges the whole window.
fn write_padded_jsonl(path: &Path, total_len: u64, tail: &[String]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut tail_bytes = String::new();
    for line in tail {
        tail_bytes.push_str(line);
        tail_bytes.push('\n');
    }
    let tail_len = tail_bytes.len() as u64;
    assert!(
        total_len > tail_len + 1,
        "fixture size {total_len} must exceed tail record bytes {tail_len}"
    );
    let padding = total_len - tail_len - 1;
    let mut file = File::create(path).unwrap();
    file.set_len(padding).unwrap();
    file.seek(SeekFrom::Start(padding)).unwrap();
    file.write_all(b"\n").unwrap();
    file.write_all(tail_bytes.as_bytes()).unwrap();
    file.flush().unwrap();
    assert_eq!(fs::metadata(path).unwrap().len(), total_len);
}

fn set_mtime(path: &Path, seconds: u64) {
    let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds);
    OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(modified))
        .unwrap();
}

struct Fixture {
    _root: tempfile::TempDir,
    project: PathBuf,
    store: NativeStore,
    session_id: String,
    harness: Harness,
}

impl Fixture {
    fn new(harness: Harness, id: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let project = match harness {
            Harness::Claude => root.path().join("claude").join("-repo"),
            Harness::CodeAgentCli => root.path().join("cac").join("C--repo"),
        };
        fs::create_dir_all(&project).unwrap();
        let store = match harness {
            Harness::Claude => NativeStore::Claude {
                root: root.path().join("claude"),
            },
            Harness::CodeAgentCli => NativeStore::CodeAgentCli {
                root: root.path().join("cac"),
            },
        };
        Self {
            _root: root,
            project,
            store,
            session_id: id.to_owned(),
            harness,
        }
    }

    fn main_path(&self) -> PathBuf {
        self.project.join(format!("{}.jsonl", self.session_id))
    }

    fn write_main(&self, size: u64, marker: &str) {
        write_padded_jsonl(
            &self.main_path(),
            size,
            &[line_for(self.harness, "user", marker)],
        );
    }

    fn write_subagent(&self, name: &str, size: u64, marker: &str, mtime_secs: u64) -> PathBuf {
        let path = self
            .project
            .join(&self.session_id)
            .join("subagents")
            .join(format!("{name}.jsonl"));
        write_padded_jsonl(&path, size, &[line_for(self.harness, "assistant", marker)]);
        set_mtime(&path, mtime_secs);
        path
    }

    fn read(&self) -> TranscriptRead {
        self.store
            .read_transcript(&self.session_id, 0, 100)
            .unwrap()
    }
}

fn text_markers(read: &TranscriptRead) -> Vec<String> {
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

fn subagent_stems(read: &TranscriptRead) -> Vec<String> {
    read.transcript
        .entries
        .iter()
        .filter_map(|entry| entry.subagent_of.clone())
        .collect()
}

fn assert_contains(read: &TranscriptRead, markers: &[&str], context: &str) {
    let found = text_markers(read);
    for marker in markers {
        assert!(
            found.iter().any(|text| text == marker),
            "{context}: expected marker {marker:?} in {found:?}"
        );
    }
}

fn assert_absent(read: &TranscriptRead, markers: &[&str], context: &str) {
    let found = text_markers(read);
    for marker in markers {
        assert!(
            !found.iter().any(|text| text == marker),
            "{context}: unexpected marker {marker:?} in {found:?}"
        );
    }
}

/// 60 MiB main + 8 MiB subagent: both fit completely; not truncated.
fn scenario_60_plus_8(harness: Harness) {
    let fixture = Fixture::new(harness, "sixty-eight");
    fixture.write_main(60 * MIB, "MAIN");
    fixture.write_subagent("agent-one", 8 * MIB, "SUB-ONE", 10);
    let read = fixture.read();
    assert!(
        !read.transcript.truncated,
        "{harness:?} 60+8 must not be truncated"
    );
    assert_contains(&read, &["MAIN", "SUB-ONE"], "60+8");
    assert_eq!(subagent_stems(&read), vec!["agent-one"]);
    assert!(read.generation.contains("agent-one="));
}

/// 64 MiB main + three 32 MiB subagents ordered by mtime (not filename): the newest two are
/// admitted, the oldest is dropped whole and flagged truncated, but remains in generation.
fn scenario_64_plus_three_32(harness: Harness) {
    let fixture = Fixture::new(harness, "drop-oldest");
    fixture.write_main(64 * MIB, "MAIN");
    // Filenames sort a,m,z; mtime newest order is m (300), z (200), a (100).
    fixture.write_subagent("agent-a", 32 * MIB, "SUB-A", 100);
    fixture.write_subagent("agent-m", 32 * MIB, "SUB-M", 300);
    fixture.write_subagent("agent-z", 32 * MIB, "SUB-Z", 200);
    let read = fixture.read();
    assert!(
        read.transcript.truncated,
        "{harness:?} must flag dropped subagent"
    );
    assert_contains(&read, &["MAIN", "SUB-M", "SUB-Z"], "64+3x32");
    assert_absent(&read, &["SUB-A"], "64+3x32");
    assert_eq!(subagent_stems(&read), vec!["agent-m", "agent-z"]);
    for stem in ["agent-a", "agent-m", "agent-z"] {
        assert!(
            read.generation.contains(&format!("{stem}=")),
            "{harness:?} generation must include dropped subagent {stem}: {}",
            read.generation
        );
    }
}

/// 64 MiB main + single 100 MiB subagent: the newest/only subagent is windowed to its tail,
/// never dropped whole; truncated is true.
fn scenario_64_plus_oversized_subagent(harness: Harness) {
    let fixture = Fixture::new(harness, "window-sub");
    fixture.write_main(64 * MIB, "MAIN");
    fixture.write_subagent("agent-big", 100 * MIB, "SUB-BIG", 10);
    let read = fixture.read();
    assert!(read.transcript.truncated);
    assert_contains(&read, &["MAIN", "SUB-BIG"], "64+100");
    assert_eq!(subagent_stems(&read), vec!["agent-big"]);
    assert!(read.generation.contains("agent-big="));
}

/// Exactly 64 MiB main + 64 MiB subagent (128 MiB): both complete and not truncated.
fn scenario_exact_128(harness: Harness) {
    let fixture = Fixture::new(harness, "exact-128");
    fixture.write_main(64 * MIB, "MAIN");
    fixture.write_subagent("agent-one", 64 * MIB, "SUB-ONE", 10);
    let read = fixture.read();
    assert!(
        !read.transcript.truncated,
        "{harness:?} exactly 128 MiB must not be truncated"
    );
    assert_contains(&read, &["MAIN", "SUB-ONE"], "exact 128");
}

/// One byte past the 128 MiB total budget (64 MiB + 64 MiB + 1 byte subagent) truncates.
fn scenario_one_byte_over_128(harness: Harness) {
    let fixture = Fixture::new(harness, "over-128");
    fixture.write_main(64 * MIB, "MAIN");
    fixture.write_subagent("agent-one", 64 * MIB + 1, "SUB-ONE", 10);
    let read = fixture.read();
    assert!(
        read.transcript.truncated,
        "{harness:?} one byte over 128 MiB must be truncated"
    );
    assert_contains(&read, &["MAIN", "SUB-ONE"], "over 128");
}

/// 100 MiB main is windowed to 64 MiB, still leaving the full 64 MiB subagent allowance so an
/// 8 MiB subagent is included whole and the read is truncated by the main window.
fn scenario_100_main_plus_8_sub(harness: Harness) {
    let fixture = Fixture::new(harness, "hundred-eight");
    fixture.write_main(100 * MIB, "MAIN");
    fixture.write_subagent("agent-one", 8 * MIB, "SUB-ONE", 10);
    let read = fixture.read();
    assert!(read.transcript.truncated);
    assert_contains(&read, &["MAIN", "SUB-ONE"], "100+8");
    assert_eq!(subagent_stems(&read), vec!["agent-one"]);
}

/// 16 MiB main + six 8 MiB subagents (64 MiB total): all complete, no truncation.
fn scenario_16_plus_six_8(harness: Harness) {
    let fixture = Fixture::new(harness, "small-session");
    fixture.write_main(16 * MIB, "MAIN");
    for index in 0..6 {
        fixture.write_subagent(
            &format!("agent-s{index}"),
            8 * MIB,
            &format!("SUB-{index}"),
            10 + index as u64,
        );
    }
    let read = fixture.read();
    assert!(!read.transcript.truncated);
    let mut expected = vec!["MAIN".to_owned()];
    for index in 0..6 {
        expected.push(format!("SUB-{index}"));
    }
    let expected_refs = expected.iter().map(String::as_str).collect::<Vec<_>>();
    assert_contains(&read, &expected_refs, "16+6x8");
    assert_eq!(subagent_stems(&read).len(), 6);
}

/// Runs the full D1 boundary table for both multi-file harnesses.
#[test]
fn session_budget_boundary_table_for_claude_and_codeagentcli() {
    for harness in [Harness::Claude, Harness::CodeAgentCli] {
        scenario_60_plus_8(harness);
        scenario_64_plus_three_32(harness);
        scenario_64_plus_oversized_subagent(harness);
        scenario_exact_128(harness);
        scenario_one_byte_over_128(harness);
        scenario_100_main_plus_8_sub(harness);
        scenario_16_plus_six_8(harness);
    }
}

fn create_file_symlink(target: &Path, link: &Path) -> bool {
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, link).is_ok()
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link);
        false
    }
}

/// Internal prefixes (`agent-acompact-`, CodeAgentCLI `agent-asession_memory-`) and symlinks
/// stay out of entries and generation for both harnesses.
#[test]
fn session_budget_filters_internal_prefixes_and_links() {
    for harness in [Harness::Claude, Harness::CodeAgentCli] {
        let fixture = Fixture::new(harness, "filters");
        fs::write(
            fixture.main_path(),
            format!("{}\n", line_for(harness, "user", "MAIN")),
        )
        .unwrap();
        let subagents = fixture.project.join("filters/subagents");
        fs::create_dir_all(&subagents).unwrap();
        let mut files = vec![("agent-acompact-x", "COMPACT"), ("agent-ok", "OK")];
        if harness == Harness::CodeAgentCli {
            files.push(("agent-asession_memory-x", "MEMORY"));
        }
        for (name, marker) in files {
            fs::write(
                subagents.join(format!("{name}.jsonl")),
                format!("{}\n", line_for(harness, "assistant", marker)),
            )
            .unwrap();
        }
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("escape.jsonl");
        fs::write(
            &outside_file,
            format!("{}\n", line_for(harness, "assistant", "ESCAPED")),
        )
        .unwrap();
        let link = subagents.join("agent-link.jsonl");
        let linked = create_file_symlink(&outside_file, &link);
        let read = fixture.read();
        assert_contains(&read, &["MAIN", "OK"], "filters");
        assert_absent(&read, &["COMPACT", "MEMORY", "ESCAPED"], "filters");
        assert_eq!(subagent_stems(&read), vec!["agent-ok"]);
        let excluded = if harness == Harness::CodeAgentCli {
            vec!["agent-acompact-x", "agent-asession_memory-x", "agent-link"]
        } else {
            vec!["agent-acompact-x", "agent-link"]
        };
        for excluded in excluded {
            assert!(
                !read.generation.contains(excluded),
                "{harness:?} generation must exclude {excluded}: {}",
                read.generation
            );
        }
        if linked {
            assert!(!read.generation.is_empty());
        }
    }
}

/// Pi remains single-file with its 64 MiB tail window: exactly 64 MiB is not truncated and one
/// byte over is.
#[test]
fn pi_single_file_exact_window_is_not_truncated() {
    for (size, expected_truncated) in [(64 * MIB, false), (64 * MIB + 1, true)] {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("pi").join("--repo--");
        let path = project.join("2026-01-01T00-00-00-000Z_p1.jsonl");
        write_padded_jsonl(
            &path,
            size,
            &[
                serde_json::json!({
                    "type": "session", "version": 3, "id": "p1",
                    "timestamp": "2026-01-01T00:00:00Z", "cwd": "/repo"
                })
                .to_string(),
                serde_json::json!({
                    "type": "message", "id": "u1", "parentId": null,
                    "timestamp": "2026-01-01T00:00:01Z",
                    "message": {"role": "user", "content": "PI-TAIL"}
                })
                .to_string(),
            ],
        );
        let store = NativeStore::Pi {
            root: root.path().join("pi"),
        };
        let read = store.read_transcript("p1", 0, 10).unwrap();
        assert_eq!(
            read.transcript.truncated, expected_truncated,
            "Pi size {size}"
        );
        assert_contains(&read, &["PI-TAIL"], "pi tail");
    }
}
