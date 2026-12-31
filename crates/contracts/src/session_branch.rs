use crate::session::Session;
use agent_client_protocol_schema::v1::{AvailableCommand, ContentBlock, SessionConfigOption};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// How a branch session inherited its prior context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "session.ts")]
pub enum SessionForkMode {
    /// Phase one reconstructs context by injecting visible transcript text.
    TranscriptRebuild,
    /// Reserved for future provider-native forks; never selected in phase one.
    NativeFork,
}

/// Distinguishes branching after a completed turn from editing an existing user message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "session.ts")]
pub enum SessionForkKind {
    Edit,
    AfterTurn,
}

/// Half-open `[start_seq, end_seq)` interval mapped to the session that originally produced it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct SessionSourceRange {
    pub source_session_id: String,
    pub start_seq: u32,
    pub end_seq: u32,
}

/// Requests whether a branch point needs workspace-risk confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct CheckSessionBranchRiskRequest {
    pub session_id: String,
    /// Exclusive snapshot cutoff in the currently opened session.
    pub cutoff_seq: u32,
}

/// Classifies the workspace state observed for a branch point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "session.ts")]
pub enum BranchWorkspaceStatus {
    Clean,
    Dirty,
    NotGit,
    Unknown,
}

/// Reports whether branching should ask the user to acknowledge non-rollback of files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct CheckSessionBranchRiskResponse {
    pub workspace_status: BranchWorkspaceStatus,
    pub has_tools_after_fork: bool,
    pub requires_confirmation: bool,
}

/// Requests creation of an independent branch session from an existing conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct BranchSessionRequest {
    pub session_id: String,
    /// Lineage anchor in the original producing session.
    pub fork_from_seq: u32,
    /// Exclusive snapshot cutoff in the currently opened session.
    pub cutoff_seq: u32,
    pub fork_kind: SessionForkKind,
    /// The edited prompt blocks used to validate non-empty / unchanged submissions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(
        optional,
        type = "Array<import(\"@agentclientprotocol/sdk\").ContentBlock>"
    )]
    pub replacement_prompt: Option<Vec<ContentBlock>>,
    /// Optional model intent when the parent session has no live options to inherit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
}

/// Non-blocking config inheritance notices returned when creating a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "session.ts")]
pub enum BranchSessionWarning {
    ModelNotInherited,
    ModeNotInherited,
    SkillReselectRequired,
}

/// Returns the newly created branch session and its inherited runtime capabilities.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct BranchSessionResponse {
    pub session: Session,
    #[ts(type = "Array<import(\"@agentclientprotocol/sdk\").AvailableCommand>")]
    pub available_commands: Vec<AvailableCommand>,
    #[ts(type = "Array<import(\"@agentclientprotocol/sdk\").SessionConfigOption>")]
    pub config_options: Vec<SessionConfigOption>,
    pub inherited_model: Option<String>,
    pub warnings: Vec<BranchSessionWarning>,
}

/// Requests cleanup of a newly created branch when its first prompt was never accepted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct DiscardUnacceptedBranchRequest {
    pub session_id: String,
}

/// Reports whether the unaccepted branch was discarded; a kept accepted or indeterminate branch
/// stays available for the user to decide.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "session.ts")]
pub struct DiscardUnacceptedBranchResponse {
    pub discarded: bool,
}

/// Exports every branch-related TypeScript binding into the shared session module.
pub(crate) fn export(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    SessionForkMode::export(config)?;
    SessionForkKind::export(config)?;
    SessionSourceRange::export(config)?;
    CheckSessionBranchRiskRequest::export(config)?;
    BranchWorkspaceStatus::export(config)?;
    CheckSessionBranchRiskResponse::export(config)?;
    BranchSessionRequest::export(config)?;
    BranchSessionWarning::export(config)?;
    BranchSessionResponse::export(config)?;
    DiscardUnacceptedBranchRequest::export(config)?;
    DiscardUnacceptedBranchResponse::export(config)?;
    Ok(())
}
