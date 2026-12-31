//! Settles the handoff debt once the provider accepts the prompt carrying it.

use super::*;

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
    pub(super) fn record_prompt_admission(&mut self) {
        if self.managed_version.is_some()
            && let Err(error) = self.repository.mark_managed_accepted(&self.session.id)
        {
            // Already handed to the provider. Never turn a failed receipt into a resubmit.
            ora_warn!(session_id = %self.session.id, error = %error, "managed prompt acceptance not persisted");
        }
        self.prompt_accepted = true;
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
