mod managed;
use crate::session_branch::{SessionForkKind, SessionForkMode, SessionSourceRange};
use agent_client_protocol_schema::v1::{
    AvailableCommand, ContentBlock, PermissionOption, SessionConfigOption, SessionUpdate,
    StopReason, ToolCallUpdate,
};
pub use managed::*;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Identifies the agent provider selected for a provider-backed session.
///
/// This is the provider's namespaced package id, and it is deliberately an open string rather
/// than a closed set: agents arrive with installed plugins, so which ones exist is not knowable
/// at build time. Clients must be able to render an identity they do not recognize instead of
/// treating it as invalid.
pub type AgentRef = String;

/// Describes the live ACP handshake state of one application-scoped agent runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub enum AgentStatus {
    Ready,
    Starting,
    Unavailable,
    /// Automatic restart stopped after the provider repeatedly failed in a short period.
    Failing,
}

/// Pairs one agent identity with its current runtime detection status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct AgentRuntimeStatus {
    pub agent_ref: AgentRef,
    pub status: AgentStatus,
}

/// Describes one model an agent offers before any session exists.
///
/// This is separate from the session config options an agent sends after `session/new`: the agent
/// and model pickers must render before any session has been created. Agents that expose models
/// only through session config options contribute nothing here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct AgentModel {
    pub id: String,
    pub display_name: String,
    /// Whether the agent would select this model when the user expresses no preference.
    pub default: bool,
}

/// How many of an agent's commands a client shows, whether discovered or reported by a session.
///
/// A client cuts what it shows; what is delivered is never cut.
pub const SHOWN_AGENT_COMMAND_LIMIT: usize = 500;

/// One command an agent reported before any session exists.
///
/// The text is whatever the agent wrote, often taken from repository files, so a client shows it
/// as plain text and checks it before showing it at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct AgentCommand {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub input_hint: Option<String>,
}

/// Requests what one application-scoped agent offers in a workspace outside any session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct DiscoverAgentRequest {
    pub agent_ref: AgentRef,
    pub workspace_id: String,
    /// Asking for commands may make the agent's plugin wait for them, so model-only callers do not.
    pub include_commands: bool,
}

impl DiscoverAgentRequest {
    /// Asks for models alone, which never waits for the agent to report its commands.
    pub fn models_only(agent_ref: AgentRef, workspace_id: String) -> Self {
        Self {
            agent_ref,
            workspace_id,
            include_commands: false,
        }
    }
}

/// Returns what one agent offers outside any session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct DiscoverAgentResponse {
    pub models: Vec<AgentModel>,
    /// Absent when nobody knows the agent's commands, which is not the same as it having none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub commands: Option<Vec<AgentCommand>>,
}

/// Requests the live detection status of every application-scoped agent runtime.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct GetAgentRuntimeStatusRequest {}

/// Returns the live detection status of every application-scoped agent runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct GetAgentRuntimeStatusResponse {
    pub statuses: Vec<AgentRuntimeStatus>,
}

/// Describes whether a persisted session is registered on its shared CLI connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub enum SessionStatus {
    Running,
    Stopped,
}

/// Reports whether Ora can still extend this session's recorded history.
///
/// Separate from [`SessionStatus`] on purpose: that says whether the conversation
/// is registered on a CLI connection, this says whether the record of it can
/// still grow. A running session whose disk filled is both at once, and the user
/// has to be told which one broke.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub enum SessionHistoryState {
    Writable,
    /// A write failed; the session refuses prompts until its history is resumed.
    Degraded {
        reason: String,
    },
}

/// Records how a session chooses the MCP plugins it may receive.
///
/// Ordinary sessions discover every currently eligible installed MCP (`automatic`); workflow
/// sessions keep the frozen whitelist their node authorized (`explicit`). The presentation layer
/// needs this to scope a session's MCP surface to the servers that session may actually use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "mode", content = "pluginIds", rename_all = "snake_case")]
#[ts(export_to = "session.ts")]
pub enum SessionMcpSelection {
    /// Discover every currently eligible installed MCP plugin.
    Automatic,
    /// Only the canonical plugin IDs authorized for this session, in canonical order.
    Explicit(Vec<String>),
}

/// Describes the public session payload without exposing the provider session identifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct Session {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fork_turn: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub entry_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub edited_from_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub branch_number: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub edit_accepted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub manual_title: Option<String>,
    pub id: String,
    pub workspace_id: String,
    /// The persisted display title, or `null` until the first acquisition succeeds.
    pub title: Option<String>,
    /// The agent this conversation currently runs on, which switching replaces.
    pub agent_ref: AgentRef,
    pub status: SessionStatus,
    pub history_state: SessionHistoryState,
    /// The persisted MCP authorization this session resolves against.
    pub mcp_selection: SessionMcpSelection,
    /// Top-level ancestor session id for branches; absent for root sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub root_session_id: Option<String>,
    /// Immediate parent session id (or original producer for prefix edits).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub parent_session_id: Option<String>,
    /// Lineage anchor in the original producing session; absent for root sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fork_from_seq: Option<u32>,
    /// Exclusive snapshot cutoff in the currently opened session; absent for root sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cutoff_seq: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fork_mode: Option<SessionForkMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fork_kind: Option<SessionForkKind>,
    /// Independent source-range mapping that survives parent deletion.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<SessionSourceRange>>", optional)]
    pub source_ranges: Vec<SessionSourceRange>,
}

mod steering;
pub use steering::*;

/// Sets one selectable configuration option on a persisted session.
///
/// `value` is the chosen option's value id. Only id-valued options are
/// expressible because Ora does not advertise the boolean config-option client
/// capability, so an agent never offers a value this request cannot carry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct SetSessionConfigRequest {
    pub session_id: String,
    pub config_id: String,
    pub value: String,
}

/// Says the agent made the change; the options it left the session on reach views through the
/// session's streams and `getSessionOptions`, never through this answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct SetSessionConfigResponse {}

/// Asks which options a session is on, without asking its agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct GetSessionOptionsRequest {
    pub session_id: String,
}

/// The options a session is on, or `null` when it has no provider and a choice is an intent for
/// its next attach.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct GetSessionOptionsResponse {
    #[ts(type = "Array<import(\"@agentclientprotocol/sdk\").SessionConfigOption> | null")]
    pub config_options: Option<Vec<SessionConfigOption>>,
}

/// Creates and persists one provider-backed session when the user first sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct StartSessionRequest {
    pub workspace_id: String,
    pub agent_ref: AgentRef,
    /// The model value selected before a provider session existed.
    pub model: Option<String>,
}

/// Returns the newly persisted session and the authoritative handshake state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct StartSessionResponse {
    pub session: Session,
    #[ts(type = "Array<import(\"@agentclientprotocol/sdk\").AvailableCommand>")]
    pub available_commands: Vec<AvailableCommand>,
    #[ts(type = "Array<import(\"@agentclientprotocol/sdk\").SessionConfigOption>")]
    pub config_options: Vec<SessionConfigOption>,
}

/// Identifies which session to fetch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct GetSessionRequest {
    pub session_id: String,
}

/// Returns one session payload after a successful fetch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct GetSessionResponse {
    pub session: Session,
}

/// Requests the full visible session list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct ListSessionsRequest {}

/// Returns the visible session list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct ListSessionsResponse {
    pub sessions: Vec<Session>,
}

/// Identifies the session conversation a client wants to load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct LoadSessionRequest {
    pub session_id: String,
}

/// One Skill the user picked for a message, as opposed to a `$name` they merely typed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct SelectedSkill {
    /// Catalog identity; the only field that decides which Skill the agent is pointed at.
    pub skill_id: String,
    /// The name the message mentions it by, which a later rename in the catalog does not change.
    pub name: String,
}

/// Carries one or more ACP content blocks to the provider session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct PromptSessionRequest {
    /// Queued follow-ups have a durable host-side delivery record. Never retry them on silence.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub queued: bool,
    /// Present only for the first dispatch of a managed draft. Never treat a delayed
    /// duplicate as a follow-up, even after the original prompt has finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub managed_intent_id: Option<String>,
    pub session_id: String,
    #[ts(type = "Array<import(\"@agentclientprotocol/sdk\").ContentBlock>")]
    pub prompt: Vec<ContentBlock>,
    /// The caller's own number for this message, which has to be new for every message.
    ///
    /// It is recorded with the message, so the caller recognizes its turn when it reads the
    /// session again. Ora makes one up when it is omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message_id: Option<String>,
    /// The model selected for a session that holds no provider session yet.
    ///
    /// A conversation is opened without reaching its agent, so one that has only been read has no
    /// configuration options to select against — its picker offers the agent's own pre-session
    /// catalog instead, and the choice made there has nowhere to go until a provider exists. This
    /// carries it to the attach this prompt performs, the same way `startSession` and
    /// `switchSessionAgent` carry one into the handshake they perform. A session already holding a
    /// provider ignores it and is configured through `setSessionConfig`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// What Ora records as the user turn, when it differs from the prompt the
    /// agent actually receives (e.g. a role/skill expansion the user should not
    /// see echoed back). Defaults to `prompt` when omitted.
    #[ts(type = "Array<import(\"@agentclientprotocol/sdk\").ContentBlock>")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_prompt: Option<Vec<ContentBlock>>,
    /// Skills picked for this message, one per mention and in mention order.
    ///
    /// `prompt` must mark the n-th pick as `[skill n: name]`, while `record_prompt` keeps the
    /// user's `$name`. Namesake Skills share that name, so the pick travels beside it. Desktop
    /// resolves each one to its current `SKILL.md` before the prompt reaches the agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<SelectedSkill>>", optional)]
    pub selected_skills: Vec<SelectedSkill>,
}

/// Exposes an opaque permission request while preserving the agent's typed option payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct SessionPermissionRequest {
    pub permission_request_id: String,
    #[ts(type = "import(\"@agentclientprotocol/sdk\").ToolCallUpdate")]
    pub tool_call: ToolCallUpdate,
    #[ts(type = "Array<import(\"@agentclientprotocol/sdk\").PermissionOption>")]
    pub options: Vec<PermissionOption>,
}

/// Describes durable conversation content that Ora knows is missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export_to = "session.ts")]
pub enum SessionHistoryNotice {
    /// Complete JSONL records could not be decoded, so their positions are unknown.
    UnreadableRecords { count: u32 },
    /// Recording stopped after content was already produced and later resumed.
    UnrecordedContent { reason: String },
}

/// Describes the accounting interval an agent declares for a token usage report.
///
/// ACP does not currently define this discriminator, so reports decoded from the draft
/// `PromptResponse.usage` field remain [`Self::Unspecified`] unless a future extension explicitly
/// supplies stronger semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "session.ts")]
pub enum TokenAccountingScope {
    Unspecified,
    Turn,
    Session,
}

/// Carries the token counters an agent attached to one completed prompt response.
///
/// The required total, input, and output counters are preserved exactly as reported. Optional
/// counters stay optional because absence means the agent did not report that category, not zero.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct TokenUsageReport {
    pub accounting_scope: TokenAccountingScope,
    pub total_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thought_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cached_read_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cached_write_tokens: Option<u64>,
}

/// Loads Ora's recorded conversation and follows an active turn when one is already running.
///
/// The stream begins with assembled updates from Ora's own record. If the session already has an
/// active prompt, later provider updates continue on the same stream. `TurnEnded` has no ACP
/// equivalent and preserves the recorded outcome of completed and cancelled turns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export_to = "session.ts")]
pub enum LoadSessionEvent {
    SessionUpdate {
        #[ts(type = "import(\"@agentclientprotocol/sdk\").SessionUpdate")]
        update: SessionUpdate,
        /// RFC 3339 local time from the history line this update was replayed from.
        ///
        /// Live follow-on updates and in-memory pending records omit it so the
        /// client stamps them with the wall clock instead of inventing a file time.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            rename = "recordedAt"
        )]
        #[ts(optional)]
        recorded_at: Option<String>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            rename = "toolTiming"
        )]
        #[ts(optional)]
        tool_timing: Option<ToolCallTiming>,
        /// Stable history position for this update record, when recorded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        seq: Option<u32>,
    },
    PermissionRequest(SessionPermissionRequest),
    /// Identifies the currently active physical turn when following an in-flight prompt.
    TurnStarted {
        #[serde(rename = "turnId")]
        turn_id: String,
    },
    TurnEnded {
        #[serde(rename = "stopReason")]
        #[ts(type = "import(\"@agentclientprotocol/sdk\").StopReason")]
        stop_reason: StopReason,
        /// RFC 3339 local time from the history line that closed this turn.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            rename = "recordedAt"
        )]
        #[ts(optional)]
        recorded_at: Option<String>,
        /// Stable history position of the `TurnEnded` record, when recorded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        seq: Option<u32>,
    },
    /// Reports a known hole without pretending that the surviving transcript is continuous.
    HistoryNotice {
        notice: SessionHistoryNotice,
    },
    Completed,
}

impl LoadSessionEvent {
    /// A session update with no history timestamp (live follow or session chrome).
    pub fn session_update(update: SessionUpdate) -> Self {
        Self::SessionUpdate {
            update,
            recorded_at: None,
            tool_timing: None,
            seq: None,
        }
    }

    /// A turn boundary with no history timestamp (live follow of an in-flight prompt).
    pub fn turn_ended(stop_reason: StopReason) -> Self {
        Self::TurnEnded {
            stop_reason,
            recorded_at: None,
            seq: None,
        }
    }
}

/// Timing observed by Ora for one ACP tool-call lifecycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct ToolCallTiming {
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub duration_ms: Option<u64>,
}

/// Streams one prompt turn and ends with the provider's typed stop reason.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export_to = "session.ts")]
pub enum PromptSessionEvent {
    SessionUpdate {
        #[ts(type = "import(\"@agentclientprotocol/sdk\").SessionUpdate")]
        update: SessionUpdate,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            rename = "toolTiming"
        )]
        #[ts(optional)]
        tool_timing: Option<ToolCallTiming>,
        /// Stable history position for this recorded update, when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        seq: Option<u32>,
    },
    PermissionRequest(SessionPermissionRequest),
    /// Identifies this physical prompt turn so a later stop can target it specifically.
    TurnStarted {
        #[serde(rename = "turnId")]
        turn_id: String,
    },
    /// Reports that the provider accepted the prompt request on the wire.
    ///
    /// Distinct from `TurnStarted`, which is emitted before the request is sent. Edit-resend
    /// uses this boundary to decide whether a pre-accept failure should clean up the new branch
    /// and restore the composer, or whether a post-accept failure should keep the branch.
    PromptAccepted {
        /// The current adapter version passed normal, failed and cancelled turn checks.
        #[serde(default, rename = "queueSafe")]
        #[ts(as = "Option<bool>", optional)]
        queue_safe: bool,
        #[serde(rename = "turnId")]
        turn_id: String,
        /// First history record `seq` of the recorded user message, when available.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            rename = "userMessageSeq"
        )]
        #[ts(optional)]
        user_message_seq: Option<u32>,
        /// Whether accepting this prompt settled an owed handoff transcript.
        #[serde(rename = "handoffSettled")]
        handoff_settled: bool,
    },
    /// The prompt stalled and Ora is re-sending it on the same provider session.
    ///
    /// Everything streamed before this event came from the abandoned attempt; what
    /// follows belongs to the retry. `retry` counts from the first retry, so a client
    /// can show it as `retry / max_retries`.
    Retrying {
        retry: u32,
        #[serde(rename = "maxRetries")]
        max_retries: u32,
    },
    Completed {
        #[serde(rename = "stopReason")]
        #[ts(type = "import(\"@agentclientprotocol/sdk\").StopReason")]
        stop_reason: StopReason,
        /// Token counters attached to this prompt response, if the agent reported them.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            rename = "tokenUsage"
        )]
        #[ts(optional)]
        token_usage: Option<TokenUsageReport>,
        /// Stable history position of the recorded `TurnEnded` line, when recorded.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            rename = "turnEndedSeq"
        )]
        #[ts(optional)]
        turn_ended_seq: Option<u32>,
    },
}

/// Selects one option for a still-pending permission request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct RespondToPermissionRequest {
    pub session_id: String,
    pub permission_request_id: String,
    pub option_id: String,
}

/// Confirms that a permission response was delivered to the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct RespondToPermissionResponse {}

/// Identifies a session whose currently active prompt should be cancelled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct CancelSessionPromptRequest {
    pub session_id: String,
    /// When targeting a workflow node's session, binds the stop to that specific node attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub node_run_id: Option<String>,
    /// When present, cancels only if the session's active physical prompt matches this turn ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub turn_id: Option<String>,
}

/// Confirms that cancellation was routed to the session actor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct CancelSessionPromptResponse {}

/// Identifies a running session whose child process should be stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct StopSessionRequest {
    pub session_id: String,
}

/// Returns the stopped public session snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct StopSessionResponse {
    pub session: Session,
}

/// Moves one existing conversation onto a different agent.
///
/// Only the binding changes: the session keeps its identifier, its workspace, and the
/// history it has accumulated. The new agent starts with no context, so Ora's
/// recorded transcript is prepended to the next prompt sent into it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct SwitchSessionAgentRequest {
    pub session_id: String,
    pub agent_ref: AgentRef,
    /// The model selected for the incoming agent before its session existed.
    pub model: Option<String>,
}

/// Returns the session rebound to its new agent.
///
/// The new agent reports its own commands and configuration during the handshake
/// that the switch performs, so both travel back with the rebound session. A
/// client that only heard about the session would otherwise keep offering the
/// previous agent's models, which the new one cannot honour.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct SwitchSessionAgentResponse {
    pub session: Session,
    #[ts(type = "Array<import(\"@agentclientprotocol/sdk\").AvailableCommand>")]
    pub available_commands: Vec<AvailableCommand>,
    #[ts(type = "Array<import(\"@agentclientprotocol/sdk\").SessionConfigOption>")]
    pub config_options: Vec<SessionConfigOption>,
}

/// Returns a session whose history writes failed to a writable state.
///
/// Resuming appends a record of what went missing before accepting new content,
/// so the conversation never contains a gap that cannot be seen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct ResumeSessionHistoryRequest {
    pub session_id: String,
}

/// Returns the session after its history became writable again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct ResumeSessionHistoryResponse {
    pub session: Session,
}

/// Identifies which Ora session record to remove.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct DeleteSessionRequest {
    /// Membership and acceptance at confirmation time. Absent for parent cascades.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_versions: Option<Vec<(String, bool)>>,
    pub session_id: String,
}

/// Returns the removed Ora session identifier without deleting provider history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct DeleteSessionResponse {
    pub session_id: String,
}

/// Renames one persisted session with a user-supplied display title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct RenameSessionRequest {
    pub session_id: String,
    pub title: String,
}

/// Returns the session after its display title was replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct RenameSessionResponse {
    pub session: Session,
}

/// Exports every TypeScript binding declared in this module into the target directory.
pub(crate) fn export(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    AgentStatus::export(config)?;
    AgentRuntimeStatus::export(config)?;
    AgentModel::export(config)?;
    AgentCommand::export(config)?;
    DiscoverAgentRequest::export(config)?;
    DiscoverAgentResponse::export(config)?;
    GetAgentRuntimeStatusRequest::export(config)?;
    GetAgentRuntimeStatusResponse::export(config)?;
    SessionStatus::export(config)?;
    SessionHistoryState::export(config)?;
    SessionMcpSelection::export(config)?;
    Session::export(config)?;
    SwitchSessionAgentRequest::export(config)?;
    SwitchSessionAgentResponse::export(config)?;
    ResumeSessionHistoryRequest::export(config)?;
    ResumeSessionHistoryResponse::export(config)?;
    SteeringTarget::export(config)?;
    SteeringInput::export(config)?;
    SteeringOutcome::export(config)?;
    SteerSessionRequest::export(config)?;
    SteerSessionResponse::export(config)?;
    SetSessionConfigRequest::export(config)?;
    SetSessionConfigResponse::export(config)?;
    GetSessionOptionsRequest::export(config)?;
    GetSessionOptionsResponse::export(config)?;
    managed::export(config)?;
    StartSessionRequest::export(config)?;
    StartSessionResponse::export(config)?;
    GetSessionRequest::export(config)?;
    GetSessionResponse::export(config)?;
    ListSessionsRequest::export(config)?;
    ListSessionsResponse::export(config)?;
    LoadSessionRequest::export(config)?;
    SelectedSkill::export(config)?;
    PromptSessionRequest::export(config)?;
    SessionPermissionRequest::export(config)?;
    SessionHistoryNotice::export(config)?;
    TokenAccountingScope::export(config)?;
    TokenUsageReport::export(config)?;
    ToolCallTiming::export(config)?;
    LoadSessionEvent::export(config)?;
    PromptSessionEvent::export(config)?;
    RespondToPermissionRequest::export(config)?;
    RespondToPermissionResponse::export(config)?;
    CancelSessionPromptRequest::export(config)?;
    CancelSessionPromptResponse::export(config)?;
    StopSessionRequest::export(config)?;
    StopSessionResponse::export(config)?;
    DeleteSessionRequest::export(config)?;
    DeleteSessionResponse::export(config)?;
    RenameSessionRequest::export(config)?;
    RenameSessionResponse::export(config)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        AgentRuntimeStatus, AgentStatus, PromptSessionEvent, PromptSessionRequest, SelectedSkill,
        TokenAccountingScope, TokenUsageReport, ToolCallTiming,
    };
    use agent_client_protocol_schema::v1::{
        ContentBlock, SessionUpdate, StopReason, TextContent, ToolCall,
    };
    use pretty_assertions::assert_eq;
    use serde_json::{Map, json};

    /// Verifies the public status contract distinguishes a stopped crash loop from retrying.
    #[test]
    fn serializes_a_failing_agent_runtime_status() {
        assert_eq!(
            serde_json::to_value(AgentRuntimeStatus {
                agent_ref: "acme.agent".to_string(),
                status: AgentStatus::Failing,
            })
            .expect("serialize failing agent status"),
            json!({ "agentRef": "acme.agent", "status": "failing" })
        );
    }

    /// Verifies Ora route DTOs preserve official ACP extension metadata without translation.
    #[test]
    fn prompt_request_serializes_official_acp_metadata() {
        let metadata = Map::from_iter([("ora.dev/source".to_string(), json!("composer"))]);
        let request = PromptSessionRequest {
            message_id: None,
            queued: false,
            managed_intent_id: None,
            session_id: "session-1".to_string(),
            prompt: vec![ContentBlock::Text(TextContent::new("hello").meta(metadata))],
            record_prompt: None,
            selected_skills: Vec::new(),
            model: None,
        };

        assert_eq!(
            serde_json::to_value(request).expect("serialize prompt request"),
            json!({
                "sessionId": "session-1",
                "prompt": [{
                    "type": "text",
                    "text": "hello",
                    "_meta": { "ora.dev/source": "composer" },
                }],
            })
        );
    }

    /// Verifies picked skills travel as identity plus mention name, and older clients may omit them.
    #[test]
    fn prompt_request_carries_picked_skills_beside_the_text() {
        let wire = json!({
            "sessionId": "session-1",
            "prompt": [{ "type": "text", "text": "$review" }],
            "selectedSkills": [{ "skillId": "plugin:official/pack:review", "name": "review" }],
        });
        let request: PromptSessionRequest =
            serde_json::from_value(wire.clone()).expect("deserialize prompt request");

        assert_eq!(
            request.selected_skills,
            vec![SelectedSkill {
                skill_id: "plugin:official/pack:review".to_string(),
                name: "review".to_string(),
            }]
        );
        assert_eq!(serde_json::to_value(request).expect("serialize"), wire);
    }

    /// Verifies the completion event keeps missing optional counters absent on the wire.
    #[test]
    fn prompt_completion_serializes_the_agent_token_report() {
        let event = PromptSessionEvent::Completed {
            stop_reason: StopReason::EndTurn,
            token_usage: Some(TokenUsageReport {
                accounting_scope: TokenAccountingScope::Unspecified,
                total_tokens: 1_000,
                input_tokens: 800,
                output_tokens: 200,
                thought_tokens: None,
                cached_read_tokens: None,
                cached_write_tokens: None,
            }),
            turn_ended_seq: None,
        };

        assert_eq!(
            serde_json::to_value(event).expect("serialize prompt completion"),
            json!({
                "type": "completed",
                "stopReason": "end_turn",
                "tokenUsage": {
                    "accountingScope": "unspecified",
                    "totalTokens": 1_000,
                    "inputTokens": 800,
                    "outputTokens": 200,
                },
            }),
        );
    }

    /// Verifies tool timing is additive and omitted completely for older event producers.
    #[test]
    fn session_update_serializes_optional_tool_timing() {
        let update = SessionUpdate::ToolCall(ToolCall::new("tool-1", "Run tests"));
        assert_eq!(
            serde_json::to_value(PromptSessionEvent::SessionUpdate {
                update: update.clone(),
                tool_timing: None,
                seq: None,
            })
            .expect("serialize untimed update"),
            json!({
                "type": "session_update",
                "update": update,
            })
        );
        assert_eq!(
            serde_json::to_value(PromptSessionEvent::SessionUpdate {
                update: update.clone(),
                tool_timing: Some(ToolCallTiming {
                    started_at: "2026-09-11T10:00:00+08:00".to_string(),
                    duration_ms: Some(12_000),
                }),
                seq: None,
            })
            .expect("serialize timed update"),
            json!({
                "type": "session_update",
                "update": update,
                "toolTiming": {
                    "startedAt": "2026-09-11T10:00:00+08:00",
                    "durationMs": 12_000,
                },
            })
        );
    }

    /// A caller that only needs models must never make an agent's plugin wait for commands.
    #[test]
    fn models_only_discovery_asks_for_no_commands() {
        assert_eq!(
            super::DiscoverAgentRequest::models_only(
                "official/test.agent".into(),
                "workspace".to_string()
            ),
            super::DiscoverAgentRequest {
                agent_ref: "official/test.agent".into(),
                workspace_id: "workspace".to_string(),
                include_commands: false,
            }
        );
    }

    /// Unknown commands are absent on the wire and an empty list is present, so a client reads back
    /// the same one of the three values.
    #[test]
    fn discovery_response_keeps_unknown_commands_apart_from_empty_on_the_wire() {
        let command = super::AgentCommand {
            name: "review".to_string(),
            description: "Review changes".to_string(),
            input_hint: Some("scope".to_string()),
        };
        for (commands, wire) in [
            (None, json!({"models": []})),
            (Some(Vec::new()), json!({"models": [], "commands": []})),
            (
                Some(vec![command]),
                json!({"models": [], "commands": [{
                    "name": "review",
                    "description": "Review changes",
                    "inputHint": "scope",
                }]}),
            ),
        ] {
            let response = super::DiscoverAgentResponse {
                models: Vec::new(),
                commands,
            };
            assert_eq!(
                serde_json::to_value(&response).expect("serialize discovery response"),
                wire
            );
            assert_eq!(
                serde_json::from_value::<super::DiscoverAgentResponse>(wire)
                    .expect("deserialize discovery response"),
                response
            );
        }
    }
}
