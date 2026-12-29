use std::future::Future;

use serde_json::Value;
use tokio::sync::mpsc;

use crate::error::AcpError;

/// Yields whole inbound ACP messages, or the framing failure that ended the connection.
///
/// This compatibility source accepts decoded frames. The plugin transport uses
/// its own source with per-generation reservations acquired before queueing.
pub type AcpMessages = mpsc::UnboundedReceiver<Result<Value, AcpError>>;

/// Supplies one ordered frame at a time directly from the transport's receiver.
pub trait AcpMessageSource: Send + 'static {
    /// Returns None when the transport closes.
    fn recv(&mut self) -> impl Future<Output = Option<Result<crate::Incoming, AcpError>>> + Send;
}

impl AcpMessageSource for AcpMessages {
    /// Preserve the channel interface for transports supplying already decoded frames.
    async fn recv(&mut self) -> Option<Result<crate::Incoming, AcpError>> {
        mpsc::UnboundedReceiver::recv(self)
            .await
            .map(|msg| msg.map(|value| crate::Incoming::Frame(value, None)))
    }
}

/// Carries whole ACP JSON-RPC messages for one connection.
///
/// Implementations own framing and ordering: `send` must deliver complete messages in call order,
/// and the receiver handed to `AcpPeer::spawn` must yield exactly one message per frame. The peer
/// never inspects transport-level framing, so a transport is free to carry messages any way it
/// likes as long as those two guarantees hold.
pub trait AcpTransport: Send + Sync + 'static {
    fn send(&self, message: Value) -> impl Future<Output = Result<(), AcpError>> + Send;

    /// Allow transports with reader-side admission to discard retired replies
    /// without passing their bodies through an additional queue.
    fn track_abandoned(&self, _responses: crate::AbandonedResponses) {}

    /// Reserve an ordered response before exposing its request to the writer.
    fn reserve_response(
        &self,
        _id: &agent_client_protocol_schema::v1::RequestId,
        _method: &str,
        _session: Option<&str>,
    ) -> Result<Option<crate::FrameCredit>, AcpError> {
        Ok(None)
    }

    /// Offers a required peer reply. Transports with a reserved queue can admit it immediately.
    fn send_settlement(&self, message: Value) -> impl Future<Output = Result<(), AcpError>> + Send {
        self.send(message)
    }
}
