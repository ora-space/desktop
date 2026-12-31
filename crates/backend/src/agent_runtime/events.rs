//! Desktop's runtime lifecycle notifications, including the chat attention fact.
//!
//! Every turn of every session settles through `RuntimeEvents::record_settled`, so this is the one
//! place where a settled chat turn can become an `AttentionRequired` fact whether or not a view is
//! open on the session. The fact is published only for conversations the user drives directly:
//! workflow node sessions and Scheduled Run sessions remind through their own owners.

use std::sync::{Arc, OnceLock, Weak};

use agent_client_protocol_schema::v1::StopReason;
use ora_agent_runtime::RuntimeEvents;
use ora_application::{RepositoryError, SessionOwner, SessionRepository};
use ora_contracts::{AppEvent, AttentionFact, AttentionKind, AttentionTarget};
use ora_db::{RepositoryPool, SqliteSessionRepository};
use ora_domain::{AgentRef, SessionId};
use ora_history::{HistoryLine, HistoryRecord};
use ora_logging::ora_warn;

use super::AgentRuntimeManager;
use crate::app_event::AppEventPublisher;

/// Answers whether a session is a workflow session the runtime created but has not yet bound.
///
/// A workflow node is prompted before its node-run binding commits, and a diagnosis session is
/// never bound at all, so the binding tables alone would mistake both for ordinary chats.
pub(crate) trait UnpublishedWorkflowSessions: Clone + Send + Sync + 'static {
    /// Returns `None` when the answer is unknown; the caller then treats the session as not an
    /// ordinary chat, because a missed reminder is cheaper than a wrong one.
    fn contains(&self, session_id: &SessionId) -> Option<bool>;
}

/// The runtime manager, attached after construction because the manager owns these events.
#[derive(Clone, Default)]
pub(crate) struct LateRuntimeHandle(Arc<OnceLock<Weak<AgentRuntimeManager>>>);

impl LateRuntimeHandle {
    /// Attaches the manager once it exists; later attachments are ignored.
    pub(crate) fn attach(&self, manager: &Arc<AgentRuntimeManager>) {
        let _ = self.0.set(Arc::downgrade(manager));
    }

    /// The manager, unless Ora is still starting or already ending.
    pub(crate) fn manager(&self) -> Option<Arc<AgentRuntimeManager>> {
        self.0.get()?.upgrade()
    }
}

impl UnpublishedWorkflowSessions for LateRuntimeHandle {
    fn contains(&self, session_id: &SessionId) -> Option<bool> {
        let manager = self.manager()?;
        let unpublished = manager.unpublished_workflow_session_ids().ok()?;
        Some(unpublished.contains(session_id.as_ref()))
    }
}

/// Reads which feature owns a session from the owners' binding tables.
pub(crate) trait SessionOwners: Clone + Send + Sync + 'static {
    /// Reports the owner; an unbound or unknown session is `Standalone`.
    fn owner(&self, session_id: &SessionId) -> Result<SessionOwner, RepositoryError>;
}

impl SessionOwners for RepositoryPool {
    fn owner(&self, session_id: &SessionId) -> Result<SessionOwner, RepositoryError> {
        SqliteSessionRepository::new(self.clone()).session_owner(session_id)
    }
}

/// Publishes the runtime's lifecycle notifications as application events.
#[derive(Clone)]
pub(crate) struct DesktopRuntimeEvents<U = LateRuntimeHandle, O = RepositoryPool> {
    app_events: AppEventPublisher,
    owners: O,
    unpublished: U,
}

impl<U: UnpublishedWorkflowSessions, O: SessionOwners> DesktopRuntimeEvents<U, O> {
    pub(crate) fn new(app_events: AppEventPublisher, owners: O, unpublished: U) -> Self {
        Self {
            app_events,
            owners,
            unpublished,
        }
    }

    /// Reports whether the session is a conversation the user drives directly.
    ///
    /// The unpublished set is read before the binding tables: the runtime removes a session from
    /// the set only after its binding committed, so this order cannot miss an owned session.
    fn is_ordinary_chat(&self, session_id: &SessionId) -> bool {
        match self.unpublished.contains(session_id) {
            Some(false) => {}
            Some(true) => return false,
            None => {
                // Without the runtime the ownership order cannot be trusted, so the fact is
                // dropped; logged because it silences every chat reminder until startup ends.
                ora_warn!(
                    session_id = %session_id,
                    "agent runtime unavailable; skipping the chat attention fact"
                );
                return false;
            }
        }
        match self.owners.owner(session_id) {
            Ok(SessionOwner::Standalone) => true,
            Ok(SessionOwner::WorkflowNode | SessionOwner::ScheduledRun) => false,
            Err(error) => {
                ora_warn!(
                    error = %error,
                    "session owner lookup failed; skipping the chat attention fact"
                );
                false
            }
        }
    }
}

/// Maps a settled history record to the chat attention it announces, if any.
///
/// `failure` is checked first because a failed turn is also recorded with `stop_reason` set to
/// `cancelled`; a cancel without one is the user stopping or the session ending, which needs no
/// reminder. The failure message is never read, so it cannot reach a notification.
pub(crate) fn turn_attention_kind(record: &HistoryRecord) -> Option<AttentionKind> {
    let HistoryRecord::TurnEnded {
        stop_reason,
        failure,
        ..
    } = record
    else {
        return None;
    };
    if failure.is_some() {
        return Some(AttentionKind::TurnFailed);
    }
    match stop_reason {
        StopReason::EndTurn => Some(AttentionKind::TurnCompleted),
        StopReason::MaxTokens | StopReason::MaxTurnRequests => Some(AttentionKind::TurnTruncated),
        StopReason::Refusal => Some(AttentionKind::TurnRefused),
        StopReason::Cancelled => None,
        // ACP may add stop reasons; an unknown one is not announced until it is understood.
        _ => None,
    }
}

impl<U: UnpublishedWorkflowSessions, O: SessionOwners> RuntimeEvents
    for DesktopRuntimeEvents<U, O>
{
    fn managed_permission(
        &self,
        session_id: &SessionId,
        id: &str,
        pending: Option<&ora_contracts::SessionPermissionRequest>,
    ) {
        if self
            .app_events
            .update_permission(session_id.to_string(), id, pending)
        {
            self.app_events
                .try_publish(AppEvent::AttentionRequired(AttentionFact {
                    key: format!("managed-permission:{id}"),
                    target: AttentionTarget::Session {
                        session_id: session_id.to_string(),
                    },
                    kind: AttentionKind::ManagedPermission,
                }));
        }
    }

    fn session_title_updated(&self, session_id: &SessionId) {
        self.app_events.try_publish(AppEvent::SessionTitleUpdated {
            session_id: session_id.to_string(),
        });
    }

    fn session_options_changed(&self, session_id: &SessionId) {
        self.app_events
            .try_publish(AppEvent::SessionOptionsChanged {
                session_id: session_id.to_string(),
            });
    }

    fn agent_models_invalidated(&self, agent_ref: &AgentRef) {
        self.app_events
            .try_publish(AppEvent::AgentModelsInvalidated {
                agent_ref: agent_ref.to_string(),
            });
    }

    /// Announces a settled chat turn; the line is already in the history file, so the fact
    /// follows its commit. Only `TurnEnded` lines pay for the ownership lookup.
    fn record_settled(&self, session_id: &SessionId, line: &HistoryLine) {
        let Some(kind) = turn_attention_kind(&line.record) else {
            return;
        };
        if !self.is_ordinary_chat(session_id) {
            return;
        }
        self.app_events
            .try_publish(AppEvent::AttentionRequired(AttentionFact {
                key: format!("session:{session_id}:{}", line.seq),
                target: AttentionTarget::Session {
                    session_id: session_id.to_string(),
                },
                kind,
            }));
    }
}
