//! Durable facts written when an automatic Agent stops at the task gate.

use super::{FileChange, NodeFailureKind};
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockedTaskVerdict {
    Failed,
    Missing,
}

impl BlockedTaskVerdict {
    /// Classifies a parked verdict only when the persisted status is failed or missing.
    pub fn from_payload(payload: Option<&str>) -> Option<Self> {
        let payload = serde_json::from_str::<Value>(payload?).ok()?;
        serde_json::from_value(payload["taskVerdict"]["status"].clone()).ok()
    }

    /// Maps a parked outcome to the failure family used in retry history.
    pub const fn failure_kind(self) -> NodeFailureKind {
        match self {
            Self::Failed => NodeFailureKind::TaskVerdictFailed,
            Self::Missing => NodeFailureKind::TaskVerdictMissing,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockedTaskOutcome {
    pub output: Option<String>,
    pub structured_output: Option<Value>,
    pub stop_reason: String,
    pub output_contract_satisfied: bool,
    pub file_changes: Vec<FileChange>,
}

impl BlockedTaskOutcome {
    /// Reads the exact candidate that the executor parked, independently of later workspace state.
    pub fn from_payload(payload: Option<&str>) -> Option<Self> {
        let payload = serde_json::from_str::<Value>(payload?).ok()?;
        serde_json::from_value(payload["blockedOutcome"].clone()).ok()
    }
}
