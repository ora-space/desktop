use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Why a checkpoint could not prove that a file can be recovered byte for byte.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "error.ts")]
pub enum RollbackBackupFailureReason {
    UnsupportedPath,
    MissingFromCheckpoint,
    TransformedBytes,
    AttributeContext,
    VerificationFailed,
}

/// The system Git cannot safely verify the required recovery operation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct RecoveryGitUnsupportedParams {
    pub git_version: String,
    pub minimum_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path: Option<String>,
}

/// Errors that may expose a saved checkpoint from an interrupted run recovery.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct RecoveryCheckpointParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unbacked_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unbacked_reason: Option<RollbackBackupFailureReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pre_restore_checkpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pre_rollback_checkpoint: Option<String>,
}
