//! Marketplace package transfer: release resolution, download, install, and update.
//!
//! Install and update share one release-resolution and installer-construction path so a source's
//! namespace, proxy policy, and object-store scoping can never diverge between the two operations.
//! Both expose an observed variant that forwards byte-level transfer progress to the host shell.

use super::operations::SuspendedAgents;
use super::{InstalledPackage, PluginApi, UpdatedPackage};
use crate::agent_runtime::AgentRuntimeManager;
use crate::error::{BackendError, ErrorClassification};
use ora_contracts::{
    EmptyErrorParams, InstallOutcome, InstallPluginRequest, PluginPackageInvalidParams,
    PublicError, StopPluginRequest, UpdatePluginRequest,
};
use ora_domain::{PluginId, PluginNamespace};
use ora_logging::ora_info;
use ora_plugin_manager::{
    HostTarget, InstallError, Installer, MANIFEST_FILE_NAME, UpdateError, select_release,
};
use ora_plugin_manifest::{ManifestError, PluginKind, PluginManifest};
use ora_plugin_registry::RegistryIndex;
use ora_utils::http::{
    DownloadError, HostProxy, HttpDownload, ProgressCallback, ReqwestDownloader, S3AwareDownloader,
    S3Config, redacted_for_log,
};
#[cfg(any(test, feature = "test-support"))]
use ora_utils::http::{DownloadSource, LocalFileDownloader};

/// Names the operation a marketplace download belongs to, so the shared log line says which one.
#[derive(Clone, Copy)]
enum ReleaseAction {
    Install,
    Update,
}

impl ReleaseAction {
    /// Returns the verb used in the log message.
    fn verb(self) -> &'static str {
        match self {
            Self::Install => "installing",
            Self::Update => "updating",
        }
    }
}

/// Records where a marketplace package is being fetched from.
///
/// A remote URL is logged without userinfo, query and fragment: the registry index is public, but
/// a source can still embed credentials or signatures there, and Ora logs are exported as-is.
fn log_release_download(
    plugin_id: &str,
    source: &ora_utils::http::DownloadSource,
    action: ReleaseAction,
) {
    let verb = action.verb();
    match source {
        ora_utils::http::DownloadSource::Url(url) => {
            ora_info!(plugin_id = %plugin_id, url = %redacted_for_log(url), "{verb} marketplace plugin");
        }
        ora_utils::http::DownloadSource::Local(path) => {
            ora_info!(plugin_id = %plugin_id, path = %path.display(), "{verb} marketplace plugin from local source");
        }
        ora_utils::http::DownloadSource::S3 { key } => {
            ora_info!(plugin_id = %plugin_id, key = %key, "{verb} marketplace plugin from object store");
        }
    }
}

impl PluginApi {
    /// Computes the complete admission set from the exact manifest that will be installed.
    pub(super) fn install_keys(
        &self,
        plugin_id: &str,
        release: &(PluginManifest, PluginNamespace, bool, Option<S3Config>),
    ) -> Result<Vec<String>, BackendError> {
        let (manifest, namespace, _, _) = release;
        let mut ids = vec![plugin_id.to_owned()];
        if let Some(pack) = manifest.pack() {
            for member in pack.members() {
                ids.push(
                    self.pack_member_id(namespace, member.identifier().as_str())?
                        .canonical(),
                );
            }
        }
        Ok(ids)
    }

    /// Installs the resolved release whose full mutation set the public operation owns.
    pub(super) async fn install_package(
        &self,
        request: InstallPluginRequest,
        release: (PluginManifest, PluginNamespace, bool, Option<S3Config>),
        progress: Option<ProgressCallback>,
    ) -> Result<InstalledPackage, BackendError> {
        let (manifest, namespace, use_proxy, s3_config) = release;
        // A pack is an orchestration entry: it resolves like any listing but expands into member
        // installs instead of a release download (extension-pack decision D5).
        if matches!(manifest.kind(), PluginKind::Pack) {
            #[cfg(test)]
            if self.has_local_pack_release(&manifest, &namespace)? {
                return self
                    .install_pack_from_local_releases(request, manifest, namespace, progress)
                    .await;
            }
            return self
                .install_pack(request, manifest, namespace, use_proxy, s3_config, progress)
                .await;
        }
        let release_source = self.select_marketplace_release(&manifest)?;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(artifact) =
            self.local_marketplace_release_for_manifest(&manifest, &namespace)?
        {
            let release_source = local_release_source(release_source, artifact);
            return self
                .install_resolved_package(
                    request,
                    manifest,
                    namespace,
                    release_source,
                    &Installer::new(LocalFileDownloader),
                    progress,
                )
                .await;
        }
        let installer = self.marketplace_installer(use_proxy, s3_config).await?;
        self.install_resolved_package(
            request,
            manifest,
            namespace,
            release_source,
            &installer,
            progress,
        )
        .await
    }

    /// Installs one already-resolved ordinary package through the shared production finalization.
    async fn install_resolved_package<D>(
        &self,
        request: InstallPluginRequest,
        manifest: PluginManifest,
        namespace: PluginNamespace,
        release_source: ora_plugin_manager::ResolvedReleaseSource,
        installer: &Installer<D>,
        progress: Option<ProgressCallback>,
    ) -> Result<InstalledPackage, BackendError>
    where
        D: HttpDownload,
    {
        log_release_download(
            &request.plugin_id,
            release_source.download(),
            ReleaseAction::Install,
        );
        let package = installer
            .install_package(
                &manifest,
                &namespace,
                release_source,
                &self.home_directory,
                progress,
            )
            .await
            .map_err(|error| map_install_error("failed to install plugin", error))?;
        let receipt = match &package {
            ora_plugin_manager::PackageInstallOutcome::Installed(receipt) => Some(receipt),
            ora_plugin_manager::PackageInstallOutcome::Reused(_) => None,
        };
        let result = async {
            let documents =
                self.contributed_workflow_documents(std::slice::from_ref(&request.plugin_id))?;
            self.finalize_new_install(&request.plugin_id).await?;
            Ok(documents)
        }
        .await;
        let workflow_documents = self
            .finalize_or_retract(&request.plugin_id, receipt, result)
            .await?;
        ora_info!(plugin_id = %request.plugin_id, "installed marketplace plugin");
        Ok(InstalledPackage {
            plugin_id: request.plugin_id,
            outcome: InstallOutcome::Installed,
            workflow_documents,
            skipped_member_workflow_documents: Vec::new(),
        })
    }

    /// Updates one installed marketplace plugin to the version its source publishes.
    ///
    /// The source resolution and proxy policy are identical to an install: the winning
    /// marketplace source decides whether the download goes through the configured proxy. The
    /// running process is stopped before its package is replaced, and the installed snapshot is
    /// rescanned afterwards so the new version becomes effective without a restart.
    pub(crate) async fn update(
        &self,
        request: UpdatePluginRequest,
        agent_runtime: &AgentRuntimeManager,
    ) -> Result<UpdatedPackage, BackendError> {
        self.update_package(request, /*progress*/ None, agent_runtime)
            .await
    }

    /// Updates a marketplace plugin and forwards network transfer progress to the host shell.
    pub(crate) async fn update_with_progress(
        &self,
        request: UpdatePluginRequest,
        progress: ProgressCallback,
        agent_runtime: &AgentRuntimeManager,
    ) -> Result<UpdatedPackage, BackendError> {
        self.update_package(request, Some(progress), agent_runtime)
            .await
    }

    /// Keeps release resolution, process stopping, and finalization identical for observed and
    /// unobserved updates.
    async fn update_package(
        &self,
        request: UpdatePluginRequest,
        progress: Option<ProgressCallback>,
        agent_runtime: &AgentRuntimeManager,
    ) -> Result<UpdatedPackage, BackendError> {
        let (manifest, namespace, use_proxy, s3_config) =
            self.resolve_marketplace_release(&request.plugin_id).await?;
        // A pack is never installed, so it has nothing to update; refreshing members means
        // installing the pack again (extension-pack decision D7).
        if matches!(manifest.kind(), PluginKind::Pack) {
            return Err(BackendError::new(
                ErrorClassification::InvalidRequest,
                PublicError::InvalidRequest(EmptyErrorParams {}),
                "a pack cannot be updated; install the pack again to refresh its members",
            ));
        }
        // Reject stale actions before either path retires agents or stops the plugin.
        ora_plugin_manager::check_update_version(&manifest, &namespace, &self.home_directory)
            .map_err(|error| self.map_update_error("failed to update plugin", error))?;
        let release_source = self.select_marketplace_release(&manifest)?;
        #[cfg(test)]
        if let Some(artifact) =
            self.local_marketplace_release_for_manifest(&manifest, &namespace)?
        {
            let release_source = local_release_source(release_source, artifact);
            let _suspended =
                SuspendedAgents::retire(agent_runtime, vec![request.plugin_id.clone()]).await?;
            return self
                .update_resolved_package(
                    request,
                    manifest,
                    namespace,
                    release_source,
                    &Installer::new(LocalFileDownloader),
                    progress,
                )
                .await;
        }
        let installer = self.marketplace_installer(use_proxy, s3_config).await?;
        let _suspended =
            SuspendedAgents::retire(agent_runtime, vec![request.plugin_id.clone()]).await?;
        self.update_resolved_package(
            request,
            manifest,
            namespace,
            release_source,
            &installer,
            progress,
        )
        .await
    }

    /// Updates one already-resolved ordinary package through the shared lifecycle finalization.
    async fn update_resolved_package<D>(
        &self,
        request: UpdatePluginRequest,
        manifest: PluginManifest,
        namespace: PluginNamespace,
        release_source: ora_plugin_manager::ResolvedReleaseSource,
        installer: &Installer<D>,
        progress: Option<ProgressCallback>,
    ) -> Result<UpdatedPackage, BackendError>
    where
        D: HttpDownload,
    {
        log_release_download(
            &request.plugin_id,
            release_source.download(),
            ReleaseAction::Update,
        );
        // The package directory is replaced while the plugin may be running, so the process is
        // stopped first; stopping a webview/skill/MCP/hook package is a no-op.
        self.lifecycle
            .stop_plugin(StopPluginRequest {
                plugin_id: request.plugin_id.clone(),
            })
            .await
            .map_err(BackendError::from)?;
        match progress {
            Some(progress) => {
                installer
                    .update_with_progress(
                        &manifest,
                        &namespace,
                        release_source,
                        &self.home_directory,
                        progress,
                    )
                    .await
            }
            None => {
                installer
                    .update(&manifest, &namespace, release_source, &self.home_directory)
                    .await
            }
        }
        .map_err(|error| self.map_update_error("failed to update plugin", error))?;
        let projection = self.sync_plugin_skills(&request.plugin_id);
        self.refresh_plugin_snapshot(&request.plugin_id).await;
        projection?;
        ora_info!(plugin_id = %request.plugin_id, "updated marketplace plugin");
        // The new version's documents are read after the snapshot refresh, so the upgrade imports
        // exactly what the version it just landed carries and nothing it removed.
        let workflow_documents =
            self.contributed_workflow_documents(std::slice::from_ref(&request.plugin_id))?;
        Ok(UpdatedPackage {
            plugin_id: request.plugin_id,
            workflow_documents,
        })
    }

    /// Resolves the release manifest for one marketplace identifier across the configured sources.
    ///
    /// The id names the namespace of the source that published it, so only that source can
    /// answer: the returned namespace and proxy policy always belong to the entry's own
    /// repository, and an install or update can never be redirected by reordering the source list
    /// or by another source publishing the same `identifier`.
    pub(super) async fn resolve_marketplace_release(
        &self,
        plugin_id: &str,
    ) -> Result<(PluginManifest, PluginNamespace, bool, Option<S3Config>), BackendError> {
        let registry_sources = self.prepared_registry_sources()?;
        // A malformed identifier can never name a registry entry, so it is reported the same way
        // as an unknown one instead of leaking the id grammar as a separate error class.
        let plugin_id = PluginId::parse(plugin_id).map_err(|_| {
            BackendError::new(
                ErrorClassification::NotFound,
                PublicError::PluginNotFound(EmptyErrorParams {}),
                "marketplace plugin id is not a valid `<namespace>/<name>`",
            )
        })?;
        for (source, use_proxy, s3_config) in &registry_sources {
            if let Some(manifest) =
                RegistryIndex::resolve_manifest(source, &plugin_id).map_err(|error| {
                    BackendError::internal("failed to resolve plugin release manifest", error)
                })?
            {
                return Ok((
                    manifest,
                    source.namespace().clone(),
                    *use_proxy,
                    s3_config.clone(),
                ));
            }
        }
        Err(BackendError::new(
            ErrorClassification::NotFound,
            PublicError::PluginNotFound(EmptyErrorParams {}),
            "marketplace plugin was not found in the registry",
        ))
    }

    /// Selects the downloadable release for `manifest` against the current host.
    ///
    /// Universal releases ignore the host. Targeted Hook releases require a supported triple and
    /// an exact artifact match so a wrong-architecture package is refused before download.
    pub(super) fn select_marketplace_release(
        &self,
        manifest: &PluginManifest,
    ) -> Result<ora_plugin_manager::ResolvedReleaseSource, BackendError> {
        let host_target = ora_plugin_registry::current_host_target();
        select_release(manifest, HostTarget::from_option(host_target.as_ref()))
            .map_err(|error| map_install_error("failed to select plugin release", error))
    }

    /// Returns whether a pack has any test-local member transfer overrides.
    #[cfg(test)]
    fn has_local_pack_release(
        &self,
        manifest: &PluginManifest,
        namespace: &PluginNamespace,
    ) -> Result<bool, BackendError> {
        let Some(pack) = manifest.pack() else {
            return Ok(false);
        };
        for member in pack.members() {
            let member_id = PluginId::new(namespace.clone(), member.identifier().as_str())
                .map_err(|error| BackendError::internal("invalid pack member id", error))?;
            if self.local_marketplace_release(&member_id).is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Resolves the test-local transfer override for an ordinary marketplace manifest.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn local_marketplace_release_for_manifest(
        &self,
        manifest: &PluginManifest,
        namespace: &PluginNamespace,
    ) -> Result<Option<std::path::PathBuf>, BackendError> {
        let plugin_id = PluginId::new(namespace.clone(), manifest.name().as_str())
            .map_err(|error| BackendError::internal("invalid marketplace plugin id", error))?;
        Ok(self.local_marketplace_release(&plugin_id))
    }

    /// Maps update failures, preserving host-incompatibility from the nested install path.
    fn map_update_error(&self, context: &'static str, error: UpdateError) -> BackendError {
        match error {
            UpdateError::Install(install_error) => map_install_error(context, install_error),
            error => BackendError::internal(context, error),
        }
    }

    /// Builds a source-scoped downloader that signs only the configured S3 endpoint and bucket.
    pub(super) async fn marketplace_installer(
        &self,
        use_proxy: bool,
        s3_config: Option<S3Config>,
    ) -> Result<Installer<S3AwareDownloader>, BackendError> {
        let download_proxy = if use_proxy {
            self.settings.network_proxy_policy().await?
        } else {
            HostProxy::direct()
        };
        Ok(Installer::new(S3AwareDownloader::new(
            ReqwestDownloader::for_host_proxy(download_proxy),
            s3_config,
        )))
    }
}

/// Maps one installer failure onto the public contract error the frontend can act on.
///
/// Host incompatibility and invalid package content are the two failure families a user can
/// respond to — pick another release, or fix and republish the package — so both are classified
/// explicitly. A package failure carries the field the installer refused, which is what turns a
/// defect from "quote this request ID" into a statement the user can act on. Transport failures,
/// host I/O problems, and installer defects have no field to name and stay `internal_error`.
///
/// The match is exhaustive so a new installer failure must be assigned a family here rather than
/// silently defaulting to `internal_error`.
pub(super) fn map_install_error(context: &'static str, error: InstallError) -> BackendError {
    let public_error = match &error {
        InstallError::NoArtifactForTarget { .. }
        | InstallError::MissingRelease
        | InstallError::UnsupportedHost
        | InstallError::TargetMismatch { .. }
        | InstallError::MissingArtifactTarget => {
            Some(PublicError::PluginHostIncompatible(EmptyErrorParams {}))
        }
        InstallError::MissingManifest => Some(package_invalid(
            MANIFEST_FILE_NAME.to_owned(),
            format!("the package does not contain {MANIFEST_FILE_NAME} at its root"),
        )),
        // A TOML syntax error concerns the document as a whole, so the manifest file is the field.
        InstallError::InvalidManifest(ManifestError::UnsupportedResolver { .. }) => {
            Some(PublicError::PluginResolverUnsupported(EmptyErrorParams {}))
        }
        InstallError::InstalledPackageUnreadable { .. } => {
            Some(PublicError::PluginPackageUnreadable(EmptyErrorParams {}))
        }
        InstallError::AlreadyInstalled { .. } => Some(PublicError::PluginVersionAlreadyInstalled(
            EmptyErrorParams {},
        )),
        InstallError::InvalidManifest(source) => Some(package_invalid(
            source
                .field_path()
                .unwrap_or_else(|| MANIFEST_FILE_NAME.to_owned()),
            match source {
                // The deserializer message is the reason; the wrapper sentence would only repeat
                // that the manifest is invalid.
                ManifestError::InvalidToml { source, .. } => source.message().to_owned(),
                ManifestError::UnsupportedResolver { .. } | ManifestError::InvalidField { .. } => {
                    source.to_string()
                }
            },
        )),
        InstallError::InvalidPackage {
            field_path,
            message,
        } => Some(package_invalid(field_path.clone(), message.clone())),
        // A declared digest the bytes do not match is a package-integrity failure: retrying may
        // recover a truncated transfer, but no local fix makes the archive match its declaration.
        InstallError::ChecksumMismatch { .. } => {
            Some(package_invalid("sha256".to_owned(), error.to_string()))
        }
        InstallError::Download(source) => match source.as_ref() {
            // The downloader verifies the digest while writing and removes its temporary file, so
            // a mismatch means the published bytes are not the bytes the listing describes.
            DownloadError::ChecksumMismatch { .. } => Some(package_invalid(
                "sha256".to_owned(),
                "the downloaded package does not match the sha256 its listing declares".to_owned(),
            )),
            DownloadError::Proxy(ora_utils::http::HostProxyError::Authentication) => {
                Some(PublicError::ProxyAuthenticationFailed(EmptyErrorParams {}))
            }
            DownloadError::Proxy(_)
            | DownloadError::Network { .. }
            | DownloadError::HttpStatus { .. }
            | DownloadError::Io { .. }
            | DownloadError::TooLarge { .. }
            | DownloadError::Timeout { .. }
            | DownloadError::Cancelled
            | DownloadError::InvalidSource(_) => None,
        },
        // A corrupt archive has no single field to blame, and the archive error family already
        // names what broke; the remaining failures are host-side, not package content.
        InstallError::Extract { .. } | InstallError::Io { .. } => None,
    };
    match public_error {
        Some(public_error) => BackendError::new(
            ErrorClassification::Unprocessable,
            public_error,
            format!("{error}"),
        ),
        None => BackendError::internal(context, error),
    }
}

/// Builds the `plugin_package_invalid` contract error for one refused package field.
fn package_invalid(field: String, message: String) -> PublicError {
    PublicError::PluginPackageInvalid(PluginPackageInvalidParams { field, message })
}

/// Replaces only the selected transfer locator while preserving digest and target verification.
#[cfg(any(test, feature = "test-support"))]
pub(super) fn local_release_source(
    source: ora_plugin_manager::ResolvedReleaseSource,
    artifact: std::path::PathBuf,
) -> ora_plugin_manager::ResolvedReleaseSource {
    let digest = *source.sha256();
    match source.target().cloned() {
        Some(target) => ora_plugin_manager::ResolvedReleaseSource::targeted(
            DownloadSource::Local(artifact),
            digest,
            target,
        ),
        None => ora_plugin_manager::ResolvedReleaseSource::universal(
            DownloadSource::Local(artifact),
            digest,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{ReleaseAction, log_release_download};
    use ora_logging::capture_trace_logging;
    use ora_utils::http::DownloadSource;
    use pretty_assertions::assert_eq;
    use url::Url;

    /// A package URL that embeds credentials, a signature and a fragment must reach the log only
    /// as scheme, host and path, for both operations that fetch a package.
    #[test]
    fn remote_package_urls_are_logged_without_userinfo_query_or_fragment() {
        let source = DownloadSource::Url(
            Url::parse(
                "https://alice:s3cret@registry.example.com/pkg/a.orax?X-Sig=abc123#frag-secret",
            )
            .expect("url"),
        );

        for action in [ReleaseAction::Install, ReleaseAction::Update] {
            let ((), logged) =
                capture_trace_logging(|| log_release_download("ora.demo", &source, action));

            assert_eq!(
                (
                    logged.contains("https://registry.example.com/pkg/a.orax"),
                    ["alice", "s3cret", "X-Sig", "abc123", "frag-secret"]
                        .into_iter()
                        .filter(|secret| logged.contains(secret))
                        .collect::<Vec<_>>(),
                ),
                (true, Vec::<&str>::new()),
                "{logged}"
            );
        }
    }
}
