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

/// One budget for the write and acknowledgement. A prompt terminal event cannot extend it.
pub struct PendingSteering {
    request: PendingSessionRequest<SteeringReply>,
    deadline: tokio::time::Instant,
}

impl PendingSteering {
    /// The session actor must also wake at this deadline if no reply arrives.
    pub fn deadline(&self) -> tokio::time::Instant {
        self.deadline
    }

    /// Distinguish the steering acknowledgement from the original prompt result.
    pub fn matches_response(&self, response: &crate::SessionResponse) -> bool {
        self.request.matches_response(response)
    }

    /// Never promote a late or malformed reply to a confirmed delivery.
    pub fn finish(self, response: crate::SessionResponse) -> SteeringReply {
        if tokio::time::Instant::now() >= self.deadline {
            return SteeringReply::Unknown;
        }
        self.request
            .finish(response)
            .unwrap_or(SteeringReply::Unknown)
    }
}

impl<T: AcpTransport> AcpClient<T> {
    /// Start one text-only request after the actor validates its attempt token.
    /// Keep the correlated reply on the session event stream alongside the original prompt.
    pub async fn start_steering(
        &self,
        session_id: SessionId,
        text: &str,
    ) -> Result<PendingSteering, AcpError> {
        let params = json!({
            "sessionId":session_id,
            "prompt":[{"type":"text","text":text}],
            "_meta":{"steering":{"idleBehavior":"promptRequired"}}
        });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        let request = tokio::time::timeout_at(
            deadline,
            self.start_session_request(session_id, "_session/steering", &params),
        )
        .await
        .map_err(|_| AcpError::Io(std::io::ErrorKind::TimedOut.into()))??;
        Ok(PendingSteering { request, deadline })
    }
}
