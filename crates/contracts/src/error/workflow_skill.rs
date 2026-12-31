use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Names the workflow node and the Skill its frozen graph declares, for a run that cannot start.
///
/// A Skill is a deploy dependency: when the plugin that provided it is gone, starting or
/// restarting the run must fail and tell the operator which node needs which skill back, instead
/// of running the node without it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowSkillNotFoundParams {
    pub node_id: String,
    /// Node label to show; equal to `node_id` when the node carries no title.
    pub node_title: String,
    pub skill_id: String,
    /// Name of the local Skill this reference points at, including a retired local catalog ID,
    /// so clients can label it without exposing the raw identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub local_skill_name: Option<String>,
}

/// Names the node and the local Skill whose package could not be read.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowLocalSkillReadFailedParams {
    pub node_id: String,
    /// Node label to show; equal to `node_id` when the node carries no title.
    pub node_title: String,
    pub local_skill_name: String,
}

/// Names the workflow node, ambiguous bare Skill reference, and matching catalog candidates.
///
/// Raised when a workflow declares a bare Skill name matching multiple Skill catalog entries
/// (for example a local Skill and a plugin Skill sharing the same name), so the operator can
/// select a specific Skill instead of letting runtime guess.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct WorkflowSkillAmbiguousParams {
    pub node_id: String,
    /// Node label to show; equal to `node_id` when the node carries no title.
    pub node_title: String,
    pub skill_ref: String,
    pub candidates: Vec<String>,
}
