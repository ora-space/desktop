//! Pack installation status and uninstall plan presentation contracts (D4).
//!
//! These types project the backend ownership journal and reconciliation for the frontend's
//! installed-packs list and uninstall confirmation. The frontend never re-derives ownership:
//! every bucket it renders comes from these projections verbatim.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Exports every TypeScript binding declared in this module into the target directory.
pub(crate) fn export(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    ListPackInstallationsRequest::export_all(config)?;
    ListPackInstallationsResponse::export_all(config)?;
    PackInstallationStatus::export_all(config)?;
    PackMemberStatus::export_all(config)?;
    PackMemberOwnership::export_all(config)?;
    PackMemberReconciliationState::export_all(config)?;
    PackUninstallPlanRequest::export_all(config)?;
    PackUninstallPlanResponse::export_all(config)?;
    PackUninstallPlan::export_all(config)?;
    PackUninstallHookDisclosure::export_all(config)?;
    PackUninstallPreservation::export_all(config)?;
    PackUninstallPreservationReason::export_all(config)?;
    UninstallPackRequest::export_all(config)?;
    UninstallPackResponse::export_all(config)?;
    Ok(())
}
/// Requests every recorded pack installation with its reconciled member states.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct ListPackInstallationsRequest {}

/// Returns every recorded pack installation, each member reconciled against the installed
/// tree. Read-only: reconciliation identifies drift, it never repairs the journal or the
/// installed tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct ListPackInstallationsResponse {
    pub packs: Vec<PackInstallationStatus>,
}

/// One recorded pack installation projected for the installed-packs presentation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct PackInstallationStatus {
    /// Canonical `namespace/identifier` of the pack listing.
    pub pack_id: String,
    /// Canonical URL of the marketplace source the pack was installed from.
    pub source_url: String,
    /// Every journaled member, reconciled against the installed tree.
    pub members: Vec<PackMemberStatus>,
}

/// One journaled pack member with its reconciled state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct PackMemberStatus {
    pub member_id: String,
    /// The member version at the moment the pack relationship was established.
    pub version_at_install: String,
    pub ownership: PackMemberOwnership,
    pub state: PackMemberReconciliationState,
}

/// Whether the pack installation created this member or found it already installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "plugin.ts")]
pub enum PackMemberOwnership {
    ManagedByPack,
    PreExisting,
    Adopted,
}

/// The reconciled state of one journaled pack member against the installed tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "state",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "plugin.ts")]
pub enum PackMemberReconciliationState {
    /// Installed at exactly the recorded version.
    ExpectedAndPresent,
    /// Installed at a different version than recorded: the user took the member over.
    VersionChanged { current_version: String },
    /// Not installed: deleted externally or lost to a failed operation.
    Missing,
    /// The installed package cannot currently be read.
    Unreadable,
    /// This host does not support the installed package's resolver.
    ResolverUnsupported,
}

/// Requests the ownership-aware uninstall plan for one pack id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct PackUninstallPlanRequest {
    pub plugin_id: String,
}

/// Returns the ownership-aware uninstall plan, absent when the id has no journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct PackUninstallPlanResponse {
    pub plan: Option<PackUninstallPlan>,
}

/// The computed, not-yet-executed uninstall plan for one recorded pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct PackUninstallPlan {
    /// Members the pack created at their recorded versions: safe to remove.
    pub remove: Vec<String>,
    /// Members preserved with the structured reason the UI presents.
    pub preserve: Vec<PackUninstallPreservation>,
    /// Managed members that are already absent: released without filesystem work.
    pub already_missing: Vec<String>,
    pub hooks: Vec<PackUninstallHookDisclosure>,
}

/// Describes a Hook among candidates for physical removal, using the installed declaration.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct PackUninstallHookDisclosure {
    pub member_id: String,
    pub version: String,
    pub executable: String,
    pub has_deinit: bool,
    /// The fixed arguments disclosed to the user in their declared order.
    pub deinit_args: Vec<String>,
}

/// One preserved member and why the pack uninstall leaves it alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct PackUninstallPreservation {
    pub member_id: String,
    pub reason: PackUninstallPreservationReason,
    pub state: PackMemberReconciliationState,
}

/// Why a pack uninstall preserves a member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "plugin.ts")]
pub enum PackUninstallPreservationReason {
    /// Another installed pack still references the member.
    SharedByOtherPack,
    /// The pack never created this member; it was already installed when the pack named it.
    PreExisting,
    /// The pack created this member, but the user has independently changed it since.
    VersionChanged,
}

/// Executes only the removal and Hook cleanup that the user confirmed against a fresh plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct UninstallPackRequest {
    pub pack_id: String,
    pub data_disposition: super::PluginDataDisposition,
    pub expected_remove_member_ids: Vec<String>,
    pub force_remove_member_ids: Vec<String>,
    pub force_remove_data_disposition: super::PluginDataDisposition,
    /// The exact selected Hook disclosures the user confirmed, including their installed versions.
    pub acknowledged_hooks: Vec<PackUninstallHookDisclosure>,
}

/// A preserved member and the unique pack that inherited reclamation rights, if any.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct PackPreservedMember {
    pub member_id: String,
    pub adopted_by_pack_id: Option<String>,
}

/// Identifies the first member whose removal or journal release failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct PackUninstallFailure {
    pub member_id: String,
    pub error_code: String,
}

/// Reports completed work even when a later member failed, preserving Hook cleanup results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct UninstallPackResponse {
    pub pack_id: String,
    pub removed_member_ids: Vec<String>,
    pub preserved_members: Vec<PackPreservedMember>,
    pub already_missing_member_ids: Vec<String>,
    pub hook_deinit_reports: Vec<super::HookLifecycleReport>,
    pub hook_configuration_retained_member_ids: Vec<String>,
    pub failed: Option<PackUninstallFailure>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PluginDataDisposition;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    /// Pack authorization has an independent wire shape with explicit member ID sets.
    #[test]
    fn pack_uninstall_confirmation_and_ownership_round_trip() {
        let request = UninstallPackRequest {
            pack_id: "official/pack".into(),
            data_disposition: PluginDataDisposition::Delete,
            expected_remove_member_ids: vec!["official/auto".into()],
            force_remove_member_ids: vec!["official/upgraded".into()],
            force_remove_data_disposition: PluginDataDisposition::Retain,
            acknowledged_hooks: vec![PackUninstallHookDisclosure {
                member_id: "official/upgraded".into(),
                version: "2.0.0".into(),
                executable: "hook.exe".into(),
                has_deinit: true,
                deinit_args: vec!["--cleanup".into()],
            }],
        };
        let wire = json!({
            "packId": "official/pack",
            "dataDisposition": "delete",
            "expectedRemoveMemberIds": ["official/auto"],
            "forceRemoveMemberIds": ["official/upgraded"],
            "forceRemoveDataDisposition": "retain",
            "acknowledgedHooks": [{"memberId": "official/upgraded", "version": "2.0.0", "executable": "hook.exe", "hasDeinit": true, "deinitArgs": ["--cleanup"]}],
        });
        assert_eq!(serde_json::to_value(&request).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<UninstallPackRequest>(wire).unwrap(),
            request
        );
        assert_eq!(
            serde_json::to_value(PackMemberOwnership::Adopted).unwrap(),
            json!("adopted")
        );
        assert_eq!(
            serde_json::to_value(PackUninstallPreservationReason::SharedByOtherPack).unwrap(),
            json!("shared_by_other_pack")
        );
    }
}
