//! Settles the handoff debt once the provider accepts the prompt carrying it.

use super::*;

impl<H: AgentRuntimeHost> RuntimeActor<H> {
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
