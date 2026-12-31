//! Host-issued attempt tokens and the accepted agent completion signals they carry.
//!
//! The completion tool is exposed per prompt attempt: `issue` mints a token, the agent passes it
//! back through the MCP tool, and `accept` records the request against that attempt. The park site
//! later calls `bind` with the settled turn so a late request can never attach to a newer turn.
//!
//! The store is intentionally in memory: a token lives for one attempt, and an Ora restart ends
//! the prompt it belonged to. Nothing here is durable; only the bound `AgentSignal` is persisted in
//! the node payload.

use crate::workflow::run::completion_snapshot::{AgentSignal, TurnKey};
use std::collections::HashMap;
use std::sync::Mutex;
use uuid::Uuid;

/// One issued attempt token and the request it accepted, if any.
#[derive(Debug, Clone)]
struct TokenRecord {
    node_run_id: String,
    attempt_id: String,
    signal_id: Option<String>,
}

/// One accepted request that has not been bound to a settled turn yet.
struct PendingSignal {
    signal_id: String,
    requested_at: i64,
}

/// Why an attempt token could not be accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SignalError {
    /// The token was never issued and has no recorded revocation.
    UnknownToken,
    /// The attempt already ended (settled, failed or cancelled); the token is no longer current.
    StaleAttempt,
    /// The node left `Pending`/`Running`; no completion request can be accepted for it.
    NotAwaiting,
}

impl SignalError {
    /// Returns the stable reason the completion tool reports for this rejection.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::UnknownToken => "unknown attempt token",
            Self::StaleAttempt => "stale_attempt",
            Self::NotAwaiting => "not_awaiting",
        }
    }
}

/// Per-backend store for attempt tokens and pending completion requests.
#[derive(Default)]
pub(crate) struct AgentSignalStore {
    pub(crate) task_verdicts: std::sync::Arc<super::task_verdict::TaskVerdictStore>,
    /// Host-node handoff tokens, pending submissions and managed spill files.
    pub(crate) handoffs: std::sync::Arc<super::super::handoff::HandoffStore>,
    /// Runtime checklist tokens, pending declarations and per-attempt rotation.
    pub(crate) checklists: std::sync::Arc<super::checklist_store::ChecklistStore>,
    tokens: Mutex<HashMap<String, TokenRecord>>,
    pending: Mutex<HashMap<(String, String), PendingSignal>>,
    /// Recently revoked tokens and why, so a late call reports the ADR reason instead of looking
    /// like a fabricated token. Cleared wholesale when it grows past a small process-lifetime cap.
    revoked: Mutex<HashMap<String, SignalError>>,
}

/// Keeps late-call classification bounded in a long-running desktop process.
const MAX_REVOKED_TOKENS: usize = 4096;

impl AgentSignalStore {
    /// Creates an empty store; one instance is shared by the backend composition.
    #[allow(dead_code)]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Creates a store whose handoff spill files live under the Desktop run data root.
    pub(crate) fn with_handoff_root(root: std::path::PathBuf) -> Self {
        Self {
            task_verdicts: Default::default(),
            handoffs: std::sync::Arc::new(super::super::handoff::HandoffStore::new(root)),
            ..Self::default()
        }
    }

    /// Owns the capability slot for one user turn. Every physical send revokes the old token
    /// and its pending signal before publishing the new token in a host-only prompt block.
    pub(crate) fn prompt_instruction(
        self: &std::sync::Arc<Self>,
        node: String,
        turn: String,
    ) -> ora_agent_runtime::AttemptInstruction {
        let store = self.clone();
        Box::new(move || {
            store.revoke_attempt(&node, &turn);
            let token = store.issue(&node, &turn);
            use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
            ContentBlock::Text(TextContent::new(format!(
                "<workflow_completion>\nWhen this step is complete, call the tool \
                 ora_complete_workflow_step and pass this attemptToken unchanged: \
                 {token}\n</workflow_completion>"
            )))
        })
    }

    /// Issues one token for a prompt attempt. The token is the only capability the MCP tool needs.
    pub(crate) fn issue(&self, node_run_id: &str, attempt_id: &str) -> String {
        let token = Uuid::new_v4().to_string();
        self.revoked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&token);
        self.tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                token.clone(),
                TokenRecord {
                    node_run_id: node_run_id.to_string(),
                    attempt_id: attempt_id.to_string(),
                    signal_id: None,
                },
            );
        token
    }

    /// Accepts the tool call for an attempt token, idempotently returning the same signal id.
    pub(crate) fn accept(&self, token: &str, requested_at: i64) -> Result<String, SignalError> {
        let mut tokens = self
            .tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(record) = tokens.get_mut(token) else {
            let reason = self
                .revoked
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(token)
                .copied()
                .unwrap_or(SignalError::UnknownToken);
            return Err(reason);
        };
        if let Some(signal_id) = &record.signal_id {
            return Ok(signal_id.clone());
        }
        let signal_id = Uuid::new_v4().to_string();
        record.signal_id = Some(signal_id.clone());
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                (record.node_run_id.clone(), record.attempt_id.clone()),
                PendingSignal {
                    signal_id: signal_id.clone(),
                    requested_at,
                },
            );
        Ok(signal_id)
    }

    /// Binds a pending request to the turn that attempt settled, if one was accepted.
    ///
    /// A request from an attempt that produced no settled turn returns `None`; the attempt's token
    /// and pending entry are dropped by [`Self::revoke_attempt`] or the next park.
    pub(crate) fn bind(
        &self,
        node_run_id: &str,
        attempt_id: &str,
        turn_key: TurnKey,
    ) -> Option<AgentSignal> {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&(node_run_id.to_string(), attempt_id.to_string()))?;
        Some(AgentSignal {
            signal_id: pending.signal_id,
            requested_at: pending.requested_at,
            turn_key,
        })
    }

    /// Freezes the accepted completion request while revoking its physical token.
    pub(crate) fn retire_attempt_token(&self, node_run_id: &str, attempt_id: &str) {
        let revoked = {
            let mut tokens = self
                .tokens
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let revoked: Vec<String> = tokens
                .iter()
                .filter(|(_, record)| {
                    record.node_run_id == node_run_id && record.attempt_id == attempt_id
                })
                .map(|(token, _)| token.clone())
                .collect();
            tokens.retain(|_, record| {
                !(record.node_run_id == node_run_id && record.attempt_id == attempt_id)
            });
            revoked
        };
        self.mark_revoked(revoked, SignalError::StaleAttempt);
    }

    /// Drops one attempt's token and pending request when the prompt ends without parking.
    pub(crate) fn revoke_attempt(&self, node_run_id: &str, attempt_id: &str) {
        self.retire_attempt_token(node_run_id, attempt_id);
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&(node_run_id.to_string(), attempt_id.to_string()));
    }

    /// Drops every token and pending request for a node that left `Pending`/`Running`.
    pub(crate) fn revoke_node(&self, node_run_id: &str) {
        let revoked = {
            let mut tokens = self
                .tokens
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let revoked: Vec<String> = tokens
                .iter()
                .filter(|(_, record)| record.node_run_id == node_run_id)
                .map(|(token, _)| token.clone())
                .collect();
            tokens.retain(|_, record| record.node_run_id != node_run_id);
            revoked
        };
        self.mark_revoked(revoked, SignalError::NotAwaiting);
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(node, _), _| node != node_run_id);
    }

    /// Records why revoked tokens can no longer be accepted, keeping the map bounded.
    fn mark_revoked(&self, tokens: Vec<String>, reason: SignalError) {
        let mut revoked = self
            .revoked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if revoked.len() + tokens.len() > MAX_REVOKED_TOKENS {
            revoked.clear();
        }
        for token in tokens {
            revoked.insert(token, reason);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentSignalStore, SignalError};
    use crate::workflow::run::completion_snapshot::TurnKey;
    use pretty_assertions::assert_eq;

    fn turn(user_seq: u32, ended_seq: u32) -> TurnKey {
        TurnKey {
            user_seq,
            ended_seq,
        }
    }

    #[test]
    fn an_issued_token_accepts_once_and_binds_to_its_own_attempt() {
        let store = AgentSignalStore::new();
        let token = store.issue("node-1", "attempt-1");
        let signal_id = store.accept(&token, 10).expect("accepted");
        let duplicate = store.accept(&token, 11).expect("idempotent");
        assert_eq!(signal_id, duplicate);

        let bound = store
            .bind("node-1", "attempt-1", turn(1, 2))
            .expect("bound");
        assert_eq!(bound.signal_id, signal_id);
        assert_eq!(bound.requested_at, 10);
        assert_eq!(bound.turn_key, turn(1, 2));
        assert!(store.bind("node-1", "attempt-2", turn(1, 2)).is_none());
    }

    #[test]
    fn unknown_and_revoked_tokens_are_rejected_with_the_adr_reason() {
        let store = AgentSignalStore::new();
        assert_eq!(store.accept("missing", 1), Err(SignalError::UnknownToken));
        let token = store.issue("node-1", "attempt-1");
        store.revoke_attempt("node-1", "attempt-1");
        assert_eq!(store.accept(&token, 1), Err(SignalError::StaleAttempt));

        let token = store.issue("node-2", "attempt-1");
        store.revoke_node("node-2");
        assert_eq!(store.accept(&token, 1), Err(SignalError::NotAwaiting));
    }

    #[test]
    fn a_request_never_binds_to_another_nodes_turn() {
        let store = AgentSignalStore::new();
        let token = store.issue("node-1", "attempt-1");
        store.accept(&token, 5).expect("accepted");
        assert!(store.bind("node-2", "attempt-1", turn(1, 2)).is_none());
        store.revoke_node("node-1");
        assert!(store.bind("node-1", "attempt-1", turn(1, 2)).is_none());
    }
}
