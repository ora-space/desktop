//! Admits a load of the session whose prompt is running.

use super::*;

/// Whether the owner stopped receiving or its bounded queue could not accept the update.
pub(super) enum OwnerDeliveryError {
    Closed,
    Full,
}

/// Publish the live view only after the unmodified provider update has been recorded.
/// A disconnected owner ends the turn, even if other views are still following.
pub(super) fn forward_update(
    channel: &SessionChannel,
    followers: &mut SessionFollowers,
    events: &mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
    mut update: SessionUpdate,
    tool_timing: Option<ora_contracts::ToolCallTiming>,
) -> Result<(), OwnerDeliveryError> {
    if let SessionUpdate::ConfigOptionUpdate(config) = &mut update {
        config.config_options = channel.view_options(&config.config_options);
    }
    followers.send_update(&update, tool_timing.clone());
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
