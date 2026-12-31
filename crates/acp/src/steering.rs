//! Ordered replies for the optional in-turn steering extension.
use crate::{AcpClient, AcpError, AcpTransport, PendingSessionRequest};
use agent_client_protocol_schema::v1::SessionId;
use serde::Deserialize;
use serde_json::json;

/// Only PromptRequired proves that the adapter did not accept the input.
/// RPC or decoding errors also leave delivery uncertain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "outcome", rename_all = "camelCase")]
pub enum SteeringReply {
    /// Submitted to the current attempt. The model may still ignore it.
    Injected,
    /// No suitable active turn. Never fall back to session/prompt.
    PromptRequired,
    /// The adapter violated the requested idle behavior. Retire this binding immediately.
    StartedNewTurn,
    /// Includes an explicit failure as the extension cannot prove non-delivery.
    #[serde(other)]
    Unknown,
}

impl<T: AcpTransport> AcpClient<T> {
    /// Start one text-only request after the actor validates its attempt token.
    /// Keep the correlated reply on the session event stream alongside the original prompt.
    pub async fn start_steering(
        &self,
        session_id: SessionId,
        text: &str,
    ) -> Result<PendingSessionRequest<SteeringReply>, AcpError> {
        let params = json!({
            "sessionId":session_id,
            "prompt":[{"type":"text","text":text}],
            "_meta":{"steering":{"idleBehavior":"promptRequired"}}
        });
        self.start_session_request(session_id, "_session/steering", &params)
            .await
    }
}
