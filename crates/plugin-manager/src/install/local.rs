//! Stages and commits local plugin releases under their verified package identity.
use super::{
    CommittedPluginVersion, HostTarget, InstallError, InstalledPackage, Installer, installed_id,
    prepare_data_root, recovery,
};
use crate::discovery::installed_root;
use crate::limits::package_extract_limits;
use ora_domain::{PluginId, PluginNamespace};
use ora_plugin_manifest::{PluginKind, PluginManifest};
use ora_utils::archive::{ArchiveFormat, extract_archive};
use ora_utils::hash;
use ora_utils::http::HttpDownload;
use std::path::{Path, PathBuf};

/// Owns a validated local archive staging tree until the caller admits its identity.
pub struct PreparedLocalInstall {
    staging: tempfile::TempDir,
    manifest: PluginManifest,
    namespace: PluginNamespace,
    id: PluginId,
    reported_dir: PathBuf,
    destination: PathBuf,
    trusted_root: PathBuf,
    configured_root: PathBuf,
}

impl PreparedLocalInstall {
    /// The exact identifier verified from the staged archive.
    pub fn id(&self) -> &PluginId {
        &self.id
    }

    /// The validated version that the committed archive would contribute.
    pub fn version(&self) -> &semver::Version {
        self.manifest.version()
    }

    /// Commits the already validated tree after the caller has admitted its identity.
    pub fn commit(
        self,
    ) -> Result<(InstalledPackage, Option<CommittedPluginVersion>), InstallError> {
        let trusted_root = self.trusted_root.clone();
        let configured_root = self.configured_root.clone();
        self.commit_inner()
            .map_err(|error| error.with_configured_path(&trusted_root, &configured_root))
    }

    /// Performs the filesystem mutation with the staged manifest and no archive reread.
    fn commit_inner(
        self,
    ) -> Result<(InstalledPackage, Option<CommittedPluginVersion>), InstallError> {
        let Self {
            staging,
            manifest,
            namespace,
            id,
            reported_dir,
            destination,
            trusted_root,
            ..
        } = self;
        let data_dir = trusted_root.as_path();
        let receipt = CommittedPluginVersion::capture(
            data_dir,
            reported_dir.clone(),
            id.clone(),
            manifest.version().clone(),
        );
        if let Some(parent) = destination.parent() {
            ora_utils::path::create_directories_without_symlinks(parent).map_err(|source| {
                InstallError::Io {
                    path: parent.to_path_buf(),
                    source,
                }
            })?;
        }
        // The staged tree is fully materialized and validated, so one rename commits the package
        // atomically; the disposable staging root is cleaned up when it drops afterwards.
        let receipt = if recovery::reuse_target(&destination, data_dir, &namespace, &manifest)? {
            None
        } else {
            recovery::commit(
                staging.path(),
                &destination,
                data_dir,
                &namespace,
                &manifest,
            )?;
            Some(receipt)
        };
        Ok((
            InstalledPackage {
                package_dir: reported_dir,
                id,
            },
            receipt,
        ))
    }
}

impl<D> Installer<D>
where
    D: HttpDownload,
{
    /// Imports an already-downloaded release archive from `archive_path` into the installed tree.
    ///
    /// A locally imported package has no marketplace source, so there is no URL to derive an
    /// identity from and it is installed under the reserved `local` namespace.
    ///
    /// Unlike a marketplace install, the manifest lives inside the archive, so this extracts into
    /// a disposable staging directory first, reads and validates the in-archive `orax.toml`, and
    /// only then moves the verified tree into
    /// `<data-dir>/plugins/installed/local/<name>/<version>`. A `sha256` declared by the
    /// in-archive manifest is checked against the archive before anything is committed. A Hook
    /// archive must self-declare `[artifact]` and that target must match `host_target`; other
    /// kinds ignore the host. [`HostTarget::Unsupported`] refuses Hook imports and leaves
    /// universal packages installable.
    pub fn install_local(
        &self,
        archive_path: &Path,
        data_dir: &Path,
        host_target: HostTarget<'_>,
    ) -> Result<InstalledPackage, InstallError> {
        self.install_local_with_outcome(archive_path, data_dir, host_target)
            .map(|(package, _)| package)
    }

    /// Imports a local package and records a rollback receipt only for a newly committed version.
    pub fn install_local_with_outcome(
        &self,
        archive_path: &Path,
        data_dir: &Path,
        host_target: HostTarget<'_>,
    ) -> Result<(InstalledPackage, Option<CommittedPluginVersion>), InstallError> {
        self.prepare_local_install(archive_path, data_dir, host_target)?
            .commit()
    }

    /// Extracts and validates the exact archive before claiming its installed identity.
    pub fn prepare_local_install(
        &self,
        archive_path: &Path,
        data_dir: &Path,
        host_target: HostTarget<'_>,
    ) -> Result<PreparedLocalInstall, InstallError> {
        let trusted_root = prepare_data_root(data_dir)?;
        self.prepare_local_at(archive_path, data_dir, &trusted_root, host_target)
            .map_err(|error| error.with_configured_path(&trusted_root, data_dir))
    }

    /// Prepares a disposable staged tree, without mutating the installed package directory.
    fn prepare_local_at(
        &self,
        archive_path: &Path,
        data_dir: &Path,
        trusted_root: &Path,
        host_target: HostTarget<'_>,
    ) -> Result<PreparedLocalInstall, InstallError> {
        let plugins_dir = trusted_root.join("plugins");
        // Importing may target a profile that never synced the marketplace, so the plugins
        // root is created here; a missing `plugins/` directory would otherwise fail the
        // staging temp-dir reservation below with a confusing NotFound.
        std::fs::create_dir_all(&plugins_dir).map_err(|source| InstallError::Io {
            path: plugins_dir.clone(),
            source,
        })?;
        let staging = tempfile::tempdir_in(&plugins_dir).map_err(|source| InstallError::Io {
            path: plugins_dir.clone(),
            source,
        })?;
        extract_archive(
            ArchiveFormat::Zip,
            archive_path,
            staging.path(),
            &package_extract_limits(),
        )
        .map_err(|source| InstallError::Extract {
            path: staging.path().to_path_buf(),
            source,
        })?;

        let manifest_path = staging.path().join("orax.toml");
        if !manifest_path.is_file() {
            return Err(InstallError::MissingManifest);
        }
        let manifest_source =
            std::fs::read_to_string(&manifest_path).map_err(|source| InstallError::Io {
                path: manifest_path,
                source,
            })?;
        let manifest = PluginManifest::parse_installed(&manifest_source)?;

        // The digest is self-declared by the package, so verifying it here only catches a
        // corrupt or degraded archive during transit or storage; it provides no anti-tamper
        // guarantee, since the digest and the package ship together.
        if let Some(digest) = manifest.sha256() {
            let expected = digest.to_string();
            let actual = hash::sha256_file(archive_path).map_err(|source| InstallError::Io {
                path: archive_path.to_path_buf(),
                source,
            })?;
            if actual != expected {
                return Err(InstallError::ChecksumMismatch { expected, actual });
            }
        }

        let namespace = PluginNamespace::local();
        let name = manifest.name();
        let version = manifest.version().to_string();
        let relative_dir = PathBuf::from(namespace.as_str())
            .join(name.as_str())
            .join(&version);
        let reported_dir = installed_root(data_dir).join(&relative_dir);
        let configured_root = data_dir;
        let destination = installed_root(trusted_root).join(relative_dir);
        crate::validation::validate(staging.path(), &manifest, &namespace, /*logo*/ None)
            .map_err(InstallError::invalid_package)?;
        // Any package that self-declares a target must match the host it is imported onto, and an
        // unverifiable host fails closed rather than skipping the match. Requiring the declaration
        // stays Hook-only: a Hook is its native binary, while an Agent that resolves its CLI from
        // PATH is a legitimate universal package with no target to check.
        if let Some(artifact) = manifest.artifact() {
            let HostTarget::Triple(host_target) = host_target else {
                return Err(InstallError::UnsupportedHost);
            };
            if artifact.target() != host_target {
                return Err(InstallError::TargetMismatch {
                    release: host_target.to_string(),
                    artifact: artifact.target().to_string(),
                });
            }
        } else if matches!(manifest.kind(), PluginKind::Hook) {
            return Err(InstallError::MissingArtifactTarget);
        }
        let id = installed_id(&namespace, name.as_str());
        Ok(PreparedLocalInstall {
            staging,
            manifest,
            namespace,
            id,
            reported_dir,
            destination,
            trusted_root: trusted_root.to_path_buf(),
            configured_root: configured_root.to_path_buf(),
        })
    }
}
