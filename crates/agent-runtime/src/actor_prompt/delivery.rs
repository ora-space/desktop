//! What follows from a prompt that the agent has accepted.

use super::*;
use crate::attach::RebuiltBindingCommit;

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// Settles the conversation that the accepted prompt handed to a new provider session.
    pub(super) fn settle_delivered_handoff(&mut self, agent_session_id: String) {
        // Accepting the request is the last thing Ora can observe about delivery:
        // past it the frame is on the agent's stdin and what the agent does with
        // it is unobservable. Treating that as delivered keeps a connection lost
        // mid-turn from re-injecting the whole conversation into a provider session
        // that already holds it — the transcript's preamble, which tells its reader
        // it is inheriting prior work from an earlier session, would be false if it
        // did.
        //
        // It is also what earns a rebuilt binding its place in the row: the
        // provider session is only worth pointing at once its first handoff-settling
        // prompt has been accepted (even when history was empty and carried no
        // transcript).
        let debt = std::mem::replace(&mut self.handoff, HandoffDebt::Settled);
        let record_delivery = match self.commit_rebuilt_binding() {
            RebuiltBindingCommit::Committed => true,
            RebuiltBindingCommit::NonePending => matches!(debt, HandoffDebt::Recorded(_)),
            RebuiltBindingCommit::PersistFailed => false,
        };
        if record_delivery {
            // Recording can itself fail, which degrades the session and leaves no
            // delivery line behind. The next actor then reads the binding as still
            // owing a handoff and sends it again, the harmless direction to be wrong in.
            let outcome = self.recorder.record_handoff_delivered(agent_session_id);
            self.settle_record(outcome);
        }
    }
}
