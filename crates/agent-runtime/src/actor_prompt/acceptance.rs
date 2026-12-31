//! Settles the handoff debt once the provider accepts the prompt carrying it.

use super::*;

/// Keep retry ownership inside the admitted turn. A transient receipt failure
/// must not trigger another provider write or be applied to a later turn.
pub(super) struct Receipt<S: SessionStore> {
    pending: Option<(S, SessionId)>,
    saw_activity: bool,
}

impl<S: SessionStore> Receipt<S> {
    pub(super) fn retry(&mut self) {
        if let Some((store, id)) = &self.pending {
            match store.mark_managed_accepted(id) {
                Ok(()) => self.pending = None,
                Err(error) => {
                    ora_warn!(session_id = %id, error = %error, "managed prompt acceptance not persisted")
                }
            }
        }
    }

    pub(super) fn on_activity(&mut self) {
        if !self.saw_activity {
            self.saw_activity = true;
            self.retry();
        }
    }
}

impl<S: SessionStore> Drop for Receipt<S> {
    fn drop(&mut self) {
        // Includes cancellation, isolation and a disconnected owner.
        self.retry();
    }
}

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    pub(super) fn claim_prompt_delivery(
        &self,
        record_prompt: &RecordedTurn,
    ) -> Result<(), RuntimeError> {
        if let Some(reservation) = &record_prompt.reservation {
            reservation.admit_provider_attempt()?;
        }
        if self.managed_version.is_some() {
            self.repository
                .claim_managed_delivery(
                    &self.session.id,
                    record_prompt.managed_intent_id.as_deref(),
                )
                .map_err(|error| RuntimeError::internal("cannot claim managed prompt", error))?;
        }
        Ok(())
    }
    pub(super) fn record_prompt_admission(&mut self, record: &RecordedTurn) -> Receipt<H::Store> {
        self.prompt_accepted = true;
        let mut receipt = Receipt {
            pending: (self.managed_version.is_some() && record.managed_intent_id.is_some())
                .then(|| (self.repository.clone(), self.session.id.clone())),
            saw_activity: false,
        };
        receipt.retry();
        receipt
    }

    pub(super) fn release_unsent(&self, record: &RecordedTurn, error: &ora_acp::AcpError) {
        if self.managed_version.is_some()
            && let Some(intent) = record.managed_intent_id.as_deref()
            && crate::plugin_agent::PluginAcpTransport::not_queued(error)
            && let Err(error) = self
                .repository
                .release_managed_delivery(&self.session.id, intent)
        {
            ora_warn!(session_id=%self.session.id,error=%error,"cannot release unsent managed delivery");
        }
    }

    /// Accepting the request is the last thing Ora can observe about delivery: past it the frame
    /// is on the agent's stdin. It also earns a rebuilt binding its place in the row once its
    /// first handoff-settling prompt is accepted.
    pub(super) fn settle_accepted_handoff(
        &mut self,
        branch_handoff: bool,
        agent_session_id: String,
    ) {
        self.branch_handoff_in_turn = branch_handoff;
        let debt = std::mem::replace(&mut self.handoff, HandoffDebt::Settled);
        let record_delivery = match self.commit_rebuilt_binding() {
            RebuiltBindingCommit::Committed => true,
            RebuiltBindingCommit::NonePending => matches!(debt, HandoffDebt::Recorded(_)),
            RebuiltBindingCommit::PersistFailed => false,
        };
        if record_delivery {
            // Recording can fail and degrade the session without a delivery line; the next actor
            // then still owes the handoff and sends it again, the harmless direction.
            let outcome = self.recorder.record_handoff_delivered(agent_session_id);
            self.settle_record(outcome);
        }
    }
}
