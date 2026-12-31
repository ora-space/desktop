use crate::{AgentRef, AuditFields, DomainModelError, PluginId, WorkspaceId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Records how a session chooses the MCP plugins it may receive.
///
/// Ordinary sessions discover the currently eligible installed catalog, while workflow sessions
/// retain the explicit permissions frozen by their node. Keeping the choice on the session makes
/// recovery fail closed even when workflow ownership metadata is damaged or unavailable.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", content = "pluginIds", rename_all = "snake_case")]
pub enum SessionMcpSelection {
    /// Resolve every currently eligible installed MCP plugin.
    #[default]
    Automatic,
    /// Resolve only the canonical plugin IDs authorized for this session.
    Explicit(BTreeSet<PluginId>),
}

/// Captures whether a conversation is registered on its shared CLI connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionStatus {
    Running,
    Stopped,
}

impl SessionStatus {
    /// Returns the integer code used by persistence adapters for this session status.
    pub fn database_value(self) -> i64 {
        match self {
            Self::Running => 0,
            Self::Stopped => 1,
        }
    }

    /// Converts a persisted integer into a strongly typed session status.
    pub fn from_database_value(value: i64) -> Result<Self, DomainModelError> {
        match value {
            0 => Ok(Self::Running),
            1 => Ok(Self::Stopped),
            _ => Err(DomainModelError::InvalidSessionStatus(value)),
        }
    }
}

/// Reports whether Ora can still extend this session's durable history.
///
/// This is deliberately independent of [`SessionStatus`]. That describes whether
/// the conversation is registered on a CLI connection; this describes whether the
/// record of it can still grow. A session can be registered and unwritable at the
/// same time, which is exactly what happens when the disk fills mid-turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryState {
    /// History is being recorded normally.
    Writable,
    /// A write failed, so the session refuses further prompts until it is resumed.
    ///
    /// The reason is carried rather than logged and forgotten because the user has
    /// to be told what to fix, and because resuming records it as the explanation
    /// for the gap the failure left in the file.
    Degraded { reason: String },
}

impl HistoryState {
    /// Returns the persisted reason column, where absence means writable.
    ///
    /// Storing one nullable column rather than a flag and a reason keeps
    /// "degraded with no explanation" out of the database entirely.
    pub fn database_value(&self) -> Option<&str> {
        match self {
            Self::Writable => None,
            Self::Degraded { reason } => Some(reason),
        }
    }

    /// Restores the state from its persisted reason column.
    pub fn from_database_value(reason: Option<String>) -> Self {
        match reason {
            Some(reason) => Self::Degraded { reason },
            None => Self::Writable,
        }
    }
}

/// Host-only capabilities a session was created with.
///
/// The set is composable: an interactive node may need both the completion and handoff tools,
/// and automatic nodes add runtime-only capabilities that are never persisted. Persisted rows
/// encode the durable members; automatic-session runtime-only sets map to `none` in storage.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct SessionHostCapabilities(u8);

#[allow(non_upper_case_globals)]
impl SessionHostCapabilities {
    const COMPLETION: u8 = 1;
    const HANDOFF: u8 = 2;
    const TASK_VERDICT: u8 = 4;
    const CHECKLIST: u8 = 8;
    const RUNTIME_ONLY: u8 = 16;

    /// No host-only MCP server is injected.
    pub const None: Self = Self(0);
    /// The workflow completion MCP server is injected for interactive agent-policy turns.
    pub const WorkflowCompletion: Self = Self(Self::COMPLETION);
    /// The node handoff MCP server is injected for handoff-enabled Agent nodes.
    pub const WorkflowHandoff: Self = Self(Self::HANDOFF);
    /// The task verdict MCP server is injected for verdict-enabled workflow turns.
    pub const WorkflowTaskVerdict: Self = Self(Self::TASK_VERDICT);
    /// The runtime checklist declaration MCP server is injected for checklist-enabled turns.
    pub const WorkflowChecklist: Self = Self(Self::CHECKLIST);
    /// Marks every member of this set as runtime-only; automatic workflow sessions persist `none`.
    pub const RuntimeOnly: Self = Self(Self::RUNTIME_ONLY);

    /// Reports whether every capability in `other` is present.
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns the union of two capability sets.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Reports whether the set carries no host capability.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The durable members of this set, which are the only ones written to storage.
    ///
    /// A set carrying the runtime-only marker never persists any capability, matching automatic
    /// workflow sessions whose handoff and task-verdict tools live only for that attempt.
    const fn persisted(self) -> u8 {
        if (self.0 & Self::RUNTIME_ONLY) != 0 {
            0
        } else {
            self.0 & (Self::COMPLETION | Self::HANDOFF | Self::TASK_VERDICT | Self::CHECKLIST)
        }
    }

    /// Returns the canonical text stored in the sessions table.
    ///
    /// Fixed order, no spaces, comma-separated; the empty set is `none`.
    pub fn database_value(self) -> &'static str {
        match self.persisted() {
            0 => "none",
            1 => "workflow_completion",
            2 => "workflow_handoff",
            3 => "workflow_completion,workflow_handoff",
            4 => "workflow_task_verdict",
            5 => "workflow_completion,workflow_task_verdict",
            6 => "workflow_handoff,workflow_task_verdict",
            7 => "workflow_completion,workflow_handoff,workflow_task_verdict",
            8 => "workflow_checklist",
            9 => "workflow_completion,workflow_checklist",
            10 => "workflow_handoff,workflow_checklist",
            11 => "workflow_completion,workflow_handoff,workflow_checklist",
            12 => "workflow_task_verdict,workflow_checklist",
            13 => "workflow_completion,workflow_task_verdict,workflow_checklist",
            14 => "workflow_handoff,workflow_task_verdict,workflow_checklist",
            _ => "workflow_completion,workflow_handoff,workflow_task_verdict,workflow_checklist",
        }
    }

    /// Restores the capability set from its persisted column value, failing closed on unknowns.
    pub fn from_database_value(value: &str) -> Result<Self, DomainModelError> {
        let capabilities = match value {
            "none" => Self::None,
            "workflow_completion" => Self::WorkflowCompletion,
            "workflow_handoff" => Self::WorkflowHandoff,
            "workflow_completion,workflow_handoff" => {
                Self::WorkflowCompletion | Self::WorkflowHandoff
            }
            "workflow_task_verdict" => Self::WorkflowTaskVerdict,
            "workflow_completion,workflow_task_verdict" => {
                Self::WorkflowCompletion | Self::WorkflowTaskVerdict
            }
            "workflow_handoff,workflow_task_verdict" => {
                Self::WorkflowHandoff | Self::WorkflowTaskVerdict
            }
            "workflow_completion,workflow_handoff,workflow_task_verdict" => {
                Self::WorkflowCompletion | Self::WorkflowHandoff | Self::WorkflowTaskVerdict
            }
            "workflow_checklist" => Self::WorkflowChecklist,
            "workflow_completion,workflow_checklist" => {
                Self::WorkflowCompletion | Self::WorkflowChecklist
            }
            "workflow_handoff,workflow_checklist" => {
                Self::WorkflowHandoff | Self::WorkflowChecklist
            }
            "workflow_completion,workflow_handoff,workflow_checklist" => {
                Self::WorkflowCompletion | Self::WorkflowHandoff | Self::WorkflowChecklist
            }
            "workflow_task_verdict,workflow_checklist" => {
                Self::WorkflowTaskVerdict | Self::WorkflowChecklist
            }
            "workflow_completion,workflow_task_verdict,workflow_checklist" => {
                Self::WorkflowCompletion | Self::WorkflowTaskVerdict | Self::WorkflowChecklist
            }
            "workflow_handoff,workflow_task_verdict,workflow_checklist" => {
                Self::WorkflowHandoff | Self::WorkflowTaskVerdict | Self::WorkflowChecklist
            }
            "workflow_completion,workflow_handoff,workflow_task_verdict,workflow_checklist" => {
                Self::WorkflowCompletion
                    | Self::WorkflowHandoff
                    | Self::WorkflowTaskVerdict
                    | Self::WorkflowChecklist
            }
            _ => {
                return Err(DomainModelError::InvalidSessionHostCapabilities(
                    value.to_string(),
                ));
            }
        };
        Ok(capabilities)
    }

    /// Encodes every member in canonical order for serialization.
    fn wire_value(self) -> String {
        let mut parts = Vec::new();
        if self.contains(Self::WorkflowCompletion) {
            parts.push("workflow_completion");
        }
        if self.contains(Self::WorkflowHandoff) {
            parts.push("workflow_handoff");
        }
        if self.contains(Self::WorkflowTaskVerdict) {
            parts.push("workflow_task_verdict");
        }
        if self.contains(Self::WorkflowChecklist) {
            parts.push("workflow_checklist");
        }
        if (self.0 & Self::RUNTIME_ONLY) != 0 {
            parts.push("runtime_only");
        }
        if parts.is_empty() {
            "none".to_string()
        } else {
            parts.join(",")
        }
    }

    /// Decodes a canonical wire value, rejecting unknown capability names.
    fn from_wire_value(value: &str) -> Result<Self, String> {
        if value == "none" {
            return Ok(Self::None);
        }
        let mut set = Self::None;
        for part in value.split(',') {
            set = match part {
                "workflow_completion" => set.union(Self::WorkflowCompletion),
                "workflow_handoff" => set.union(Self::WorkflowHandoff),
                "workflow_task_verdict" => set.union(Self::WorkflowTaskVerdict),
                "workflow_checklist" => set.union(Self::WorkflowChecklist),
                "runtime_only" => set.union(Self::RuntimeOnly),
                other => return Err(other.to_string()),
            };
        }
        Ok(set)
    }
}

impl std::ops::BitOr for SessionHostCapabilities {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

impl Serialize for SessionHostCapabilities {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.wire_value())
    }
}

impl<'de> Deserialize<'de> for SessionHostCapabilities {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::from_wire_value(&value).map_err(serde::de::Error::custom)
    }
}

/// How a branch session inherited its prior context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionForkMode {
    /// Phase one reconstructs context from the visible transcript text.
    TranscriptRebuild,
    /// Reserved for future provider-native fork support; never selected in phase one.
    NativeFork,
}

impl SessionForkMode {
    /// Returns the canonical text stored in the sessions table.
    pub fn database_value(self) -> &'static str {
        match self {
            Self::TranscriptRebuild => "transcript_rebuild",
            Self::NativeFork => "native_fork",
        }
    }

    /// Restores the fork mode from its persisted column text, failing closed on unknowns.
    pub fn from_database_value(value: &str) -> Result<Self, DomainModelError> {
        match value {
            "transcript_rebuild" => Ok(Self::TranscriptRebuild),
            "native_fork" => Ok(Self::NativeFork),
            _ => Err(DomainModelError::InvalidSessionForkMode(value.to_string())),
        }
    }
}

/// Distinguishes branching after a completed turn from editing an existing user message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionForkKind {
    /// Editing and replacing the user message at the fork point.
    Edit,
    /// A new first message after the fork point.
    AfterTurn,
}

impl SessionForkKind {
    /// Returns the canonical text stored in the sessions table.
    pub fn database_value(self) -> &'static str {
        match self {
            Self::Edit => "edit",
            Self::AfterTurn => "after_turn",
        }
    }

    /// Restores the fork kind from its persisted column text, failing closed on unknowns.
    pub fn from_database_value(value: &str) -> Result<Self, DomainModelError> {
        match value {
            "edit" => Ok(Self::Edit),
            "after_turn" => Ok(Self::AfterTurn),
            _ => Err(DomainModelError::InvalidSessionForkKind(value.to_string())),
        }
    }
}

/// Half-open `[start_seq, end_seq)` interval mapped to the session that originally produced it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSourceRange {
    pub source_session_id: String,
    pub start_seq: u32,
    pub end_seq: u32,
}

/// Persistent lineage metadata for a branched conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLineage {
    /// Original turn position of the action, independent of record sequence gaps.
    #[serde(default)]
    pub fork_turn: Option<u32>,
    /// Position of the question retained as automatic title.
    #[serde(default)]
    pub title_turn: Option<u32>,
    /// Top-level ancestor session of the branch tree.
    pub root_session_id: String,
    /// Immediate source session (or the original producer for prefix edits).
    pub parent_session_id: String,
    /// Lineage anchor in the original producing session; immutable after creation.
    pub fork_from_seq: u32,
    /// Exclusive upper bound in the currently opened session used to cut the snapshot.
    pub cutoff_seq: u32,
    pub fork_mode: SessionForkMode,
    pub fork_kind: SessionForkKind,
    /// Independent source-range mapping that survives parent deletion.
    pub source_ranges: Vec<SessionSourceRange>,
}

impl SessionLineage {
    /// Returns the highest inherited prefix `seq` recorded by source ranges, or `0`.
    pub fn prefix_end_seq(&self) -> u32 {
        self.source_ranges
            .iter()
            .map(|range| range.end_seq)
            .max()
            .map_or(0, |end| end.saturating_sub(1))
    }

    /// Reports whether this branch inherited any actual history records.
    pub fn has_inherited_prefix(&self) -> bool {
        self.source_ranges
            .iter()
            .any(|range| range.end_seq > range.start_seq)
    }
}

/// Represents one conversation and the provider session it currently runs on.
///
/// `agent_ref` and `agent_session_id` are the conversation's *current* binding,
/// not its identity. Switching agents replaces both while the conversation, its
/// identifier, and its history file all continue unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    #[serde(default)]
    pub entry_id: Option<String>,
    #[serde(default)]
    pub edited_from_id: Option<String>,
    #[serde(default)]
    pub branch_number: Option<u32>,
    #[serde(default)]
    pub edit_accepted: Option<bool>,
    #[serde(default)]
    pub manual_title: Option<String>,
    pub id: crate::SessionId,
    pub workspace_id: WorkspaceId,
    pub agent_ref: AgentRef,
    pub agent_session_id: String,
    pub title: Option<crate::SessionTitle>,
    pub status: SessionStatus,
    pub history_state: HistoryState,
    pub mcp_selection: SessionMcpSelection,
    /// Host-only capabilities this session was created with; survives restarts.
    pub host_capabilities: SessionHostCapabilities,
    /// Branch lineage metadata, absent for root sessions.
    pub lineage: Option<SessionLineage>,
    pub audit_fields: AuditFields,
}

impl Session {
    /// Creates a session only after the provider has returned its required session identifier.
    ///
    /// A new session always starts writable; a degraded one can only be produced
    /// by a failed write or restored from storage.
    pub fn new(
        id: crate::SessionId,
        workspace_id: WorkspaceId,
        agent_ref: AgentRef,
        agent_session_id: impl Into<String>,
        status: SessionStatus,
        mcp_selection: SessionMcpSelection,
        audit_fields: AuditFields,
    ) -> Self {
        Self {
            id,
            workspace_id,
            agent_ref,
            agent_session_id: agent_session_id.into(),
            title: None,
            status,
            history_state: HistoryState::Writable,
            mcp_selection,
            host_capabilities: SessionHostCapabilities::None,
            lineage: None,
            entry_id: None,
            edited_from_id: None,
            branch_number: None,
            edit_accepted: None,
            manual_title: None,
            audit_fields,
        }
    }

    /// Records the branch lineage this session was created with.
    pub fn with_lineage(mut self, lineage: SessionLineage) -> Self {
        self.lineage = Some(lineage);
        self
    }

    /// Reports whether this session is a branch with a non-empty inherited prefix.
    pub fn has_inherited_prefix(&self) -> bool {
        self.lineage
            .as_ref()
            .is_some_and(SessionLineage::has_inherited_prefix)
    }

    /// Records the host-only capabilities this session was created with.
    pub fn with_host_capabilities(mut self, capabilities: SessionHostCapabilities) -> Self {
        self.host_capabilities = capabilities;
        self
    }

    /// Changes only registration state while preserving the current provider binding.
    pub fn with_status(mut self, status: SessionStatus, updated_at: i64) -> Self {
        self.status = status;
        self.audit_fields.updated_at = updated_at;
        self
    }

    /// Replaces the persisted display title without changing audit timestamps during restoration.
    pub fn with_title(mut self, title: Option<crate::SessionTitle>) -> Self {
        self.title = title;
        self
    }

    /// Points this conversation at a different provider session, possibly on another agent.
    ///
    /// The identifier and workspace stay fixed, so the history file the conversation
    /// owns is unaffected by the move.
    pub fn with_binding(
        mut self,
        agent_ref: AgentRef,
        agent_session_id: impl Into<String>,
        updated_at: i64,
    ) -> Self {
        self.agent_ref = agent_ref;
        self.agent_session_id = agent_session_id.into();
        self.audit_fields.updated_at = updated_at;
        self
    }

    /// Replaces whether this session's history can still be extended.
    pub fn with_history_state(mut self, history_state: HistoryState, updated_at: i64) -> Self {
        self.history_state = history_state;
        self.audit_fields.updated_at = updated_at;
        self
    }

    /// Restores the persisted history state without disturbing audit timestamps.
    ///
    /// Reconstruction from storage is not a change to the session, so it must not
    /// look like one.
    pub fn restoring_history_state(mut self, history_state: HistoryState) -> Self {
        self.history_state = history_state;
        self
    }
}
