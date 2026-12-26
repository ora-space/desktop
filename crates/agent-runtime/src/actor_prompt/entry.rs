//! Entry point that emits `TurnStarted` and delegates one prompt attempt.

use super::stale_load::PromptAttempt;
use super::*;

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// Choose deadlines at turn entry. A workflow gets one window even when
    /// the host supplies a multi-attempt test schedule for ordinary chat.
    pub(super) fn prompt_liveness(
        &self,
        record_prompt: &RecordedTurn,
        inactivity_policy: PromptInactivityPolicy,
    ) -> PromptLiveness {
        // Keep the same total inactivity allowance for workflows without granting
        // another physical send. A test schedule overrides the first deadline only.
        let windows: &'static [_] = if record_prompt.workflow {
            &crate::limits::WORKFLOW_INACTIVITY_WINDOW
        } else {
            &PROMPT_INACTIVITY_WINDOWS
        };
        #[cfg(feature = "test-support")]
        let windows = self.test_prompt_inactivity_windows.map_or(windows, |test| {
            if record_prompt.workflow {
                &test[..1]
            } else {
                test
            }
        });
        PromptLiveness::for_policy(windows, inactivity_policy)
    }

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
