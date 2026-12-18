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
/// The runtime restores a persisted session lazily after a restart, so the capability has to be
/// durable. A workflow-owned session whose frozen node requires the completion tool keeps it;
/// ordinary conversations and `end_turn` nodes do not.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionHostCapabilities {
    /// No host-only MCP server is injected.
    #[default]
    None,
    /// The workflow completion MCP server is injected for interactive agent-policy turns.
    WorkflowCompletion,
    /// Task verdict delivery is scoped to the lifetime of an automatic workflow turn.
    WorkflowTaskVerdict,
}

impl SessionHostCapabilities {
    /// Returns the stable text stored in the sessions table.
    pub fn database_value(self) -> &'static str {
        match self {
            Self::None | Self::WorkflowTaskVerdict => "none",
            Self::WorkflowCompletion => "workflow_completion",
        }
    }

    /// Restores the capability from its persisted column value.
    pub fn from_database_value(value: &str) -> Result<Self, DomainModelError> {
        match value {
            "none" => Ok(Self::None),
            "workflow_completion" => Ok(Self::WorkflowCompletion),
            _ => Err(DomainModelError::InvalidSessionHostCapabilities(
                value.to_string(),
            )),
        }
    }
}

/// Represents one conversation and the provider session it currently runs on.
///
/// `agent_ref` and `agent_session_id` are the conversation's *current* binding,
/// not its identity. Switching agents replaces both while the conversation, its
/// identifier, and its history file all continue unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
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
            audit_fields,
        }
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
