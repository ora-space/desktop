//! Keep background transfers and validation isolated from manual install and repair.
use super::{
    CommittedPluginVersion, InstallError, Installer, ResolvedReleaseSource, installed_id,
    installed_root, prepare_data_root,
};
use ora_domain::PluginNamespace;
use ora_plugin_manifest::PluginManifest;
use ora_utils::http::HttpDownload;
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The temporary profile owns the verified tree until a caller wins mutation admission.
pub struct PreparedRelease {
    _staging: tempfile::TempDir,
    staged: PathBuf,
    root: PathBuf,
    namespace: PluginNamespace,
    manifest: PluginManifest,
}

impl<D: HttpDownload> Installer<D> {
    /// Download into a private cache and use normal package validation without touching live versions.
    pub async fn stage_marketplace_release(
        &self,
        manifest: &PluginManifest,
        namespace: &PluginNamespace,
        source: ResolvedReleaseSource,
        data_dir: &Path,
    ) -> Result<PreparedRelease, InstallError> {
        let root = prepare_data_root(data_dir)?;
        let staging = tempfile::Builder::new()
            .prefix(".ora-release-")
            .tempdir_in(&root)
            .map_err(|source| InstallError::Io {
                path: root.clone(),
                source,
            })?;
        let staged = self
            .install_package(manifest, namespace, source, staging.path(), None)
            .await?
            .into_path();
        Ok(PreparedRelease {
            _staging: staging,
            staged,
            root,
            namespace: namespace.clone(),
            manifest: manifest.clone(),
        })
    }
}

impl PreparedRelease {
    /// Commit only into an absent identity. A damaged or unreadable tree is for explicit repair.
    pub fn commit_if_absent(self) -> Result<CommittedPluginVersion, InstallError> {
        let id = installed_id(&self.namespace, self.manifest.name().as_str());
        let parent = installed_root(&self.root).join(id.namespace());
        let package = parent.join(id.name());
        let version = self.manifest.version().clone();
        let path = package.join(version.to_string());
        let receipt = CommittedPluginVersion::capture(&self.root, path.clone(), id, version);
        ora_utils::path::create_directories_without_symlinks(&parent)
            .and_then(|()| fs::create_dir(&package))
            .map_err(|source| InstallError::Io {
                path: package.clone(),
                source,
            })?;
        if let Err(source) = fs::rename(&self.staged, &path) {
            let _ = fs::remove_dir(&package);
            return Err(InstallError::Io { path, source });
        }
        Ok(receipt)
    }
}
