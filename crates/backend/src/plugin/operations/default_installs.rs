//! Automatic installs use the same mutation lock, installer and reconciliation as explicit installs.
use super::{BackendError, Plugins};
use crate::marketplace_sources::map_marketplace_source_error;
use crate::plugin::defaults::{Batch, Candidate};
use crate::plugin::marketplace::map_install_error;
use ora_domain::PluginId;
use ora_logging::ora_warn;
use ora_plugin_manager::InstallError;
use ora_utils::hash::sha256_hex;
use std::{fs, io, path::PathBuf, sync::Arc};

pub(super) struct Intent {
    marker: PathBuf,
    package: PathBuf,
    was_missing: bool,
}

impl Intent {
    /// Roll back only a new marker and only if the original package is demonstrably still present.
    pub(super) fn finish(self, success: bool) {
        let pending = self.marker.with_extension("pending");
        let outcome = if !success && (self.was_missing || self.package.is_dir()) {
            fs::remove_file(pending)
        } else {
            fs::rename(pending, self.marker)
        };
        if outcome.is_err() {
            ora_warn!("could not settle default install exclusion");
        }
    }
}

/// Keep all durable decisions outside package trees and avoid following profile-internal links.
fn remember(marker: &std::path::Path) -> io::Result<()> {
    let parent = marker.parent().ok_or(io::ErrorKind::InvalidInput)?;
    ora_utils::path::create_directories_without_symlinks(parent)?;
    fs::File::create_new(marker)?.sync_all()
}

/// Persist only known defects in the verified bytes. Environment failures can recover.
fn permanent(error: &InstallError) -> bool {
    use ora_plugin_manifest::ManifestError;
    use ora_utils::archive::ArchiveError;
    matches!(
        error,
        InstallError::MissingManifest
            | InstallError::InvalidPackage { .. }
            | InstallError::TargetMismatch { .. }
            | InstallError::MissingArtifactTarget
            | InstallError::InvalidManifest(
                ManifestError::InvalidField { .. } | ManifestError::InvalidToml { .. }
            )
            | InstallError::Extract {
                source: ArchiveError::FormatMismatch
                    | ArchiveError::Corrupt
                    | ArchiveError::Path(_)
                    | ArchiveError::PathCaseConflict
                    | ArchiveError::PathEncodingInvalid,
                ..
            }
    )
}

impl Plugins {
    /// A source's permanent namespace survives deletion. Never key by display name or version.
    fn exclusion(&self, id: &PluginId) -> io::Result<PathBuf> {
        // Resolve the user-selected root once. Reject links below the trusted boundary.
        let root =
            ora_utils::path::strip_verbatim_prefix(&fs::canonicalize(self.host.home_directory())?);
        let dir = root.join("plugins").join("default-install-exclusions");
        match ora_utils::path::check_directory_without_symlinks(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(dir.join(sha256_hex(id.canonical().as_bytes())))
    }

    /// Settle a previous interrupted uninstall only while holding this identity's mutation lock.
    fn excluded(&self, id: &PluginId) -> io::Result<bool> {
        let marker = self.exclusion(id)?;
        if marker.try_exists()? {
            return Ok(true);
        }
        let pending = marker.with_extension("pending");
        if !pending.try_exists()? {
            return Ok(false);
        }
        let package = ora_plugin_manager::installed_root(self.host.home_directory())
            .join(id.namespace())
            .join(id.name());
        if package.try_exists()? {
            fs::remove_file(pending)?;
            Ok(false)
        } else {
            fs::rename(pending, marker)?;
            Ok(true)
        }
    }

    /// Persist intent before retiring the package, including when the user deletes plugin data.
    pub(super) fn record_uninstall(&self, raw: &str) -> Result<Option<Intent>, BackendError> {
        let Ok(id) = PluginId::parse(raw) else {
            return Ok(None);
        };
        // An explicit uninstall of an already missing package is still a user decision.
        let package = ora_plugin_manager::installed_root(self.host.home_directory())
            .join(id.namespace())
            .join(id.name());
        let was_missing = matches!(package.try_exists(), Ok(false));
        let map = |error| BackendError::internal("could not remember plugin uninstall", error);
        let marker = self.exclusion(&id).map_err(map)?;
        if self.excluded(&id).map_err(map)? {
            return Ok(None);
        }
        remember(&marker.with_extension("pending")).map_err(map)?;
        Ok(Some(Intent {
            marker,
            package,
            was_missing,
        }))
    }

    /// Consume only the latest completed sync, including one that preceded worker startup.
    pub async fn run_default_installs(&self, installed: impl Fn(String) + Send + Sync) {
        let mut receiver = self.host.defaults.0.subscribe();
        loop {
            let batch = receiver.borrow_and_update().clone();
            for item in &batch.items {
                match self.install_default(&batch, item).await {
                    Ok(true) => installed(item.id.name().to_owned()),
                    Ok(false) => {}
                    Err(error) => {
                        ora_warn!(identifier=%item.id.name(),classification=?error.classification(),"default plugin install deferred")
                    }
                }
            }
            if receiver.changed().await.is_err() {
                return;
            }
        }
    }

    /// Only a proven absence may trigger unattended installation or repair.
    fn eligible(&self, batch: &Arc<Batch>, ids: [&PluginId; 2]) -> bool {
        if !Arc::ptr_eq(&self.host.defaults.0.borrow(), batch) {
            return false;
        }
        ids.into_iter().all(|id| {
            if !matches!(self.excluded(id), Ok(false))
                || self.host.lifecycle.installed_plugin(id).is_some()
            {
                return false;
            }
            let root = ora_plugin_manager::installed_root(self.host.home_directory())
                .join(id.namespace())
                .join(id.name());
            if fs::symlink_metadata(root).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
                return true;
            }
            ora_warn!(identifier=%id.name(),"existing plugin tree requires explicit review");
            false
        })
    }

    /// Resolve only the selected source. Do not reserve either identity while transferring bytes.
    pub(super) async fn install_default(
        &self,
        batch: &Arc<Batch>,
        item: &Candidate,
    ) -> Result<bool, BackendError> {
        let plugin_id = item.id.canonical();
        let local = PluginId::new(ora_domain::PluginNamespace::local(), item.id.name())
            .map_err(|e| BackendError::internal("invalid local plugin id", e))?;
        let claim = || self.begin_mutation(vec![plugin_id.clone(), local.canonical()]);
        let eligible = || self.eligible(batch, [&item.id, &local]);
        {
            let _admission = claim()?;
            if !eligible() {
                return Ok(false);
            }
        }
        let Some(config) = self
            .host
            .enabled_marketplace_sources()?
            .into_iter()
            .find(|c| c.source().url == item.url && c.source().branch == item.branch)
        else {
            return Ok(false);
        };
        let Some(source) = self
            .host
            .marketplace_sources
            .cached_registry_source(config.source())
            .map_err(map_marketplace_source_error)?
        else {
            return Ok(false);
        };
        if !item.matches(&source) {
            return Ok(false);
        }
        let release = self.host.select_marketplace_release(&item.manifest)?;
        let rejection = self
            .exclusion(&item.id)
            .map_err(|e| BackendError::internal("could not check default installation state", e))?
            .with_extension(sha256_hex(
                format!("{}:{:?}", item.manifest.version(), release.sha256()).as_bytes(),
            ));
        if !matches!(rejection.try_exists(), Ok(false)) {
            return Ok(false);
        }
        let namespace = source.namespace();
        let installer = self
            .host
            .marketplace_installer(
                config.source().use_proxy,
                config.s3_config().map_err(map_marketplace_source_error)?,
            )
            .await?;
        let root = self.host.home_directory();
        #[cfg(any(test, feature = "test-support"))]
        let prepared = if let Some(artifact) = self
            .host
            .local_marketplace_release_for_manifest(&item.manifest, namespace)?
        {
            let local = crate::plugin::marketplace::local_release_source(release, artifact);
            ora_plugin_manager::Installer::new(ora_utils::http::LocalFileDownloader)
                .stage_marketplace_release(&item.manifest, namespace, local, root)
                .await
        } else {
            installer
                .stage_marketplace_release(&item.manifest, namespace, release, root)
                .await
        };
        #[cfg(not(any(test, feature = "test-support")))]
        let prepared = installer
            .stage_marketplace_release(&item.manifest, namespace, release, root)
            .await;
        let prepared = prepared.map_err(|error| {
            if permanent(&error) && remember(&rejection).is_err() {
                ora_warn!("could not persist package rejection");
            }
            map_install_error("could not prepare default agent", error)
        })?;
        self.commit_default(batch, item, &source, prepared).await
    }

    /// The guarded commit is the only point at which a background download can affect installed state.
    pub(super) async fn commit_default(
        &self,
        batch: &Arc<Batch>,
        item: &Candidate,
        source: &ora_plugin_registry::RegistrySource,
        prepared: ora_plugin_manager::PreparedRelease,
    ) -> Result<bool, BackendError> {
        let plugin_id = item.id.canonical();
        let local = PluginId::new(ora_domain::PluginNamespace::local(), item.id.name())
            .map_err(|e| BackendError::internal("invalid local plugin id", e))?;
        let _mutation = self.begin_mutation(vec![plugin_id.clone(), local.canonical()])?;
        if !self.eligible(batch, [&item.id, &local]) || !item.matches(source) {
            return Ok(false);
        }
        let receipt = {
            let _commit = self
                .host
                .source_commit
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let current = self.host.defaults.0.borrow();
            if !Arc::ptr_eq(&current, batch) {
                return Ok(false);
            }
            prepared
                .commit_if_absent()
                .map_err(|e| map_install_error("could not commit default agent", e))?
        };
        let result = self.host.finalize_new_install(&plugin_id).await;
        self.host
            .finalize_or_retract(&plugin_id, Some(&receipt), result)
            .await?;
        self.agent_runtime.sync_plugin_agents();
        Ok(true)
    }
}

#[test]
fn default_installs_retry_extraction_io_and_unsupported_resolvers() {
    assert!(!permanent(&InstallError::Extract {
        path: PathBuf::from("package"),
        source: ora_utils::archive::ArchiveError::Io {
            message: "disk full".into()
        },
    }));
    assert!(!permanent(&InstallError::InvalidManifest(
        ora_plugin_manifest::ManifestError::UnsupportedResolver { found: 99 }
    )));
}
