//! Discovers installed Ora plugin packages without executing plugin code, and orchestrates
//! checksum-verified installs of new plugin releases.

mod discovery;
mod hook;
mod install;
mod issue;
mod limits;
mod mcp;
mod planned;
mod skill;
mod validation;
mod webview;
mod workbench;
mod workflow;

#[cfg(test)]
mod kind_tests;
#[cfg(test)]
mod tests;

pub use discovery::{MANIFEST_FILE_NAME, installed_root};
pub use hook::{InstalledHookDescriptor, validate_executable_containment};
pub use install::{
    CommittedPluginVersion, ExpectedAgentDeclaration, HostTarget, InstallError, InstalledPackage,
    Installer, PackageInstallOutcome, PreparedLocalInstall, PreparedRelease, ResolvedReleaseSource,
    UpdateError, check_update_version, compare_marketplace_version, read_agent_declaration,
    select_release, verify_agent_declaration,
};
pub use issue::{PluginDiscoveryIssue, PluginDiscoveryIssueKind};
pub use mcp::{InstalledMcpDescriptor, MCP_CONFIGURATION_FILE};
pub use ora_plugin_manifest::{HookTarget, Sha256Digest};
pub use planned::{PreparedPlugin, inspect_planned_package, is_mcp_package};
pub use skill::{
    InstalledSkill, InstalledSkillDescriptor, SKILL_ASSET_DIRECTORY, SKILL_MANIFEST_FILE_NAME,
    contributing_package_root,
};
pub use validation::{
    CONFIGURATION_FILE, INSTALLED_ENTRYPOINT, InstalledPlugin, InstalledPluginAgent,
    ManifestValidationError, PluginConfigurationDeclarationValidity, PluginContribution,
};
pub use webview::InstalledWebviewDescriptor;
pub use workbench::{
    InstalledWorkbenchDescriptor, WORKBENCH_ASSET_DIRECTORY, WORKBENCH_PAGE_ENTRY,
};
pub use workflow::{
    InstalledWorkflowDescriptor, WORKFLOW_ASSET_DIRECTORY, WORKFLOW_FILE_EXTENSION,
};

use std::path::Path;

/// The maximum number of bytes read from one plugin package manifest.
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

/// Owns one immutable startup snapshot of installed plugins and discovery problems.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginManager {
    installed_plugins: Vec<InstalledPlugin>,
    discovery_issues: Vec<PluginDiscoveryIssue>,
}

impl PluginManager {
    /// Discovers the selected plugin versions below `<data_dir>/plugins/installed`.
    pub fn discover(data_dir: impl AsRef<Path>) -> Self {
        let discovery::PluginDiscovery {
            installed_plugins,
            discovery_issues,
        } = discovery::discover(data_dir.as_ref());

        Self {
            installed_plugins,
            discovery_issues,
        }
    }

    /// Finds evidence that prevents an absent plugin from being treated as definitively missing.
    pub fn package_blocker(
        &self,
        data_dir: &Path,
        id: &ora_domain::PluginId,
    ) -> Option<PluginDiscoveryIssueKind> {
        let path = installed_root(data_dir)
            .join(id.namespace())
            .join(id.name());
        self.discovery_issues
            .iter()
            .filter(|issue| issue.path().starts_with(&path) || path.starts_with(issue.path()))
            .find_map(|issue| match issue.kind() {
                PluginDiscoveryIssueKind::RootUnreadable
                | PluginDiscoveryIssueKind::EntryUnreadable
                | PluginDiscoveryIssueKind::ManifestUnreadable
                | PluginDiscoveryIssueKind::UnsupportedResolver => Some(issue.kind()),
                _ => None,
            })
            .or_else(
                || match ora_utils::path::check_directory_without_symlinks(&path) {
                    Err(error)
                        if !matches!(
                            error.kind(),
                            std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidInput
                        ) =>
                    {
                        Some(PluginDiscoveryIssueKind::EntryUnreadable)
                    }
                    _ => None,
                },
            )
    }

    /// Returns the valid installed plugins in stable identifier order.
    pub fn installed_plugins(&self) -> &[InstalledPlugin] {
        &self.installed_plugins
    }

    /// Returns non-fatal problems encountered while building the snapshot.
    pub fn discovery_issues(&self) -> &[PluginDiscoveryIssue] {
        &self.discovery_issues
    }
}
