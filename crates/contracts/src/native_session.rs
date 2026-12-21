//! Read-only projections of agent-native sessions: conversations Claude Code, OpenCode,
//! Pi Agent, and future agents stored on this machine, including ones never started from Ora.
//!
//! These DTOs are deliberately separate from the Ora-owned `Session` family. A native session
//! is identified by `(harness, nativeSessionId)` where `harness` is an open stable string id
//! (such as `"claude_code"`, `"opencode"`, `"pi"`, or future harnesses like `"codex"`), paired
//! with backend-supplied harness descriptors so new agents appear without frontend contract edits.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Why a harness's session list dropped older sessions.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "native-session.ts")]
pub enum NativeListTruncationReason {
    /// Every session in this harness's store is present in the list.
    None,
    /// Older sessions were dropped to stay within the per-harness row cap.
    SessionCap,
    /// Older session files were skipped after exhausting the per-harness scan byte budget.
    ScanBudget,
}

/// Dynamic metadata for one agent harness the backend knows how to scan.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "native-session.ts")]
pub struct NativeHarnessDescriptor {
    /// Stable wire identifier (for example `"claude_code"`, `"opencode"`, `"pi"`).
    pub id: String,
    /// Human-readable product name shown in filters and badges.
    pub display_name: String,
    /// Number of sessions discovered in this harness's store during the list call.
    #[ts(type = "number")]
    pub session_count: usize,
    /// Availability state: `"available"`, `"not_installed"`, `"unsupported_layout"`, or `"read_failed"`.
    pub status: String,
    /// Why older sessions were dropped to stay within the per-harness list cap or scan budget;
    /// `none` when the list is complete. The UI shows a truncation notice for the other reasons
    /// and `sessionCount` is the number of rows actually returned.
    pub truncation_reason: NativeListTruncationReason,
}

/// Token and cost counters an agent persisted for one session.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "native-session.ts")]
pub struct NativeUsage {
    #[ts(type = "number")]
    pub input_tokens: u64,
    #[ts(type = "number")]
    pub output_tokens: u64,
    #[ts(type = "number")]
    pub reasoning_tokens: u64,
    #[ts(type = "number")]
    pub cache_read_tokens: u64,
    #[ts(type = "number")]
    pub cache_write_tokens: u64,
    #[ts(type = "number | null")]
    pub cost_usd: Option<f64>,
}

/// One row of the native session list. Not `Eq` because usage carries an `f64` cost.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "native-session.ts")]
pub struct NativeSessionSummary {
    /// Open stable harness identifier matching one `NativeHarnessDescriptor.id`.
    pub harness: String,
    pub native_session_id: String,
    /// Ownership proven from Ora binding history: `"ora"` (Ora created it), `"external"`
    /// (ownership verifiably not Ora), or `"unknown"` (the projection was unreadable or
    /// incomplete, so ownership is unverified and no resume command is offered).
    pub origin: String,
    /// Working directory the session ran in; the agent's own record is authoritative.
    pub cwd: String,
    pub title: Option<String>,
    pub first_prompt: Option<String>,
    pub model: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub usage: NativeUsage,
    #[ts(type = "number")]
    pub subagent_count: usize,
    /// Number of user/assistant conversation messages observed in the session.
    #[ts(type = "number")]
    pub message_count: usize,
    /// Number of branches in tree-structured stores (1 for linear transcripts).
    #[ts(type = "number")]
    pub branch_count: usize,
    /// True when the list scan only read head/tail windows of an oversized file:
    /// `messageCount`, `usage` and `branchCount` are lower bounds, shown as "at least".
    pub stats_truncated: bool,
}

/// Requests the native session list. No fields: every store on this machine is scanned.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "native-session.ts")]
pub struct ListNativeSessionsRequest {}

/// Native sessions across every discovered agent store, newest activity first.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "native-session.ts")]
pub struct ListNativeSessionsResponse {
    pub sessions: Vec<NativeSessionSummary>,
    /// One descriptor per known agent harness so filters stay dynamic and status-aware.
    pub harnesses: Vec<NativeHarnessDescriptor>,
}

/// One content block of a transcript entry.
///
/// `rename_all` applies twice: the outer attribute renames the `kind` tag's variant names
/// (`tool_use`), the inner one renames each variant's fields (`toolUseId`) to match the
/// camelCase used by every other field on the wire.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export_to = "native-session.ts")]
pub enum NativePart {
    Text {
        text: String,
    },
    Thinking {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    ToolUse {
        id: String,
        name: String,
        #[ts(type = "unknown")]
        input: serde_json::Value,
    },
    #[serde(rename_all = "camelCase")]
    ToolResult {
        tool_use_id: String,
        text: String,
        is_error: bool,
    },
    #[serde(rename_all = "camelCase")]
    Image {
        mime_type: String,
        data: String,
    },
}

/// One entry in a native transcript.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "native-session.ts")]
pub struct NativeTranscriptEntry {
    /// `user`, `assistant`, or `tool`.
    pub role: String,
    pub timestamp: Option<String>,
    pub model: Option<String>,
    pub parts: Vec<NativePart>,
    /// Set when a subagent produced this entry; groups entries per subagent. This is the stable
    /// grouping id (the subagent file stem for JSONL stores, e.g. `agent-<agentId>`).
    pub subagent_of: Option<String>,
    /// Display label for the subagent block: the `.meta.json` description when readable, else the
    /// same stable file stem as `subagent_of`. Never used as a grouping key, because two
    /// subagents may carry the same description.
    pub subagent_label: Option<String>,
}

/// Requests one page of a native transcript.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "native-session.ts")]
pub struct GetNativeTranscriptRequest {
    pub harness: String,
    pub native_session_id: String,
    /// Number of entries to skip; pass the previous response's `nextOffset`.
    #[ts(type = "number")]
    pub offset_entries: usize,
    /// Maximum entries to return.
    #[ts(type = "number")]
    pub max_entries: usize,
}

/// One page of a native transcript.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "native-session.ts")]
pub struct GetNativeTranscriptResponse {
    pub entries: Vec<NativeTranscriptEntry>,
    pub usage: NativeUsage,
    /// Set when more entries exist after this page; pass it as the next `offsetEntries`.
    #[ts(type = "number | null")]
    pub next_offset: Option<usize>,
    /// True when a source file exceeded the transcript byte cap and only its tail window was
    /// read; earlier entries are not available and the UI shows a truncation notice.
    pub truncated: bool,
    /// Opaque fingerprint of the underlying session state for this page; comparing it across
    /// pages lets clients detect concurrent updates and reload cleanly from page 1.
    pub generation: String,
}

/// Requests the shell command that resumes a native session in its own agent.
///
/// The request names only the session and the target shell. The working directory the
/// command changes to is read from the agent's own record for that session in the backend,
/// so a caller cannot point the command at a directory the session never ran in.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "native-session.ts")]
pub struct GetNativeResumeCommandRequest {
    pub harness: String,
    pub native_session_id: String,
    /// Shell the command will run in, so quoting matches the user's terminal.
    pub shell: NativeResumeShell,
}

/// Shells the resume command can be rendered for.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "native-session.ts")]
pub enum NativeResumeShell {
    /// POSIX `sh`/`bash`/`zsh`.
    Posix,
    /// Windows PowerShell.
    PowerShell,
}

/// The ready-to-run resume command for a native session.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "native-session.ts")]
pub struct GetNativeResumeCommandResponse {
    /// Full command including the directory change, safe to paste into a terminal.
    pub command: String,
}

/// Exports the native-session DTO family into one TypeScript module.
pub(crate) fn export(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    NativeListTruncationReason::export(config)?;
    NativeHarnessDescriptor::export(config)?;
    NativeUsage::export(config)?;
    NativeSessionSummary::export(config)?;
    ListNativeSessionsRequest::export(config)?;
    ListNativeSessionsResponse::export(config)?;
    NativePart::export(config)?;
    NativeTranscriptEntry::export(config)?;
    GetNativeTranscriptRequest::export(config)?;
    GetNativeTranscriptResponse::export(config)?;
    GetNativeResumeCommandRequest::export(config)?;
    NativeResumeShell::export(config)?;
    GetNativeResumeCommandResponse::export(config)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    /// Verifies the list wire shape keeps camelCase fields and open harness identifiers.
    #[test]
    fn serializes_list_response_wire_shape() {
        assert_eq!(
            serde_json::to_value(ListNativeSessionsResponse {
                sessions: vec![NativeSessionSummary {
                    harness: "claude_code".to_owned(),
                    native_session_id: "abc".to_owned(),
                    origin: "external".to_owned(),
                    cwd: "/repo".to_owned(),
                    title: Some("Fix build".to_owned()),
                    first_prompt: None,
                    model: Some("claude-sonnet".to_owned()),
                    created_at: None,
                    updated_at: Some("2026-01-01T00:00:00Z".to_owned()),
                    usage: NativeUsage::default(),
                    subagent_count: 0,
                    message_count: 2,
                    branch_count: 1,
                    stats_truncated: false,
                }],
                harnesses: vec![NativeHarnessDescriptor {
                    id: "opencode".to_owned(),
                    display_name: "OpenCode".to_owned(),
                    session_count: 0,
                    status: "not_installed".to_owned(),
                    truncation_reason: NativeListTruncationReason::None,
                }],
            })
            .expect("response"),
            json!({
                "sessions": [{
                    "harness": "claude_code",
                    "nativeSessionId": "abc",
                    "origin": "external",
                    "cwd": "/repo",
                    "title": "Fix build",
                    "firstPrompt": null,
                    "model": "claude-sonnet",
                    "createdAt": null,
                    "updatedAt": "2026-01-01T00:00:00Z",
                    "usage": {
                        "inputTokens": 0, "outputTokens": 0, "reasoningTokens": 0,
                        "cacheReadTokens": 0, "cacheWriteTokens": 0, "costUsd": null
                    },
                    "subagentCount": 0,
                    "messageCount": 2,
                    "branchCount": 1,
                    "statsTruncated": false,
                }],
                "harnesses": [{
                    "id": "opencode",
                    "displayName": "OpenCode",
                    "sessionCount": 0,
                    "status": "not_installed",
                    "truncationReason": "none"
                }],
            })
        );
    }

    /// Verifies transcript parts carry their kind tag and camelCase fields including images.
    #[test]
    fn serializes_transcript_parts_wire_shape() {
        assert_eq!(
            serde_json::to_value(NativePart::ToolUse {
                id: "t1".to_owned(),
                name: "Read".to_owned(),
                input: json!({"file_path": "/a"}),
            })
            .expect("tool use"),
            json!({"kind": "tool_use", "id": "t1", "name": "Read", "input": {"file_path": "/a"}})
        );
        assert_eq!(
            serde_json::to_value(NativePart::ToolResult {
                tool_use_id: "t1".to_owned(),
                text: "ok".to_owned(),
                is_error: false,
            })
            .expect("tool result"),
            json!({"kind": "tool_result", "toolUseId": "t1", "text": "ok", "isError": false})
        );
        assert_eq!(
            serde_json::to_value(NativePart::Image {
                mime_type: "image/png".to_owned(),
                data: "AAAA".to_owned(),
            })
            .expect("image"),
            json!({"kind": "image", "mimeType": "image/png", "data": "AAAA"})
        );
    }

    /// Verifies transcript entries keep the stable subagent grouping id separate from the display label.
    #[test]
    fn serializes_transcript_entry_subagent_fields_wire_shape() {
        assert_eq!(
            serde_json::to_value(NativeTranscriptEntry {
                role: "assistant".to_owned(),
                timestamp: None,
                model: None,
                parts: Vec::new(),
                subagent_of: Some("agent-a".to_owned()),
                subagent_label: Some("Recount files".to_owned()),
            })
            .expect("entry"),
            json!({
                "role": "assistant",
                "timestamp": null,
                "model": null,
                "parts": [],
                "subagentOf": "agent-a",
                "subagentLabel": "Recount files",
            })
        );
    }

    /// Verifies the request carries explicit paging fields in camelCase.
    #[test]
    fn serializes_transcript_request_wire_shape() {
        assert_eq!(
            serde_json::to_value(GetNativeTranscriptRequest {
                harness: "pi".to_owned(),
                native_session_id: "ses_1".to_owned(),
                offset_entries: 2,
                max_entries: 50,
            })
            .expect("request"),
            json!({
                "harness": "pi",
                "nativeSessionId": "ses_1",
                "offsetEntries": 2,
                "maxEntries": 50,
            })
        );
    }

    /// Verifies transcript responses carry generation and harness truncation reasons serialize in snake_case.
    #[test]
    fn serializes_generation_and_truncation_reason_wire_shape() {
        assert_eq!(
            serde_json::to_value(GetNativeTranscriptResponse {
                entries: Vec::new(),
                usage: NativeUsage::default(),
                next_offset: Some(200),
                truncated: false,
                generation: "pi:128:99:leaf_1".to_owned(),
            })
            .expect("response"),
            json!({
                "entries": [],
                "usage": {
                    "inputTokens": 0, "outputTokens": 0, "reasoningTokens": 0,
                    "cacheReadTokens": 0, "cacheWriteTokens": 0, "costUsd": null
                },
                "nextOffset": 200,
                "truncated": false,
                "generation": "pi:128:99:leaf_1",
            })
        );
        assert_eq!(
            serde_json::to_value(NativeListTruncationReason::None).unwrap(),
            json!("none")
        );
        assert_eq!(
            serde_json::to_value(NativeListTruncationReason::SessionCap).unwrap(),
            json!("session_cap")
        );
        assert_eq!(
            serde_json::to_value(NativeListTruncationReason::ScanBudget).unwrap(),
            json!("scan_budget")
        );
    }
}
