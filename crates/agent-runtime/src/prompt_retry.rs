use super::RuntimeActor;
use super::events::{drain_queued_prompt_events, settle_cancelled_prompt};
use super::limits::{CANCELLATION_GRACE, RESEND_SETTLE_WAIT};
use super::prompt_liveness::PromptLiveness;
use super::resend_settle::{ResendSettle, await_resend_settle};
use super::routing::{SessionChannel, SessionControl};
use super::support::map_prompt_error;
use super::turn_cancel::CancelAnswer;
use super::{agent_not_stopped, agent_timed_out};
use crate::AgentRuntimeHost;
use crate::RuntimeError;
use crate::command::CommandQueue;
use agent_client_protocol_schema::v1::SessionId as AcpSessionId;
use agent_client_protocol_schema::v1::{PromptRequest, PromptResponse, RequestId, StopReason};
use ora_contracts::PromptSessionEvent;
use ora_domain::PromptInactivityPolicy;
use ora_history::{TurnFailure, TurnFailureAnswer};
use ora_logging::{ora_debug, ora_warn};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::time::Instant;
use wait_stop::{WaitStop, queued_stop};

/// What the prompt loop does after its meaningful-activity window expired.
pub(super) enum StalledPrompt {
    /// The prompt was re-sent on the same provider session; keep streaming this request.
    Resent(ora_acp::PendingSessionRequest<PromptResponse>),
    /// No retry is possible or the re-send failed; the loop ends the turn with this error.
    Failed(RuntimeError),
    /// A stop of the turn reached the watchdog's waits: never resend. `answer` says whether the
    /// Agent answered the cancel by its deadline.
    Cancelled {
        stop: WaitStop,
        answer: CancelAnswer,
    },
    /// The session's event queue overflowed while the watchdog waited: frames of the cancelled
    /// attempt may be lost, so the turn fails as Ora's own overflow instead of being re-sent.
    Overflowed,
}

/// The answer a stop reports when the Agent had already confirmed the cancel.
fn answered_cancel() -> CancelAnswer {
    CancelAnswer {
        reusable: true,
        session_invalid: false,
        turn_deadline: None,
    }
}

/// Cancels a stalled attempt and, while the schedule allows, re-sends the same prompt.
///
/// The order matters: `session/cancel` first, then the stalled request's response
/// fence, and only then a new `session/prompt`. ACP updates carry no request id, so
/// the fence is the only proof that nothing the abandoned attempt still had in
/// flight can be mistaken for the retry's output. `session/close` is deliberately
/// not part of a retry: it would drop the provider session and force the next send
/// through load or handoff, which is the expensive path the retry exists to avoid.
#[allow(clippy::too_many_arguments)]
pub(super) async fn retry_stalled_prompt<H: AgentRuntimeHost>(
    actor: &mut RuntimeActor<H>,
    channel: &mut SessionChannel,
    pending: ora_acp::PendingSessionRequest<PromptResponse>,
    operation_id: u64,
    turn_id: &str,
    events: &mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
    liveness: &mut PromptLiveness,
    permissions: &mut HashMap<String, (RequestId, Vec<String>)>,
    request: &mut PromptRequest,
    attempt_instruction: Option<
        &(dyn Fn() -> agent_client_protocol_schema::v1::ContentBlock + Send + Sync),
    >,
    reservation: Option<&Arc<dyn crate::PromptReservation>>,
    saw_output: &mut bool,
    followers: &mut crate::session_followers::SessionFollowers,
) -> StalledPrompt {
    let snapshot = liveness.snapshot();
    ora_warn!(
        session_id = %actor.session.id,
        policy = ?PromptInactivityPolicy::Timeout,
        attempt = snapshot.attempt,
        window_ms = snapshot.window.as_secs_f64() * 1000.0,
        silent_elapsed_ms = snapshot.silent_elapsed.as_secs_f64() * 1000.0,
        running_tools = snapshot.running_tools,
        pending_tools = snapshot.pending_tools,
        timing = snapshot.timing.label(),
        pending_tool_kinds = %snapshot.pending_kinds,
        "prompt inactive; cancelling stalled attempt"
    );
    let client = channel.connection.client.clone();
    actor.cancel(&client, permissions).await;
    // The watchdog's own grace applies until a turn cancel merges in; the first merged cancel
    // replaces it with that cancel's deadline once, and the watchdog's cancel is that cancel's.
    let turn_cancel = Arc::clone(&actor.turn_cancel);
    let watchdog_deadline = Instant::now() + CANCELLATION_GRACE;
    // The cancel's drain borrows the whole actor, so its command queue is lent out for the grace
    // and put back before anything else reads it. A stop read here ends the turn as that stop;
    // every other command is handed back for the prompt loop.
    let mut commands = std::mem::replace(&mut actor.commands, CommandQueue::detached());
    let mut stop = None;
    let settled = {
        // The resend wait below judges later frames against this attempt's tools, so what it
        // reports while settling (a delegation failing, say) must reach the observation too.
        let settle = settle_cancelled_prompt(
            actor,
            channel,
            &client,
            pending,
            events,
            saw_output,
            followers,
            |update| liveness.observe_at(update, Instant::now()),
        );
        tokio::pin!(settle);
        loop {
            // One snapshot decides both the timer and whether to keep listening, so a cancel that
            // arrives between two reads cannot leave the watchdog's grace in charge.
            let merged = turn_cancel.deadline();
            let deadline = merged.unwrap_or(watchdog_deadline);
            let listening = merged.is_none() && stop.is_none();
            // Biased so a turn cancel is seen before anything it queued: Node sets `turn_cancel`
            // and then queues `CancelActivePrompt`, and the turn cancel must own the stop (its
            // deadline and `cancel_applied`). A stop is read before the fence or the deadline,
            // so the user's stop wins a tie with them.
            tokio::select! {
                biased;
                () = turn_cancel.requested(), if listening => {}
                command = commands.recv_new(), if listening => {
                    stop = WaitStop::from_command(command, operation_id, turn_id, &mut commands);
                    // A cancel keeps the grace to learn whether the Agent stopped; a session that
                    // is going away does not wait for it.
                    if stop.as_ref().is_some_and(WaitStop::ends_the_session) {
                        break Err(());
                    }
                }
                settled = &mut settle => break Ok(settled),
                () = tokio::time::sleep_until(deadline) => break Err(()),
            }
        }
    };
    actor.commands = commands;
    if let Some(stop) = stop.or_else(|| turn_cancel.deadline().map(|_| WaitStop::TurnCancel)) {
        let reusable = matches!(
            settled,
            Ok(Some(Ok(_))) | Ok(Some(Err(ora_acp::AcpError::RequestFailed(_))))
        );
        // A cancel's own end drains an unanswered attempt; a session stop isolates it unread.
        if !reusable && matches!(stop, WaitStop::TurnCancel) {
            drain_queued_prompt_events(actor, channel, &client, events, saw_output, followers)
                .await;
        }
        let session_invalid = matches!(&settled, Ok(Some(Err(error))) if super::support::provider_session_invalid(error));
        return StalledPrompt::Cancelled {
            stop,
            answer: CancelAnswer {
                reusable,
                session_invalid,
                turn_deadline: None,
            },
        };
    }
    let (cancellation_result, stop_reason) = match &settled {
        Ok(Some(Ok(response))) => ("response", Some(response.stop_reason)),
        Ok(Some(Err(_))) => ("request_error", None),
        Ok(None) => ("channel_closed", None),
        Err(_) => ("grace_expired", None),
    };
    ora_warn!(
        session_id = %actor.session.id,
        policy = ?PromptInactivityPolicy::Timeout,
        attempt = snapshot.attempt,
        cancellation_result,
        stop_reason = ?stop_reason,
        "inactive prompt cancellation settled"
    );
    // Only a cancellation the agent itself confirmed leaves the provider session in a
    // state a new prompt can share. A response with another stop reason means the
    // agent finished the turn at the boundary, and a late or missing fence means it
    // is wedged; neither is a stall worth re-sending into, so both fail the prompt
    // exactly as an unretried timeout did.
    let confirmed = matches!(
        settled,
        Ok(Some(Ok(PromptResponse {
            stop_reason: StopReason::Cancelled,
            ..
        })))
    );
    // A confirmed cancel is re-sent only after the Agent stays quiet about the cancelled attempt
    // for a short while (D3). The wait runs before `next_attempt`, which would drop the tool
    // observations it needs to tell that attempt's frames from unrelated background output.
    if confirmed && liveness.has_next_attempt() {
        match await_resend_settle(
            actor,
            channel,
            &client,
            operation_id,
            turn_id,
            events,
            liveness,
            saw_output,
            followers,
            RESEND_SETTLE_WAIT,
        )
        .await
        {
            ResendSettle::Quiet => {}
            // The user's stop wins, exactly as at the last check before the write below.
            ResendSettle::Stopped(stop) => {
                return StalledPrompt::Cancelled {
                    stop,
                    answer: answered_cancel(),
                };
            }
            ResendSettle::Overflowed => return StalledPrompt::Overflowed,
            // As when the route is lost while streaming: the Agent is gone, the turn fails as
            // `agent_unavailable` on the record and the error alike, and nothing is re-sent or
            // recorded as a retry.
            ResendSettle::Lost(error) => {
                drain_queued_prompt_events(actor, channel, &client, events, saw_output, followers)
                    .await;
                return StalledPrompt::Failed(
                    error.with_turn_failure(crate::turn_failure::agent_unavailable_failure()),
                );
            }
            ResendSettle::StillRunning { frames } => {
                ora_warn!(
                    session_id = %actor.session.id,
                    policy = ?PromptInactivityPolicy::Timeout,
                    attempt = snapshot.attempt,
                    frames = frames.total(),
                    frame_types = %frames,
                    "agent kept working after confirming the cancel; not re-sending"
                );
                drain_queued_prompt_events(actor, channel, &client, events, saw_output, followers)
                    .await;
                // The turn fails rather than re-sending into an Agent still running the same
                // task. The caller isolates the channel, so the next send re-attaches through
                // `session/load` or a handoff instead of continuing where late frames may land.
                let attempts = u32::try_from(snapshot.attempt).unwrap_or(u32::MAX);
                return StalledPrompt::Failed(
                    agent_not_stopped("agent kept working after confirming the cancel")
                        .with_turn_failure(crate::turn_failure::agent_not_stopped_failure(attempts))
                        .answered(),
                );
            }
        }
    }
    let retry = if confirmed {
        liveness.next_attempt()
    } else {
        None
    };
    let Some(retry) = retry else {
        // The route drops its event sender on an overflow as well as on a lost connection, so its
        // terminal control decides which one closed the channel before anything is attributed to
        // the Agent. An overflow fails as Ora's own, which also answers what is still queued.
        let lost = if matches!(settled, Ok(None)) {
            match channel.controls.try_recv() {
                Ok(SessionControl::QueueOverflow) => return StalledPrompt::Overflowed,
                Ok(SessionControl::ConnectionLost(error)) => Some(error),
                Err(_) => Some(super::support::runtime_unavailable()),
            }
        } else {
            None
        };
        let answered = matches!(
            settled,
            Ok(Some(Ok(_))) | Ok(Some(Err(ora_acp::AcpError::RequestFailed(_))))
        );
        if !matches!(settled, Ok(Some(_))) {
            drain_queued_prompt_events(actor, channel, &client, events, saw_output, followers)
                .await;
        }
        // A closed channel while waiting is a lost Agent, not a stalled one (D2/D5), so it is
        // `agent_unavailable` on the record and the error alike, as when the route is lost while
        // streaming or in the resend wait. Otherwise the watchdog gave up on a stalled turn:
        // `no_progress`.
        let failure = if let Some(error) = lost {
            error.with_turn_failure(crate::turn_failure::agent_unavailable_failure())
        } else {
            agent_timed_out("agent prompt made no progress")
                .with_turn_failure(no_progress_from_settled(snapshot.attempt, &settled))
        };
        return StalledPrompt::Failed(if answered {
            failure.answered()
        } else {
            failure
        });
    };
    if let Some(instruction) = attempt_instruction
        && let Some(block) = request.prompt.last_mut()
    {
        // Admission appended the host-only block last. Rotate it after the response fence;
        // otherwise the abandoned send's pending completion could authorize its replacement.
        *block = instruction();
    }
    // A stop that arrived while the retry was being prepared still wins: the Agent confirmed the
    // stalled attempt cancelled, so nothing is resent and the session stays usable. Checked before
    // the retry is recorded or announced, so such a stop leaves no retry behind.
    if let Some(stop) = stop_before_write(actor, &turn_cancel, operation_id, turn_id) {
        return StalledPrompt::Cancelled {
            stop,
            answer: answered_cancel(),
        };
    }
    ora_warn!(session_id = %actor.session.id, retry = retry.retry, max_retries = retry.max_retries, "prompt inactive; re-sending prompt");
    // The grant belongs only to the first physical send. Never add it to chat.
    if let Some(grant) = request
        .meta
        .as_mut()
        .and_then(|meta| meta.get_mut(crate::prompt::RECOVERY_KEY))
    {
        *grant = serde_json::Value::Bool(false);
    }
    let outcome = actor.recorder.record_retry();
    let failed = matches!(outcome, super::RecordOutcome::JustFailed { .. });
    actor.settle_record(outcome);
    if failed {
        return StalledPrompt::Failed(super::history_degraded());
    }
    // The client hears about the retry before the re-sent prompt can produce anything,
    // so it can attribute what follows to the retry. Only the owning stream is told:
    // followers see one continuous turn either way.
    if events
        .try_send(Ok(PromptSessionEvent::Retrying {
            retry: retry.retry,
            max_retries: retry.max_retries,
        }))
        .is_err()
    {
        return StalledPrompt::Failed(agent_timed_out("agent prompt made no progress"));
    }
    // The stalled attempt's permission requests were answered by the cancel; a late
    // client response to one of them must not reach the retry.
    permissions.clear();
    // Same provider session and the same blocks: the transcript handoff, if this prompt
    // carried one, was settled by the first accepted send and is not owed again. The
    // prompt is also already recorded, so history keeps a single user turn.
    // Recording the retry writes history and calls the host, so a stop can still arrive in it.
    // Checking again keeps that stop from reaching the Agent as a re-send; the retry it already
    // announced stays on the record.
    if let Some(stop) = stop_before_write(actor, &turn_cancel, operation_id, turn_id) {
        return StalledPrompt::Cancelled {
            stop,
            answer: answered_cancel(),
        };
    }
    if let Some(reservation) = reservation {
        loop {
            if let Some(stop) = stop_before_write(actor, &turn_cancel, operation_id, turn_id) {
                return StalledPrompt::Cancelled {
                    stop,
                    answer: answered_cancel(),
                };
            }
            match reservation.admit_provider_attempt() {
                Ok(()) => break,
                Err(error) if reservation.is_provider_attempt_temporarily_blocked(&error) => {
                    if events.is_closed() {
                        return StalledPrompt::Failed(agent_timed_out("prompt owner disconnected"));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                Err(error) => return StalledPrompt::Failed(error),
            }
        }
    }
    ora_debug!(session_id = %actor.session.id, retry = retry.retry, "session/prompt re-sent");
    match crate::prompt_reservation::send_prompt_request(
        &channel.connection,
        AcpSessionId::new(actor.provider_session_id().to_string()),
        request,
        reservation,
    )
    .await
    {
        Ok(pending) => {
            // The next window starts at the write, so the settle wait never shortens it (D3).
            liveness.restart_window();
            StalledPrompt::Resent(pending)
        }
        // A transport failure on the resend is the Agent's absence, as on the first send (D2/D7).
        Err(error) => StalledPrompt::Failed(map_prompt_error(error)),
    }
}

/// A stop of prompt `operation_id` that is already known before the re-send is written: Node's
/// turn cancel, or one queued for the actor.
fn stop_before_write<H: AgentRuntimeHost>(
    actor: &mut RuntimeActor<H>,
    turn_cancel: &super::turn_cancel::TurnCancelState,
    operation_id: u64,
    turn_id: &str,
) -> Option<WaitStop> {
    match turn_cancel.deadline() {
        Some(_) => Some(WaitStop::TurnCancel),
        None => queued_stop(&mut actor.commands, operation_id, turn_id),
    }
}

/// Builds the `no_progress` failure the watchdog records when it gives up: how many
/// `session/prompt` writes the turn made, and how the Agent answered the last cancel.
pub(super) fn no_progress_from_settled<E>(
    attempts: usize,
    settled: &Result<Option<Result<PromptResponse, ora_acp::AcpError>>, E>,
) -> TurnFailure {
    let attempts = u32::try_from(attempts).unwrap_or(u32::MAX);
    let (answer, acp_code, message, message_truncated) = match settled {
        Ok(Some(Ok(response))) => {
            let answer = match response.stop_reason {
                StopReason::Cancelled => TurnFailureAnswer::Cancelled,
                StopReason::EndTurn => TurnFailureAnswer::EndTurn,
                StopReason::MaxTokens => TurnFailureAnswer::MaxTokens,
                StopReason::MaxTurnRequests => TurnFailureAnswer::MaxTurnRequests,
                StopReason::Refusal => TurnFailureAnswer::Refusal,
                _ => TurnFailureAnswer::None,
            };
            (answer, None, None, None)
        }
        Ok(Some(Err(ora_acp::AcpError::RequestFailed(request)))) => {
            let sanitized =
                crate::turn_failure::sanitize_agent_text(&request.message, &request.data);
            (
                TurnFailureAnswer::Error,
                Some(request.code),
                sanitized.as_ref().map(|(text, _)| text.clone()),
                sanitized
                    .as_ref()
                    .and_then(|(_, truncated)| (*truncated).then_some(true)),
            )
        }
        Ok(Some(Err(_))) => (TurnFailureAnswer::Error, None, None, None),
        Ok(None) | Err(_) => (TurnFailureAnswer::None, None, None, None),
    };
    crate::turn_failure::no_progress_failure(attempts, answer, acp_code, message, message_truncated)
}

#[path = "wait_stop.rs"]
pub(super) mod wait_stop;
