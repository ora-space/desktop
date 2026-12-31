//! Entry point that emits `TurnStarted` and delegates one prompt attempt.

use super::*;
use crate::config_changes::TurnChannelEnd;

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// Publishes provider updates retained during setup before issuing the prompt. If output
    /// fills here, end without a provider cancel because this attempt was never written.
    pub(super) async fn publish_pending_prompt_updates(
        &mut self,
        mut channel: SessionChannel,
        followers: &mut SessionFollowers,
        events: &mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
        end_report: &PromptEndReport,
        attempt: &PromptAttempt,
        named_model: bool,
    ) -> Option<SessionChannel> {
        // Catch events that arrived after the previous operation ended but before this command
        // was accepted. Setup updates in `pending_updates` are intentional and stay separate.
        // Named managed first sends drained before publishing and checking setup.
        if self.managed_version.is_none() || !named_model {
            drain_idle_events(self, &mut channel).await;
        }
        if let Ok(control) = channel.controls.try_recv() {
            match control {
                SessionControl::QueueOverflow => {
                    end_report.record(PromptEndCause::Unknown);
                    let _ = end_report.send_terminal(
                        events,
                        Err(session_event_overflow("session event queue overflowed")),
                    );
                    self.isolate_channel(channel).await;
                    // A rebuild resend continues a recorded turn, which fails on Ora's side (D2).
                    if attempt.skip_record {
                        let failure = crate::turn_failure::internal_failure();
                        self.end_turn_with(StopReason::Cancelled, None, Some(failure), false);
                    }
                    followers.finish(StopReason::Cancelled);
                    return None;
                }
                SessionControl::ConnectionLost(error) => {
                    end_report.record(PromptEndCause::SessionCrashed);
                    self.fail_prompt(events, end_report, error);
                    // The Agent was lost before the rebuild resend of a recorded turn (D2).
                    if attempt.skip_record {
                        let failure = crate::turn_failure::agent_unavailable_failure();
                        self.end_turn_with(StopReason::Cancelled, None, Some(failure), false);
                    }
                    followers.finish(StopReason::Cancelled);
                    return None;
                }
            }
        }
        while let Some(notification) = channel.pending_updates.pop_front() {
            let update = notification.update;
            // The stream already started with the current options.
            if matches!(update, SessionUpdate::ConfigOptionUpdate(_)) {
                continue;
            }
            self.observe_session_update(&update);
            if describes_provider(&update) {
                followers.send_update(&update, None);
            }
            let Err(delivery) = follow::send_owner_update(events, update, None) else {
                continue;
            };
            let (cause, ended_by, error) = delivery.before_send();
            end_report.record(cause);
            self.end_on_channel(channel, TurnChannelEnd::Untold).await;
            if attempt.skip_record {
                self.end_turn_with(
                    StopReason::Cancelled,
                    ended_by,
                    error
                        .as_ref()
                        .and_then(|error| error.turn_failure().cloned()),
                    false,
                );
            }
            followers.finish(StopReason::Cancelled);
            if let Some(error) = error {
                let _ = end_report.send_terminal(events, Err(error));
            }
            return None;
        }
        Some(channel)
    }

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
        // Repeating an unattended queued request can duplicate an external side effect.
        let windows = if record_prompt.queued {
            &windows[..1]
        } else {
            windows
        };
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
        // Setup has already published the attached provider's real choices. Leave the
        // replacement pending for reselection, without starting or recording a turn.
        if self.managed_version.is_some()
            && let Some(model) = record_prompt.managed_model.as_deref()
            && !crate::model_config::confirms_model(&self.reported_config_options, model)
        {
            self.record_cleanup(operation_id, Ok(()));
            end_report.record(PromptEndCause::Unknown);
            let error = crate::support::agent_model_discovery_failed(std::io::Error::other(
                "attached managed session did not confirm the requested model",
            ));
            let _ = end_report.send_terminal(&events, Err(error));
            return;
        }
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
        let _turn = self
            .host_tools
            .begin_turn(&self.session.id, record_prompt.origin, &end_report);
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
        .await;
        self.host_tools.calls.end_turn();
    }
}
