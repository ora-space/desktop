use serde::{Deserialize, Serialize};
use ts_rs::TS;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct SteeringTarget {
    pub turn_id: String,
    pub attempt_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct SteeringInput {
    pub target: SteeringTarget,
    pub message_id: String,
    pub text: String,
}

/// A null input queries eligibility without sending provider traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct SteerSessionRequest {
    pub session_id: String,
    pub input: Option<SteeringInput>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "session.ts")]
pub enum SteeringOutcome {
    Injected,
    NotSent,
    Unknown,
    RecordFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct SteerSessionResponse {
    pub target: Option<SteeringTarget>,
    pub outcome: Option<SteeringOutcome>,
}
