//! Explicit observation that generating native-session resume commands never launches an
//! external agent process.
//!
//! This harness-free test binary doubles as a launch probe: copied under the agent CLI names
//! (`claude`, `opencode`, `pi`, `codeagent`, `codeagentcli`), it writes a marker file and exits
//! when executed. A child copy of the binary calls `NativeSessions::resume_command` for every
//! fixture store with PATH pointing at the probe directory, so any process launch by the resume
//! entry point would create the marker. CodeAgentCLI stays refused by the D5 fail-closed gate
//! without launching anything.
//!
//! Observation boundary: only launches resolved by executable name through `PATH` create the
//! marker. A launch that bypasses `PATH` (for example by absolute path) would not be observed
//! by this probe.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ora_backend::{ErrorClassification, NativeSessions};
use ora_contracts::{GetNativeResumeCommandRequest, NativeResumeShell};
use ora_db::{
    DatabaseBootstrapper, DatabaseLocation, SqliteSessionRepository, default_migration_catalog,
};
use rusqlite::Connection;

const CHILD_ENV: &str = "ORA_RESUME_LAUNCH_PROBE_CHILD";
const ROOT_ENV: &str = "ORA_RESUME_LAUNCH_PROBE_ROOT";
const MARKER_ENV: &str = "ORA_RESUME_LAUNCH_PROBE_MARKER";
const AGENT_NAMES: &[&str] = &["claude", "opencode", "pi", "codeagent", "codeagentcli"];

fn main() {
    if let Some(stem) = exe_stem()
        && AGENT_NAMES.contains(&stem.as_str())
    {
        if let Some(marker) = std::env::var_os(MARKER_ENV) {
            let _ = fs::write(marker, b"launched");
        }
        return;
    }
    if std::env::var_os(CHILD_ENV).is_some() {
        run_resume_commands();
        return;
    }
    run_driver();
}

fn exe_stem() -> Option<String> {
    std::env::current_exe()
        .ok()?
        .file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::to_owned)
}

/// Calls the backend resume entry point against every fixture store, asserting the rendered
/// commands and the CodeAgentCLI fail-closed refusal.
fn run_resume_commands() {
    ora_logging::initialize_test_clock();
    let root = PathBuf::from(std::env::var_os(ROOT_ENV).expect("fixture root"));
    let database = root.join("ora.sqlite3");
    let pool = DatabaseBootstrapper::system()
        .bootstrap_repository_pool(
            &DatabaseLocation::path(&database),
            &default_migration_catalog().expect("catalog"),
        )
        .expect("fixture pool");
    let repository = SqliteSessionRepository::new(pool);
    let lookup_root = root.clone();
    let sessions =
        NativeSessions::with_lookup(repository, root.join("sessions"), move |name| match name {
            "CLAUDE_CONFIG_DIR" => Some(lookup_root.join("claude").into_os_string()),
            "XDG_DATA_HOME" => Some(lookup_root.join("data").into_os_string()),
            "PI_CODING_AGENT_SESSION_DIR" => Some(lookup_root.join("pi").into_os_string()),
            "CODEAGENT3_CONFIG_DIR" => Some(lookup_root.join("cac").into_os_string()),
            "XDG_CACHE_HOME" | "LOCALAPPDATA" => Some(lookup_root.join("cache").into_os_string()),
            "HOME" | "USERPROFILE" => Some(lookup_root.join("home").into_os_string()),
            _ => None,
        });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");

    for (harness, id, expected) in [
        (
            "claude_code",
            "claude-probe",
            "cd -- '/repo' && claude --resume claude-probe",
        ),
        (
            "opencode",
            "ses_probe",
            "cd -- '/repo' && opencode --session ses_probe",
        ),
        ("pi", "pi-probe", "cd -- '/repo' && pi --session pi-probe"),
    ] {
        let response = runtime
            .block_on(sessions.resume_command(GetNativeResumeCommandRequest {
                harness: harness.to_owned(),
                native_session_id: id.to_owned(),
                shell: NativeResumeShell::Posix,
            }))
            .unwrap_or_else(|error| panic!("resume command for {harness}: {error}"));
        assert_eq!(response.command, expected);
    }

    let refused = runtime
        .block_on(sessions.resume_command(GetNativeResumeCommandRequest {
            harness: "codeagentcli".to_owned(),
            native_session_id: "cac-probe".to_owned(),
            shell: NativeResumeShell::Posix,
        }))
        .expect_err("codeagentcli resume must fail closed until its mapping is verified");
    assert_eq!(
        refused.classification(),
        ErrorClassification::InvalidRequest
    );
}

/// Builds the fixture, copies this binary as the agent CLI probes, and runs the resume entry
/// point in a child process with PATH pointed at the probe directory.
fn run_driver() {
    let temp = tempfile::tempdir().expect("temp dir");
    let root = temp.path().join("stores");
    write_fixture(&root);

    let probe_dir = temp.path().join("probes");
    fs::create_dir_all(&probe_dir).expect("probe dir");
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    let current = std::env::current_exe().expect("current exe");
    for name in AGENT_NAMES {
        fs::copy(&current, probe_dir.join(format!("{name}{suffix}"))).expect("copy probe");
    }

    // Positive control: the copied probe really writes the marker when executed.
    let control_marker = temp.path().join("control-marker");
    let control = Command::new(probe_dir.join(format!("claude{suffix}")))
        .env(MARKER_ENV, &control_marker)
        .status()
        .expect("run positive control probe");
    assert!(
        control.success(),
        "positive control probe must exit cleanly"
    );
    assert!(
        control_marker.exists(),
        "the launch probe must record an execution"
    );
    fs::remove_file(&control_marker).expect("clear control marker");

    let marker = temp.path().join("launch-marker");
    let old_path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![probe_dir];
    paths.extend(std::env::split_paths(&old_path));
    let path = std::env::join_paths(paths).expect("join PATH");
    let status = Command::new(&current)
        .env(CHILD_ENV, "1")
        .env(ROOT_ENV, &root)
        .env(MARKER_ENV, &marker)
        .env("PATH", path)
        .status()
        .expect("run child resume commands");
    assert!(
        status.success(),
        "child resume-command process failed (marker exists: {})",
        marker.exists()
    );
    assert!(
        !marker.exists(),
        "native session resume command generation must never launch an agent CLI"
    );
}

/// Writes one minimal valid session into each of the four stores.
fn write_fixture(root: &Path) {
    let claude_project = root.join("claude").join("projects").join("-repo");
    fs::create_dir_all(&claude_project).unwrap();
    fs::write(
        claude_project.join("claude-probe.jsonl"),
        concat!(
            r#"{"type":"user","cwd":"/repo","timestamp":"2026-01-01T00:00:00Z","message":{"content":"hi"}}"#,
            "\n"
        ),
    )
    .unwrap();

    let opencode_dir = root.join("data").join("opencode");
    fs::create_dir_all(&opencode_dir).unwrap();
    let db = opencode_dir.join("opencode.db");
    Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT,
                title TEXT, time_created INTEGER, time_updated INTEGER, tokens_input INTEGER,
                tokens_output INTEGER, tokens_reasoning INTEGER, tokens_cache_read INTEGER,
                tokens_cache_write INTEGER, cost REAL, model TEXT);
             CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT,
                seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT);
             INSERT INTO session_v2 VALUES ('ses_probe', NULL, '/repo', 'probe', 1767225600000,
                1767225600000, 0, 0, 0, 0, 0, NULL, NULL);
             INSERT INTO session_message VALUES ('m1', 'ses_probe', 'user', 0, 1767225600000,
                1767225600000, '{\"text\":\"hi\"}');",
        )
        .unwrap();

    let pi_project = root.join("pi").join("--repo--");
    fs::create_dir_all(&pi_project).unwrap();
    fs::write(
        pi_project.join("2026-01-01T00-00-00-000Z_pi-probe.jsonl"),
        concat!(
            r#"{"type":"session","version":3,"id":"pi-probe","timestamp":"2026-01-01T00:00:00Z","cwd":"/repo"}"#,
            "\n",
            r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-01-01T00:00:01Z","message":{"role":"user","content":"hi"}}"#,
            "\n"
        ),
    )
    .unwrap();

    let cac_project = root.join("cac").join("projects").join("C--repo");
    fs::create_dir_all(&cac_project).unwrap();
    fs::write(
        cac_project.join("cac-probe.jsonl"),
        concat!(
            r#"{"type":"user","uuid":"u1","cwd":"C:\\repo","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hi"}}"#,
            "\n"
        ),
    )
    .unwrap();
}
