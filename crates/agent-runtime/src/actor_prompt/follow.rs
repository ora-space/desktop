//! Admits a load of the session whose prompt is running.

use super::*;
use crate::host_calls::{Arrival, HostCall};
use agent_client_protocol_schema::v1::ToolCallUpdate;

/// Publish the live view only after the unmodified provider update has been recorded.
/// A disconnected owner ends the turn, even if other views are still following.
pub(super) fn forward_update(
    channel: &SessionChannel,
    followers: &mut SessionFollowers,
    events: &mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
    mut update: SessionUpdate,
    tool_timing: Option<ora_contracts::ToolCallTiming>,
) -> bool {
    if let SessionUpdate::ConfigOptionUpdate(config) = &mut update {
        config.config_options = channel.view_options(&config.config_options);
    }
    followers.send_update(&update, tool_timing.clone());
    events
        .try_send(Ok(PromptSessionEvent::SessionUpdate {
            update,
            tool_timing,
        }))
        .is_ok()
}

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// Records and shows what the host reported about calls of its own tools: `first`, and
    /// whatever else has arrived. An owner that is gone is noticed with the agent's next update.
    pub(super) fn show_host_calls(
        &mut self,
        first: Option<Arrival>,
        channel: &SessionChannel,
        followers: &mut SessionFollowers,
        events: &mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
        tool_timings: &mut ToolTimings,
    ) {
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
            forward_update(channel, followers, events, update, timing);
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
