//! Read-only native sessions through the composed Backend, against fixture agent stores.

use crate::setup::DesktopTestSetup;
use ora_backend::{Backend, NativeSessions};
use ora_contracts::*;
use pretty_assertions::assert_eq;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CLAUDE_SESSION_ID: &str = "3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f";
const OPENCODE_SESSION_ID: &str = "ses_e2efixture01";
const PI_SESSION_ID: &str = "01a2270e-d805-77e5-9ab7-daa76c9cab00";
const CODEAGENT_SESSION_ID: &str = "93a504a8-3790-48bd-9628-f46ca840d55a";
/// Epoch milliseconds for 2026-09-21T18:13:20Z, the fixture's base time.
const OC_T0: i64 = 1_790_000_000_000;

/// Bounds each case so a stalled blocking worker fails instead of hanging the binary.
fn run_case(test: impl std::future::Future<Output = TestResult>) -> TestResult {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), test)
            .await
            .map_err(|_| "native session case timed out")?
    })
}

/// Writes a Claude Code project transcript whose cwd encoding matches the reader's decoder.
fn write_claude_store(config_dir: &Path) -> io::Result<()> {
    let projects = config_dir.join("projects");
    let cwd = config_dir.join("project-with spaces");
    let encoded: String = cwd
        .to_string_lossy()
        .chars()
        .map(|character| match character {
            '\\' | ':' | ' ' => '-',
            other => other,
        })
        .collect();
    let directory = projects.join(encoded);
    fs::create_dir_all(&directory)?;
    let cwd_text = cwd.to_string_lossy().into_owned();
    let lines = [
        serde_json::json!({
            "type": "user", "cwd": cwd_text, "sessionId": CLAUDE_SESSION_ID,
            "timestamp": "2026-11-20T08:00:00.000Z", "isSidechain": false,
            "message": {"role": "user", "content": "List the tests"}
        }),
        serde_json::json!({
            "type": "ai-title", "sessionId": CLAUDE_SESSION_ID, "aiTitle": "Fixture title"
        }),
        serde_json::json!({
            "type": "assistant", "cwd": cwd_text, "sessionId": CLAUDE_SESSION_ID,
            "timestamp": "2026-11-20T08:00:05.000Z", "isSidechain": false,
            "message": {
                "role": "assistant", "id": "msg_01",
                "model": "claude-sonnet-4-5",
                "content": [{"type": "text", "text": "There are 12 tests"}],
                "usage": {"input_tokens": 12, "output_tokens": 34}
            }
        }),
    ];
    let mut transcript = String::new();
    for line in lines {
        transcript.push_str(&line.to_string());
        transcript.push('\n');
    }
    fs::write(
        directory.join(format!("{CLAUDE_SESSION_ID}.jsonl")),
        transcript,
    )
}

/// Writes an OpenCode 2.x database with one parent session and a two-message conversation.
fn write_opencode_store(data_home: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let directory = data_home.join("opencode");
    fs::create_dir_all(&directory)?;
    let database = directory.join("opencode.db");
    let connection = rusqlite::Connection::open(&database)?;
    let assistant_data = serde_json::json!({
        "agent": "build",
        "model": {"id": "big-pickle", "providerID": "opencode"},
        "content": [{"type": "text", "text": "The parser splits"}]
    });
    connection.execute_batch(&format!(
        "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT,
             time_created INTEGER, time_updated INTEGER, tokens_input INTEGER, tokens_output INTEGER,
             tokens_reasoning INTEGER, tokens_cache_read INTEGER, tokens_cache_write INTEGER,
             cost REAL, model TEXT);
         CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER,
             time_created INTEGER, time_updated INTEGER, data TEXT);
         INSERT INTO session_v2 VALUES ('{OPENCODE_SESSION_ID}', NULL, 'D:/ora-project', 'E2E fixture',
             {OC_T0}, {OC_T0}, 8305, 120, 0, 0, 0, 0.017919631, {});
         INSERT INTO session_message VALUES ('msg_1', '{OPENCODE_SESSION_ID}', 'user', 1, {OC_T0}, {OC_T0}, {});
         INSERT INTO session_message VALUES ('msg_2', '{OPENCODE_SESSION_ID}', 'assistant', 2, {}, {}, {});",
        sql_literal(r#"{"id":"big-pickle","providerID":"opencode"}"#),
        sql_literal(
            &serde_json::json!({"time": {"created": OC_T0}, "text": "Explain the parser"})
                .to_string(),
        ),
        OC_T0 + 1000,
        OC_T0 + 1000,
        sql_literal(&assistant_data.to_string()),
    ))?;
    Ok(())
}

/// Writes a Pi Agent v3 JSONL session under `<pi-sessions>/--D--circus--/`.
fn write_pi_store(pi_sessions: &Path) -> io::Result<()> {
    let project = pi_sessions.join("--D--circus--");
    fs::create_dir_all(&project)?;
    let lines = [
        serde_json::json!({
            "type": "session", "version": 3, "id": PI_SESSION_ID,
            "timestamp": "2026-11-29T10:00:00.000Z", "cwd": "D:\\circus"
        }),
        serde_json::json!({
            "type": "session_info", "id": "s1", "parentId": null,
            "timestamp": "2026-11-29T10:00:01.000Z", "name": "Pi E2E Session"
        }),
        serde_json::json!({
            "type": "message", "id": "u1", "parentId": "s1",
            "timestamp": "2026-11-29T10:00:02.000Z",
            "message": {"role": "user", "content": [{"type": "text", "text": "Check pi"}]}
        }),
        serde_json::json!({
            "type": "message", "id": "a1", "parentId": "u1",
            "timestamp": "2026-11-29T10:00:05.000Z",
            "message": {
                "role": "assistant", "model": "glm-5.4",
                "content": [{"type": "text", "text": "Pi looks healthy"}],
                "usage": {"input": 50, "output": 10, "cost": {"total": 0.002}}
            }
        }),
    ];
    let mut body = String::new();
    for line in lines {
        body.push_str(&line.to_string());
        body.push('\n');
    }
    fs::write(
        project.join(format!("2026-11-29T10-00-00-000Z_{PI_SESSION_ID}.jsonl")),
        body,
    )
}

/// Writes a CodeAgentCLI JSONL session under `<cac>/projects/C--Users-w00576782/`.
fn write_codeagent_store(config_dir: &Path) -> io::Result<()> {
    let project = config_dir.join("projects").join("C--Users-w00576782");
    fs::create_dir_all(&project)?;
    let lines = [
        serde_json::json!({
            "type": "system", "subtype": "init", "uuid": "c0", "parentUuid": null,
            "sessionId": CODEAGENT_SESSION_ID, "cwd": "C:\\Users\\w00576782",
            "timestamp": "2026-11-30T15:21:01.000+08:00", "version": "1.2615.02.05"
        }),
        serde_json::json!({
            "type": "user", "uuid": "c1", "parentUuid": "c0",
            "sessionId": CODEAGENT_SESSION_ID, "cwd": "C:\\Users\\w00576782",
            "timestamp": "2026-11-30T15:21:02.000+08:00", "isUserPrompt": true,
            "message": {"role": "user", "content": "Inspect CodeAgentCLI"}
        }),
        serde_json::json!({
            "type": "assistant", "uuid": "c2", "parentUuid": "c1",
            "sessionId": CODEAGENT_SESSION_ID, "timestamp": "2026-11-30T07:21:05.000Z",
            "_cac_modelId": "AI_Coding_DeepSeek_Auto",
            "message": {
                "id": "msg_cac_1", "role": "assistant", "model": "AI_Coding_DeepSeek_Auto",
                "content": [{"type": "text", "text": "CodeAgentCLI ready"}],
                "usage": {"input_tokens": 80, "output_tokens": 15}
            }
        }),
    ];
    let mut body = String::new();
    for line in lines {
        body.push_str(&line.to_string());
        body.push('\n');
    }
    fs::write(project.join(format!("{CODEAGENT_SESSION_ID}.jsonl")), body)
}

/// Quotes a string as a single-quoted SQL literal.
fn sql_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Returns the fixture environment that points all four agents at directories under `root`.
fn fixture_env(root: &Path) -> Vec<(String, OsString)> {
    vec![
        (
            "CLAUDE_CONFIG_DIR".to_string(),
            root.join("claude").as_os_str().to_os_string(),
        ),
        (
            "XDG_DATA_HOME".to_string(),
            root.join("data").as_os_str().to_os_string(),
        ),
        (
            "PI_CODING_AGENT_SESSION_DIR".to_string(),
            root.join("pi-sessions").as_os_str().to_os_string(),
        ),
        (
            "CODEAGENT3_CONFIG_DIR".to_string(),
            root.join("cac").as_os_str().to_os_string(),
        ),
    ]
}

/// Opens a Backend and a native session handle whose store lookup reads the fixture environment.
fn open_native_backend(
    setup: &DesktopTestSetup,
) -> Result<(Backend, NativeSessions), Box<dyn std::error::Error>> {
    let values = fixture_env(setup.root());
    let sessions = NativeSessions::with_lookup(move |name| {
        values
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    });
    let mut backend_paths = setup.backend_paths().clone();
    backend_paths.deno_path = env!("CARGO_BIN_EXE_fake-agent").into();
    let backend = Backend::open(backend_paths)?;
    Ok((backend, sessions))
}

/// Lists native sessions across Claude Code, OpenCode, Pi Agent, and CodeAgentCLI.
#[test]
fn backend_lists_sessions_from_all_native_stores() -> TestResult {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        write_claude_store(&setup.root().join("claude"))?;
        write_opencode_store(&setup.root().join("data"))?;
        write_pi_store(&setup.root().join("pi-sessions"))?;
        write_codeagent_store(&setup.root().join("cac"))?;
        let (_backend, sessions) = open_native_backend(&setup)?;
        let response = sessions.list(ListNativeSessionsRequest {}).await?;

        assert_eq!(response.sessions.len(), 4);
        let statuses: Vec<(&str, usize, &str)> = response
            .harnesses
            .iter()
            .map(|h| (h.id.as_str(), h.session_count, h.status.as_str()))
            .collect();
        assert_eq!(
            statuses,
            vec![
                ("claude_code", 1, "available"),
                ("opencode", 1, "available"),
                ("pi", 1, "available"),
                ("codeagentcli", 1, "available"),
            ]
        );
        // Newest first: CodeAgentCLI (11-30) > Pi (11-29) > Claude (11-20) > OpenCode (09-21).
        assert_eq!(
            response
                .sessions
                .iter()
                .map(|s| s.harness.as_str())
                .collect::<Vec<_>>(),
            vec!["codeagentcli", "pi", "claude_code", "opencode"]
        );
        Ok(())
    })
}

/// Reads transcript pages and renders the resume command across agents including CodeAgentCLI.
#[test]
fn backend_reads_transcripts_and_renders_resume_commands() -> TestResult {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        write_claude_store(&setup.root().join("claude"))?;
        write_opencode_store(&setup.root().join("data"))?;
        write_pi_store(&setup.root().join("pi-sessions"))?;
        write_codeagent_store(&setup.root().join("cac"))?;
        let (_backend, sessions) = open_native_backend(&setup)?;

        let claude_page = sessions
            .get_transcript(GetNativeTranscriptRequest {
                harness: "claude_code".to_owned(),
                native_session_id: CLAUDE_SESSION_ID.to_owned(),
                offset_entries: 0,
                max_entries: 50,
            })
            .await?;
        assert_eq!(claude_page.entries.len(), 2);

        let pi_page = sessions
            .get_transcript(GetNativeTranscriptRequest {
                harness: "pi".to_owned(),
                native_session_id: PI_SESSION_ID.to_owned(),
                offset_entries: 0,
                max_entries: 50,
            })
            .await?;
        assert_eq!(pi_page.entries.len(), 2);

        let cac_page = sessions
            .get_transcript(GetNativeTranscriptRequest {
                harness: "codeagentcli".to_owned(),
                native_session_id: CODEAGENT_SESSION_ID.to_owned(),
                offset_entries: 0,
                max_entries: 50,
            })
            .await?;
        assert_eq!(cac_page.entries.len(), 2);
        let [NativePart::Text { text }] = cac_page.entries[1].parts.as_slice() else {
            return Err("CodeAgentCLI assistant part is not text".into());
        };
        assert_eq!(text, "CodeAgentCLI ready");

        let resume = sessions.resume_command(GetNativeResumeCommandRequest {
            harness: "codeagentcli".to_owned(),
            native_session_id: CODEAGENT_SESSION_ID.to_owned(),
            cwd: "C:\\Users\\w00576782".to_owned(),
            shell: NativeResumeShell::PowerShell,
        })?;
        assert_eq!(
            resume.command,
            format!(
                "Set-Location -LiteralPath 'C:/Users/w00576782'; cac --resume {CODEAGENT_SESSION_ID}"
            )
        );
        Ok(())
    })
}

/// A sandbox with no agent files lists nothing and reports every known harness as not installed.
#[test]
fn backend_reports_agents_without_stores_as_not_installed() -> TestResult {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let (_backend, sessions) = open_native_backend(&setup)?;
        let response = sessions.list(ListNativeSessionsRequest {}).await?;

        assert_eq!(response.sessions, Vec::new());
        assert_eq!(
            response
                .harnesses
                .iter()
                .map(|h| (h.id.as_str(), h.status.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("claude_code", "not_installed"),
                ("opencode", "not_installed"),
                ("pi", "not_installed"),
                ("codeagentcli", "not_installed"),
            ]
        );
        Ok(())
    })
}
