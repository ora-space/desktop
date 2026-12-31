mod configuration;
mod hook_lifecycle;
mod log_level;
mod marketplace_sync;
mod origin;
mod pack_install;
mod pack_status;
mod workflow_import;

pub use configuration::{
    GetPluginConfigurationRequest, GetPluginConfigurationResponse, PluginConfigurationCompleteness,
    PluginConfigurationDetails, PluginConfigurationSummary, PluginSettingDeclaration,
    PluginSettingDetails, PluginSettingType, PluginSettingValue, PluginSettingValueSource,
    ResetPluginConfigurationMode, ResetPluginConfigurationRequest,
    ResetPluginConfigurationResponse, SavePluginConfigurationRequest,
    SavePluginConfigurationResponse,
};
pub use log_level::{GetPluginLogLevelRequest, PluginLogLevelResponse, SetPluginLogLevelRequest};
pub use marketplace_sync::MarketplaceAutoSyncEvent;
pub use origin::PluginOrigin;

use serde::{Deserialize, Serialize};
use std::fmt;
use ts_rs::TS;

pub(crate) use hook_lifecycle::export as export_hook_lifecycle;
pub use hook_lifecycle::{
    HookLifecycleOutcome, HookLifecyclePhase, HookLifecycleReport, InitializeHookRequest,
    InitializeHookResponse, ListHookLifecycleReportsRequest, ListHookLifecycleReportsResponse,
};
pub(crate) use pack_install::export as export_pack_install;
pub use pack_install::{PackInstallFailure, PackRollbackFailure};
pub(crate) use pack_status::export as export_pack_status;
pub use pack_status::{
    ListPackInstallationsRequest, ListPackInstallationsResponse, PackInstallationStatus,
    PackMemberOwnership, PackMemberReconciliationState, PackMemberStatus, PackPreservedMember,
    PackUninstallFailure, PackUninstallHookDisclosure, PackUninstallPlan, PackUninstallPlanRequest,
    PackUninstallPlanResponse, PackUninstallPreservation, PackUninstallPreservationReason,
    UninstallPackRequest, UninstallPackResponse,
};
pub use workflow_import::{
    ImportedWorkflowOutcome, MarketplaceWorkflowOutcome, RetryWorkflowImportRequest,
    RetryWorkflowImportResponse,
};

/// Describes the kind-specific contribution of one installed plugin, discriminated by `kind`.
///
/// The agent variant names its display name `agentDisplayName` because the contribution is
/// flattened into [`InstalledPlugin`], which already owns the top-level `displayName`. The two
/// surface kinds expose only what the launcher needs to render an entry: the frontend never
/// learns asset paths, origin allow lists, or download rules, which is what keeps those host
/// policies non-negotiable from the page side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "plugin.ts")]
pub enum InstalledPluginContribution {
    Agent {
        agent_display_name: String,
    },
    /// A page shipped inside the package and bridged to the plugin's own process.
    Workbench {
        title: String,
    },
    /// An external HTTPS site shown in an isolated webview; `start_url` is informational only.
    Webview {
        title: String,
        start_url: String,
    },
    /// A static package kind whose Skill assets are cataloged without a runtime process.
    Skill,
    /// A processless delivery kind whose workflow documents are imported into the workflow
    /// library. The imported workflows are user data that outlives the package, so this
    /// contribution carries no package contents the frontend could act on.
    Workflow,
    /// A configuration-only kind describing one MCP Server; transport details stay host-side.
    Mcp,
    /// A Hook contribution: a package that never runs as an Ora plugin process, but whose bundled
    /// executable the host runs as lifecycle commands. The frontend renders what will be executed
    /// and which Agents the author claims to support, so the disclosure the user agreed to stays
    /// inspectable after installation.
    Hook {
        /// The package-relative executable path the host runs. It is always inside the installed
        /// package; the path is shown so the user can see which file the disclosure refers to.
        executable: String,
        /// Agent identifiers the author claims the tool supports. Display only: the host validates
        /// their shape and never matches them against Agents it knows about.
        supported_agents: Vec<String>,
        /// The target triple the installed physical artifact self-declares, absent for a
        /// universal release.
        target: Option<String>,
    },
}

/// Represents whether the installed package and its immutable declaration are usable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "validity",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "plugin.ts")]
pub enum PluginInstallationValidity {
    Valid,
    InvalidDeclaration { error_code: String },
}

/// Represents the process-scoped lifecycle of one installed plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "runtime",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "plugin.ts")]
pub enum PluginRuntimeStatus {
    Stopped,
    Starting,
    Running,
    Failed { failure_reason: String },
}

/// Locates one plugin's icon as host-local asset URLs, never as icon content.
///
/// The host serves the bytes from its own `ora-plugin` protocol, so the payload of every listing
/// stays constant no matter how large or how many icons there are, the bytes of a listing that
/// is never drawn are never read, and the icon's format stops being visible to the contract at
/// all — which is what lets an icon be a bitmap rather than only inline SVG source.
///
/// The two shapes are an enum rather than a pair of optional URLs so that a half-built theme
/// pair cannot be expressed: the host decides once which files back which theme, and the
/// renderer only picks a branch. `Universal` is drawn under both themes; `Themed` always carries
/// both halves, which may come from different files and different image formats.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "variant",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "plugin.ts")]
pub enum PluginLogo {
    Universal { url: String },
    Themed { light: String, dark: String },
}

/// Describes one installed plugin discovered from its `orax.toml` manifest.
///
/// `id` is the canonical `<namespace>/<name>` spelling and is what every plugin request carries
/// back; `namespace` and `name` repeat the two segments so the frontend never has to split it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct InstalledPlugin {
    pub id: String,
    pub namespace: String,
    pub name: String,
    pub display_name: String,
    pub version: String,
    pub description: String,
    pub homepage: Option<String>,
    pub license: Option<String>,
    /// Where the plugin was first brought in from, computed by the host from its namespace.
    pub origin: PluginOrigin,
    #[serde(flatten)]
    #[ts(flatten)]
    pub contribution: InstalledPluginContribution,
    /// Host-local asset URLs for the package icon, absent when the package ships none.
    pub logo: Option<PluginLogo>,
    pub installation_validity: PluginInstallationValidity,
    pub configuration: PluginConfigurationSummary,
    #[serde(flatten)]
    #[ts(flatten)]
    pub runtime: PluginRuntimeStatus,
}

/// Relative order of a listing and the installation in the same namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "plugin.ts")]
pub enum PluginUpdateStatus {
    NotInstalled,
    UpdateAvailable,
    UpToDate,
    LocalNewer,
}

/// Describes one marketplace plugin listed by the cached registry index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct AvailablePlugin {
    pub update_status: PluginUpdateStatus,
    pub id: String,
    pub name: String,
    /// Human-readable display title declared by the manifest; falls back to `name` when a cached
    /// index or older manifest omits it.
    pub title: String,
    /// The plugin kind (`agent`, `workbench`, `webview`, `skill`, `mcp`, or `hook`).
    pub kind: String,
    pub namespace: String,
    /// Canonical URL of the marketplace source that publishes this listing.
    ///
    /// Two sources may publish the same `identifier`, and both listings then appear side by side.
    /// Every other field on the card — title, description, icon — comes from a manifest either
    /// repository can copy verbatim, and `namespace` is a digest-suffixed slug that means nothing
    /// to a reader. The UI displays `origin` to distinguish these cards and uses `source_url` for search.
    pub source_url: String,
    /// Display origin of the listing: always `official` or `marketplace`, never `local_archive`.
    ///
    /// `source_url` stays beside it because search matches on the URL and an official listing's
    /// origin carries none.
    pub origin: PluginOrigin,
    pub version: String,
    pub description: String,
    /// Host-local asset URLs for the marketplace icon, absent when none is published.
    pub logo: Option<PluginLogo>,
    /// Declared member identifiers when this listing is a pack (`kind = "pack"`), absent for
    /// every other kind. Display data only: the ownership journal stays the authority for
    /// what a pack installation actually created.
    #[serde(default)]
    #[ts(optional)]
    pub pack_members: Option<Vec<String>>,
    /// Host compatibility as a closed enum so a listing cannot be both compatible and carry a
    /// reason, or incompatible without one.
    #[serde(flatten)]
    #[ts(flatten)]
    pub compatibility: PluginHostCompatibility,
}

/// Reports whether the current host can install one marketplace listing.
///
/// A universal release is always compatible. A targeted release is compatible only when the host
/// target has a matching artifact. A listing with no downloadable release is incompatible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "compatibility",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "plugin.ts")]
pub enum PluginHostCompatibility {
    Compatible,
    Incompatible { reason: String },
}

/// Requests the cached marketplace registry index used to populate the plugin catalog.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct ListAvailablePluginsRequest {}

/// Returns the marketplace plugins cached in the registry index.
///
/// `failed_sources` is read from the cache rather than from the request that rebuilt it, so a
/// marketplace page opened long after a failed refresh still explains why the listings are stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct ListAvailablePluginsResponse {
    pub updated_at: i64,
    pub plugins: Vec<AvailablePlugin>,
    pub failed_sources: Vec<MarketplaceSourceSyncFailure>,
}

/// Requests a marketplace source sync followed by an atomic registry-index rebuild.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct SyncAvailablePluginsRequest {}

/// Returns the registry index rebuilt after a marketplace sync.
///
/// A rebuild reports per source instead of failing as a whole: the sources that answered publish
/// their new listings, the ones that failed keep the listings they already had, and
/// `failed_sources` names them so the caller can tell the two apart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct SyncAvailablePluginsResponse {
    pub updated_at: i64,
    pub plugins: Vec<AvailablePlugin>,
    pub failed_sources: Vec<MarketplaceSourceSyncFailure>,
}

/// Describes one marketplace source whose most recent refresh failed.
///
/// The listing that source published is still served from the previous index, so the failure is
/// reported instead of being folded into the listings it makes stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct MarketplaceSourceSyncFailure {
    /// The canonical URL of the source that could not be refreshed.
    pub url: String,
    /// Why the refresh failed: Git's own diagnosis, or the source configuration that prevented it
    /// such as a required proxy that is not configured. It never carries the Git command line or
    /// local checkout paths; the complete error is only written to the log.
    pub message: String,
}

/// Requests the README one marketplace listing publishes beside its `orax.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct ReadPluginReadmeRequest {
    /// The canonical `namespace/name` marketplace identifier.
    pub plugin_id: String,
}

/// Returns the README text the winning marketplace source publishes, absent when none ships.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct ReadPluginReadmeResponse {
    pub readme: Option<String>,
}

/// Describes how one marketplace source retrieves its `.orax` release artifacts.
///
/// The S3 variant deliberately excludes credentials: source queries may populate editors and
/// logs, so secrets remain write-only outside the backend persistence boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "plugin.ts")]
pub enum MarketplaceArtifactRetrieval {
    DirectHttps,
    #[serde(rename = "s3_sigv4")]
    #[ts(rename = "s3_sigv4")]
    S3SigV4 {
        endpoint: String,
        bucket: String,
        region: String,
    },
}

/// Selects whether an S3 source update retains or atomically replaces its credential pair.
///
/// # Security
///
/// `Serialize` emits plaintext credentials for IPC transport to the backend, including when
/// this value is nested in an update request. Never serialize it into logs, traces, or telemetry.
/// Only the manual `Debug` implementation redacts the credential pair.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "action",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "plugin.ts")]
pub enum MarketplaceS3CredentialsUpdate {
    Preserve,
    Replace {
        access_key_id: String,
        secret_access_key: String,
    },
}

impl fmt::Debug for MarketplaceS3CredentialsUpdate {
    /// Prevents request diagnostics from rendering either member of the credential pair.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Preserve => formatter.write_str("Preserve"),
            Self::Replace { .. } => formatter
                .debug_struct("Replace")
                .field("credentials", &"[redacted]")
                .finish(),
        }
    }
}

/// Carries the complete artifact-retrieval state submitted by the source editor.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "plugin.ts")]
pub enum MarketplaceArtifactRetrievalUpdate {
    DirectHttps,
    #[serde(rename = "s3_sigv4")]
    #[ts(rename = "s3_sigv4")]
    S3SigV4 {
        endpoint: String,
        bucket: String,
        region: String,
        credentials: MarketplaceS3CredentialsUpdate,
    },
}

impl fmt::Debug for MarketplaceArtifactRetrievalUpdate {
    /// Keeps source metadata useful in diagnostics while delegating credential redaction.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DirectHttps => formatter.write_str("DirectHttps"),
            Self::S3SigV4 {
                endpoint,
                bucket,
                region,
                credentials,
            } => formatter
                .debug_struct("S3SigV4")
                .field("endpoint", endpoint)
                .field("bucket", bucket)
                .field("region", region)
                .field("credentials", credentials)
                .finish(),
        }
    }
}

/// Lists one configured marketplace source repository and its tracked branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct MarketplaceSource {
    /// HTTPS Git repository URL of the marketplace checkout.
    pub url: String,
    /// Short branch name tracked by the source.
    pub branch: String,
    /// Whether Git fetches and plugin downloads for this source use the configured proxy.
    pub use_proxy: bool,
    /// Whether this source participates in marketplace sync, listing, and install.
    pub enabled: bool,
    /// Release-artifact retrieval policy, with S3 credentials omitted.
    pub artifact_retrieval: MarketplaceArtifactRetrieval,
}

/// Requests the configured marketplace source repositories.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct ListMarketplaceSourcesRequest {}

/// Returns every configured marketplace source in source-precedence order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct ListMarketplaceSourcesResponse {
    pub sources: Vec<MarketplaceSource>,
}

/// Requests adding one marketplace Git source.
///
/// New sources use Direct HTTPS retrieval. Configure S3 SigV4 and its credential pair with
/// `UpdateMarketplaceSourceRequest` after the source has been added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct AddMarketplaceSourceRequest {
    pub url: String,
    pub branch: String,
    pub use_proxy: bool,
}

/// Returns the source list immediately after one source is persisted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct AddMarketplaceSourceResponse {
    pub sources: Vec<MarketplaceSource>,
}

/// Requests replacing the editable fields of one marketplace source.
///
/// `url` identifies the persisted row. `new_url` is the replacement Git address and may equal
/// `url` when only branch, proxy policy, or enabled state changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct UpdateMarketplaceSourceRequest {
    pub url: String,
    pub new_url: String,
    pub branch: String,
    pub use_proxy: bool,
    pub enabled: bool,
    pub artifact_retrieval: MarketplaceArtifactRetrievalUpdate,
}

/// Returns the source list immediately after one source is updated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct UpdateMarketplaceSourceResponse {
    pub sources: Vec<MarketplaceSource>,
}

/// Requests removal of one marketplace Git source by its URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct DeleteMarketplaceSourceRequest {
    pub url: String,
}

/// Returns the source list immediately after one source is removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct DeleteMarketplaceSourceResponse {
    pub sources: Vec<MarketplaceSource>,
}

/// Requests the immutable startup snapshot of installed plugin packages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct ListInstalledPluginsRequest {}

/// Returns every valid installed plugin in stable identifier order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct ListInstalledPluginsResponse {
    pub plugins: Vec<InstalledPlugin>,
}

/// Requests explicit filesystem discovery and state reconciliation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct ScanPluginsRequest {}

/// Returns the refreshed installed-plugin snapshot produced by an explicit scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct ScanPluginsResponse {
    pub plugins: Vec<InstalledPlugin>,
}

/// Requests process activation for one installed plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct ActivatePluginRequest {
    pub plugin_id: String,
}

/// Returns the immediate starting or already-running plugin snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct ActivatePluginResponse {
    pub plugin: InstalledPlugin,
}

/// Requests process shutdown while leaving the installed plugin available.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct StopPluginRequest {
    pub plugin_id: String,
}

/// Returns the stopped plugin snapshot after process exit is confirmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct StopPluginResponse {
    pub plugin: InstalledPlugin,
}

/// Requests complete removal of one plugin package and its durable lifecycle state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct UninstallPluginRequest {
    pub plugin_id: String,
    pub data_disposition: PluginDataDisposition,
    /// Declares that the user authorized the `deinit` command this removal would run; see
    /// [`InstallPluginRequest::hook_execution_acknowledged`].
    #[serde(default)]
    pub hook_execution_acknowledged: bool,
}

/// Selects whether uninstall retains or deletes host-owned plugin data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "plugin.ts")]
pub enum PluginDataDisposition {
    Delete,
    Retain,
}

/// Confirms the identifier removed after process shutdown and package deletion complete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct UninstallPluginResponse {
    pub plugin_id: String,
}

/// Requests installation of one marketplace plugin by its registry identifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct InstallPluginRequest {
    pub plugin_id: String,
    /// Declares that the user authorized the Hook lifecycle command this operation would run.
    ///
    /// The flag is the request-side form of the confirmation dialog the user answered. It is a
    /// process gate rather than a security boundary — the host still re-validates the package
    /// before every spawn — and it defaults to "not authorized" so a caller that never learned
    /// about Hook execution cannot silently start a package's program. The install itself is
    /// always authorized: without the declaration the package still lands, its `init` simply does
    /// not run until the user asks for it explicitly.
    #[serde(default)]
    pub hook_execution_acknowledged: bool,
}

/// Confirms the identifier installed after download, verification, and extraction complete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct InstallPluginResponse {
    pub plugin_id: String,
    /// The typed installation outcome. Installation always retains the package and never executes
    /// anything the package ships; a Hook's lifecycle commands run only on an explicitly
    /// authorized single-plugin operation.
    pub outcome: InstallOutcome,
    /// One entry per workflow document the installed package (or one of its installed pack
    /// members) carried, in package order. Empty for every kind that contributes no documents, so
    /// an ordinary plugin install reports nothing here.
    ///
    /// A document outcome is independent of the installation outcome: a workflow that could not be
    /// imported never turns a successful installation into a failed one, and a successful
    /// installation never claims that every document was imported.
    pub workflows: Vec<MarketplaceWorkflowOutcome>,
}

/// Models the closed set of installation outcomes.
///
/// The outcome is a closed enum rather than a pair of booleans so a caller can never observe
/// contradictory success flags. Installation always succeeds and the package remains available.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "state",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "plugin.ts")]
pub enum InstallOutcome {
    /// The package was installed and is available.
    Installed,
    /// The pack orchestration outcome: applicable members were installed in declaration order
    /// through the ordinary single-plugin chain, already-installed members were skipped, and the
    /// first member failure stopped the run without rolling back what had landed. A partial
    /// outcome is still an `Ok` result — the caller needs to know which members are present to
    /// decide between retrying and giving up (extension-pack decision D6/D7).
    PackInstalled {
        /// Applicable members that were installed by this operation, in declaration order.
        members: Vec<String>,
        /// Applicable members that were already installed (any version) and therefore skipped;
        /// their existing versions were left untouched.
        skipped: Vec<String>,
        /// The first member that failed, when one did; members after it were not attempted.
        failed: Option<PackInstallFailure>,
    },
}

/// Requests updating one installed marketplace plugin to the version its source publishes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct UpdatePluginRequest {
    pub plugin_id: String,
    /// Declares that the user authorized the `init` command this update would run; every update
    /// re-runs it, because only the tool knows whether the new version needs a migration. See
    /// [`InstallPluginRequest::hook_execution_acknowledged`].
    #[serde(default)]
    pub hook_execution_acknowledged: bool,
}

/// Confirms the identifier updated after the new release is verified and stale versions removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct UpdatePluginResponse {
    pub plugin_id: String,
    /// One entry per workflow document the new version carried and this update considered, in
    /// package order. Paths that already reached a terminal source record report as skipped, so an
    /// upgrade never re-imports, renames, or overwrites a copy the user already has. Empty for
    /// every kind that contributes no workflow documents.
    pub workflows: Vec<MarketplaceWorkflowOutcome>,
}

/// Requests importing one local `.orax` release archive into the installed plugins tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct ImportPluginRequest {
    /// Absolute path to the local `.orax` archive.
    pub path: String,
    /// Declares that the user authorized the Hook lifecycle command this import would run; see
    /// [`InstallPluginRequest::hook_execution_acknowledged`].
    #[serde(default)]
    pub hook_execution_acknowledged: bool,
}

/// Confirms the identifier imported after the archive is verified and extracted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "plugin.ts")]
pub struct ImportPluginResponse {
    pub plugin_id: String,
    /// The typed installation outcome, identical in shape to a marketplace install.
    pub outcome: InstallOutcome,
    /// One entry per workflow document the package carried, in package order. Empty for every
    /// kind that contributes no workflow documents, so an ordinary plugin import reports nothing
    /// here rather than a caller having to know which kinds can carry workflows.
    pub workflows: Vec<ImportedWorkflowOutcome>,
}

/// Exports every TypeScript binding declared in this module into the target directory.
pub(crate) fn export(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    configuration::export(config)?;
    marketplace_sync::export(config)?;
    log_level::export(config)?;
    origin::export(config)?;
    InstalledPluginContribution::export(config)?;
    PluginInstallationValidity::export(config)?;
    PluginRuntimeStatus::export(config)?;
    PluginLogo::export(config)?;
    InstalledPlugin::export(config)?;
    PluginHostCompatibility::export(config)?;
    PluginUpdateStatus::export(config)?;
    AvailablePlugin::export(config)?;
    export_pack_status(config)?;
    export_pack_install(config)?;
    export_hook_lifecycle(config)?;
    ListAvailablePluginsRequest::export(config)?;
    ListAvailablePluginsResponse::export(config)?;
    SyncAvailablePluginsRequest::export(config)?;
    SyncAvailablePluginsResponse::export(config)?;
    MarketplaceSourceSyncFailure::export(config)?;
    ReadPluginReadmeRequest::export(config)?;
    ReadPluginReadmeResponse::export(config)?;
    MarketplaceArtifactRetrieval::export(config)?;
    MarketplaceS3CredentialsUpdate::export(config)?;
    MarketplaceArtifactRetrievalUpdate::export(config)?;
    MarketplaceSource::export(config)?;
    ListMarketplaceSourcesRequest::export(config)?;
    ListMarketplaceSourcesResponse::export(config)?;
    AddMarketplaceSourceRequest::export(config)?;
    AddMarketplaceSourceResponse::export(config)?;
    UpdateMarketplaceSourceRequest::export(config)?;
    UpdateMarketplaceSourceResponse::export(config)?;
    DeleteMarketplaceSourceRequest::export(config)?;
    DeleteMarketplaceSourceResponse::export(config)?;
    ListInstalledPluginsRequest::export(config)?;
    ListInstalledPluginsResponse::export(config)?;
    ScanPluginsRequest::export(config)?;
    ScanPluginsResponse::export(config)?;
    ActivatePluginRequest::export(config)?;
    ActivatePluginResponse::export(config)?;
    StopPluginRequest::export(config)?;
    StopPluginResponse::export(config)?;
    UninstallPluginRequest::export(config)?;
    PluginDataDisposition::export(config)?;
    UninstallPluginResponse::export(config)?;
    InstallPluginRequest::export(config)?;
    InstallOutcome::export(config)?;
    InstallPluginResponse::export(config)?;
    UpdatePluginRequest::export(config)?;
    UpdatePluginResponse::export(config)?;
    workflow_import::export(config)?;
    ImportPluginRequest::export(config)?;
    ImportPluginResponse::export(config)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        AddMarketplaceSourceRequest, AddMarketplaceSourceResponse, AvailablePlugin,
        DeleteMarketplaceSourceRequest, DeleteMarketplaceSourceResponse, ImportPluginRequest,
        ImportPluginResponse, ImportedWorkflowOutcome, InstallOutcome, InstallPluginRequest,
        InstallPluginResponse, InstalledPlugin, InstalledPluginContribution,
        ListAvailablePluginsRequest, ListAvailablePluginsResponse, ListInstalledPluginsRequest,
        ListInstalledPluginsResponse, ListMarketplaceSourcesRequest,
        ListMarketplaceSourcesResponse, MarketplaceArtifactRetrieval,
        MarketplaceArtifactRetrievalUpdate, MarketplaceS3CredentialsUpdate, MarketplaceSource,
        MarketplaceWorkflowOutcome, PluginConfigurationSummary, PluginInstallationValidity,
        PluginLogo, PluginRuntimeStatus, ReadPluginReadmeRequest, ReadPluginReadmeResponse,
        RetryWorkflowImportRequest, RetryWorkflowImportResponse, SyncAvailablePluginsRequest,
        SyncAvailablePluginsResponse, UpdateMarketplaceSourceRequest,
        UpdateMarketplaceSourceResponse, UpdatePluginRequest, UpdatePluginResponse,
    };
    use pretty_assertions::assert_eq;
    use serde_json::json;

    /// Verifies the installed-plugin response preserves the package manifest field mapping.
    #[test]
    fn serializes_installed_plugin_contract() {
        let plugin = InstalledPlugin {
            id: "official/ora.claude-code".to_string(),
            namespace: "official".to_string(),
            name: "ora.claude-code".to_string(),
            display_name: "Claude Code".to_string(),
            version: "0.1.0".to_string(),
            description: "Claude Code agent".to_string(),
            homepage: Some("https://example.com/claude-code".to_string()),
            license: Some("Apache-2.0".to_string()),
            origin: super::PluginOrigin::Official,
            contribution: InstalledPluginContribution::Agent {
                agent_display_name: "Claude Code".to_string(),
            },
            logo: Some(PluginLogo::Themed {
                light: "ora-plugin://localhost/logo/official/ora.claude-code/light.svg".to_string(),
                dark: "ora-plugin://localhost/logo/official/ora.claude-code/dark.png".to_string(),
            }),
            installation_validity: PluginInstallationValidity::Valid,
            configuration: PluginConfigurationSummary::NotDeclared,
            runtime: PluginRuntimeStatus::Stopped,
        };

        assert_eq!(
            serde_json::to_value(ListInstalledPluginsRequest {}).unwrap(),
            json!({})
        );
        assert_eq!(
            serde_json::to_value(ListInstalledPluginsResponse {
                plugins: vec![plugin],
            })
            .unwrap(),
            json!({
                "plugins": [{
                    "id": "official/ora.claude-code",
                    "namespace": "official",
                    "name": "ora.claude-code",
                    "displayName": "Claude Code",
                    "version": "0.1.0",
                    "description": "Claude Code agent",
                    "homepage": "https://example.com/claude-code",
                    "license": "Apache-2.0",
                    "origin": { "kind": "official" },
                    "kind": "agent",
                    "agentDisplayName": "Claude Code",
                    "logo": {
                        "variant": "themed",
                        "light": "ora-plugin://localhost/logo/official/ora.claude-code/light.svg",
                        "dark": "ora-plugin://localhost/logo/official/ora.claude-code/dark.png"
                    },
                    "installationValidity": { "validity": "valid" },
                    "configuration": { "state": "not_declared" },
                    "runtime": "stopped"
                }]
            })
        );
    }

    /// Verifies the two surface kinds flatten their entry metadata onto the wire object and
    /// round-trip, without exposing any host policy.
    #[test]
    fn serializes_surface_plugin_contracts() {
        let base = |name: &str, contribution: InstalledPluginContribution| InstalledPlugin {
            id: format!("official/{name}"),
            namespace: "official".to_string(),
            name: name.to_string(),
            display_name: name.to_string(),
            version: "0.1.0".to_string(),
            description: "Surface plugin".to_string(),
            homepage: None,
            license: None,
            origin: super::PluginOrigin::Official,
            contribution,
            logo: None,
            installation_validity: PluginInstallationValidity::Valid,
            configuration: PluginConfigurationSummary::NotDeclared,
            runtime: PluginRuntimeStatus::Stopped,
        };
        let webview = base(
            "acme.hub",
            InstalledPluginContribution::Webview {
                title: "Example Hub".to_string(),
                start_url: "https://www.example.com/".to_string(),
            },
        );
        let workbench = base(
            "acme.panel",
            InstalledPluginContribution::Workbench {
                title: "Example Panel".to_string(),
            },
        );

        let webview_value = serde_json::to_value(&webview).expect("webview plugin serializes");
        let workbench_value =
            serde_json::to_value(&workbench).expect("workbench plugin serializes");
        assert_eq!(
            (
                webview_value.get("kind"),
                webview_value.get("title"),
                webview_value.get("startUrl"),
                workbench_value.get("kind"),
                workbench_value.get("title"),
                workbench_value.get("startUrl"),
            ),
            (
                Some(&json!("webview")),
                Some(&json!("Example Hub")),
                Some(&json!("https://www.example.com/")),
                Some(&json!("workbench")),
                Some(&json!("Example Panel")),
                None,
            )
        );
        assert_eq!(
            (
                serde_json::from_value::<InstalledPlugin>(webview_value)
                    .expect("webview plugin round-trips"),
                serde_json::from_value::<InstalledPlugin>(workbench_value)
                    .expect("workbench plugin round-trips"),
            ),
            (webview, workbench)
        );
    }

    /// Verifies the static Skill contribution adds only its kind discriminator.
    #[test]
    fn serializes_skill_plugin_contract() {
        let plugin = InstalledPlugin {
            id: "official/ora.skill-pack".to_string(),
            namespace: "official".to_string(),
            name: "ora.skill-pack".to_string(),
            display_name: "ora.skill-pack".to_string(),
            version: "0.1.1".to_string(),
            description: "Skill plugin test".to_string(),
            homepage: None,
            license: None,
            origin: super::PluginOrigin::Official,
            contribution: InstalledPluginContribution::Skill,
            logo: None,
            installation_validity: PluginInstallationValidity::Valid,
            configuration: PluginConfigurationSummary::NotDeclared,
            runtime: PluginRuntimeStatus::Stopped,
        };

        let value = serde_json::to_value(&plugin).expect("Skill plugin serializes");
        assert_eq!(value.get("kind"), Some(&json!("skill")));
        assert_eq!(value.as_object().map(serde_json::Map::len), Some(14));
        assert_eq!(
            serde_json::from_value::<InstalledPlugin>(value).expect("Skill plugin round-trips"),
            plugin
        );
    }

    /// Verifies the configuration-only MCP contribution adds only its kind discriminator.
    #[test]
    fn serializes_mcp_plugin_contract() {
        let plugin = InstalledPlugin {
            id: "official/ora.tavily".to_string(),
            namespace: "official".to_string(),
            name: "ora.tavily".to_string(),
            display_name: "Tavily".to_string(),
            version: "0.1.0".to_string(),
            description: "MCP plugin test".to_string(),
            homepage: None,
            license: None,
            origin: super::PluginOrigin::Official,
            contribution: InstalledPluginContribution::Mcp,
            logo: None,
            installation_validity: PluginInstallationValidity::Valid,
            configuration: PluginConfigurationSummary::NotDeclared,
            runtime: PluginRuntimeStatus::Stopped,
        };

        let value = serde_json::to_value(&plugin).expect("MCP plugin serializes");
        assert_eq!(value.get("kind"), Some(&json!("mcp")));
        assert_eq!(value.as_object().map(serde_json::Map::len), Some(14));
        assert_eq!(
            serde_json::from_value::<InstalledPlugin>(value).expect("MCP plugin round-trips"),
            plugin
        );
    }

    /// Verifies an empty startup snapshot has a stable collection shape.
    #[test]
    fn serializes_empty_installed_plugin_response() {
        assert_eq!(
            serde_json::to_value(ListInstalledPluginsResponse {
                plugins: Vec::new(),
            })
            .unwrap(),
            json!({ "plugins": [] })
        );
    }

    /// Verifies the marketplace registry response carries the lightweight index metadata.
    #[test]
    fn serializes_available_plugin_response() {
        assert_eq!(
            serde_json::to_value(ListAvailablePluginsRequest {}).unwrap(),
            json!({})
        );
        assert_eq!(
            serde_json::to_value(ListAvailablePluginsResponse {
                updated_at: 1_776_244_428,
                plugins: vec![AvailablePlugin {
                    update_status: super::PluginUpdateStatus::NotInstalled,
                    id: "official/weather".to_string(),
                    name: "weather".to_string(),
                    title: "Weather".to_string(),
                    kind: "agent".to_string(),
                    namespace: "official".to_string(),
                    source_url: "https://github.com/ora-space/marketplace".to_string(),
                    origin: super::PluginOrigin::Official,
                    version: "1.2.0".to_string(),
                    description: "Weather plugin".to_string(),
                    logo: None,
                    pack_members: None,
                    compatibility: super::PluginHostCompatibility::Compatible,
                }],
                failed_sources: vec![super::MarketplaceSourceSyncFailure {
                    url: "https://github.com/acme/plugins".to_string(),
                    message: "git fetch failed".to_string(),
                }],
            })
            .unwrap(),
            json!({
                "updatedAt": 1_776_244_428,
                "plugins": [{
                    "updateStatus": "not_installed",
                    "id": "official/weather",
                    "name": "weather",
                    "title": "Weather",
                    "kind": "agent",
                    "namespace": "official",
                    "sourceUrl": "https://github.com/ora-space/marketplace",
                    "origin": { "kind": "official" },
                    "version": "1.2.0",
                    "description": "Weather plugin",
                    "logo": null,
                    "packMembers": null,
                    "compatibility": "compatible"
                }],
                "failedSources": [{
                    "url": "https://github.com/acme/plugins",
                    "message": "git fetch failed"
                }]
            })
        );
    }

    /// Verifies the marketplace sync response mirrors the rebuilt registry index wire shape.
    #[test]
    fn serializes_sync_available_plugin_response() {
        assert_eq!(
            serde_json::to_value(SyncAvailablePluginsRequest {}).unwrap(),
            json!({})
        );
        assert_eq!(
            serde_json::to_value(SyncAvailablePluginsResponse {
                updated_at: 1_776_244_428,
                plugins: Vec::new(),
                failed_sources: vec![super::MarketplaceSourceSyncFailure {
                    url: "https://github.com/acme/plugins".to_string(),
                    message: "git fetch failed".to_string(),
                }],
            })
            .unwrap(),
            json!({
                "updatedAt": 1_776_244_428,
                "plugins": [],
                "failedSources": [{
                    "url": "https://github.com/acme/plugins",
                    "message": "git fetch failed"
                }]
            })
        );
    }

    // TEMP-ANCHOR-MARKER
    /// Verifies the README read request/response wire shapes for the marketplace detail page.
    #[test]
    fn serializes_read_plugin_readme_contracts() {
        assert_eq!(
            serde_json::to_value(ReadPluginReadmeRequest {
                plugin_id: "official/weather".to_string(),
            })
            .unwrap(),
            json!({ "pluginId": "official/weather" })
        );
        assert_eq!(
            serde_json::to_value(ReadPluginReadmeResponse {
                readme: Some("# Weather\n\nLive forecasts.".to_string()),
            })
            .unwrap(),
            json!({ "readme": "# Weather\n\nLive forecasts." })
        );
        assert_eq!(
            serde_json::to_value(ReadPluginReadmeResponse { readme: None }).unwrap(),
            json!({ "readme": null })
        );
    }
    /// Verifies marketplace source request/response wire shapes.
    #[test]
    fn serializes_marketplace_source_contracts() {
        let source = || MarketplaceSource {
            url: "https://github.com/example/marketplace".to_string(),
            branch: "main".to_string(),
            use_proxy: false,
            enabled: true,
            artifact_retrieval: MarketplaceArtifactRetrieval::DirectHttps,
        };
        assert_eq!(
            serde_json::to_value(ListMarketplaceSourcesRequest {}).unwrap(),
            json!({})
        );
        assert_eq!(
            serde_json::to_value(ListMarketplaceSourcesResponse {
                sources: vec![source()],
            })
            .unwrap(),
            json!({
                "sources": [{
                    "url": "https://github.com/example/marketplace",
                    "branch": "main",
                    "useProxy": false,
                    "enabled": true,
                    "artifactRetrieval": { "type": "direct_https" }
                }]
            })
        );
        assert_eq!(
            serde_json::to_value(AddMarketplaceSourceRequest {
                url: "https://github.com/example/marketplace".to_string(),
                branch: "main".to_string(),
                use_proxy: false,
            })
            .unwrap(),
            json!({
                "url": "https://github.com/example/marketplace",
                "branch": "main",
                "useProxy": false
            })
        );
        assert_eq!(
            serde_json::to_value(AddMarketplaceSourceResponse {
                sources: vec![source()],
            })
            .unwrap(),
            json!({
                "sources": [{
                    "url": "https://github.com/example/marketplace",
                    "branch": "main",
                    "useProxy": false,
                    "enabled": true,
                    "artifactRetrieval": { "type": "direct_https" }
                }]
            })
        );
        assert_eq!(
            serde_json::to_value(UpdateMarketplaceSourceRequest {
                url: "https://github.com/example/marketplace".to_string(),
                new_url: "https://github.com/example/marketplace.git".to_string(),
                branch: "release".to_string(),
                use_proxy: true,
                enabled: false,
                artifact_retrieval: MarketplaceArtifactRetrievalUpdate::S3SigV4 {
                    endpoint: "https://s3.example.com".to_string(),
                    bucket: "plugins".to_string(),
                    region: "region-1".to_string(),
                    credentials: MarketplaceS3CredentialsUpdate::Replace {
                        access_key_id: "access".to_string(),
                        secret_access_key: "secret".to_string(),
                    },
                },
            })
            .unwrap(),
            json!({
                "url": "https://github.com/example/marketplace",
                "newUrl": "https://github.com/example/marketplace.git",
                "branch": "release",
                "useProxy": true,
                "enabled": false,
                "artifactRetrieval": {
                    "type": "s3_sigv4",
                    "endpoint": "https://s3.example.com",
                    "bucket": "plugins",
                    "region": "region-1",
                    "credentials": {
                        "action": "replace",
                        "accessKeyId": "access",
                        "secretAccessKey": "secret"
                    }
                }
            })
        );
        assert_eq!(
            serde_json::to_value(UpdateMarketplaceSourceResponse {
                sources: Vec::new(),
            })
            .unwrap(),
            json!({ "sources": [] })
        );
        let request = UpdateMarketplaceSourceRequest {
            url: "https://github.com/example/marketplace".to_string(),
            new_url: "https://github.com/example/marketplace.git".to_string(),
            branch: "release".to_string(),
            use_proxy: true,
            enabled: false,
            artifact_retrieval: MarketplaceArtifactRetrievalUpdate::S3SigV4 {
                endpoint: "https://s3.example.com".to_string(),
                bucket: "plugins".to_string(),
                region: "region-1".to_string(),
                credentials: MarketplaceS3CredentialsUpdate::Replace {
                    access_key_id: "debug-access-key".to_string(),
                    secret_access_key: "debug-secret-key".to_string(),
                },
            },
        };
        let rendered = format!("{request:?}");
        assert!(!rendered.contains("debug-access-key"));
        assert!(!rendered.contains("debug-secret-key"));
        assert_eq!(
            serde_json::to_value(DeleteMarketplaceSourceRequest {
                url: "https://github.com/example/marketplace".to_string(),
            })
            .unwrap(),
            json!({ "url": "https://github.com/example/marketplace" })
        );
        assert_eq!(
            serde_json::to_value(DeleteMarketplaceSourceResponse {
                sources: Vec::new(),
            })
            .unwrap(),
            json!({ "sources": [] })
        );
    }

    /// Verifies the install request/response wire shape for a marketplace plugin.
    ///
    /// The response always carries the document outcomes: an ordinary package reports an empty
    /// list rather than omitting the field, so a caller never has to distinguish "no documents"
    /// from "this operation does not report documents".
    #[test]
    fn serializes_install_plugin_contract() {
        assert_eq!(
            serde_json::to_value(InstallPluginRequest {
                plugin_id: "official/weather".to_string(),
                hook_execution_acknowledged: false,
            })
            .unwrap(),
            json!({ "pluginId": "official/weather", "hookExecutionAcknowledged": false })
        );
        assert_eq!(
            serde_json::to_value(InstallPluginResponse {
                plugin_id: "official/weather".to_string(),
                outcome: InstallOutcome::Installed,
                workflows: Vec::new(),
            })
            .unwrap(),
            json!({
                "pluginId": "official/weather",
                "outcome": { "state": "installed" },
                "workflows": []
            })
        );
    }

    /// Verifies the update request/response wire shape for an installed marketplace plugin.
    #[test]
    fn serializes_update_plugin_contract() {
        assert_eq!(
            serde_json::to_value(UpdatePluginRequest {
                plugin_id: "official/weather".to_string(),
                hook_execution_acknowledged: false,
            })
            .unwrap(),
            json!({ "pluginId": "official/weather", "hookExecutionAcknowledged": false })
        );
        assert_eq!(
            serde_json::to_value(UpdatePluginResponse {
                plugin_id: "official/weather".to_string(),
                workflows: Vec::new(),
            })
            .unwrap(),
            json!({ "pluginId": "official/weather", "workflows": [] })
        );
    }

    /// Verifies the import request/response wire shape for a local `.orax` archive.
    ///
    /// A package of a kind that carries no workflow documents still reports the field as an empty
    /// list, so a caller never has to know which kinds can contribute workflows.
    #[test]
    fn serializes_import_plugin_contract() {
        assert_eq!(
            serde_json::to_value(ImportPluginRequest {
                path: "C:/downloads/weather.orax".to_string(),
                hook_execution_acknowledged: false,
            })
            .unwrap(),
            json!({ "path": "C:/downloads/weather.orax", "hookExecutionAcknowledged": false })
        );
        assert_eq!(
            serde_json::to_value(ImportPluginResponse {
                plugin_id: "official/weather".to_string(),
                outcome: InstallOutcome::Installed,
                workflows: Vec::new(),
            })
            .unwrap(),
            json!({
                "pluginId": "official/weather",
                "outcome": { "state": "installed" },
                "workflows": []
            })
        );
    }

    /// Verifies each per-document workflow outcome keeps its own shape and camelCase fields.
    #[test]
    fn serializes_imported_workflow_outcomes() {
        assert_eq!(
            serde_json::to_value(ImportedWorkflowOutcome::Imported {
                source_file: "assets/workflows/1.0.0.json".to_string(),
                workflow_id: "workflow-1".to_string(),
                name: "发布流程".to_string(),
                version: "1.0.0".to_string(),
            })
            .unwrap(),
            json!({
                "state": "imported",
                "sourceFile": "assets/workflows/1.0.0.json",
                "workflowId": "workflow-1",
                "name": "发布流程",
                "version": "1.0.0"
            })
        );
        assert_eq!(
            serde_json::to_value(ImportedWorkflowOutcome::Failed {
                source_file: "assets/workflows/2.0.0.json".to_string(),
                reason: "document is not valid JSON".to_string(),
            })
            .unwrap(),
            json!({
                "state": "failed",
                "sourceFile": "assets/workflows/2.0.0.json",
                "reason": "document is not valid JSON"
            })
        );
    }

    /// Verifies each marketplace document outcome keeps its own shape and names its member plugin.
    ///
    /// A pack install can carry documents from several members, so the member identifier is part
    /// of every arm rather than a field of the enclosing response.
    #[test]
    fn serializes_marketplace_workflow_outcomes() {
        assert_eq!(
            serde_json::to_value(MarketplaceWorkflowOutcome::Imported {
                plugin_id: "official/ora.cdase-workflow".to_string(),
                source_file: "assets/workflows/1.0.0.json".to_string(),
                workflow_id: "workflow-1".to_string(),
                name: "发布流程".to_string(),
                version: "1.0.0".to_string(),
            })
            .unwrap(),
            json!({
                "state": "imported",
                "pluginId": "official/ora.cdase-workflow",
                "sourceFile": "assets/workflows/1.0.0.json",
                "workflowId": "workflow-1",
                "name": "发布流程",
                "version": "1.0.0"
            })
        );
        assert_eq!(
            serde_json::to_value(MarketplaceWorkflowOutcome::SkippedProcessed {
                plugin_id: "official/ora.cdase-workflow".to_string(),
                source_file: "assets/workflows/1.0.0.json".to_string(),
            })
            .unwrap(),
            json!({
                "state": "skipped_processed",
                "pluginId": "official/ora.cdase-workflow",
                "sourceFile": "assets/workflows/1.0.0.json"
            })
        );
        assert_eq!(
            serde_json::to_value(MarketplaceWorkflowOutcome::SkippedDeletedCopy {
                plugin_id: "official/ora.cdase-workflow".to_string(),
                source_file: "assets/workflows/1.5.0.json".to_string(),
            })
            .unwrap(),
            json!({
                "state": "skipped_deleted_copy",
                "pluginId": "official/ora.cdase-workflow",
                "sourceFile": "assets/workflows/1.5.0.json"
            })
        );
        assert_eq!(
            serde_json::to_value(MarketplaceWorkflowOutcome::SkippedConflict {
                plugin_id: "official/ora.cdase-workflow".to_string(),
                source_file: "assets/workflows/2.0.0.json".to_string(),
                name: "发布流程".to_string(),
                known_conflict: true,
            })
            .unwrap(),
            json!({
                "state": "skipped_conflict",
                "pluginId": "official/ora.cdase-workflow",
                "sourceFile": "assets/workflows/2.0.0.json",
                "name": "发布流程",
                "knownConflict": true
            })
        );
        assert_eq!(
            serde_json::to_value(MarketplaceWorkflowOutcome::Failed {
                plugin_id: "official/ora.cdase-workflow".to_string(),
                source_file: "assets/workflows/3.0.0.json".to_string(),
                reason: "document declares no workflow name".to_string(),
            })
            .unwrap(),
            json!({
                "state": "failed",
                "pluginId": "official/ora.cdase-workflow",
                "sourceFile": "assets/workflows/3.0.0.json",
                "reason": "document declares no workflow name"
            })
        );
    }

    /// Verifies the explicit retry contract reports the same per-document vocabulary.
    #[test]
    fn serializes_retry_workflow_import_contract() {
        assert_eq!(
            serde_json::to_value(RetryWorkflowImportRequest {
                plugin_id: "official/ora.cdase-workflow".to_string(),
            })
            .unwrap(),
            json!({ "pluginId": "official/ora.cdase-workflow" })
        );
        assert_eq!(
            serde_json::to_value(RetryWorkflowImportResponse {
                plugin_id: "official/ora.cdase-workflow".to_string(),
                workflows: Vec::new(),
            })
            .unwrap(),
            json!({ "pluginId": "official/ora.cdase-workflow", "workflows": [] })
        );
    }

    /// Verifies lifecycle state is flattened into the installed-plugin wire object.
    #[test]
    fn serializes_running_plugin_lifecycle_state() {
        let plugin = InstalledPlugin {
            id: "official/ora.example".to_string(),
            namespace: "official".to_string(),
            name: "ora.example".to_string(),
            display_name: "Example".to_string(),
            version: "1.0.0".to_string(),
            description: "Example agent".to_string(),
            homepage: None,
            license: None,
            origin: super::PluginOrigin::Official,
            contribution: InstalledPluginContribution::Agent {
                agent_display_name: "Example".to_string(),
            },
            logo: None,
            installation_validity: PluginInstallationValidity::Valid,
            configuration: PluginConfigurationSummary::NotDeclared,
            runtime: PluginRuntimeStatus::Running,
        };

        assert_eq!(
            serde_json::to_value(plugin).expect("running plugin serializes"),
            json!({
                "id": "official/ora.example",
                "namespace": "official",
                "name": "ora.example",
                "displayName": "Example",
                "version": "1.0.0",
                "description": "Example agent",
                "homepage": null,
                "license": null,
                "origin": { "kind": "official" },
                "kind": "agent",
                "agentDisplayName": "Example",
                "logo": null,
                "installationValidity": { "validity": "valid" },
                "configuration": { "state": "not_declared" },
                "runtime": "running"
            }),
        );
    }

    /// Verifies failed runtime state carries its diagnostic reason beside the discriminator.
    #[test]
    fn serializes_failed_plugin_lifecycle_state() {
        let plugin = InstalledPlugin {
            id: "official/ora.example".to_string(),
            namespace: "official".to_string(),
            name: "ora.example".to_string(),
            display_name: "Example".to_string(),
            version: "1.0.0".to_string(),
            description: "Example agent".to_string(),
            homepage: None,
            license: None,
            origin: super::PluginOrigin::Official,
            contribution: InstalledPluginContribution::Agent {
                agent_display_name: "Example".to_string(),
            },
            logo: None,
            installation_validity: PluginInstallationValidity::Valid,
            configuration: PluginConfigurationSummary::NotDeclared,
            runtime: PluginRuntimeStatus::Failed {
                failure_reason: "process crashed".to_string(),
            },
        };

        assert_eq!(
            serde_json::to_value(plugin).expect("failed plugin serializes"),
            json!({
                "id": "official/ora.example",
                "namespace": "official",
                "name": "ora.example",
                "displayName": "Example",
                "version": "1.0.0",
                "description": "Example agent",
                "homepage": null,
                "license": null,
                "origin": { "kind": "official" },
                "kind": "agent",
                "agentDisplayName": "Example",
                "logo": null,
                "installationValidity": { "validity": "valid" },
                "configuration": { "state": "not_declared" },
                "runtime": "failed",
                "failureReason": "process crashed"
            }),
        );
    }
}
