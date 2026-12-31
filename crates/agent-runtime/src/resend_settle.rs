//! The wait between an Agent confirming the watchdog's cancel and the re-sent prompt
//! (pending-tool-liveness D3).
//!
//! `Cancelled` only says the Agent answered the cancelled request. A re-send written right after it
//! was seen to be swallowed within milliseconds, and an Agent that answers before it really stops
//! would run the same task twice in one provider session. So the re-send waits a short while, and
//! any frame that still belongs to the cancelled attempt in that time fails the turn instead.

use super::RuntimeActor;
use super::connection::AgentAcpClient;
use super::prompt_liveness::PromptLiveness;
use super::prompt_retry::wait_stop::WaitStop;
use super::routing::{SessionChannel, SessionControl, SessionEvent};
use super::support::runtime_unavailable;
use crate::AgentRuntimeHost;
use crate::RuntimeError;
use crate::actor::actor_prompt::produced_output;
use agent_client_protocol_schema::v1::{
    RequestPermissionOutcome, RequestPermissionResponse, SessionUpdate,
};
use ora_contracts::PromptSessionEvent;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

/// How the wait after a confirmed watchdog cancel ended.
pub(super) enum ResendSettle {
    /// Nothing of the cancelled attempt arrived: the prompt may be re-sent.
    Quiet,
    /// The Agent was still working on the cancelled attempt; `frames` describes what the wait
    /// received, up to and including the frame that proved it.
    StillRunning { frames: SettleFrames },
    /// A stop of the turn arrived during the wait, and the user's stop wins over the re-send.
    Stopped(WaitStop),
    /// The session's event queue overflowed: frames that would have blocked the re-send may be
    /// lost, so nothing can be concluded and the turn fails as Ora's overflow.
    Overflowed,
    /// The Agent's connection or route went away during the wait; carries the error the main
    /// loop reports for the same loss.
    Lost(RuntimeError),
}

/// Counts of the frames received while waiting, by type only, rendered as `tool_call=1` in logs.
/// Content, titles and arguments are never kept (D4).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct SettleFrames(BTreeMap<&'static str, usize>);

impl SettleFrames {
    /// Counts one received frame under its type.
    fn count(&mut self, kind: &'static str) {
        *self.0.entry(kind).or_default() += 1;
    }

    /// How many frames the wait received in total.
    pub(super) fn total(&self) -> usize {
        self.0.values().sum()
    }
}

impl std::fmt::Display for SettleFrames {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (index, (kind, count)) in self.0.iter().enumerate() {
            if index > 0 {
                formatter.write_str(",")?;
            }
            write!(formatter, "{kind}={count}")?;
        }
        Ok(())
    }
}

/// Names an update by its ACP type, so the warning can describe the frames without their content.
fn update_type(update: &SessionUpdate) -> &'static str {
    match update {
        SessionUpdate::UserMessageChunk(_) => "user_message_chunk",
        SessionUpdate::AgentMessageChunk(_) => "agent_message_chunk",
        SessionUpdate::AgentThoughtChunk(_) => "agent_thought_chunk",
        SessionUpdate::ToolCall(_) => "tool_call",
        SessionUpdate::ToolCallUpdate(_) => "tool_call_update",
        SessionUpdate::Plan(_) => "plan",
        _ => "session_notification",
    }
}

/// Waits up to `wait` after the Agent answered `Cancelled` for proof it kept working.
///
/// A stop of prompt `operation_id` (a turn cancel, the stream's cancel, `CancelActivePrompt`, a
/// session stop or a dropped command handle) ends the wait at once; any other command read here is
/// handed back to the queue for the prompt loop. A queue overflow or a lost route ends it too,
/// before frames still queued: an overflow may have dropped exactly the frame that would have
/// blocked the re-send, and a lost route leaves nothing to re-send to.
///
/// Every update that arrives is recorded and shown as part of this turn, as during the cancel
/// itself, whether or not it blocks the re-send. A permission request is answered `Cancelled`
/// without becoming a pending item, and always counts as the cancelled attempt's: CodeAgent
/// subagent requests carry no child source. The first frame that belongs to the cancelled attempt
/// ends the wait at once; `liveness` still holds that attempt's tool observations, so ownership is
/// judged by the same rule the timer used.
#[allow(clippy::too_many_arguments)]
pub(super) async fn await_resend_settle<H: AgentRuntimeHost>(
    actor: &mut RuntimeActor<H>,
    channel: &mut SessionChannel,
    client: &AgentAcpClient,
    operation_id: u64,
    turn_id: &str,
    events: &mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
    liveness: &mut PromptLiveness,
    saw_output: &mut bool,
    followers: &mut crate::session_followers::SessionFollowers,
    wait: Duration,
) -> ResendSettle {
    let turn_cancel = Arc::clone(&actor.turn_cancel);
    let deadline = Instant::now() + wait;
    let mut frames = SettleFrames::default();
    loop {
        let event = tokio::select! {
            biased;
            () = turn_cancel.requested() => return ResendSettle::Stopped(WaitStop::TurnCancel),
            command = actor.commands.recv_new() => {
                match WaitStop::from_command(command, operation_id, turn_id, &mut actor.commands) {
                    Some(stop) => return ResendSettle::Stopped(stop),
                    None => continue,
                }
            }
            control = channel.controls.recv() => {
                return match control {
                    Some(SessionControl::QueueOverflow) => ResendSettle::Overflowed,
                    Some(SessionControl::ConnectionLost(error)) => ResendSettle::Lost(error),
                    None => ResendSettle::Lost(runtime_unavailable()),
                };
            }
            event = channel.events.recv() => event,
            () = tokio::time::sleep_until(deadline) => return ResendSettle::Quiet,
        };
        match event {
            Some(SessionEvent::Update(update, arrived)) => {
                let update = update.update;
                frames.count(update_type(&update));
                let still_running = liveness.belongs_to_attempt(&update);
                liveness.observe_at(&update, arrived.take());
                *saw_output |= produced_output(&update);
                channel.observe_commands(&update);
                actor.observe_session_update(&update);
                if let Some(update) = actor.host_tools.calls.merge(update) {
                    let outcome = actor.recorder.record_update(&update);
                    actor.settle_record(outcome);
                    followers.send_update(&update, None);
                    let _ = events.try_send(Ok(PromptSessionEvent::SessionUpdate {
                        update,
                        tool_timing: None,
                        seq: None,
                    }));
                }
                if still_running {
                    return ResendSettle::StillRunning { frames };
                }
            }
            Some(SessionEvent::Permission(permission)) => {
                frames.count("permission_request");
                let _ = client
                    .respond(
                        &permission.request_id,
                        &RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled),
                    )
                    .await;
                return ResendSettle::StillRunning { frames };
            }
            Some(SessionEvent::Response(response)) => {
                // Only a configuration change can still be answered: the prompt's own response
                // already arrived, so this is never attempt progress.
                if let Some(update) = actor.settle_config_change(channel, response) {
                    followers.send_update(&update, None);
                    let _ = events.try_send(Ok(PromptSessionEvent::SessionUpdate {
                        update,
                        tool_timing: None,
                        seq: None,
                    }));
                }
            }
            None => return ResendSettle::Lost(runtime_unavailable()),
        }
    }
}
