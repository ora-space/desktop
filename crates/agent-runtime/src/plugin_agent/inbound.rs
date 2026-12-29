use ora_acp::{AcpError, AcpMessageSource};
use ora_logging::ora_warn;
use ora_plugin_lifecycle::InboundNotification;
use serde_json::Value;
use tokio::sync::mpsc;

use super::control::AGENT_ACP_METHOD;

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

/// The peer reads the generation tap directly. A forwarding task would enqueue
/// the same payload a second time and outlive a peer waiting for its next frame.
pub(crate) struct PluginMessages {
    pub(super) notifications: mpsc::UnboundedReceiver<InboundNotification>,
    pub(super) plugin_id: String,
}

impl AcpMessageSource for PluginMessages {
    /// Skip malformed notifications without dropping unrelated live sessions.
    async fn recv(&mut self) -> Option<Result<Value, AcpError>> {
        while let Some(notification) = self.notifications.recv().await {
            if notification.method != AGENT_ACP_METHOD {
                ora_warn!(
                    plugin_id = %self.plugin_id,
                    method = %notification.method,
                    "agent plugin sent a notification the agent runtime does not consume"
                );
                continue;
            }
            if !matches!(notification.params, Value::Object(_)) {
                ora_warn!(
                    plugin_id = %self.plugin_id,
                    "agent plugin sent an ACP frame that is not a JSON object"
                );
                continue;
            }
            return Some(Ok(notification.params));
        }
        None
    }
}
