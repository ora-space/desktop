use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Asset identities removed by a pending uninstall or local Skill deletion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct GetWorkflowAssetImpactRequest {
    pub plugin_ids: Vec<String>,
    pub skill_ids: Vec<String>,
}

/// One nonterminal run whose frozen graph or Skill receipt references an asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct WorkflowAssetRunImpact {
    pub run_id: String,
    pub name: String,
    pub node_titles: Vec<String>,
}

/// Confirmed active-run impact and the number of runs that could not be checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workflow-run.ts")]
pub struct GetWorkflowAssetImpactResponse {
    pub runs: Vec<WorkflowAssetRunImpact>,
    pub unreadable: u32,
}
