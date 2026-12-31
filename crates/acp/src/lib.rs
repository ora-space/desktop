//! Minimal ACP v1 peer used by Ora's provider-neutral agent runtime.
//!
//! The peer is transport-neutral: it consumes and produces whole JSON-RPC messages and leaves
//! framing to an [`AcpTransport`]. Every agent Ora reaches is supplied by a plugin, whose IPC
//! hands over already-parsed messages, so nothing here re-serializes a message that was never
//! bytes to begin with.

mod client;
mod error;
mod events;
mod frame;
mod peer;
mod pending;
pub use pending::{AbandonedResponses, ResponseObservation};
mod steering;
pub use steering::{PendingSteering, SteeringReply};
mod trace;
mod transport;

#[cfg(test)]
mod tests;

pub use client::{AcpClient, PendingSessionRequest};
pub use error::{AcpError, AcpRequestError};
pub use events::{
    AcpInboundEvent, ExtensionNotification, FrameCredit, Incoming, PermissionRequest, ReadEvent,
    ReadOrder, SessionResponse,
};
pub use peer::AcpPeer;
pub use trace::SessionTraceRegistration;
pub use transport::{AcpMessageSource, AcpMessages, AcpTransport};
