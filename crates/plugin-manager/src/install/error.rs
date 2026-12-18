//! Installation error classification and diagnostic path presentation.

use std::path::{Path, PathBuf};
use thiserror::Error;

/// Reports why a plugin release could not be installed.
#[derive(Debug, Error)]
pub enum InstallError {
    /// The release package could not be fetched or verified.
    #[error("failed to download release package: {0}")]
    Download(#[source] Box<ora_utils::http::DownloadError>),
    /// The manifest does not declare a downloadable release package.
    #[error("plugin manifest declares no release package to download")]
    MissingRelease,
    /// The release package failed the safe-extraction step.
    #[error("failed to extract release package into {path}: {source}")]
    Extract {
        path: PathBuf,
        #[source]
        source: ora_utils::archive::ArchiveError,
    },
    /// The package does not contain an `orax.toml` manifest at its root.
    #[error("plugin package does not contain orax.toml at its root")]
    MissingManifest,
    /// The in-package `orax.toml` could not be parsed or validated.
    #[error("plugin package manifest is invalid: {0}")]
    InvalidManifest(#[from] ora_plugin_manifest::ManifestError),
    /// The extracted package is invalid at one manifest field: a host-side requirement for its
    /// kind, its identity relative to the marketplace listing, or its manifest source.
    #[error("plugin package is invalid at `{field_path}`: {message}")]
    InvalidPackage { field_path: String, message: String },
    /// The imported archive digest does not match the digest the in-archive manifest declares.
    #[error("imported archive digest {actual} does not match the declared sha256 {expected}")]
    ChecksumMismatch { expected: String, actual: String },
    /// A targeted archive self-declares a different target than the one the release selected.
    #[error(
        "installed artifact target {artifact} does not match the selected release target {release}"
    )]
    TargetMismatch { release: String, artifact: String },
    /// A targeted archive is missing the in-package `[artifact]` self-declaration required to
    /// prove host compatibility independently of marketplace metadata.
    #[error("targeted archive does not declare an [artifact] target")]
    MissingArtifactTarget,
    /// The release does not provide an artifact for the requested host target.
    #[error("release has no artifact for target {target}")]
    NoArtifactForTarget { target: String },
    /// The compiled host is not a supported plugin target, so a targeted release cannot be
    /// selected and a Hook archive cannot be matched against the machine it would run on.
    #[error("current host is not a supported plugin target")]
    UnsupportedHost,
    /// A plugin with the same namespace, name, and version is already installed.
    #[error(
        "a plugin with namespace `{namespace}` name `{name}` version `{version}` is already installed at {path}"
    )]
    AlreadyInstalled {
        path: PathBuf,
        namespace: String,
        name: String,
        version: String,
    },
    /// An existing package could not be classified because a filesystem read failed.
    #[error("installed package at {path} could not be read: {reason}")]
    InstalledPackageUnreadable { path: PathBuf, reason: String },
    /// A prerequisite directory could not be prepared.
    #[error("failed to prepare {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl From<ora_utils::http::DownloadError> for InstallError {
    fn from(source: ora_utils::http::DownloadError) -> Self {
        Self::Download(Box::new(source))
    }
}

impl InstallError {
    /// Reports paths using the caller's configured root, even when containment uses its target.
    pub(super) fn with_configured_path(mut self, trusted: &Path, configured: &Path) -> Self {
        match &mut self {
            Self::Extract { path, .. }
            | Self::AlreadyInstalled { path, .. }
            | Self::InstalledPackageUnreadable { path, .. }
            | Self::Io { path, .. } => {
                *path = configured_path(path, trusted, configured);
            }
            Self::Download(error) => {
                if let ora_utils::http::DownloadError::Io { path, .. } = error.as_mut() {
                    *path = configured_path(path, trusted, configured);
                }
            }
            _ => {}
        }
        self
    }

    pub(crate) fn invalid_package(source: crate::validation::ManifestValidationError) -> Self {
        Self::invalid_field(source.field_path(), source.to_string())
    }

    /// Builds a package-content failure the installer detects without the validation crate.
    ///
    /// A manifest source that cannot be read and an identity that contradicts the listing are the
    /// same kind of user-facing problem as a failed host-side check — "this package is wrong at
    /// field X" — so they carry that shape instead of growing one variant per detection site.
    pub(crate) fn invalid_field(field_path: impl Into<String>, message: impl Into<String>) -> Self {
        Self::InvalidPackage {
            field_path: field_path.into(),
            message: message.into(),
        }
    }
}

/// Maps a path below the trusted profile to the spelling supplied by the caller.
pub(super) fn configured_path(path: &Path, trusted: &Path, configured: &Path) -> PathBuf {
    path.strip_prefix(trusted)
        .map_or_else(|_| path.to_path_buf(), |relative| configured.join(relative))
}
