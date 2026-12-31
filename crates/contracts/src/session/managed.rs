//! Managed chat operations are Desktop-only. Project workspace DTOs stay non-nullable.
use super::{AgentRef, SessionPermissionRequest};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub enum ManagedDirectoryState {
    Available,
    Missing,
    Changed,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct StartManagedRequest {
    pub intent_id: String,
    pub agent_ref: AgentRef,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct DiscoverManagedRequest {
    pub agent_ref: AgentRef,
    pub include_commands: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct RecoverManagedRequest {
    pub workspace_id: String,
    pub identity: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct AcknowledgeManagedRequest {
    pub intent_id: String,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct AcknowledgeManagedResponse {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct SetManagedAutoAllowRequest {
    pub expected_agent_ref: String,
    pub expected_identity: String,
    pub session_id: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct SetManagedAutoAllowResponse {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct ListManagedRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub measure: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct ManagedPermission {
    pub session_id: String,
    pub request: SessionPermissionRequest,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct ListManagedResponse {
    pub chats: Vec<ManagedChatInfo>,
    pub permissions: Vec<ManagedPermission>,
    pub auto_allow_session_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct ManagedChatInfo {
    pub workspace_id: String,
    pub intent_id: String,
    pub delivery: String,
    pub relative_path: String,
    pub session_id: Option<String>,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
    pub path: Option<String>,
    #[ts(type = "number | null")]
    pub size: Option<u64>,
    pub state: ManagedDirectoryState,
    pub identity: Option<String>,
}

pub(super) fn export(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    StartManagedRequest::export(config)?;
    DiscoverManagedRequest::export(config)?;
    RecoverManagedRequest::export(config)?;
    AcknowledgeManagedRequest::export(config)?;
    AcknowledgeManagedResponse::export(config)?;
    SetManagedAutoAllowRequest::export(config)?;
    SetManagedAutoAllowResponse::export(config)?;
    ListManagedRequest::export(config)?;
    ManagedPermission::export(config)?;
    ListManagedResponse::export(config)?;
    ManagedChatInfo::export(config)?;
    ManagedDirectoryState::export(config)?;
    Ok(())
}
