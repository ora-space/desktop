use std::io;

use ora_acp::{AcpError, AcpTransport};
use ora_plugin_runtime::PluginRuntime;
use serde_json::Value;

use super::control::AGENT_ACP_METHOD;

/// Relays whole ACP messages to one agent plugin as `agent/acp` notifications.
///
/// The host never inspects the payload. A notification is used rather than a plugin method call
/// because ACP already carries its own ids, cancellation, and ordering; layering the runtime's
/// request correlation on top would mean two timeouts and two cancellation paths for one frame,
/// and would bound multi-minute prompts by a control-call timeout.
pub(crate) struct PluginAcpTransport {
    runtime: PluginRuntime,
    budget: crate::ingress::Budget,
}

/// Evidence of rejection *before* the plugin writer accepted an ACP frame.
/// Never infer non-delivery from an arbitrary I/O failure or lost response.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct NotQueued(String);

impl PluginAcpTransport {
    pub(crate) fn not_queued(error: &AcpError) -> bool {
        let AcpError::Io(io) = error else {
            return false;
        };
        matches!(io.get_ref(), Some(cause) if cause.is::<NotQueued>())
    }

    pub(crate) fn new(runtime: PluginRuntime, budget: crate::ingress::Budget) -> Self {
        Self { runtime, budget }
    }
}

impl AcpTransport for PluginAcpTransport {
    async fn send(&self, message: Value) -> Result<(), AcpError> {
        self.runtime
            .notify(AGENT_ACP_METHOD, message)
            .await
            // notify fails only at readiness or when the channel returns an unqueued frame.
            .map_err(|error| AcpError::Io(io::Error::other(NotQueued(error.to_string()))))
    }

    /// Bind the reader to the peer's existing correlation window.
    fn track_abandoned(&self, responses: ora_acp::AbandonedResponses) {
        self.budget.track_abandoned(responses);
    }

    /// Response slots belong to this agent generation, even if the caller is replaced.
    fn reserve_response(
        &self,
        id: &agent_client_protocol_schema::v1::RequestId,
        method: &str,
        session: Option<&str>,
    ) -> Result<Option<ora_acp::FrameCredit>, AcpError> {
        self.budget
            .reserve(id, method, session)
            .map(Some)
            .map_err(|error| AcpError::Io(io::Error::other(NotQueued(error.to_string()))))
    }

    async fn send_settlement(&self, message: Value) -> Result<(), AcpError> {
        self.budget.settled(&message);
        self.runtime
            .try_notify_settlement(AGENT_ACP_METHOD, message)
            .map_err(|error| AcpError::Io(io::Error::other(error.to_string())))
    }
}
