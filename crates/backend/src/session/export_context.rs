//! Resolves what a session diagnostic export needs: where its history lives, which provider
//! sessions it was bound to, and which prompt-inactivity policy its turns ran under.

use super::{Sessions, bindings};
use crate::error::{BackendError, ErrorClassification};
use ora_application::{WorkflowGraph, WorkflowRunEngineRepository};
use ora_contracts::{EmptyErrorParams, PublicError, SessionBindingSegment, SessionBindings};
use ora_db::{RepositoryPool, SqliteWorkflowRunEngineRepository};
use ora_domain::{PromptInactivityPolicy, SessionId};
use ora_history::history_path;
use std::path::PathBuf;

/// The prompt-inactivity policy a session's turns ran under, or that it cannot be confirmed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionPromptInactivity {
    /// Confirmed from the session's kind: an ordinary chat, or a workflow node whose frozen
    /// configuration was read.
    Known(PromptInactivityPolicy),
    /// The session belongs to a workflow node whose frozen configuration could not be read, so
    /// guessing the default would hide that the real policy may differ.
    Unknown,
}

impl SessionPromptInactivity {
    /// The name a diagnostic manifest records: the policy's wire value, or `unknown`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Known(PromptInactivityPolicy::Timeout) => "timeout",
            Self::Known(PromptInactivityPolicy::Wait) => "wait",
            Self::Known(PromptInactivityPolicy::Unbounded) => "unbounded",
            Self::Unknown => "unknown",
        }
    }
}

/// Facts about one existing session that a diagnostic export records and reads.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionExportContext {
    /// The Ora session id, validated as a single safe path component.
    pub session_id: String,
    /// Where the session's raw JSONL history belongs; the file may not exist yet.
    pub history_path: PathBuf,
    /// The provider session the session is bound to now, if any.
    pub current_binding: Option<SessionBindingSegment>,
    /// The policy governing the session's prompt turns.
    pub prompt_inactivity: SessionPromptInactivity,
}

impl Sessions {
    /// Resolves the export context of one session, failing for an unknown or malformed id.
    ///
    /// A bad id is the caller's mistake, so it must fail the whole export rather than yield a
    /// diagnostic package that quietly lacks the session it was requested for.
    pub async fn export_context(
        &self,
        session_id: &str,
    ) -> Result<SessionExportContext, BackendError> {
        let invalid = |context: &'static str| {
            BackendError::new(
                ErrorClassification::InvalidRequest,
                PublicError::InvalidRequest(EmptyErrorParams {}),
                context,
            )
        };
        let history_path = history_path(&self.sessions_root, session_id)
            .map_err(|_| invalid("the session id is not a valid history identifier"))?;
        let repository = self.repository.clone();
        let pool = self.pool.clone();
        let root = self.sessions_root.clone();
        let id = session_id.to_owned();
        let (bindings, prompt_inactivity) = tokio::task::spawn_blocking(move || {
            (
                bindings::read(&repository, &root, &id),
                prompt_inactivity(&pool, &id),
            )
        })
        .await
        .map_err(|error| BackendError::internal("export context worker failed", error))?;
        let current_binding = match bindings {
            SessionBindings::Available { segments, .. } => {
                segments.into_iter().find(|segment| segment.current)
            }
            SessionBindings::NotFound { .. } => {
                return Err(invalid("the session does not exist"));
            }
            SessionBindings::Retry { .. } | SessionBindings::Unavailable { .. } => {
                return Err(BackendError::internal_boxed(
                    "the session could not be read for export",
                    "binding read unavailable".into(),
                ));
            }
        };
        Ok(SessionExportContext {
            session_id: session_id.to_owned(),
            history_path,
            current_binding,
            prompt_inactivity,
        })
    }
}

/// Reads the policy from the node configuration frozen into the owning workflow run.
///
/// A session no node is bound to is an ordinary chat and uses the default policy. A node-bound
/// session whose run, graph or node configuration cannot be read is reported as unknown.
fn prompt_inactivity(pool: &RepositoryPool, session_id: &str) -> SessionPromptInactivity {
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let session_id = SessionId::new(session_id);
    let node_run = match repository.find_node_run_by_session_id(&session_id) {
        Ok(Some(node_run)) => node_run,
        Ok(None) => return SessionPromptInactivity::Known(PromptInactivityPolicy::Timeout),
        Err(_) => return SessionPromptInactivity::Unknown,
    };
    let frozen = || -> Option<PromptInactivityPolicy> {
        let context = repository.find_execution_context(&node_run.run_id).ok()??;
        let graph = WorkflowGraph::parse(&context.graph_json).ok()?;
        let node = graph.execution_node(&node_run.node_id)?;
        Some(node.agent_config.as_ref()?.prompt_inactivity)
    };
    frozen().map_or(
        SessionPromptInactivity::Unknown,
        SessionPromptInactivity::Known,
    )
}

#[cfg(test)]
#[path = "export_context_tests.rs"]
mod tests;
