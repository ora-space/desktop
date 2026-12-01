//! Golden-fixture regression for the native session readers.
//!
//! Each fixture below is a redacted copy of a record shape observed in a real agent store
//! (verified with read-only probes against Claude Code `2.1.x` JSONL and OpenCode 2.x SQLite on
//! 2026-11-28). When an agent changes its on-disk format, the matching test fails here first,
//! with the exact field that moved, instead of surfacing as a silently empty session list.
//!
//! Nothing in this file reads or writes the developer's real agent directories.

use std::path::Path;

use ora_session_store::{
    HARNESS_CLAUDE_CODE, HARNESS_CODEAGENTCLI, HARNESS_PI, NativePart, NativeSessionStore,
    NativeUsage, SessionOrigin,
};
use pretty_assertions::assert_eq;
use rusqlite::Connection;

// ---------------------------------------------------------------------------
// Claude Code JSONL — one append-only file per session under projects/<encoded-cwd>/
// ---------------------------------------------------------------------------

/// Real Claude Code record shapes: a user prompt, an assistant message whose usage is repeated
/// across two content blocks, a tool_result, the `ai-title` record Claude writes for a session it
/// has named, a running `cost-state` snapshot, and a non-conversation `file-history-snapshot`
/// record that must not appear as a turn.
const CLAUDE_GOLDEN_JSONL: &[&str] = &[
    r#"{"parentUuid":null,"isSidechain":false,"userType":"external","cwd":"D:\\ora-project","sessionId":"3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f","version":"2.1.330","gitBranch":"main","type":"user","message":{"role":"user","content":"统计当前目录下的文件数"},"uuid":"u-1","timestamp":"2026-11-27T02:22:16.039Z"}"#,
    r#"{"parentUuid":"u-1","isSidechain":false,"cwd":"D:\\ora-project","sessionId":"3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f","version":"2.1.330","type":"assistant","message":{"id":"msg_01XkC","type":"message","role":"assistant","model":"deepseek-v4-1-flash-261017","content":[{"type":"thinking","thinking":"Let me list the directory.","signature":"eqQ="}],"stop_reason":null,"usage":{"input_tokens":25357,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":120,"service_tier":"standard"}},"uuid":"u-2","timestamp":"2026-11-27T02:22:19.377Z"}"#,
    // Same message id as the previous line: usage must NOT be counted twice.
    r#"{"parentUuid":"u-2","isSidechain":false,"cwd":"D:\\ora-project","sessionId":"3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f","version":"2.1.330","type":"assistant","message":{"id":"msg_01XkC","type":"message","role":"assistant","model":"deepseek-v4-1-flash-261017","content":[{"type":"tool_use","id":"toolu_01A","name":"Bash","input":{"command":"Get-ChildItem -Recurse | Measure-Object","description":"Count files"}}],"stop_reason":"tool_use","usage":{"input_tokens":25357,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":120}},"uuid":"u-3","timestamp":"2026-11-27T02:22:20.113Z"}"#,
    r#"{"parentUuid":"u-3","isSidechain":false,"cwd":"D:\\ora-project","sessionId":"3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f","version":"2.1.330","type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_01A","type":"tool_result","content":"Count : 42","is_error":false}]},"uuid":"u-4","timestamp":"2026-11-27T02:22:24.316Z"}"#,
    // The title Claude Code generated, in an `ai-title` record (field `aiTitle`).
    r#"{"type":"ai-title","aiTitle":"统计当前目录下的文件数","sessionId":"3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f"}"#,
    // A running snapshot of the session's cost; the last one written wins.
    r#"{"type":"cost-state","sessionId":"3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f","totalCostUSD":0.00316188,"totalAPIDuration":0,"totalAPIDurationWithoutRetries":0,"totalToolDuration":0,"totalLinesAdded":0,"totalLinesRemoved":0,"totalDuration":186543,"startTime":1795746136001,"modelUsage":{},"hasUnknownModelCost":false}"#,
    // Non-conversation bookkeeping records are skipped, never rendered.
    r#"{"type":"file-history-snapshot","snapshot":{"trackedFileBackups":{},"timestamp":"2026-11-27T02:22:24.316Z"},"messageId":"u-4"}"#,
];

fn write_claude_store(root: &Path, lines: &[&str]) {
    let dir = root.join("D--ora-project");
    std::fs::create_dir_all(&dir).unwrap();
    let mut body = lines.join("\n");
    body.push('\n');
    std::fs::write(dir.join("3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f.jsonl"), body).unwrap();
}

#[test]
fn claude_golden_records_list_and_render() {
    let root = tempfile::tempdir().unwrap();
    write_claude_store(root.path(), CLAUDE_GOLDEN_JSONL);
    let store = ora_session_store::NativeStore::Claude {
        root: root.path().to_path_buf(),
    };

    let sessions = store.list_sessions().unwrap();
    assert_eq!(sessions.len(), 1);
    let session = &sessions[0];
    assert_eq!(session.harness, HARNESS_CLAUDE_CODE);
    assert_eq!(session.origin, SessionOrigin::External);
    assert_eq!(
        session.native_session_id,
        "3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f"
    );
    // The encoded directory name is never decoded; `cwd` comes from the records.
    assert_eq!(session.cwd, "D:\\ora-project");
    // The title comes from the `ai-title` record; the prompt is the first user message.
    assert_eq!(session.title.as_deref(), Some("统计当前目录下的文件数"));
    assert_eq!(
        session.first_prompt.as_deref(),
        Some("统计当前目录下的文件数")
    );
    assert_eq!(session.model.as_deref(), Some("deepseek-v4-1-flash-261017"));
    assert_eq!(
        session.created_at.as_deref(),
        Some("2026-11-27T02:22:16.039Z")
    );
    assert_eq!(
        session.updated_at.as_deref(),
        Some("2026-11-27T02:22:24.316Z")
    );
    // Usage is deduplicated per message id; cost is the last `cost-state` snapshot.
    assert_eq!(
        session.usage,
        NativeUsage {
            input_tokens: 25357,
            output_tokens: 120,
            cost_usd: Some(0.00316188),
            ..NativeUsage::default()
        }
    );
    assert_eq!(session.subagent_count, 0);

    let read = store
        .read_transcript("3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f", 0, 50)
        .unwrap();
    let entries = &read.transcript.entries;
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0].role, "user");
    assert_eq!(
        entries[0].parts,
        vec![NativePart::Text {
            text: "统计当前目录下的文件数".to_owned()
        }]
    );
    assert_eq!(entries[1].role, "assistant");
    assert_eq!(
        entries[1].parts,
        vec![NativePart::Thinking {
            text: "Let me list the directory.".to_owned()
        }]
    );
    assert_eq!(
        entries[2].parts,
        vec![NativePart::ToolUse {
            id: "toolu_01A".to_owned(),
            name: "Bash".to_owned(),
            input: serde_json::json!({
                "command": "Get-ChildItem -Recurse | Measure-Object",
                "description": "Count files"
            }),
        }]
    );
    assert_eq!(
        entries[3].parts,
        vec![NativePart::ToolResult {
            tool_use_id: "toolu_01A".to_owned(),
            text: "Count : 42".to_owned(),
            is_error: false,
        }]
    );
    // Transcript usage is deduplicated the same way as the list.
    assert_eq!(read.transcript.usage.input_tokens, 25357);
    // The `ai-title`, `cost-state` and `file-history-snapshot` records are the three skipped
    // entries: not conversation, but their title and cost were still surfaced in the list.
    assert_eq!(read.transcript.skipped_entries, 3);
    assert!(!read.has_more);
}

// ---------------------------------------------------------------------------
// OpenCode 2.x SQLite — session_v2 + session_message (type column carries the role)
// ---------------------------------------------------------------------------

/// 2026-11-27T02:22:16.001Z in epoch milliseconds, matching the Claude fixture's wall clock.
/// This exact value appeared in a real 2.x `time.created` field.
const OC_T0: i64 = 1_795_746_136_001;

/// Real OpenCode 2.x shapes: a titled parent with a child (subagent) session; a first user
/// message that begins with a multi-kilobyte injected `<available_skills>` block; an assistant
/// message whose tool part carries output in `state.content[]`; and non-conversation rows
/// (`system`, `model-switched`) that must not appear.
fn write_opencode_v2_store(path: &Path) {
    let connection = Connection::open(path).unwrap();
    connection
        .execute_batch(&format!(
            "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT,
                title TEXT, time_created INTEGER, time_updated INTEGER, tokens_input INTEGER,
                tokens_output INTEGER, tokens_reasoning INTEGER, tokens_cache_read INTEGER,
                tokens_cache_write INTEGER, cost REAL, model TEXT);
             CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT,
                seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT);
             INSERT INTO session_v2 VALUES ('ses_de53080ffffenEUUe1zFFClXfb', NULL,
                'C:/Users/u/.ora/worktrees/dadb0e76', '统计当前目录下的文件数', {OC_T0}, {OC_T0},
                8305, 0, 0, 0, 0, 0.017919631, NULL);
             INSERT INTO session_v2 VALUES ('ses_child', 'ses_de53080ffffenEUUe1zFFClXfb',
                'C:/Users/u/.ora/worktrees/dadb0e76', NULL, {OC_T0}, {OC_T0}, 5, 5, 0, 0, 0, NULL, NULL);
             INSERT INTO session_v2 VALUES ('ses_ff127e09dffenvPd4xKSfrNq60', NULL, 'D:/ora-project',
                'New session - 2026-08-17T08:30:39.970Z', 1786955439970, 1786955439970,
                203818, 0, 0, 0, 0, 0.79020067,
                '{{\"id\":\"zhipu/glm-5.3\",\"providerID\":\"bluezone\"}}');
             INSERT INTO session_message VALUES ('m_sys', 'ses_de53080ffffenEUUe1zFFClXfb', 'system', 0,
                {OC_T0}, {OC_T0}, '{{\"text\":\"session started\"}}');
             INSERT INTO session_message VALUES ('msg_1', 'ses_de53080ffffenEUUe1zFFClXfb', 'user', 1,
                {OC_T0}, {OC_T0}, '{{\"time\":{{\"created\":{OC_T0}}},\"text\":\"<available_skills>\\nAvailable skills are listed below. When a task matches a skill, use it.\\n</available_skills>\\n\\n扫描当前目录下面的文件数\"}}');
             INSERT INTO session_message VALUES ('msg_2', 'ses_de53080ffffenEUUe1zFFClXfb', 'assistant', 2,
                {OC_T0}, {OC_T0}, '{{\"agent\":\"build\",\"model\":{{\"providerID\":\"blue\",\"id\":\"glm-5.3\",\"variant\":\"default\"}},\"content\":[
                  {{\"type\":\"reasoning\",\"text\":\"Let me count the files.\",\"time\":{{\"created\":{OC_T0},\"completed\":{OC_T0}}}}},
                  {{\"type\":\"tool\",\"id\":\"call_0faa9cb0155142ba80e4ba86\",\"name\":\"read\",\"state\":{{\"status\":\"completed\",\"input\":{{\"filePath\":\"D:\\\\ora-project\"}},\"content\":[{{\"type\":\"text\",\"text\":\"<path>D:/ora-project</path>\"}}]}}}}
                ]}}');
             INSERT INTO session_message VALUES ('m_switch', 'ses_de53080ffffenEUUe1zFFClXfb', 'model-switched', 3,
                {OC_T0}, {OC_T0}, '{{\"from\":{{\"id\":\"a\"}},\"to\":{{\"id\":\"b\"}}}}');",
        ))
        .unwrap();
}

#[test]
fn opencode_v2_golden_records_list_and_render() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("opencode.db");
    write_opencode_v2_store(&path);
    let store = ora_session_store::NativeStore::OpenCode {
        database: path.clone(),
    };

    let sessions = store.list_sessions().unwrap();
    // Two parents; the child session is counted, not listed.
    assert_eq!(sessions.len(), 2);
    assert_eq!(
        sessions[0].native_session_id,
        "ses_de53080ffffenEUUe1zFFClXfb"
    );
    assert_eq!(sessions[0].title.as_deref(), Some("统计当前目录下的文件数"));
    assert_eq!(sessions[0].cwd, "C:/Users/u/.ora/worktrees/dadb0e76");
    // The injected <available_skills> block is skipped: the prompt is what the user typed.
    assert_eq!(
        sessions[0].first_prompt.as_deref(),
        Some("扫描当前目录下面的文件数")
    );
    assert_eq!(sessions[0].model, None);
    assert_eq!(sessions[0].subagent_count, 1);
    assert_eq!(sessions[0].usage.input_tokens, 8305);
    assert_eq!(sessions[0].usage.cost_usd, Some(0.017919631));
    // The model column is a JSON object; only its id is surfaced.
    assert_eq!(sessions[1].model.as_deref(), Some("zhipu/glm-5.3"));
    assert_eq!(sessions[1].subagent_count, 0);

    let read = store
        .read_transcript("ses_de53080ffffenEUUe1zFFClXfb", 0, 50)
        .unwrap();
    let entries = &read.transcript.entries;
    // system and model-switched rows are not conversation turns.
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].role, "user");
    assert_eq!(
        entries[0].parts,
        vec![NativePart::Text {
            text: "<available_skills>\nAvailable skills are listed below. When a task matches a skill, use it.\n</available_skills>\n\n扫描当前目录下面的文件数".to_owned()
        }]
    );
    assert_eq!(entries[1].role, "assistant");
    assert_eq!(entries[1].model.as_deref(), Some("glm-5.3"));
    assert_eq!(
        entries[1].timestamp.as_deref(),
        Some("2026-11-27T02:22:16.001Z")
    );
    assert_eq!(
        entries[1].parts,
        vec![
            NativePart::Thinking {
                text: "Let me count the files.".to_owned()
            },
            NativePart::ToolResult {
                tool_use_id: "call_0faa9cb0155142ba80e4ba86".to_owned(),
                text: "<path>D:/ora-project</path>".to_owned(),
                is_error: false,
            },
        ]
    );
    assert!(!read.has_more);
}

/// A store that has been migrated to 2.x but whose session rows predate the message table is
/// read as having no messages rather than failing; this is the real "empty session" case that
/// accounts for a large share of rows in a long-lived database.
#[test]
fn opencode_v2_session_without_messages_lists_with_no_prompt() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("opencode.db");
    Connection::open(&path)
        .unwrap()
        .execute_batch(&format!(
            "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT,
                title TEXT, time_created INTEGER, time_updated INTEGER, tokens_input INTEGER,
                tokens_output INTEGER, tokens_reasoning INTEGER, tokens_cache_read INTEGER,
                tokens_cache_write INTEGER, cost REAL, model TEXT);
             CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT,
                seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT);
             INSERT INTO session_v2 VALUES ('ses_empty', NULL, 'D:/x', NULL, {OC_T0}, {OC_T0},
                0, 0, 0, 0, 0, NULL, NULL);"
        ))
        .unwrap();
    let store = ora_session_store::NativeStore::OpenCode { database: path };
    let sessions = store.list_sessions().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].title, None);
    assert_eq!(sessions[0].first_prompt, None);
    assert_eq!(sessions[0].message_count, 0);
    let read = store.read_transcript("ses_empty", 0, 50).unwrap();
    assert!(read.transcript.entries.is_empty());
}

// ---------------------------------------------------------------------------
// Pi Agent v3 JSONL — tree-structured sessions under ~/.pi/agent/sessions/<cwd>/
// ---------------------------------------------------------------------------

#[test]
fn pi_v3_golden_records_list_and_render() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("--C--Users-u--");
    std::fs::create_dir_all(&project).unwrap();
    let id = "01a2270e-d805-77e5-9ab7-daa76c9cab00";
    let lines = [
        r#"{"type":"session","version":3,"id":"01a2270e-d805-77e5-9ab7-daa76c9cab00","timestamp":"2026-11-29T11:26:53.957Z","cwd":"C:\\Users\\u"}"#,
        r#"{"type":"model_change","id":"700719a9","parentId":null,"timestamp":"2026-11-29T11:26:55.818Z","provider":"magpie","modelId":"blue/zhipu/glm-5.4"}"#,
        r#"{"type":"thinking_level_change","id":"d8e1ee28","parentId":"700719a9","timestamp":"2026-11-29T11:26:55.818Z","thinkingLevel":"max"}"#,
        r#"{"type":"message","id":"769054d6","parentId":"d8e1ee28","timestamp":"2026-11-29T11:27:00.473Z","message":{"role":"system","content":""}}"#,
        r#"{"type":"message","id":"e7522393","parentId":"769054d6","timestamp":"2026-11-29T11:27:00.474Z","message":{"role":"user","content":[{"type":"text","text":"hello"}],"timestamp":1795951620469}}"#,
        r#"{"type":"message","id":"b7c19c02","parentId":"e7522393","timestamp":"2026-11-29T11:27:02.000Z","message":{"role":"assistant","model":"blue/zhipu/glm-5.4","content":[{"type":"thinking","thinking":"Checking workspace."},{"type":"toolCall","id":"call_f1814ea4","name":"read","arguments":{"path":"D:\\project\\circus\\SKILL.md"}}],"usage":{"input":17093,"output":190,"cacheRead":0,"cacheWrite":0,"reasoning":96,"totalTokens":17283,"cost":{"total":0.0264945}}}}"#,
        r#"{"type":"message","id":"fdec3483","parentId":"b7c19c02","timestamp":"2026-11-29T11:27:03.000Z","message":{"role":"toolResult","toolCallId":"call_f1814ea4","toolName":"read","content":[{"type":"text","text":"Skill content"}],"isError":false}}"#,
    ];
    std::fs::write(
        project.join(format!("2026-11-29T11-26-53-957Z_{id}.jsonl")),
        format!("{}\n", lines.join("\n")),
    )
    .unwrap();

    let store = ora_session_store::NativeStore::Pi {
        root: root.path().to_path_buf(),
    };
    let sessions = store.list_sessions().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].harness, HARNESS_PI);
    assert_eq!(sessions[0].native_session_id, id);
    assert_eq!(sessions[0].cwd, "C:\\Users\\u");
    assert_eq!(sessions[0].first_prompt.as_deref(), Some("hello"));
    assert_eq!(sessions[0].model.as_deref(), Some("blue/zhipu/glm-5.4"));
    assert_eq!(sessions[0].message_count, 2);
    assert_eq!(sessions[0].branch_count, 1);
    assert_eq!(sessions[0].usage.input_tokens, 17093);
    assert_eq!(sessions[0].usage.reasoning_tokens, 96);

    let read = store.read_transcript(id, 0, 50).unwrap();
    assert_eq!(read.transcript.entries.len(), 3);
    assert_eq!(read.transcript.entries[0].role, "user");
    assert_eq!(read.transcript.entries[1].role, "assistant");
    assert_eq!(
        read.transcript.entries[2].parts,
        vec![NativePart::ToolResult {
            tool_use_id: "call_f1814ea4".to_owned(),
            text: "Skill content".to_owned(),
            is_error: false,
        }]
    );
}

// ---------------------------------------------------------------------------
// CodeAgentCLI JSONL — append-only event stream under $CODEAGENT3_CONFIG_DIR/projects/<enc>/
// ---------------------------------------------------------------------------

#[test]
fn codeagentcli_golden_records_list_and_render() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("C--Users-w00576782");
    std::fs::create_dir_all(&project).unwrap();
    let id = "93a504a8-3790-48bd-9628-f46ca840d55a";
    let lines = [
        r#"{"type":"system","subtype":"init","uuid":"u0","parentUuid":null,"sessionId":"93a504a8-3790-48bd-9628-f46ca840d55a","cwd":"C:\\Users\\w00576782","timestamp":"2026-11-30T15:21:01.305+08:00","version":"1.2615.02.05"}"#,
        r#"{"type":"user","uuid":"u1","parentUuid":"u0","sessionId":"93a504a8-3790-48bd-9628-f46ca840d55a","cwd":"C:\\Users\\w00576782","timestamp":"2026-11-30T15:21:02.000+08:00","isUserPrompt":true,"promptId":"p1","message":{"role":"user","content":"检查会话日志路径","model":{"modelID":"AI_Coding_DeepSeek_Auto","providerID":"openai"}}}"#,
        r#"{"type":"assistant","uuid":"u2","parentUuid":"u1","sessionId":"93a504a8-3790-48bd-9628-f46ca840d55a","timestamp":"2026-11-30T07:21:25.779Z","_cac_providerId":"w3","_cac_modelId":"AI_Coding_DeepSeek_Auto","message":{"id":"msg_1796023282989","role":"assistant","content":[{"type":"thinking","thinking":"Checking .cac layout","signature":"s"}],"model":"AI_Coding_DeepSeek_Auto","stop_reason":null,"usage":{"input_tokens":120,"output_tokens":30}}}"#,
        r#"{"type":"assistant","uuid":"u3","parentUuid":"u2","sessionId":"93a504a8-3790-48bd-9628-f46ca840d55a","timestamp":"2026-11-30T07:21:26.000Z","_cac_providerId":"w3","_cac_modelId":"AI_Coding_DeepSeek_Auto","message":{"id":"msg_1796023282989","role":"assistant","content":[{"type":"tool_use","id":"chatcmpl-tool-1","name":"Read","input":{"file_path":"~/.cac/history.jsonl"}}],"model":"AI_Coding_DeepSeek_Auto","stop_reason":"tool_use","usage":{"input_tokens":120,"output_tokens":30}}}"#,
        r#"{"type":"user","uuid":"u4","parentUuid":"u3","sessionId":"93a504a8-3790-48bd-9628-f46ca840d55a","timestamp":"2026-11-30T15:21:27.000+08:00","toolUseResult":{"bytes":64},"sourceToolAssistantUUID":"u3","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"chatcmpl-tool-1","content":"ok"}]}}"#,
        r#"{"type":"ai-title","aiTitle":"CodeAgent 会话路径","sessionId":"93a504a8-3790-48bd-9628-f46ca840d55a"}"#,
        r#"{"type":"queue-operation","uuid":"u5","parentUuid":"u4","timestamp":"2026-11-30T15:21:28.000+08:00"}"#,
    ];
    std::fs::write(
        project.join(format!("{id}.jsonl")),
        format!("{}\n", lines.join("\n")),
    )
    .unwrap();

    let store = ora_session_store::NativeStore::CodeAgentCli {
        root: root.path().to_path_buf(),
    };
    let sessions = store.list_sessions().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].harness, HARNESS_CODEAGENTCLI);
    assert_eq!(sessions[0].cwd, "C:\\Users\\w00576782");
    assert_eq!(sessions[0].title.as_deref(), Some("CodeAgent 会话路径"));
    assert_eq!(
        sessions[0].first_prompt.as_deref(),
        Some("检查会话日志路径")
    );
    assert_eq!(
        sessions[0].model.as_deref(),
        Some("AI_Coding_DeepSeek_Auto")
    );
    assert_eq!(sessions[0].usage.input_tokens, 120);
    assert_eq!(sessions[0].message_count, 2);

    let read = store.read_transcript(id, 0, 50).unwrap();
    assert_eq!(read.transcript.entries.len(), 3);
    assert_eq!(read.transcript.entries[0].role, "user");
    assert_eq!(read.transcript.entries[1].role, "assistant");
    assert_eq!(read.transcript.entries[1].parts.len(), 2);
    assert_eq!(read.transcript.entries[2].role, "tool");
    assert_eq!(read.transcript.skipped_entries, 3);
}
