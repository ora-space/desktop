//! Retains operation-specific evidence; a later turn must not validate an older failed cancel.
use super::*;
use crate::AgentRuntimeHost;

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// Bounds retained evidence; an evicted receipt becomes unconfirmed rather than successful.
    pub(crate) fn record_cleanup(&mut self, operation_id: u64, result: Result<(), RuntimeError>) {
        if self.cleanup_outcomes.len() >= 256
            && !self.cleanup_outcomes.contains_key(&operation_id)
            && let Some(oldest) = self.cleanup_outcomes.keys().min().copied()
        {
            self.cleanup_outcomes.remove(&oldest);
        }
        self.cleanup_outcomes.insert(operation_id, result);
    }

    /// Reuses only this operation's evidence, regardless of the actor's current provider binding.
    pub(super) fn cleanup_outcome(&self, operation_id: u64) -> Result<(), RuntimeError> {
        self.cleanup_outcomes
            .get(&operation_id)
            .cloned()
            .unwrap_or_else(|| {
                Err(RuntimeError::internal(
                    "operation cleanup cannot be confirmed",
                    std::io::Error::other("missing or expired operation receipt"),
                ))
            })
    }
    /// Cancels the provider turn and settles every outstanding permission request.
    pub(crate) async fn cancel(
        &self,
        client: &AgentAcpClient,
        permissions: &HashMap<String, (agent_client_protocol_schema::v1::RequestId, Vec<String>)>,
    ) {
        ora_debug!(session_id = %self.session.id, pending_permissions = permissions.len(), "cancelling prompt");
        crate::prompt_permissions::cancel_pending(client, permissions).await;
        let _ = client
            .notify(
                AGENT_METHOD_NAMES.session_cancel,
                &CancelNotification::new(self.provider_session_id().to_string()),
            )
            .await;
    }

    /// Drop state tied to this binding when the next send will attach on demand.
    /// A previous refresh target must not look like a change during that restore.
    fn detach_channel(&mut self) -> Option<SessionChannel> {
        self.forget_announced_skills();
        if !self.session_mcp.preserve_provider_identity() {
            self.live_mcp = LiveMcpState::Inactive;
        }
        self.channel.take()
    }

    /// A parked conversation still serves local history while its original
    /// provider releases the registration. Never persist a lifecycle change.
    pub(super) fn park_channel(
        &mut self,
        closing: &mut tokio::task::JoinSet<crate::routing::ChannelIdentity>,
    ) {
        if let Some(channel) = self.detach_channel()
            && channel.connection.close_session_supported
        {
            let id = self.provider_session_id().to_owned();
            closing.spawn(async move {
                Self::close_registration(&channel, id).await;
                channel.identity()
            });
        }
    }

    /// Closes only this live ACP registration and preserves provider-owned history.
    pub(super) async fn unload(&mut self) {
        if let Some(channel) = self.detach_channel() {
            self.close_provider_session(&channel).await;
        }
        self.persist_session_status(SessionStatus::Stopped);
    }

    /// Unloads on request, which is no failure of the changes still on their way to the provider.
    pub(super) async fn stop_unload(&mut self) {
        if let Some(mut channel) = self.channel.take() {
            self.accept_changes_on(&mut channel);
            self.channel = Some(channel);
        }
        self.unload().await;
    }

    /// Detaches from the provider without recording any lifecycle change.
    ///
    /// Used only when the manager retires this actor, because it owns the row's
    /// next state and this actor's view of it is already out of date.
    pub(super) async fn release(&mut self) {
        self.title_acquisition.close();
        if let Some(channel) = self.channel.take() {
            self.close_provider_session(&channel).await;
        }
    }

    /// Detaches one routed session while leaving the shared CLI process available.
    pub(crate) async fn isolate_channel(&mut self, channel: SessionChannel) {
        // mark_stopped clears the binding's options. Carry the last confirmed model into
        // the rebuild, where an explicit new choice still takes precedence.
        if self.steering_port.retired() {
            self.load_restoration = crate::attach::LoadRestoration::RebuildRequired {
                model: crate::model_config::current_model(&self.reported_config_options),
            };
        }
        self.title_acquisition.close();
        self.close_provider_session(&channel).await;
        self.mark_stopped();
    }

    /// Releases the provider-side registration when the agent advertises the call.
    async fn close_provider_session(&self, channel: &SessionChannel) {
        if channel.connection.close_session_supported {
            Self::close_registration(channel, self.provider_session_id().to_owned()).await;
        }
    }

    /// Use the original connection even if a replacement generation is ready.
    async fn close_registration(channel: &SessionChannel, id: String) {
        let _ = timeout(
            CANCELLATION_GRACE,
            channel
                .connection
                .client
                .request::<_, CloseSessionResponse>(
                    AGENT_METHOD_NAMES.session_close,
                    &CloseSessionRequest::new(id),
                ),
        )
        .await;
    }
}
