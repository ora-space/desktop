//! Shared persisted completion snapshot DTOs for interactive workflow agent nodes.
//!
//! Both the database recovery admission layer (`ora-db`) and the backend completion/park layer
//! (`ora-backend`) validate `payload.completion` against this exact schema so corrupt or partial
//! snapshots fail closed consistently during boot sweep, reconcile, and completion.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Identifies one settled turn by the positions of its user message and its `TurnEnded`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnKey {
    pub user_seq: u32,
    pub ended_seq: u32,
}

/// Which prompt opened the parked turn, so the workflow's own opening turn can stay unconfirmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOrigin {
    /// The workflow-owned opening prompt; the user has not answered anything yet.
    Workflow,
    /// A turn opened by a human reply, or a snapshot materialized from history alone.
    Human,
}

/// Why the owning prompt stopped without a usable end turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopCause {
    /// The user cancelled the prompt from the session UI.
    UserStopped,
    /// The frozen prompt-inactivity policy exhausted its windows.
    PromptTimedOut,
    /// The prompt stream was dropped before the turn settled.
    StreamDropped,
    /// The owning agent session crashed or ended without a stop reason.
    SessionCrashed,
    /// The end reason could not be determined at the park site.
    Unknown,
}

/// How a parked node is shown: waiting for the user, or stopped by an abnormal end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParkKind {
    /// Waiting for the user to confirm the opening turn, answer, continue, or choose how to go on.
    AwaitingUser,
    /// The turn stopped for a reason that is not the user's participation.
    Abnormal,
}

/// A stable reason that an awaiting interactive node may not complete without an explicit force.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletionBlockerKind {
    TurnStopped,
    TurnTruncated,
    TurnRefused,
    TurnUnknown,
    /// The workflow's opening turn ended normally, but the user has not confirmed the step.
    TurnUnconfirmed,
    /// The current turn has no accepted agent completion signal.
    AgentSignalPending,
    /// The current turn has an accepted signal, but no human has confirmed it yet.
    AgentConfirmationPending,
    TaskVerdictFailed,
    TaskVerdictMissing,
    TaskVerdictExpired,
    StructuredInvalid,
    OutputMissing,
    /// No existing workspace file matched a declared `completion.files` entry.
    FileMissing,
    /// A `mustChange` declaration has existing matches but none differ from the node baseline.
    FileUnchanged,
    /// The checklist-enabled node has no valid sealed deliverable checklist revision.
    ChecklistMissing,
    /// A valid checklist revision exists but is not confirmed at its current revision and digest.
    ChecklistConfirmationPending,
    /// No existing workspace file matched a runtime checklist declaration.
    ChecklistItemMissing,
    /// A runtime checklist `mustChange` declaration matched files but none changed.
    ChecklistItemUnchanged,
}

impl CompletionBlockerKind {
    /// Whether a blocker comes from the optional interactive task-verdict gate.
    pub fn is_task_verdict(self) -> bool {
        matches!(
            self,
            Self::TaskVerdictFailed | Self::TaskVerdictMissing | Self::TaskVerdictExpired
        )
    }
}

/// One blocker, with params carrying implementation detail the UI can localize.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionBlocker {
    pub kind: CompletionBlockerKind,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub params: Value,
}

impl CompletionBlocker {
    /// Builds a blocker without extra params.
    pub fn new(kind: CompletionBlockerKind) -> Self {
        Self {
            kind,
            params: Value::Null,
        }
    }

    /// Builds a blocker with a human-readable detail for the matching UI reason.
    pub fn with_message(kind: CompletionBlockerKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            params: json!({ "message": message.into() }),
        }
    }
}

/// The persisted readiness record for one parked interactive turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionSnapshot {
    /// The last user message that opened this turn; always present when the history has one.
    pub user_seq: Option<u32>,
    /// The settled turn identity, or `None` when this turn has no `TurnEnded`.
    pub turn_key: Option<TurnKey>,
    /// Snake-case stop reason of the settled turn, or `None` when the turn did not settle.
    pub stop_reason: Option<String>,
    /// Which prompt opened the turn; absent on snapshots written before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_origin: Option<TurnOrigin>,
    /// Why the owning prompt stopped, when the park site knew it; null when not applicable.
    #[serde(default)]
    pub stop_cause: Option<StopCause>,
    /// The display classification for this park; absent when the turn is ready.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub park_kind: Option<ParkKind>,
    pub blockers: Vec<CompletionBlocker>,
    pub warnings: Vec<String>,
    /// SHA-256 of the final assistant text; `None` when there is no settled turn.
    pub output_digest: Option<String>,
    /// True when cleanup timed out waiting for the actor and a later `prepare` may repair it.
    pub provisional: bool,
}

/// Parses the completion snapshot stored on a node-run payload, if it is present and valid.
pub fn parse_completion_snapshot(payload: Option<&str>) -> Option<CompletionSnapshot> {
    let payload: Value = serde_json::from_str(payload?).ok()?;
    serde_json::from_value(payload.get("completion")?.clone()).ok()
}
