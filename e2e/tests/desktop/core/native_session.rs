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
const CODEAGENT_SESSION_ID: &str = "7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f";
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
    // Claude Code encodes every path separator: `\` and `:` on Windows, `/` on POSIX.
    // Leaving `/` intact would make `projects.join(encoded)` an absolute path on Linux and
    // place the transcript outside the projects root.
    let encoded: String = cwd
        .to_string_lossy()
        .chars()
        .map(|character| match character {
            '\\' | '/' | ':' | ' ' => '-',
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

/// Writes a CodeAgentCLI JSONL session under `<cac>/projects/C--Users-dev/` with the
/// real-machine streaming shape: the first assistant chunk carries zero usage and the last
/// chunk carries the real counters (circus#1726).
fn write_codeagent_store(config_dir: &Path) -> io::Result<()> {
    let project = config_dir.join("projects").join("C--Users-dev");
    fs::create_dir_all(&project)?;
    let lines = [
        serde_json::json!({
            "type": "system", "subtype": "init", "parentUuid": null,
            "sessionId": CODEAGENT_SESSION_ID, "cwd": "C:\\Users\\dev",
            "timestamp": "2026-12-14T15:00:00.000+08:00", "version": "1.2615.02.05"
        }),
        serde_json::json!({
            "type": "user", "uuid": "c1", "parentUuid": null,
            "sessionId": CODEAGENT_SESSION_ID, "cwd": "C:\\Users\\dev",
            "timestamp": "2026-12-14T15:00:01.000+08:00", "isUserPrompt": true,
            "message": {"role": "user", "content": "Inspect CodeAgentCLI"}
        }),
        serde_json::json!({
            "type": "assistant", "uuid": "c2", "parentUuid": "c1",
            "sessionId": CODEAGENT_SESSION_ID, "timestamp": "2026-12-14T07:00:02.000Z",
            "_cac_modelId": "test-model-full-alias",
            "message": {"id": "msg_cac_1", "role": "assistant", "model": "test-model-short",
                "content": [{"type": "thinking", "thinking": "Inspecting."}],
                "usage": {"input_tokens": 0, "output_tokens": 0}}
        }),
        serde_json::json!({
            "type": "assistant", "uuid": "c3", "parentUuid": "c2",
            "sessionId": CODEAGENT_SESSION_ID, "timestamp": "2026-12-14T07:00:03.000Z",
            "_cac_modelId": "test-model-full-alias",
            "message": {"id": "msg_cac_1", "role": "assistant", "model": "test-model-short",
                "content": [{"type": "text", "text": "CodeAgentCLI ready"}],
                "usage": {"input_tokens": 80, "output_tokens": 15}}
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

/// Opens a Backend and takes its composed native session handle, pointing only store discovery
/// at the fixture environment; ownership keeps reading the real composed session repository.
fn open_native_backend(
    setup: &DesktopTestSetup,
) -> Result<(Backend, NativeSessions), Box<dyn std::error::Error>> {
    let values = fixture_env(setup.root());
    let mut backend_paths = setup.backend_paths().clone();
    backend_paths.deno_path = env!("CARGO_BIN_EXE_fake-agent").into();
    let backend = Backend::open(backend_paths)?;
    let sessions = backend.native_sessions().with_store_lookup(move |name| {
        values
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    });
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
        // Newest first: CodeAgentCLI (12-14) > Pi (11-29) > Claude (11-20) > OpenCode (09-21).
        assert_eq!(
            response
                .sessions
                .iter()
                .map(|s| s.harness.as_str())
                .collect::<Vec<_>>(),
            vec!["codeagentcli", "pi", "claude_code", "opencode"]
        );
        // D5 fail-closed: codeagentcli's ACP-id-to-store-id mapping is unverified, so its row
        // is `unknown` even with a complete empty projection; the other harnesses stay
        // `external` (circus#1960 review, circus#1967).
        let origins: Vec<(&str, &str)> = response
            .sessions
            .iter()
            .map(|s| (s.harness.as_str(), s.origin.as_str()))
            .collect();
        assert_eq!(
            origins,
            vec![
                ("codeagentcli", "unknown"),
                ("pi", "external"),
                ("claude_code", "external"),
                ("opencode", "external"),
            ]
        );
        Ok(())
    })
}

/// Reads transcript pages and renders the resume command across agents.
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

        let codeagent_page = sessions
            .get_transcript(GetNativeTranscriptRequest {
                harness: "codeagentcli".to_owned(),
                native_session_id: CODEAGENT_SESSION_ID.to_owned(),
                offset_entries: 0,
                max_entries: 50,
            })
            .await?;
        // The two streamed assistant chunks merge into one entry beside the user prompt.
        assert_eq!(codeagent_page.entries.len(), 2);

        // D5 fail-closed harness-wide: codeagentcli resume is refused until the official
        // plugin's id mapping is verified (circus#1967); the `codeagent --sessions` rendering
        // itself stays pinned by the backend's render-level test.
        let codeagent_refused = match sessions
            .resume_command(GetNativeResumeCommandRequest {
                harness: "codeagentcli".to_owned(),
                native_session_id: CODEAGENT_SESSION_ID.to_owned(),
                shell: NativeResumeShell::PowerShell,
            })
            .await
        {
            Ok(_) => return Err("codeagentcli resume must fail closed".into()),
            Err(error) => error,
        };
        assert_eq!(
            codeagent_refused.classification(),
            ora_backend::ErrorClassification::InvalidRequest
        );
        // The fail-closed gate precedes the store lookup: an id absent from the store is still
        // refused with InvalidRequest, never a store-derived NotFound.
        let codeagent_absent = match sessions
            .resume_command(GetNativeResumeCommandRequest {
                harness: "codeagentcli".to_owned(),
                native_session_id: "00000000-0000-4000-8000-000000000000".to_owned(),
                shell: NativeResumeShell::PowerShell,
            })
            .await
        {
            Ok(_) => return Err("absent codeagentcli id must still fail closed".into()),
            Err(error) => error,
        };
        assert_eq!(
            codeagent_absent.classification(),
            ora_backend::ErrorClassification::InvalidRequest
        );

        let resume = sessions
            .resume_command(GetNativeResumeCommandRequest {
                harness: "pi".to_owned(),
                native_session_id: PI_SESSION_ID.to_owned(),
                shell: NativeResumeShell::PowerShell,
            })
            .await?;
        // The directory comes from the Pi store's own header record, not from the request.
        assert_eq!(
            resume.command,
            format!(
                "Set-Location -LiteralPath 'D:/circus' -ErrorAction Stop; pi --session {PI_SESSION_ID}"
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

/// A native session that Ora's binding history proves it created is marked `ora` in the list
/// and its resume command is refused, while an unbound session in the same store stays resumable.
#[test]
fn backend_marks_ora_owned_sessions_and_refuses_their_resume() -> TestResult {
    use ora_application::SessionRepository;
    use ora_db::{
        DatabaseBootstrapper, DatabaseLocation, SqliteSessionRepository, default_migration_catalog,
    };
    use ora_domain::{AgentRef, AuditFields, Session, SessionId, WorkspaceId};

    run_case(async {
        let setup = DesktopTestSetup::new()?;
        write_claude_store(&setup.root().join("claude"))?;
        let (backend, sessions) = open_native_backend(&setup)?;

        // Bind an Ora session to the fixture's native Claude session id.
        backend.projects().create(CreateProjectRequest {
            name: "Native ownership".to_string(),
            main_workspace_path: setup.root().to_string_lossy().into_owned(),
        })?;
        let workspace_id = backend
            .workspaces()
            .list(ListWorkspacesRequest {})?
            .workspaces
            .remove(0)
            .id;
        let database = setup.backend_paths().app_data_directory.join("ora.sqlite3");
        let pool = DatabaseBootstrapper::system().bootstrap_repository_pool(
            &DatabaseLocation::path(&database),
            &default_migration_catalog()?,
        )?;
        SqliteSessionRepository::new(pool).create_session(Session::new(
            SessionId::new("session-ownership"),
            WorkspaceId::new(workspace_id.clone()),
            AgentRef::parse("official/ora-space.claude")?,
            CLAUDE_SESSION_ID,
            ora_domain::SessionStatus::Stopped,
            ora_domain::SessionMcpSelection::Automatic,
            AuditFields::new(1, 1, false),
        ))?;

        // Write the Meta history header the runtime writes at session creation, so the
        // ownership projection is complete and the refusal below is proven by ownership,
        // not by an incomplete projection.
        let sessions_root = setup.backend_paths().app_data_directory.join("sessions");
        let history_path = ora_history::history_path(&sessions_root, "session-ownership")?;
        fs::create_dir_all(history_path.parent().ok_or("history path has no parent")?)?;
        let meta = ora_history::HistoryRecord::Meta(ora_history::SessionMeta {
            schema_version: ora_history::SCHEMA_VERSION,
            session_id: "session-ownership".into(),
            workspace_id: workspace_id.clone(),
            agent_ref: AgentRef::parse("official/ora-space.claude")?,
            agent_session_id: CLAUDE_SESSION_ID.into(),
            cwd: setup.root().into(),
        });
        let line = ora_history::HistoryLine::new("2026-11-20T10:00:00+08:00", 0, meta);
        fs::write(
            history_path,
            format!("{}{}", serde_json::to_string(&line)?, '\n'),
        )?;

        let response = sessions.list(ListNativeSessionsRequest {}).await?;
        let row = response
            .sessions
            .iter()
            .find(|session| session.native_session_id == CLAUDE_SESSION_ID)
            .ok_or("fixture session missing from list")?;
        assert_eq!(row.origin, "ora");

        let error = match sessions
            .resume_command(GetNativeResumeCommandRequest {
                harness: "claude_code".to_owned(),
                native_session_id: CLAUDE_SESSION_ID.to_owned(),
                shell: NativeResumeShell::PowerShell,
            })
            .await
        {
            Ok(_) => return Err("Ora-owned session must not be resumable".into()),
            Err(error) => error,
        };
        assert_eq!(
            error.classification(),
            ora_backend::ErrorClassification::InvalidRequest
        );
        Ok(())
    })
}

/// Writes one Claude Code JSONL transcript under `config_dir` for the given session id.
fn write_claude_session_transcript(
    config_dir: &Path,
    session_id: &str,
    timestamp: &str,
) -> io::Result<()> {
    let projects = config_dir.join("projects");
    let cwd = config_dir.join("project-with spaces");
    let encoded: String = cwd
        .to_string_lossy()
        .chars()
        .map(|character| match character {
            '\\' | '/' | ':' | ' ' => '-',
            other => other,
        })
        .collect();
    let directory = projects.join(encoded);
    fs::create_dir_all(&directory)?;
    let cwd_text = cwd.to_string_lossy().into_owned();
    let lines = [
        serde_json::json!({
            "type": "user", "cwd": cwd_text, "sessionId": session_id,
            "timestamp": timestamp, "isSidechain": false,
            "message": {"role": "user", "content": "Inspect rebuilt session"}
        }),
        serde_json::json!({
            "type": "assistant", "cwd": cwd_text, "sessionId": session_id,
            "timestamp": timestamp, "isSidechain": false,
            "message": {
                "role": "assistant", "id": format!("msg_{session_id}"),
                "model": "claude-sonnet-4-5",
                "content": [{"type": "text", "text": "Done"}],
                "usage": {"input_tokens": 10, "output_tokens": 20}
            }
        }),
    ];
    let mut transcript = String::new();
    for line in lines {
        transcript.push_str(&line.to_string());
        transcript.push('\n');
    }
    fs::write(directory.join(format!("{session_id}.jsonl")), transcript)
}

/// Asserts that `origin` matches in `NativeSessions::list` and that resume is refused unless
/// `expected_origin` is `"external"`.
async fn assert_native_ownership(
    sessions: &NativeSessions,
    harness: &str,
    native_session_id: &str,
    expected_origin: &str,
) -> TestResult {
    let list = sessions.list(ListNativeSessionsRequest {}).await?;
    let row = list
        .sessions
        .iter()
        .find(|item| item.harness == harness && item.native_session_id == native_session_id)
        .ok_or_else(|| format!("missing native session {harness}/{native_session_id}"))?;
    assert_eq!(row.origin, expected_origin);

    let resume = sessions
        .resume_command(GetNativeResumeCommandRequest {
            harness: harness.to_owned(),
            native_session_id: native_session_id.to_owned(),
            shell: NativeResumeShell::PowerShell,
        })
        .await;
    match expected_origin {
        "ora" => {
            let error = match resume {
                Ok(_) => return Err("Ora-owned native session must refuse resume".into()),
                Err(error) => error,
            };
            assert!(
                matches!(
                    error.classification(),
                    ora_backend::ErrorClassification::InvalidRequest
                        | ora_backend::ErrorClassification::HostUnavailable
                ),
                "unexpected error classification for Ora-owned session: {:?}",
                error.classification()
            );
        }
        "unknown" => {
            let error = match resume {
                Ok(_) => return Err("unknown-origin native session must refuse resume".into()),
                Err(error) => error,
            };
            assert_eq!(
                error.classification(),
                ora_backend::ErrorClassification::HostUnavailable
            );
        }
        "external" => {
            assert!(resume.is_ok(), "external session must stay resumable");
        }
        other => return Err(format!("unexpected expected_origin: {other}").into()),
    }
    Ok(())
}

/// Same-agent rebuild history (`AgentSwitched` with `from == to` + `HandoffDelivered`) keeps
/// every rotated id visible in session diagnostics and marked `ora` in the native session browser
/// across single rebuild, consecutive rebuilds, and rebuild followed by a cross-agent switch.
#[test]
fn backend_preserves_diagnostics_and_ownership_across_same_agent_rebuilds_and_switch() -> TestResult
{
    use ora_application::SessionRepository;
    use ora_db::{
        DatabaseBootstrapper, DatabaseLocation, SqliteSessionRepository, default_migration_catalog,
    };
    use ora_domain::{AgentRef, AuditFields, Session, SessionId, WorkspaceId};
    use ora_history::{AgentSwitch, HistoryLine, HistoryRecord, SCHEMA_VERSION, SessionMeta};

    run_case(async {
        const REBUILT_1: &str = "4a8b2d10-1111-4b1a-9c33-2a1b0c9d8e71";
        const REBUILT_2: &str = "4a8b2d10-2222-4b1a-9c33-2a1b0c9d8e72";
        const EXTERNAL_ID: &str = "4a8b2d10-9999-4b1a-9c33-2a1b0c9d8e79";

        let setup = DesktopTestSetup::new()?;
        let claude_root = setup.root().join("claude");
        write_claude_session_transcript(&claude_root, CLAUDE_SESSION_ID, "2026-11-20T08:00:00Z")?;
        write_claude_session_transcript(&claude_root, REBUILT_1, "2026-11-20T09:00:00Z")?;
        write_claude_session_transcript(&claude_root, REBUILT_2, "2026-11-20T10:00:00Z")?;
        write_claude_session_transcript(&claude_root, EXTERNAL_ID, "2026-11-20T11:00:00Z")?;
        write_opencode_store(&setup.root().join("data"))?;
        let (backend, native_sessions) = open_native_backend(&setup)?;

        backend.projects().create(CreateProjectRequest {
            name: "Rebuilt binding ownership".to_string(),
            main_workspace_path: setup.root().to_string_lossy().into_owned(),
        })?;
        let workspace_id = backend
            .workspaces()
            .list(ListWorkspacesRequest {})?
            .workspaces
            .remove(0)
            .id;
        let database = setup.backend_paths().app_data_directory.join("ora.sqlite3");
        let pool = DatabaseBootstrapper::system().bootstrap_repository_pool(
            &DatabaseLocation::path(&database),
            &default_migration_catalog()?,
        )?;
        let repository = SqliteSessionRepository::new(pool);
        let claude_ref = AgentRef::parse("official/ora-space.claude")?;
        let opencode_ref = AgentRef::parse("official/ora-space.opencode")?;
        let session_id = SessionId::new("session-rebuilt-chain");
        repository.create_session(Session::new(
            session_id.clone(),
            WorkspaceId::new(workspace_id.clone()),
            claude_ref.clone(),
            CLAUDE_SESSION_ID,
            ora_domain::SessionStatus::Stopped,
            ora_domain::SessionMcpSelection::Automatic,
            AuditFields::new(1, 1, /*is_deleted*/ false),
        ))?;

        let sessions_root = setup.backend_paths().app_data_directory.join("sessions");
        let history_path = ora_history::history_path(&sessions_root, session_id.as_ref())?;
        fs::create_dir_all(history_path.parent().ok_or("history path has no parent")?)?;
        let write_lines = |records: &[(u32, &str, HistoryRecord)]| -> TestResult {
            let mut body = String::new();
            for (seq, at, record) in records {
                let line = HistoryLine::new(*at, *seq, record.clone());
                body.push_str(&serde_json::to_string(&line)?);
                body.push('\n');
            }
            fs::write(&history_path, body)?;
            Ok(())
        };

        // 1. Single same-agent rebuild: CLAUDE_SESSION_ID -> REBUILT_1.
        let mut records = vec![
            (
                0,
                "2026-11-20T08:00:00+08:00",
                HistoryRecord::Meta(SessionMeta {
                    schema_version: SCHEMA_VERSION,
                    session_id: session_id.to_string(),
                    workspace_id: workspace_id.clone(),
                    agent_ref: claude_ref.clone(),
                    agent_session_id: CLAUDE_SESSION_ID.into(),
                    cwd: setup.root().into(),
                }),
            ),
            (
                1,
                "2026-11-20T09:00:00+08:00",
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: claude_ref.clone(),
                    to: claude_ref.clone(),
                    agent_session_id: REBUILT_1.into(),
                }),
            ),
            (
                2,
                "2026-11-20T09:00:01+08:00",
                HistoryRecord::HandoffDelivered {
                    agent_session_id: REBUILT_1.into(),
                },
            ),
        ];
        write_lines(&records)?;
        repository.update_session_binding(&session_id, claude_ref.clone(), REBUILT_1, 2)?;

        let single = backend
            .sessions()
            .bindings(GetSessionBindingsRequest {
                session_ids: vec![session_id.to_string()],
            })
            .await?;
        assert_eq!(
            single,
            GetSessionBindingsResponse {
                sessions: vec![SessionBindings::Available {
                    session_id: session_id.to_string(),
                    history: BindingHistoryState::Readable,
                    segments: vec![
                        SessionBindingSegment {
                            key: "history:0".into(),
                            agent_ref: claude_ref.to_string(),
                            agent_session_id: CLAUDE_SESSION_ID.into(),
                            recorded_at: Some("2026-11-20T08:00:00+08:00".into()),
                            current: false,
                        },
                        SessionBindingSegment {
                            key: "history:1".into(),
                            agent_ref: claude_ref.to_string(),
                            agent_session_id: REBUILT_1.into(),
                            recorded_at: Some("2026-11-20T09:00:00+08:00".into()),
                            current: true,
                        },
                    ],
                    file_limit_exceeded: None,
                }],
            }
        );
        assert_native_ownership(&native_sessions, "claude_code", CLAUDE_SESSION_ID, "ora").await?;
        assert_native_ownership(&native_sessions, "claude_code", REBUILT_1, "ora").await?;
        assert_native_ownership(&native_sessions, "claude_code", EXTERNAL_ID, "external").await?;

        // 2. Second consecutive same-agent rebuild: REBUILT_1 -> REBUILT_2.
        records.push((
            3,
            "2026-11-20T10:00:00+08:00",
            HistoryRecord::AgentSwitched(AgentSwitch {
                from: claude_ref.clone(),
                to: claude_ref.clone(),
                agent_session_id: REBUILT_2.into(),
            }),
        ));
        records.push((
            4,
            "2026-11-20T10:00:01+08:00",
            HistoryRecord::HandoffDelivered {
                agent_session_id: REBUILT_2.into(),
            },
        ));
        write_lines(&records)?;
        repository.update_session_binding(&session_id, claude_ref.clone(), REBUILT_2, 3)?;

        let consecutive = backend
            .sessions()
            .bindings(GetSessionBindingsRequest {
                session_ids: vec![session_id.to_string()],
            })
            .await?;
        assert_eq!(
            consecutive,
            GetSessionBindingsResponse {
                sessions: vec![SessionBindings::Available {
                    session_id: session_id.to_string(),
                    history: BindingHistoryState::Readable,
                    segments: vec![
                        SessionBindingSegment {
                            key: "history:0".into(),
                            agent_ref: claude_ref.to_string(),
                            agent_session_id: CLAUDE_SESSION_ID.into(),
                            recorded_at: Some("2026-11-20T08:00:00+08:00".into()),
                            current: false,
                        },
                        SessionBindingSegment {
                            key: "history:1".into(),
                            agent_ref: claude_ref.to_string(),
                            agent_session_id: REBUILT_1.into(),
                            recorded_at: Some("2026-11-20T09:00:00+08:00".into()),
                            current: false,
                        },
                        SessionBindingSegment {
                            key: "history:3".into(),
                            agent_ref: claude_ref.to_string(),
                            agent_session_id: REBUILT_2.into(),
                            recorded_at: Some("2026-11-20T10:00:00+08:00".into()),
                            current: true,
                        },
                    ],
                    file_limit_exceeded: None,
                }],
            }
        );
        for id in [CLAUDE_SESSION_ID, REBUILT_1, REBUILT_2] {
            assert_native_ownership(&native_sessions, "claude_code", id, "ora").await?;
        }

        // 3. Cross-agent switch after rebuilds: claude/REBUILT_2 -> opencode/OPENCODE_SESSION_ID.
        records.push((
            5,
            "2026-11-20T11:00:00+08:00",
            HistoryRecord::AgentSwitched(AgentSwitch {
                from: claude_ref.clone(),
                to: opencode_ref.clone(),
                agent_session_id: OPENCODE_SESSION_ID.into(),
            }),
        ));
        records.push((
            6,
            "2026-11-20T11:00:01+08:00",
            HistoryRecord::HandoffDelivered {
                agent_session_id: OPENCODE_SESSION_ID.into(),
            },
        ));
        write_lines(&records)?;
        repository.update_session_binding(
            &session_id,
            opencode_ref.clone(),
            OPENCODE_SESSION_ID,
            4,
        )?;

        let switched = backend
            .sessions()
            .bindings(GetSessionBindingsRequest {
                session_ids: vec![session_id.to_string()],
            })
            .await?;
        assert_eq!(
            switched,
            GetSessionBindingsResponse {
                sessions: vec![SessionBindings::Available {
                    session_id: session_id.to_string(),
                    history: BindingHistoryState::Readable,
                    segments: vec![
                        SessionBindingSegment {
                            key: "history:0".into(),
                            agent_ref: claude_ref.to_string(),
                            agent_session_id: CLAUDE_SESSION_ID.into(),
                            recorded_at: Some("2026-11-20T08:00:00+08:00".into()),
                            current: false,
                        },
                        SessionBindingSegment {
                            key: "history:1".into(),
                            agent_ref: claude_ref.to_string(),
                            agent_session_id: REBUILT_1.into(),
                            recorded_at: Some("2026-11-20T09:00:00+08:00".into()),
                            current: false,
                        },
                        SessionBindingSegment {
                            key: "history:3".into(),
                            agent_ref: claude_ref.to_string(),
                            agent_session_id: REBUILT_2.into(),
                            recorded_at: Some("2026-11-20T10:00:00+08:00".into()),
                            current: false,
                        },
                        SessionBindingSegment {
                            key: "history:5".into(),
                            agent_ref: opencode_ref.to_string(),
                            agent_session_id: OPENCODE_SESSION_ID.into(),
                            recorded_at: Some("2026-11-20T11:00:00+08:00".into()),
                            current: true,
                        },
                    ],
                    file_limit_exceeded: None,
                }],
            }
        );
        for id in [CLAUDE_SESSION_ID, REBUILT_1, REBUILT_2] {
            assert_native_ownership(&native_sessions, "claude_code", id, "ora").await?;
        }
        assert_native_ownership(&native_sessions, "opencode", OPENCODE_SESSION_ID, "ora").await?;
        assert_native_ownership(&native_sessions, "claude_code", EXTERNAL_ID, "external").await?;
        Ok(())
    })
}

/// A v2 history whose intermediate pre-upgrade rebuild was never recorded remains `Readable`
/// after a post-upgrade rebuild appends `AgentSwitched` (`from == to`), without fabricating or
/// backfilling the previously lost id.
#[test]
fn backend_keeps_pre_upgrade_unrecorded_rebuilds_readable_without_backfilling_lost_ids()
-> TestResult {
    use ora_application::SessionRepository;
    use ora_db::{
        DatabaseBootstrapper, DatabaseLocation, SqliteSessionRepository, default_migration_catalog,
    };
    use ora_domain::{AgentRef, AuditFields, Session, SessionId, WorkspaceId};
    use ora_history::{AgentSwitch, HistoryLine, HistoryRecord, SCHEMA_VERSION, SessionMeta};

    run_case(async {
        const LOST_PRE_UPGRADE_ID: &str = "5b7c3e20-1111-4b1a-9c33-2a1b0c9d8e71";
        const POST_UPGRADE_ID: &str = "5b7c3e20-2222-4b1a-9c33-2a1b0c9d8e72";

        assert_eq!(SCHEMA_VERSION, 2);

        let setup = DesktopTestSetup::new()?;
        let claude_root = setup.root().join("claude");
        write_claude_session_transcript(&claude_root, CLAUDE_SESSION_ID, "2026-11-20T08:00:00Z")?;
        write_claude_session_transcript(&claude_root, LOST_PRE_UPGRADE_ID, "2026-11-20T09:00:00Z")?;
        write_claude_session_transcript(&claude_root, POST_UPGRADE_ID, "2026-11-20T10:00:00Z")?;
        let (backend, native_sessions) = open_native_backend(&setup)?;

        backend.projects().create(CreateProjectRequest {
            name: "Pre-upgrade rebuild compatibility".to_string(),
            main_workspace_path: setup.root().to_string_lossy().into_owned(),
        })?;
        let workspace_id = backend
            .workspaces()
            .list(ListWorkspacesRequest {})?
            .workspaces
            .remove(0)
            .id;
        let database = setup.backend_paths().app_data_directory.join("ora.sqlite3");
        let pool = DatabaseBootstrapper::system().bootstrap_repository_pool(
            &DatabaseLocation::path(&database),
            &default_migration_catalog()?,
        )?;
        let repository = SqliteSessionRepository::new(pool);
        let claude_ref = AgentRef::parse("official/ora-space.claude")?;
        let session_id = SessionId::new("session-pre-upgrade-rebuild");
        // Pre-upgrade row moved CLAUDE_SESSION_ID -> LOST_PRE_UPGRADE_ID without a JSONL record,
        // and a post-upgrade rebuild then moved it to POST_UPGRADE_ID with AgentSwitched(A->A).
        repository.create_session(Session::new(
            session_id.clone(),
            WorkspaceId::new(workspace_id.clone()),
            claude_ref.clone(),
            CLAUDE_SESSION_ID,
            ora_domain::SessionStatus::Stopped,
            ora_domain::SessionMcpSelection::Automatic,
            AuditFields::new(1, 1, /*is_deleted*/ false),
        ))?;
        repository.update_session_binding(
            &session_id,
            claude_ref.clone(),
            LOST_PRE_UPGRADE_ID,
            2,
        )?;
        repository.update_session_binding(&session_id, claude_ref.clone(), POST_UPGRADE_ID, 3)?;

        let sessions_root = setup.backend_paths().app_data_directory.join("sessions");
        let history_path = ora_history::history_path(&sessions_root, session_id.as_ref())?;
        fs::create_dir_all(history_path.parent().ok_or("history path has no parent")?)?;
        let lines = [
            HistoryLine::new(
                "2026-11-20T08:00:00+08:00",
                0,
                HistoryRecord::Meta(SessionMeta {
                    schema_version: SCHEMA_VERSION,
                    session_id: session_id.to_string(),
                    workspace_id,
                    agent_ref: claude_ref.clone(),
                    agent_session_id: CLAUDE_SESSION_ID.into(),
                    cwd: setup.root().into(),
                }),
            ),
            HistoryLine::new(
                "2026-11-20T10:00:00+08:00",
                1,
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: claude_ref.clone(),
                    to: claude_ref.clone(),
                    agent_session_id: POST_UPGRADE_ID.into(),
                }),
            ),
            HistoryLine::new(
                "2026-11-20T10:00:01+08:00",
                2,
                HistoryRecord::HandoffDelivered {
                    agent_session_id: POST_UPGRADE_ID.into(),
                },
            ),
        ];
        let mut body = String::new();
        for line in lines {
            body.push_str(&serde_json::to_string(&line)?);
            body.push('\n');
        }
        fs::write(&history_path, &body)?;

        let bindings = backend
            .sessions()
            .bindings(GetSessionBindingsRequest {
                session_ids: vec![session_id.to_string()],
            })
            .await?;
        assert_eq!(
            bindings,
            GetSessionBindingsResponse {
                sessions: vec![SessionBindings::Available {
                    session_id: session_id.to_string(),
                    history: BindingHistoryState::Readable,
                    segments: vec![
                        SessionBindingSegment {
                            key: "history:0".into(),
                            agent_ref: claude_ref.to_string(),
                            agent_session_id: CLAUDE_SESSION_ID.into(),
                            recorded_at: Some("2026-11-20T08:00:00+08:00".into()),
                            current: false,
                        },
                        SessionBindingSegment {
                            key: "history:1".into(),
                            agent_ref: claude_ref.to_string(),
                            agent_session_id: POST_UPGRADE_ID.into(),
                            recorded_at: Some("2026-11-20T10:00:00+08:00".into()),
                            current: true,
                        },
                    ],
                    file_limit_exceeded: None,
                }],
            }
        );
        // The lost pre-upgrade id is neither backfilled into the JSONL nor synthesized as a segment.
        assert_eq!(fs::read_to_string(&history_path)?, body);
        assert_native_ownership(&native_sessions, "claude_code", CLAUDE_SESSION_ID, "ora").await?;
        assert_native_ownership(&native_sessions, "claude_code", POST_UPGRADE_ID, "ora").await?;
        Ok(())
    })
}

/// Unregistered `agent_ref` rebuilt bindings preserve D5 ownership priority and id-narrowed
/// fail-closed behavior: matching ids without a registered proof are marked `"unknown"` and refuse
/// resume, ids also proven by a registered binding stay `"ora"` and refuse resume, and unrelated
/// ids stay `"external"` and remain resumable.
#[test]
fn backend_preserves_d5_priority_for_unregistered_rebuilt_bindings() -> TestResult {
    use ora_application::SessionRepository;
    use ora_db::{
        DatabaseBootstrapper, DatabaseLocation, SqliteSessionRepository, default_migration_catalog,
    };
    use ora_domain::{AgentRef, AuditFields, Session, SessionId, WorkspaceId};
    use ora_history::{AgentSwitch, HistoryLine, HistoryRecord, SCHEMA_VERSION, SessionMeta};

    run_case(async {
        const UNREGISTERED_ONLY_OLD_ID: &str = "6c8d4f30-1111-4b1a-9c33-2a1b0c9d8e71";
        const UNREGISTERED_ONLY_CUR_ID: &str = "6c8d4f30-2222-4b1a-9c33-2a1b0c9d8e72";
        const SHARED_PROVEN_ID: &str = "6c8d4f30-3333-4b1a-9c33-2a1b0c9d8e73";
        const UNRELATED_EXTERNAL_ID: &str = "6c8d4f30-9999-4b1a-9c33-2a1b0c9d8e79";

        let setup = DesktopTestSetup::new()?;
        let claude_root = setup.root().join("claude");
        for (id, ts) in [
            (CLAUDE_SESSION_ID, "2026-11-20T08:00:00Z"),
            (UNREGISTERED_ONLY_OLD_ID, "2026-11-20T08:30:00Z"),
            (UNREGISTERED_ONLY_CUR_ID, "2026-11-20T09:00:00Z"),
            (SHARED_PROVEN_ID, "2026-11-20T09:30:00Z"),
            (UNRELATED_EXTERNAL_ID, "2026-11-20T10:00:00Z"),
        ] {
            write_claude_session_transcript(&claude_root, id, ts)?;
        }
        let (backend, native_sessions) = open_native_backend(&setup)?;

        backend.projects().create(CreateProjectRequest {
            name: "Unregistered rebuilt binding priority".to_string(),
            main_workspace_path: setup.root().to_string_lossy().into_owned(),
        })?;
        let workspace_id = backend
            .workspaces()
            .list(ListWorkspacesRequest {})?
            .workspaces
            .remove(0)
            .id;
        let database = setup.backend_paths().app_data_directory.join("ora.sqlite3");
        let pool = DatabaseBootstrapper::system().bootstrap_repository_pool(
            &DatabaseLocation::path(&database),
            &default_migration_catalog()?,
        )?;
        let repository = SqliteSessionRepository::new(pool);
        let sessions_root = setup.backend_paths().app_data_directory.join("sessions");

        // 1. Registered Claude session rebuilt from CLAUDE_SESSION_ID -> SHARED_PROVEN_ID.
        let claude_ref = AgentRef::parse("official/ora-space.claude")?;
        let registered_session = SessionId::new("session-registered-rebuilt");
        repository.create_session(Session::new(
            registered_session.clone(),
            WorkspaceId::new(workspace_id.clone()),
            claude_ref.clone(),
            SHARED_PROVEN_ID,
            ora_domain::SessionStatus::Stopped,
            ora_domain::SessionMcpSelection::Automatic,
            AuditFields::new(1, 2, /*is_deleted*/ false),
        ))?;
        let registered_path =
            ora_history::history_path(&sessions_root, registered_session.as_ref())?;
        fs::create_dir_all(
            registered_path
                .parent()
                .ok_or("history path has no parent")?,
        )?;
        let registered_lines = [
            HistoryLine::new(
                "2026-11-20T08:00:00+08:00",
                0,
                HistoryRecord::Meta(SessionMeta {
                    schema_version: SCHEMA_VERSION,
                    session_id: registered_session.to_string(),
                    workspace_id: workspace_id.clone(),
                    agent_ref: claude_ref.clone(),
                    agent_session_id: CLAUDE_SESSION_ID.into(),
                    cwd: setup.root().into(),
                }),
            ),
            HistoryLine::new(
                "2026-11-20T09:30:00+08:00",
                1,
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: claude_ref.clone(),
                    to: claude_ref,
                    agent_session_id: SHARED_PROVEN_ID.into(),
                }),
            ),
            HistoryLine::new(
                "2026-11-20T09:30:01+08:00",
                2,
                HistoryRecord::HandoffDelivered {
                    agent_session_id: SHARED_PROVEN_ID.into(),
                },
            ),
        ];
        let mut registered_body = String::new();
        for line in registered_lines {
            registered_body.push_str(&serde_json::to_string(&line)?);
            registered_body.push('\n');
        }
        fs::write(&registered_path, registered_body)?;

        // 2. Unregistered agent session whose Meta names SHARED_PROVEN_ID (colliding with the
        // registered session) and whose unregistered `from == to` rebuild segments name
        // UNREGISTERED_ONLY_OLD_ID and UNREGISTERED_ONLY_CUR_ID: the `unknown` verdict for the
        // old id must depend on the rebuild segment itself, not on Meta or the current row.
        let unregistered_ref = AgentRef::parse("community/custom.unregistered-agent")?;
        let unregistered_session = SessionId::new("session-unregistered-rebuilt");
        repository.create_session(Session::new(
            unregistered_session.clone(),
            WorkspaceId::new(workspace_id.clone()),
            unregistered_ref.clone(),
            UNREGISTERED_ONLY_CUR_ID,
            ora_domain::SessionStatus::Stopped,
            ora_domain::SessionMcpSelection::Automatic,
            AuditFields::new(1, 3, /*is_deleted*/ false),
        ))?;
        let unregistered_path =
            ora_history::history_path(&sessions_root, unregistered_session.as_ref())?;
        fs::create_dir_all(
            unregistered_path
                .parent()
                .ok_or("history path has no parent")?,
        )?;
        let unregistered_lines = [
            HistoryLine::new(
                "2026-11-20T08:30:00+08:00",
                0,
                HistoryRecord::Meta(SessionMeta {
                    schema_version: SCHEMA_VERSION,
                    session_id: unregistered_session.to_string(),
                    workspace_id,
                    agent_ref: unregistered_ref.clone(),
                    agent_session_id: SHARED_PROVEN_ID.into(),
                    cwd: setup.root().into(),
                }),
            ),
            HistoryLine::new(
                "2026-11-20T09:30:00+08:00",
                1,
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: unregistered_ref.clone(),
                    to: unregistered_ref.clone(),
                    agent_session_id: UNREGISTERED_ONLY_OLD_ID.into(),
                }),
            ),
            HistoryLine::new(
                "2026-11-20T09:30:01+08:00",
                2,
                HistoryRecord::HandoffDelivered {
                    agent_session_id: UNREGISTERED_ONLY_OLD_ID.into(),
                },
            ),
            HistoryLine::new(
                "2026-11-20T09:45:00+08:00",
                3,
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: unregistered_ref.clone(),
                    to: unregistered_ref,
                    agent_session_id: UNREGISTERED_ONLY_CUR_ID.into(),
                }),
            ),
            HistoryLine::new(
                "2026-11-20T09:45:01+08:00",
                4,
                HistoryRecord::HandoffDelivered {
                    agent_session_id: UNREGISTERED_ONLY_CUR_ID.into(),
                },
            ),
        ];
        let mut unregistered_body = String::new();
        for line in unregistered_lines {
            unregistered_body.push_str(&serde_json::to_string(&line)?);
            unregistered_body.push('\n');
        }
        fs::write(&unregistered_path, unregistered_body)?;

        // Proven by registered binding -> stays "ora" even when an unregistered binding also names
        // the same id (D5 priority), and resume is refused.
        assert_native_ownership(&native_sessions, "claude_code", CLAUDE_SESSION_ID, "ora").await?;
        assert_native_ownership(&native_sessions, "claude_code", SHARED_PROVEN_ID, "ora").await?;
        // OLD_ID is named only by an unregistered `from == to` rebuild segment, CUR_ID also by
        // the current row: both -> "unknown" and refused.
        assert_native_ownership(
            &native_sessions,
            "claude_code",
            UNREGISTERED_ONLY_OLD_ID,
            "unknown",
        )
        .await?;
        assert_native_ownership(
            &native_sessions,
            "claude_code",
            UNREGISTERED_ONLY_CUR_ID,
            "unknown",
        )
        .await?;
        // Unrelated id is unaffected by unregistered bindings -> stays "external" and resumable.
        assert_native_ownership(
            &native_sessions,
            "claude_code",
            UNRELATED_EXTERNAL_ID,
            "external",
        )
        .await?;
        Ok(())
    })
}
