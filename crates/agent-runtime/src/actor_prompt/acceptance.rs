//! Settles the handoff debt once the provider accepts the prompt carrying it.

use super::*;

impl RecordedTurn {
    /// Build the wire request with a fresh attempt instruction and a single-use recovery grant.
    pub(super) fn provider_request(
        &self,
        session_id: String,
        blocks: Vec<ContentBlock>,
        replayed: bool,
    ) -> PromptRequest {
        let mut request = PromptRequest::new(session_id, blocks);
        self.workflow_recovery.apply(&mut request, replayed);
        if let Some(instruction) = &self.attempt_instruction {
            request.prompt.push(instruction());
        }
        request
    }
}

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

/// The owner must know about the write even when the event queue is saturated.
pub(super) fn notify_written(
    report: &PromptEndReport,
    events: &mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
    turn_id: String,
    user_message_seq: Option<u32>,
    handoff_settled: bool,
) {
    report.mark_written();
    let _ = events.try_send(Ok(PromptSessionEvent::PromptAccepted {
        turn_id,
        user_message_seq,
        handoff_settled,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_queue_does_not_hide_a_written_prompt() {
        let (events, mut reader) = mpsc::channel(1);
        let report = PromptEndReport::new();
        let owner = report.clone();
        assert!(!owner.was_written());
        let slot = events.try_reserve().expect("empty channel");
        notify_written(&report, &events, "turn".into(), None, false);
        drop(slot);
        assert!(reader.try_recv().is_err());
        assert!(owner.was_written());
    }
}
