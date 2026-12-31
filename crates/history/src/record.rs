use agent_client_protocol_schema::v1::SessionUpdate;
use agent_client_protocol_schema::v1::StopReason;
use ora_domain::AgentRef;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Identifies the on-disk record schema so a later format change stays detectable.
pub const SCHEMA_VERSION: u32 = 2;

/// Timing captured while Ora observed one tool call's lifecycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallTiming {
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// One complete line of a session history file.
///
/// `seq` is assigned when an item first appears in the conversation, not when it
/// is written. Items are appended as soon as they settle, and a tool call that
/// started early can settle after a message that started later, so write order
/// alone does not reproduce the timeline. Readers restore it by sorting on `seq`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryLine {
    /// Local wall-clock time this line was appended, RFC 3339 with UTC offset.
    pub at: String,
    pub seq: u32,
    #[serde(flatten)]
    pub record: HistoryRecord,
}

impl HistoryLine {
    /// Pairs one record with the position and time it should be replayed at.
    pub fn new(at: impl Into<String>, seq: u32, record: HistoryRecord) -> Self {
        Self {
            at: at.into(),
            seq,
            record,
        }
    }
}

/// Names everything a session history file can hold.
///
/// `Update` carries assembled ACP updates rather than the raw streamed chunks:
/// one update per settled message, thought, tool call, or plan. Replaying them
/// therefore reproduces the conversation without any chunk merging on the read
/// side. The remaining variants cover state ACP has no vocabulary for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum HistoryRecord {
    /// Opens the file and pins the schema and provider binding it started with.
    Meta(SessionMeta),
    /// One settled conversation item.
    Update {
        update: Box<SessionUpdate>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_timing: Option<ToolCallTiming>,
    },
    /// Separates the cancelled send from its replacement within the same user turn.
    PromptRetried,
    /// Closes one prompt turn with the provider's typed stop reason.
    ///
    /// Without this a replayed turn cannot be told apart from a completed one,
    /// which is exactly the information provider replay never carried.
    ///
    /// A turn that did not complete also records why: `ended_by` for a caller cancel or a session
    /// end, and `failure` for a turn that failed. Both leave `stop_reason` as `cancelled` so
    /// readers that only look at it keep working. A turn the Agent itself ended with its own stop
    /// reason has neither field.
    TurnEnded {
        stop_reason: StopReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended_by: Option<TurnEndedBy>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failure: Option<TurnFailure>,
    },
    /// Records that the conversation rebound onto a new provider session, either on a different
    /// agent CLI or after a same-agent rebuild (`from == to`).
    AgentSwitched(AgentSwitch),
    /// Records that the provider binding named by the preceding switch or rebuild settled its
    /// handoff.
    ///
    /// Written only once the provider accepted the first handoff-settling prompt (which may carry
    /// no transcript when the history was empty), separating it from the user turn recorded just
    /// before that prompt was sent. Ora records a prompt before sending it, so a
    /// user turn following a switch proves only that Ora meant to hand the
    /// transcript over — this proves it did.
    HandoffDelivered { agent_session_id: String },
    /// Marks a discontinuity left by a failed write, so a hole is never silent.
    Gap { reason: String },
}

impl HistoryRecord {
    /// Normalizes both ends of a switch with the same catalog as the session row.
    pub fn qualify_task_bindings(&mut self) {
        match self {
            Self::Meta(meta) => meta.agent_ref.qualify_legacy(),
            Self::AgentSwitched(change) => {
                change.from.qualify_legacy();
                change.to.qualify_legacy();
            }
            _ => {}
        }
    }
}

/// Opens a history file with the identity and binding the session started with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMeta {
    pub schema_version: u32,
    pub session_id: String,
    /// The execution scope of the conversation; sessions are owned by workspaces rather than Tasks.
    #[serde(alias = "taskId")]
    pub workspace_id: String,
    #[serde(alias = "agentCli")]
    pub agent_ref: AgentRef,
    pub agent_session_id: String,
    pub cwd: PathBuf,
}

/// Rebinds the conversation onto a new provider session (cross-agent switch or same-agent rebuild).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSwitch {
    pub from: AgentRef,
    pub to: AgentRef,
    /// The provider session the conversation continues on after the switch or rebuild.
    pub agent_session_id: String,
}

/// What ended a turn that did not complete, recorded beside `stop_reason: cancelled`.
///
/// A caller cancel and a session end are told apart by `ended_by`, while a turn that failed carries
/// a `failure`. A turn the Agent itself ended with its own stop reason has neither.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEndedBy {
    CallerCancel,
    SessionEnd,
}

/// The bounded reason a turn failed, carried in `TurnFailure.code`.
///
/// It belongs to this turn and is distinct from the session-terminal detail code; the two only
/// share `agent_unavailable` and `agent_authentication_required` because they name the same fact.
///
/// A reader must treat an unknown `code` as `internal` (D4), so a value added by a later decision
/// never breaks an older reader; `#[serde(other)]` folds those into [`TurnFailureCode::Internal`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnFailureCode {
    AgentAuthenticationRequired,
    AgentError,
    NoProgress,
    AgentUnavailable,
    /// The Agent answered the watchdog's cancel but kept sending frames of the cancelled attempt,
    /// so the turn was not re-sent (pending-tool-liveness D3). Unlike `no_progress` the Agent did
    /// not stall: it did not stop, and may still be changing files or running commands.
    AgentNotStopped,
    #[serde(other)]
    Internal,
}

/// How the Agent answered the last watchdog cancel, carried in `TurnFailure.answer`.
///
/// ACP may add stop reasons, and a later decision may record them; an older reader must still
/// decode the whole `turnEnded` line, so `#[serde(other)]` folds an answer it does not know into
/// [`TurnFailureAnswer::Unrecognized`]. Ora never writes that value itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnFailureAnswer {
    Cancelled,
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Error,
    None,
    /// An answer recorded by a newer writer that this reader does not know.
    #[serde(other)]
    Unrecognized,
}

/// The reason one turn failed, attached to `TurnEnded`.
///
/// `code` is always present; the rest appear only where the reason has that information. `message`
/// is the Agent's sanitized text and never appears outside this field; `attempts`/`answer` describe
/// a watchdog that gave up on a stalled turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct TurnFailure {
    pub code: TurnFailureCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_truncated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<TurnFailureAnswer>,
}

/// Task-era headers stay readable without rewriting the append-only log.
#[test]
fn reads_task_metadata_and_writes_workspace_fields() {
    let record: HistoryLine = serde_json::from_str(r#"{"at":"2026-01-01T00:00:00Z","seq":0,"type":"meta","schemaVersion":1,"sessionId":"s","taskId":"task","agentCli":"ora-space.opencode","agentSessionId":"remote","cwd":"/repo"}"#).unwrap();
    let encoded = serde_json::to_value(record).unwrap();
    assert_eq!(encoded["workspaceId"], "task");
    assert_eq!(encoded["agentRef"], "ora-space.opencode");
    assert!(encoded.get("taskId").is_none());
    assert!(encoded.get("agentCli").is_none());
}

/// Task-era CodeAgent changed its package name when providers became namespaced.
#[test]
fn task_codeagent_matches_the_installed_plugin_across_switches() {
    let mut meta: HistoryRecord = serde_json::from_str(r#"{"type":"meta","schemaVersion":1,"sessionId":"s","taskId":"task","agentCli":"ora-space.codeagentcli","agentSessionId":"remote","cwd":"/repo"}"#).unwrap();
    let mut switch: HistoryRecord = serde_json::from_str(r#"{"type":"agentSwitched","from":"ora-space.codeagentcli","to":"custom/provider","agentSessionId":"next"}"#).unwrap();
    for record in [&mut meta, &mut switch] {
        record.qualify_task_bindings();
        record.qualify_task_bindings();
    }
    let switch = serde_json::to_value(switch).unwrap();
    assert_eq!(switch["from"], "official/ora-space.codeagent");
    assert_eq!(
        switch["from"],
        serde_json::to_value(meta).unwrap()["agentRef"]
    );
    assert_eq!(switch["to"], "custom/provider");
}
