//! Marketplace, pack, and plugin configuration error parameters.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Host configuration path that needs repair; excludes the stored configuration contents.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct PluginLogLevelsFileParams {
    pub path: String,
}

/// Names one extension pack member (or the pack itself) in a pack preflight failure.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct PackMemberParams {
    pub plugin_id: String,
}

/// Addresses one stable validation failure to its Setting ID.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct PluginConfigurationFieldError {
    pub setting_id: String,
    pub error_code: String,
}

/// Carries Setting-addressed validation failures for a rejected configuration replacement.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct PluginConfigurationValidationParams {
    pub field_errors: Vec<PluginConfigurationFieldError>,
}

/// Names the package field a plugin install or import rejected, with its technical reason.
///
/// `field` is a stable manifest path — `description`, `webview.allowed_origins[0]`, or the
/// manifest file itself — so the UI can point at the exact value a package author must fix,
/// while `message` carries the detail the installer produced for logs and bug reports.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct PluginPackageInvalidParams {
    pub field: String,
    pub message: String,
}

/// Identifies an invalid retrieval field without including its submitted or stored value.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "error.ts")]
pub struct MarketplaceArtifactRetrievalFieldInvalidParams {
    pub field: String,
}
