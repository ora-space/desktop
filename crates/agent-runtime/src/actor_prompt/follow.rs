//! Admits a load of the session whose prompt is running.

use super::*;
use crate::host_calls::{Arrival, HostCall};
use agent_client_protocol_schema::v1::ToolCallUpdate;

/// Whether the owner stopped receiving or its bounded queue could not accept the update.
pub(super) enum OwnerDeliveryError {
    Closed,
    Full,
}

impl OwnerDeliveryError {
    /// Classifies a failed setup delivery before the provider has a prompt to cancel.
    pub(super) fn before_send(self) -> (PromptEndCause, Option<TurnEndedBy>, Option<RuntimeError>) {
        match self {
            Self::Closed => (
                PromptEndCause::StreamDropped,
                Some(TurnEndedBy::SessionEnd),
                None,
            ),
            Self::Full => (
                PromptEndCause::Unknown,
                None,
                Some(
                    session_event_overflow("prompt output queue overflowed")
                        .with_turn_failure(crate::turn_failure::internal_failure()),
                ),
            ),
        }
    }
}

/// Publish the live view only after the unmodified provider update has been recorded.
/// A disconnected owner ends the turn, even if other views are still following.
pub(super) async fn forward_update(
    channel: &SessionChannel,
    followers: &mut SessionFollowers,
    events: &mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
    mut update: SessionUpdate,
    tool_timing: Option<ora_contracts::ToolCallTiming>,
    stop: impl std::future::Future<Output = Option<RuntimeCommand>>,
) -> Result<Option<ActiveInput>, OwnerDeliveryError> {
    if let SessionUpdate::ConfigOptionUpdate(config) = &mut update {
        config.config_options = channel.view_options(&config.config_options);
    }
    followers.send_update(&update, tool_timing.clone());
    if events.capacity() == 0 && !events.is_closed() {
        // Hold just this recorded update for a brief scheduling stall. This actor is
        // the only sender. A stop takes priority even if space becomes available.
        const OWNER_GRACE: std::time::Duration = std::time::Duration::from_millis(16);
        tokio::select! {
            biased;
            command = stop => return Ok(Some(command.map_or(ActiveInput::CommandsClosed, ActiveInput::Command))),
            _ = tokio::time::sleep(OWNER_GRACE) => {}
            _ = events.reserve() => {}
        }
    }
    send_owner_update(events, update, tool_timing).map(|()| None)
}

/// Preserves the difference between a stalled owner and one that released its stream.
pub(super) fn send_owner_update(
    events: &mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
    update: SessionUpdate,
    tool_timing: Option<ora_contracts::ToolCallTiming>,
) -> Result<(), OwnerDeliveryError> {
    events
        .try_send(Ok(PromptSessionEvent::SessionUpdate {
            update,
            tool_timing,
            seq: None,
        }))
        .map_err(|error| match error {
            mpsc::error::TrySendError::Closed(_) => OwnerDeliveryError::Closed,
            mpsc::error::TrySendError::Full(_) => OwnerDeliveryError::Full,
        })
}

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// Records and shows what the host reported about calls of its own tools: `first`, and
    /// whatever else has arrived. The record and the other views get all of it; the error says
    /// that the owner of the turn did not.
    pub(super) fn show_host_calls(
        &mut self,
        first: Option<Arrival>,
        followers: &mut SessionFollowers,
        events: &mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
        tool_timings: &mut ToolTimings,
    ) -> Result<(), OwnerDeliveryError> {
        let mut delivered = Ok(());
        let mut next = first.or_else(|| self.host_tools.calls.ready());
        while let Some(arrival) = next {
            next = self.host_tools.calls.ready();
            let call = match arrival {
                Arrival::Current(call) => call,
                Arrival::Late(call) => {
                    self.record_late_call(call);
                    continue;
                }
            };
            let id = call.id.clone();
            let outlives_turn = call.outlives_turn;
            let update = self.host_tools.calls.show(call);
            let timing = tool_timings.observe(&update);
            let outcome = match &timing {
                Some(timing) => self.recorder.record_timed_update(&update, timing),
                None => self.recorder.record_update(&update),
            };
            self.settle_record(outcome);
            if outlives_turn {
                self.recorder.outlive_turn(&id);
            }
            followers.send_update(&update, timing.clone());
            delivered = delivered.and(send_owner_update(events, update, timing));
        }
        delivered
    }

    /// Ends a running prompt after the owner closed its stream or its output queue filled.
    pub(super) async fn finish_owner_delivery_failure(
        &mut self,
        mut channel: SessionChannel,
        stop: crate::turn_cancel::PromptStop<'_>,
        delivery: OwnerDeliveryError,
    ) {
        self.accept_changes_on(&mut channel);
        match delivery {
            OwnerDeliveryError::Full => {
                self.fail_overflowed_prompt(channel, stop, "prompt output queue overflowed")
                    .await;
            }
            OwnerDeliveryError::Closed => {
                stop.end_report.record(PromptEndCause::StreamDropped);
                self.end_timed_turn_with(
                    StopReason::Cancelled,
                    stop.tool_timings,
                    Some(TurnEndedBy::SessionEnd),
                    None,
                    false,
                );
                stop.followers.finish(StopReason::Cancelled);
                self.cancel(stop.client, stop.permissions).await;
                self.isolate_channel(channel).await;
            }
        }
    }

    /// Records what became known about a call after its turn. The host tells its clients itself,
    /// since no stream shows that turn any more.
    pub(crate) fn record_late_call(&mut self, call: HostCall) {
        let update = ToolCallUpdate::new(call.id, call.fields).meta(call.meta);
        let outcome = self.recorder.record_late_update(&update);
        self.settle_record(outcome);
    }

    /// Extends the running prompt to one more view of its session.
    ///
    /// The durable cutoff, the in-progress pending records, and the live follower registration are
    /// captured atomically (no await); the follower's relay task then streams the merged prefix
    /// before live events. The actor returns to its select loop immediately, so a slow view can
    /// never backpressure the prompt.
    pub(super) fn follow_prompt(
        &mut self,
        operation_id: u64,
        active_turn_id: &str,
        channel: &SessionChannel,
        followers: &mut SessionFollowers,
        output: FollowerOutput,
        accepted: oneshot::Sender<Result<(), RuntimeError>>,
    ) {
        self.record_cleanup(operation_id, Ok(()));
        let cutoff = self.recorder.durable_bytes();
        let pending = self.recorder.pending_records();
        if accepted.send(Ok(())).is_err() {
            return;
        }
        // The follower's queue is new and empty, so these precede its replay. A turn holds the
        // provider, so the follower starts from the options the session is on, even none.
        let update = SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(
            channel.view_options(&self.reported_config_options),
        ));
        let _ = output
            .events
            .try_send(Ok(LoadSessionEvent::session_update(update)));
        if let Some(update) = channel.reported_commands() {
            let _ = output
                .events
                .try_send(Ok(LoadSessionEvent::session_update(update)));
        }
        followers.insert(
            operation_id,
            active_turn_id.to_string(),
            output,
            self.sessions_root.clone(),
            self.session.id.to_string(),
            cutoff,
            pending,
        );
    }
}
