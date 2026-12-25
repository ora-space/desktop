//! Entry point that emits `TurnStarted` and delegates one prompt attempt.

use super::stale_load::PromptAttempt;
use super::*;

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// Streams one prompt while routing only events that belong to this provider session.
    pub(crate) async fn run_prompt(
        &mut self,
        operation_id: u64,
        prompt: Vec<ContentBlock>,
        record_prompt: RecordedTurn,
        inactivity_policy: PromptInactivityPolicy,
        end_report: PromptEndReport,
        events: mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
    ) {
        let turn_id = uuid::Uuid::new_v4().to_string();
        self.branch_handoff_in_turn = false;
        if events
            .try_send(Ok(PromptSessionEvent::TurnStarted {
                turn_id: turn_id.clone(),
            }))
            .is_err()
        {
            self.record_cleanup(operation_id, Err(runtime_unavailable()));
            end_report.record(PromptEndCause::StreamDropped);
            return;
        }
        self.run_prompt_attempt(
            operation_id,
            turn_id,
            prompt,
            record_prompt,
            inactivity_policy,
            end_report,
            events,
            PromptAttempt::initial(),
        )
        .await
    }
}
