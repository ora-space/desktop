use ora_acp::{AcpError, AcpMessageSource};
use ora_logging::ora_warn;
use ora_plugin_lifecycle::InboundNotification;
use serde_json::Value;
use tokio::sync::mpsc;

/// Discards notifications that arrived before the agent was started.
///
/// Frames delivered before `agent/start` returned have no connection to be routed to. Draining
/// them here — rather than letting the channel buffer replay them into a connection that did not
/// exist when they were produced — keeps the stream that reaches the ACP peer aligned with one
/// live agent generation.
pub(super) fn discard_frames_before_start(
    notifications: &mut mpsc::UnboundedReceiver<InboundNotification>,
    plugin_id: &str,
) {
    let mut discarded = 0_usize;
    while notifications.try_recv().is_ok() {
        discarded += 1;
    }
    if discarded != 0 {
        ora_warn!(
            plugin_id = %plugin_id,
            discarded,
            "agent plugin sent frames before its agent was started"
        );
    }
}

/// One ordered stream, populated synchronously by the plugin reader.
pub(crate) struct PluginMessages(pub(super) mpsc::UnboundedReceiver<ora_acp::Incoming>);

impl AcpMessageSource for PluginMessages {
    /// The generation drops its sender on close, retaining any accepted prefix.
    async fn recv(&mut self) -> Option<Result<ora_acp::Incoming, AcpError>> {
        self.0.recv().await.map(Ok)
    }
}

/// A malformed outer envelope has no routable ACP message.
pub(super) fn forward(
    budget: &crate::ingress::Budget,
    sender: &mpsc::UnboundedSender<ora_acp::Incoming>,
    params: Value,
    bytes: usize,
) -> Option<Value> {
    if !params.is_object() {
        ora_warn!("agent plugin sent an ACP frame that is not a JSON object");
        return None;
    }
    if params.get("jsonrpc").and_then(Value::as_str) == Some("2.0") && params.get("id").is_some() {
        return budget.control(sender, params, bytes);
    }
    if let Some(frame) = budget.admit(params, bytes) {
        let _ = sender.send(frame);
    }
    None
}
