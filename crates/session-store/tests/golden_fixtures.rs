//! Golden-fixture regression for the native session readers.
//!
//! Each fixture below is a redacted copy of a record shape observed in a real agent store
//! (verified with read-only probes against Claude Code `2.1.x` JSONL and OpenCode 2.x SQLite on
//! 2026-11-28, and against CodeAgentCLI `1.2615.02.05` JSONL on Windows on 2026-12-14 via
//! circus#1726). When an agent changes its on-disk format, the matching test fails here first,
//! with the exact field that moved, instead of surfacing as a silently empty session list.
//!
//! Nothing in this file reads or writes the developer's real agent directories.

use std::path::Path;

use ora_session_store::{
    HARNESS_CLAUDE_CODE, HARNESS_CODEAGENTCLI, HARNESS_PI, NativePart, NativeSessionStore,
    NativeUsage, resume_cli_command,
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

    let sessions = store.list_sessions().unwrap().sessions;
    assert_eq!(sessions.len(), 1);
    let session = &sessions[0];
    assert_eq!(session.harness, HARNESS_CLAUDE_CODE);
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

    let sessions = store.list_sessions().unwrap().sessions;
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
            // The finished call keeps its name and input next to its result.
            NativePart::ToolUse {
                id: "call_0faa9cb0155142ba80e4ba86".to_owned(),
                name: "read".to_owned(),
                input: serde_json::json!({"filePath": "D:\\ora-project"}),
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
    let sessions = store.list_sessions().unwrap().sessions;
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
    let sessions = store.list_sessions().unwrap().sessions;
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
// Redacted from a real machine (CodeAgentCLI 1.2615.02.05, Windows, circus#1726, 2026-12-14).
// ---------------------------------------------------------------------------

/// Real CodeAgentCLI record shapes. Key verified quirks: the init row has no `uuid`; genuine
/// prompts carry `isUserPrompt:true` and a `message.model` object; one assistant `message.id`
/// streams across chunks whose FIRST chunk carries zero usage and whose LAST chunk carries the
/// real counters; tool results carry a top-level `toolUseResult`; `file-history-snapshot`,
/// `system/stop_hook_summary`, `ai-title` and `last-prompt` rows are not conversation turns.
const CODEAGENT_GOLDEN_JSONL: &[&str] = &[
    r#"{"type":"system","subtype":"init","parentUuid":null,"isSidechain":false,"sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","cwd":"C:\\Users\\dev","version":"1.2615.02.05","timestamp":"2026-12-14T15:01:02.670+08:00","firstPrompt":"","permission_mode":"default","workspaceID":"default"}"#,
    r#"{"parentUuid":null,"isSidechain":false,"promptId":"p1","type":"user","message":{"role":"user","content":"Count the files in this directory","model":{"modelID":"test-model-full-alias","providerID":"openai"}},"uuid":"msg_p1","timestamp":"2026-12-14T15:01:28.376+08:00","permissionMode":"default","isUserPrompt":true,"userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
    r#"{"parentUuid":"msg_p1","isSidechain":false,"message":{"id":"msg_1797000000001","type":"message","role":"assistant","content":[{"type":"thinking","thinking":"Let me count.","signature":"s"}],"model":"test-model-short","stop_reason":null,"usage":{"input_tokens":0,"output_tokens":0}},"requestId":"r1","type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:01:31.390Z","_cac_providerId":"test-provider","_cac_modelId":"test-model-full-alias","userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
    // Same message id as the previous line: the LAST chunk carries the real usage.
    r#"{"parentUuid":"a1","isSidechain":false,"message":{"id":"msg_1797000000001","type":"message","role":"assistant","content":[{"type":"text","text":"There are 42 files."}],"model":"test-model-short","stop_reason":"end_turn","usage":{"input_tokens":100,"cache_creation_input_tokens":10,"cache_read_input_tokens":50,"output_tokens":20,"service_tier":"standard"}},"requestId":"r1","type":"assistant","uuid":"a2","timestamp":"2026-12-14T07:01:32.379Z","_cac_providerId":"test-provider","_cac_modelId":"test-model-full-alias","userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
    r#"{"type":"file-history-snapshot","messageId":"msg_p1","snapshot":{"messageId":"msg_p1","trackedFileBackups":{},"timestamp":"2026-12-14T07:01:32.379Z"},"isSnapshotUpdate":false}"#,
    r#"{"parentUuid":"a2","isSidechain":false,"promptId":"p2","type":"user","message":{"role":"user","content":"Now show the largest one","model":{"modelID":"test-model-full-alias","providerID":"openai"}},"uuid":"msg_p2","timestamp":"2026-12-14T15:19:46.338+08:00","permissionMode":"default","isUserPrompt":true,"userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
    r#"{"parentUuid":"msg_p2","isSidechain":false,"message":{"id":"msg_1797000000002","type":"message","role":"assistant","content":[{"type":"thinking","thinking":"Listing by size.","signature":"s"}],"model":"test-model-short","stop_reason":null,"usage":{"input_tokens":0,"output_tokens":0}},"requestId":"r2","type":"assistant","uuid":"a3","timestamp":"2026-12-14T07:19:53.776Z","_cac_providerId":"test-provider","_cac_modelId":"test-model-full-alias","userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
    r#"{"parentUuid":"a3","isSidechain":false,"message":{"id":"msg_1797000000002","type":"message","role":"assistant","content":[{"type":"tool_use","id":"call_1","name":"Bash","input":{"command":"Get-ChildItem | Sort-Object Length -Descending | Select-Object -First 1","description":"List largest file"}}],"model":"test-model-short","stop_reason":"tool_use","usage":{"input_tokens":200,"cache_creation_input_tokens":0,"cache_read_input_tokens":60,"output_tokens":30,"service_tier":"standard"}},"requestId":"r2","type":"assistant","uuid":"a4","timestamp":"2026-12-14T07:19:54.723Z","_cac_providerId":"test-provider","_cac_modelId":"test-model-full-alias","userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
    r#"{"parentUuid":"a4","isSidechain":false,"type":"user","message":{"role":"user","content":[{"tool_use_id":"call_1","type":"tool_result","content":"biggest.txt : 4096","is_error":false,"metadata":{"structuredOutput":null,"time":1797232800000}}]},"uuid":"t1","timestamp":"2026-12-14T15:20:03.882+08:00","toolUseResult":{"stdout":"biggest.txt : 4096","stderr":"","interrupted":false,"isImage":false,"noOutputExpected":false},"sourceToolAssistantUUID":"a4","userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
    r#"{"parentUuid":"t1","isSidechain":false,"message":{"id":"msg_1797000000003","type":"message","role":"assistant","content":[{"type":"thinking","thinking":"Found it.","signature":"s"}],"model":"test-model-short","stop_reason":null,"usage":{"input_tokens":0,"output_tokens":0}},"requestId":"r3","type":"assistant","uuid":"a5","timestamp":"2026-12-14T07:20:07.141Z","_cac_providerId":"test-provider","_cac_modelId":"test-model-full-alias","userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
    r#"{"parentUuid":"a5","isSidechain":false,"message":{"id":"msg_1797000000003","type":"message","role":"assistant","content":[{"type":"text","text":"biggest.txt is the largest."}],"model":"test-model-short","stop_reason":"end_turn","usage":{"input_tokens":50,"cache_creation_input_tokens":5,"cache_read_input_tokens":70,"output_tokens":10,"service_tier":"standard"}},"requestId":"r3","type":"assistant","uuid":"a6","timestamp":"2026-12-14T07:20:08.158Z","_cac_providerId":"test-provider","_cac_modelId":"test-model-full-alias","userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
    r#"{"parentUuid":"a6","isSidechain":false,"type":"system","subtype":"stop_hook_summary","hookCount":5,"hookInfos":[],"hookErrors":[],"preventedContinuation":false,"stopReason":"","hasOutput":false,"level":"suggestion","timestamp":"2026-12-14T15:20:08.482+08:00","uuid":"h1","userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
    r#"{"parentUuid":"h1","isSidechain":false,"promptId":"p3","type":"user","message":{"role":"user","content":"Delegate a recount to a subagent","model":{"modelID":"test-model-full-alias","providerID":"openai"}},"uuid":"msg_p3","timestamp":"2026-12-14T15:22:40.654+08:00","permissionMode":"default","isUserPrompt":true,"userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
    r#"{"parentUuid":"msg_p3","isSidechain":false,"message":{"id":"msg_1797000000004","type":"message","role":"assistant","content":[{"type":"tool_use","id":"call_2","name":"Agent","input":{"description":"Recount files","prompt":"Count files again","run_in_background":false,"subagent_type":"general-purpose"}}],"model":"test-model-short","stop_reason":"tool_use","usage":{"input_tokens":80,"cache_creation_input_tokens":0,"cache_read_input_tokens":90,"output_tokens":15,"service_tier":"standard"}},"requestId":"r4","type":"assistant","uuid":"a7","timestamp":"2026-12-14T07:22:53.343Z","_cac_providerId":"test-provider","_cac_modelId":"test-model-full-alias","userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
    // Agent tool result: content is an array of text blocks, `is_error` may be absent, and the
    // top-level `toolUseResult` carries the subagent linkage (`agentId`, `agentType`, `usage`).
    r#"{"parentUuid":"a7","isSidechain":false,"type":"user","message":{"role":"user","content":[{"tool_use_id":"call_2","type":"tool_result","content":[{"type":"text","text":"Recount done: 42 files."}],"metadata":{"structuredOutput":null,"time":1797233062442,"taskId":"f0e1d2c3b4a596877"}}]},"uuid":"t2","timestamp":"2026-12-14T15:24:22.442+08:00","toolUseResult":{"status":"completed","prompt":"Count files again","agentId":"f0e1d2c3b4a596877","agentType":"general-purpose","content":[{"type":"text","text":"Recount done: 42 files."}],"totalDurationMs":38537,"resolvedAgentModel":"test-model-full-alias","totalTokens":100,"totalToolUseCount":2,"usage":{"input_tokens":50,"output_tokens":50,"cache_creation_input_tokens":2,"cache_read_input_tokens":42}},"sourceToolAssistantUUID":"a7","userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
    r#"{"type":"ai-title","aiTitle":"Count files in the directory","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f"}"#,
    r#"{"type":"last-prompt","lastPrompt":"Delegate a recount to a subagent","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f"}"#,
    r#"{"type":"file-history-snapshot","messageId":"msg_p3","snapshot":{"messageId":"msg_p3","trackedFileBackups":{},"timestamp":"2026-12-14T07:24:22.442Z"},"isSnapshotUpdate":false}"#,
];

/// Real subagent transcript shape: `isSidechain:true`, the PARENT's `sessionId`, a top-level
/// `agentId` on every row, no init/title rows, the dispatched prompt has no `isUserPrompt`, and
/// tool results have no top-level `toolUseResult` (content-only detection must cover them).
const CODEAGENT_SUBAGENT_JSONL: &[&str] = &[
    r#"{"parentUuid":null,"isSidechain":true,"promptId":"sp1","agentId":"f0e1d2c3b4a596877","type":"user","message":{"role":"user","content":"Count files again","model":{"modelID":"test-model-full-alias","providerID":"openai"}},"uuid":"s-u1","timestamp":"2026-12-14T15:23:22.558+08:00","userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD","sourceToolAssistantUUID":"a7"}"#,
    r#"{"parentUuid":"s-u1","isSidechain":true,"agentId":"f0e1d2c3b4a596877","message":{"id":"msg_1797000000005","type":"message","role":"assistant","content":[{"type":"thinking","thinking":"Counting again.","signature":"s"}],"model":"test-model-short","stop_reason":null,"usage":{"input_tokens":0,"output_tokens":0}},"requestId":"sr1","type":"assistant","uuid":"s-a1","timestamp":"2026-12-14T07:23:32.307Z","_cac_providerId":"test-provider","_cac_modelId":"test-model-full-alias","_cac_parent_session_id":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","_cac_agentId":"f0e1d2c3b4a596877","_cac_agentType":"general-purpose","userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
    r#"{"parentUuid":"s-a1","isSidechain":true,"agentId":"f0e1d2c3b4a596877","message":{"id":"msg_1797000000005","type":"message","role":"assistant","content":[{"type":"tool_use","id":"call_s1","name":"Bash","input":{"command":"Get-ChildItem | Measure-Object"}}],"model":"test-model-short","stop_reason":"tool_use","usage":{"input_tokens":30,"cache_creation_input_tokens":0,"cache_read_input_tokens":12,"output_tokens":40,"service_tier":"standard"}},"requestId":"sr1","type":"assistant","uuid":"s-a2","timestamp":"2026-12-14T07:23:33.782Z","_cac_providerId":"test-provider","_cac_modelId":"test-model-full-alias","_cac_parent_session_id":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","_cac_agentId":"f0e1d2c3b4a596877","_cac_agentType":"general-purpose","userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
    r#"{"parentUuid":"s-a2","isSidechain":true,"agentId":"f0e1d2c3b4a596877","type":"user","message":{"role":"user","content":[{"tool_use_id":"call_s1","type":"tool_result","content":"Count : 42","is_error":false,"metadata":{"structuredOutput":null,"time":1797233020069}}]},"uuid":"s-t1","timestamp":"2026-12-14T15:23:40.069+08:00","userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
    r#"{"parentUuid":"s-t1","isSidechain":true,"agentId":"f0e1d2c3b4a596877","message":{"id":"msg_1797000000006","type":"message","role":"assistant","content":[{"type":"text","text":"42 files counted."}],"model":"test-model-short","stop_reason":"end_turn","usage":{"input_tokens":20,"cache_creation_input_tokens":2,"cache_read_input_tokens":30,"output_tokens":10,"service_tier":"standard"}},"requestId":"sr2","type":"assistant","uuid":"s-a3","timestamp":"2026-12-14T07:24:01.158Z","_cac_providerId":"test-provider","_cac_modelId":"test-model-full-alias","_cac_parent_session_id":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","_cac_agentId":"f0e1d2c3b4a596877","_cac_agentType":"general-purpose","userType":"external","entrypoint":"cli","cwd":"C:\\Users\\dev","sessionId":"7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f","version":"1.2615.02.05","gitBranch":"HEAD"}"#,
];

/// The `.meta.json` sidecar beside each subagent transcript; its `description` is the subagent's
/// display label while the transcript file stem remains the grouping id.
const CODEAGENT_SUBAGENT_META: &str = r#"{"agentType":"general-purpose","nestedAgentDepth":0,"description":"Recount files","status":"completed","startTime":1797233002615,"endTime":1797233041192}"#;

fn write_codeagent_store(root: &Path) {
    let project = root.join("C--Users-dev");
    let id = "7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f";
    let subagents = project.join(id).join("subagents");
    std::fs::create_dir_all(&subagents).unwrap();
    let mut body = CODEAGENT_GOLDEN_JSONL.join("\n");
    body.push('\n');
    std::fs::write(project.join(format!("{id}.jsonl")), body).unwrap();
    let mut sub = CODEAGENT_SUBAGENT_JSONL.join("\n");
    sub.push('\n');
    std::fs::write(subagents.join("agent-f0e1d2c3b4a596877.jsonl"), sub).unwrap();
    std::fs::write(
        subagents.join("agent-f0e1d2c3b4a596877.meta.json"),
        CODEAGENT_SUBAGENT_META,
    )
    .unwrap();
}

#[test]
fn codeagentcli_golden_records_list_and_render() {
    let root = tempfile::tempdir().unwrap();
    write_codeagent_store(root.path());
    let store = ora_session_store::NativeStore::CodeAgentCli {
        root: root.path().to_path_buf(),
    };
    let id = "7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f";

    let sessions = store.list_sessions().unwrap().sessions;
    assert_eq!(sessions.len(), 1);
    let session = &sessions[0];
    assert_eq!(session.harness, HARNESS_CODEAGENTCLI);
    assert_eq!(session.native_session_id, id);
    assert_eq!(session.cwd, "C:\\Users\\dev");
    assert_eq!(
        session.title.as_deref(),
        Some("Count files in the directory")
    );
    assert_eq!(
        session.first_prompt.as_deref(),
        Some("Count the files in this directory")
    );
    // The full alias in `_cac_modelId` outranks the short `message.model`.
    assert_eq!(session.model.as_deref(), Some("test-model-full-alias"));
    assert_eq!(
        session.created_at.as_deref(),
        Some("2026-12-14T07:01:02.67Z")
    );
    assert_eq!(
        session.updated_at.as_deref(),
        Some("2026-12-14T07:24:22.442Z")
    );
    // Usage is the LAST chunk per message.id: 100+200+50+80 in, 20+30+10+15 out,
    // 50+60+70+90 cache read, 10+0+5+0 cache write. First-chunk counting would yield zeros.
    assert_eq!(session.usage.input_tokens, 430);
    assert_eq!(session.usage.output_tokens, 75);
    assert_eq!(session.usage.cache_read_tokens, 270);
    assert_eq!(session.usage.cache_write_tokens, 15);
    // 3 genuine prompts + 4 distinct assistant message ids; tool results do not count.
    assert_eq!(session.message_count, 7);
    assert_eq!(session.subagent_count, 1);
    assert_eq!(session.branch_count, 1);
    assert!(!session.stats_truncated);

    // The single-session lookup derives the same row without scanning the store.
    let single = store.session_summary(id).unwrap().unwrap();
    assert_eq!(&single, session);

    let read = store.read_transcript(id, 0, 50).unwrap();
    assert_eq!(read.transcript.entries.len(), 13);
    assert!(!read.has_more);
    assert!(!read.transcript.truncated);
    // init + 2 file-history-snapshot + stop_hook_summary + ai-title + last-prompt.
    assert_eq!(read.transcript.skipped_entries, 6);
    // Transcript usage includes the subagent's own last-chunk counters.
    assert_eq!(read.transcript.usage.input_tokens, 480);
    assert_eq!(read.transcript.usage.output_tokens, 125);
    assert_eq!(read.transcript.usage.cache_read_tokens, 312);
    assert_eq!(read.transcript.usage.cache_write_tokens, 17);

    let roles: Vec<&str> = read
        .transcript
        .entries
        .iter()
        .map(|entry| entry.role.as_str())
        .collect();
    assert_eq!(
        roles,
        vec![
            "user",      // prompt 1
            "assistant", // turn 1: thinking + text merged
            "user",      // prompt 2
            "assistant", // turn 2: thinking + tool_use merged
            "tool",      // Bash result (top-level toolUseResult)
            "assistant", // turn 2: thinking + text merged
            "user",      // prompt 3
            "assistant", // Agent dispatch
            "user",      // subagent dispatched prompt (no isUserPrompt flag)
            "assistant", // subagent thinking + tool_use merged
            "tool",      // subagent result (content-only detection)
            "assistant", // subagent final text
            "tool",      // Agent result in the parent
        ]
    );
    assert_eq!(
        read.transcript.entries[1].parts,
        vec![
            NativePart::Thinking {
                text: "Let me count.".to_owned()
            },
            NativePart::Text {
                text: "There are 42 files.".to_owned()
            },
        ]
    );
    assert_eq!(
        read.transcript.entries[1].model.as_deref(),
        Some("test-model-full-alias")
    );
    assert_eq!(
        read.transcript.entries[4].parts,
        vec![NativePart::ToolResult {
            tool_use_id: "call_1".to_owned(),
            text: "biggest.txt : 4096".to_owned(),
            is_error: false,
        }]
    );
    // Subagent entries are interleaved by timestamp, grouped by the file stem, and labelled by
    // the `.meta.json` description.
    for entry in &read.transcript.entries[8..12] {
        assert_eq!(
            entry.subagent_of.as_deref(),
            Some("agent-f0e1d2c3b4a596877")
        );
        assert_eq!(entry.subagent_label.as_deref(), Some("Recount files"));
    }
    assert!(
        read.transcript.entries[..8]
            .iter()
            .all(|entry| entry.subagent_of.is_none())
    );
    assert_eq!(
        read.transcript.entries[12].parts,
        vec![NativePart::ToolResult {
            tool_use_id: "call_2".to_owned(),
            text: "Recount done: 42 files.".to_owned(),
            is_error: false,
        }]
    );

    // Paging advances by entries and the generation token stays stable across pages.
    let page1 = store.read_transcript(id, 0, 5).unwrap();
    assert_eq!(page1.transcript.entries.len(), 5);
    assert!(page1.has_more);
    assert_eq!(page1.next_offset, Some(5));
    let page2 = store.read_transcript(id, 5, 50).unwrap();
    assert_eq!(page2.transcript.entries.len(), 8);
    assert!(!page2.has_more);
    assert_eq!(page1.generation, page2.generation);
    assert!(page1.generation.starts_with("codeagentcli:"));

    assert_eq!(
        resume_cli_command(HARNESS_CODEAGENTCLI, id),
        Some(format!("codeagent --sessions {id}"))
    );
}
