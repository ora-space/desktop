//! Stops that reach a prompt while the watchdog waits on the attempt it cancelled.
//!
//! The watchdog's cancel grace and the wait before a re-send hold the prompt loop, so the actor's
//! command queue is not read there. A stop the user or host asks for meanwhile must still end the
//! turn at once and never let the re-send be written (pending-tool-liveness D3, rule 2). Other
//! commands are handed back to the queue for the loop that reads it next.

use crate::command::{CommandQueue, RuntimeCommand};
use crate::config_changes::{SessionAfterTurn, TurnChannelEnd, TurnReceiver};
use crate::routing::SessionChannel;
use crate::turn_cancel::{CancelAnswer, PromptStop};
use crate::{AgentRuntimeHost, PromptEndCause, RuntimeActor, RuntimeError};
use agent_client_protocol_schema::v1::StopReason;
use ora_contracts::{PromptSessionEvent, StopSessionResponse};
use ora_history::TurnEndedBy;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::oneshot;

/// A stop of the current prompt that arrived while the watchdog waited on a cancelled attempt.
pub(crate) enum WaitStop {
    /// Node's turn cancel, which carries its own answer deadline.
    TurnCancel,
    /// The prompt's own stream cancel (`notify_owner` false: the chat's stop or an owner that
    /// stopped reading) or `CancelActivePrompt` (`notify_owner` true).
    Cancel {
        notify_owner: bool,
        completion: Option<oneshot::Sender<Result<(), RuntimeError>>>,
    },
    /// The host ends the session.
    Stop {
        response: oneshot::Sender<Result<StopSessionResponse, RuntimeError>>,
    },
    /// The host dropped its command handle.
    CommandsClosed,
}

impl WaitStop {
    /// Classifies a command read during a wait: a stop of prompt `operation_id` is returned and
    /// anything else is handed back, so the prompt loop or the idle actor still serves it.
    ///
    /// A cancel naming another operation is handed back too: the prompt loop tells a follower's
    /// cancel from a stale one.
    pub(crate) fn from_command(
        command: Option<RuntimeCommand>,
        operation_id: u64,
        turn_id: &str,
        queue: &mut CommandQueue,
    ) -> Option<Self> {
        match command {
            None => Some(Self::CommandsClosed),
            Some(RuntimeCommand::CancelActivePrompt { target_turn_id }) => {
                if target_turn_id
                    .as_deref()
                    .is_none_or(|target| target == turn_id)
                {
                    Some(Self::Cancel {
                        notify_owner: true,
                        completion: None,
                    })
                } else {
                    // A stale turn-targeted stop belongs to an already-ended turn; drop it instead
                    // of handing it back so it cannot interfere with this turn or later ones.
                    None
                }
            }
            Some(RuntimeCommand::Cancel {
                operation_id: cancelled,
                completion,
            }) if cancelled == operation_id => Some(Self::Cancel {
                notify_owner: false,
                completion,
            }),
            Some(RuntimeCommand::Stop { response }) => Some(Self::Stop { response }),
            Some(command) => {
                queue.hand_back(command);
                None
            }
        }
    }

    /// Whether the turn ends without waiting for the cancelled attempt's answer: the session is
    /// going away, so the channel is isolated whatever the Agent says.
    pub(crate) fn ends_the_session(&self) -> bool {
        matches!(self, Self::Stop { .. } | Self::CommandsClosed)
    }
}

/// Looks through the commands the host already sent for a stop of prompt `operation_id`, handing
/// every other command back in its order, so a stop queued just before the re-send write still wins.
pub(crate) fn queued_stop(
    queue: &mut CommandQueue,
    operation_id: u64,
    turn_id: &str,
) -> Option<WaitStop> {
    loop {
        let command = match queue.try_recv_new() {
            Ok(command) => Some(command),
            Err(TryRecvError::Disconnected) => None,
            Err(TryRecvError::Empty) => return None,
        };
        if let Some(stop) = WaitStop::from_command(command, operation_id, turn_id, queue) {
            return Some(stop);
        }
    }
}

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// Ends a prompt that `wait_stop` stopped while the watchdog waited on its cancelled attempt.
    ///
    /// `reusable` says whether the Agent answered the cancel by its deadline. Each stop ends the
    /// turn exactly as it would during streaming, except that `session/cancel` was already written.
    pub(crate) async fn finish_wait_stop(
        &mut self,
        channel: SessionChannel,
        wait_stop: WaitStop,
        answer: CancelAnswer,
        stop: PromptStop<'_>,
    ) {
        match wait_stop {
            WaitStop::TurnCancel => self.finish_turn_cancel(channel, answer, stop).await,
            WaitStop::Cancel {
                notify_owner,
                completion,
            } => {
                stop.end_report.record(if notify_owner {
                    PromptEndCause::UserStopped
                } else {
                    PromptEndCause::StreamDropped
                });
                self.end_cancelled_prompt(channel, stop, answer, notify_owner, completion)
                    .await;
            }
            WaitStop::Stop { response } => {
                self.stop_session_during_prompt(channel, stop, /*cancel*/ false, response)
                    .await;
            }
            WaitStop::CommandsClosed => {
                self.end_prompt_without_commands(channel, stop, /*cancel*/ false)
                    .await;
            }
        }
    }

    /// Ends a turn whose Node turn cancel merged into the watchdog's stop: never re-sent, and
    /// only an answered cancel keeps the provider session.
    async fn finish_turn_cancel(
        &mut self,
        channel: SessionChannel,
        answer: CancelAnswer,
        stop: PromptStop<'_>,
    ) {
        stop.end_report.record(PromptEndCause::UserStopped);
        stop.end_report.mark_cancel_applied();
        let turn_ended_seq = self.end_timed_turn_with(
            StopReason::Cancelled,
            stop.tool_timings,
            Some(TurnEndedBy::CallerCancel),
            None,
            false,
        );
        stop.followers.finish(StopReason::Cancelled);
        if answer.reusable {
            self.record_cleanup(stop.operation_id, Ok(()));
            let receiver = TurnReceiver::from_send(&stop.end_report.send_terminal(
                stop.events,
                Ok(PromptSessionEvent::Completed {
                    stop_reason: StopReason::Cancelled,
                    token_usage: None,
                    turn_ended_seq,
                }),
            ));
            // Reusable already: only an invalid session is lost.
            let session = SessionAfterTurn::after(/*reusable*/ true, answer.session_invalid);
            self.end_on_channel(channel, TurnChannelEnd::of(session, receiver))
                .await;
        } else {
            let _ = stop
                .end_report
                .send_terminal(stop.events, Err(RuntimeError::turn_cancel_unanswered()));
            self.isolate_channel(channel).await;
        }
    }

    /// Ends the running turn because the host ends the session (an `EndSession` or a D3 end
    /// decision), which this turn is attributed to (D1), and answers the stop.
    ///
    /// `cancel` writes `session/cancel` first; the watchdog's waits already wrote it.
    pub(crate) async fn stop_session_during_prompt(
        &mut self,
        mut channel: SessionChannel,
        stop: PromptStop<'_>,
        cancel: bool,
        response: oneshot::Sender<Result<StopSessionResponse, RuntimeError>>,
    ) {
        stop.end_report.record(PromptEndCause::Unknown);
        self.accept_changes_on(&mut channel);
        if cancel {
            self.cancel(stop.client, stop.permissions).await;
        }
        self.end_timed_turn_with(
            StopReason::Cancelled,
            stop.tool_timings,
            Some(TurnEndedBy::SessionEnd),
            None,
            false,
        );
        stop.followers.finish(StopReason::Cancelled);
        self.isolate_channel(channel).await;
        let _ = response.send(Ok(StopSessionResponse {
            session: crate::support::contract_session(self.session.clone()),
        }));
    }

    /// Ends the running turn because the host dropped its command handle: it is ending the session
    /// or exiting (D1). `cancel` writes `session/cancel` first, as for a session stop.
    pub(crate) async fn end_prompt_without_commands(
        &mut self,
        channel: SessionChannel,
        stop: PromptStop<'_>,
        cancel: bool,
    ) {
        stop.end_report.record(PromptEndCause::SessionCrashed);
        if cancel {
            self.cancel(stop.client, stop.permissions).await;
        }
        self.end_timed_turn_with(
            StopReason::Cancelled,
            stop.tool_timings,
            Some(TurnEndedBy::SessionEnd),
            None,
            false,
        );
        stop.followers.finish(StopReason::Cancelled);
        self.isolate_channel(channel).await;
    }

    /// Fails the running turn because its event queue overflowed: an Ora-side failure, not the
    /// Agent's (D2), so the turn is cancelled and the channel isolated.
    ///
    /// Take a bounded snapshot of queued events. Answer its permission requests before isolating
    /// the channel, or the Agent would wait on them forever.
    pub(crate) async fn fail_overflowed_prompt(
        &mut self,
        mut channel: SessionChannel,
        stop: PromptStop<'_>,
        context: &'static str,
    ) {
        stop.end_report.record(PromptEndCause::Unknown);
        let failure = crate::turn_failure::internal_failure();
        self.end_timed_turn_with(
            StopReason::Cancelled,
            stop.tool_timings,
            None,
            Some(failure.clone()),
            *stop.saw_output,
        );
        stop.followers.finish(StopReason::Cancelled);
        self.cancel(stop.client, stop.permissions).await;
        for _ in 0..channel.events.len() {
            let Ok(event) = channel.events.try_recv() else {
                break;
            };
            crate::events::settle_idle_event(stop.client, event).await;
        }
        let _ = stop.end_report.send_terminal(
            stop.events,
            Err(crate::support::session_event_overflow(context).with_turn_failure(failure)),
        );
        self.isolate_channel(channel).await;
    }
}
