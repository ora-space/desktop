//! Moves proven corrupt versions out of the installed tree only after the replacement is valid.

use super::{InstallError, package::read_installed_manifest};
use ora_domain::PluginNamespace;
use ora_logging::ora_warn;
use ora_plugin_manifest::{ManifestError, PluginManifest};
use ora_utils::path::{check_directory_without_symlinks, create_directories_without_symlinks};
use semver::Version;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Restores a valid target hidden by corrupt higher versions without downloading it again.
pub(super) fn reuse_target(
    path: &Path,
    data_dir: &Path,
    namespace: &PluginNamespace,
    manifest: &PluginManifest,
) -> Result<bool, InstallError> {
    match check_directory_without_symlinks(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(source) => return Err(read_error(path, source)),
    }
    if is_corrupt(
        path,
        namespace,
        manifest.name().as_str(),
        manifest.version(),
    )? {
        return Ok(false);
    }
    let (corrupt, target_exists, valid_higher) = inspect_versions(path, namespace, manifest)?;
    if corrupt.is_empty() || !target_exists || valid_higher {
        return Err(already_installed(path.to_path_buf(), namespace, manifest));
    }
    for slot in quarantine(data_dir, corrupt)? {
        remove_quarantined(&slot);
    }
    Ok(true)
}

/// Builds the duplicate-release error used by both the early check and commit.
fn already_installed(
    path: PathBuf,
    namespace: &PluginNamespace,
    manifest: &PluginManifest,
) -> InstallError {
    InstallError::AlreadyInstalled {
        path,
        namespace: namespace.as_str().to_owned(),
        name: manifest.name().to_string(),
        version: manifest.version().to_string(),
    }
}

/// Commits a checked package after isolating corrupt directories that would block installation.
pub(super) fn commit(
    staged: &Path,
    destination: &Path,
    data_dir: &Path,
    namespace: &PluginNamespace,
    manifest: &PluginManifest,
) -> Result<(), InstallError> {
    let (corrupt, target_exists, _) = inspect_versions(destination, namespace, manifest)?;
    if target_exists {
        return Err(already_installed(
            destination.to_path_buf(),
            namespace,
            manifest,
        ));
    }
    let quarantined = quarantine(data_dir, corrupt)?;
    fs::rename(staged, destination).map_err(|source| at_path(destination, source))?;
    for path in quarantined {
        remove_quarantined(&path);
    }
    Ok(())
}

/// Inspects the target and versions that could hide it, without modifying disk.
fn inspect_versions(
    destination: &Path,
    namespace: &PluginNamespace,
    manifest: &PluginManifest,
) -> Result<(Vec<PathBuf>, bool, bool), InstallError> {
    let parent = destination.parent().ok_or_else(|| InstallError::Io {
        path: destination.to_path_buf(),
        source: std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "version directory has no plugin root",
        ),
    })?;
    check_directory_without_symlinks(parent).map_err(|source| read_error(parent, source))?;
    let mut corrupt = Vec::new();
    let mut target_exists = false;
    let mut valid_higher = false;
    for entry in fs::read_dir(parent).map_err(|source| read_error(parent, source))? {
        let entry = entry.map_err(|source| read_error(parent, source))?;
        let Some(version) = entry
            .file_name()
            .to_str()
            .and_then(|name| Version::parse(name).ok())
        else {
            continue;
        };
        let path = entry.path();
        let target = path == destination;
        if !target && &version < manifest.version() {
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|source| read_error(&path, source))?;
        if !kind.is_dir() || kind.is_symlink() {
            if target {
                return Err(at_path(
                    &path,
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "installed version is a link or non-directory",
                    ),
                ));
            }
            continue;
        }
        check_directory_without_symlinks(&path).map_err(|source| read_error(&path, source))?;
        if is_corrupt(&path, namespace, manifest.name().as_str(), &version)? {
            corrupt.push(path);
        } else if target {
            target_exists = true;
        } else {
            valid_higher = true;
        }
    }

    Ok((corrupt, target_exists, valid_higher))
}

/// Atomically isolates each confirmed bad version and retains slots if a later move fails.
fn quarantine(data_dir: &Path, corrupt: Vec<PathBuf>) -> Result<Vec<PathBuf>, InstallError> {
    let mut quarantined = Vec::new();
    if !corrupt.is_empty() {
        let root = data_dir.join("plugins").join(".corrupt-staging");
        create_directories_without_symlinks(&root).map_err(|source| at_path(&root, source))?;
        for path in corrupt {
            let slot = tempfile::Builder::new()
                .prefix("version-")
                .tempdir_in(&root)
                .map_err(|source| at_path(&root, source))?;
            fs::rename(&path, slot.path().join("package"))
                .map_err(|source| at_path(&path, source))?;
            // A later move or commit can fail. In that case, the proven bad version stays out
            // of discovery, and the quarantine slot survives to be swept on the next startup.
            quarantined.push(slot.keep());
        }
    }
    Ok(quarantined)
}

/// Classifies installed manifests and Skill contributions, preserving uncertain evidence.
fn is_corrupt(
    path: &Path,
    namespace: &PluginNamespace,
    expected_name: &str,
    expected_version: &Version,
) -> Result<bool, InstallError> {
    let manifest = match read_installed_manifest(path) {
        Ok(manifest) => manifest,
        Err(error @ InstallError::InvalidManifest(ManifestError::UnsupportedResolver { .. })) => {
            return Err(error);
        }
        Err(
            InstallError::MissingManifest
            | InstallError::InvalidManifest(_)
            | InstallError::InvalidPackage { .. },
        ) => return Ok(true),
        Err(InstallError::Io { path, source }) => {
            return Err(InstallError::InstalledPackageUnreadable {
                path,
                reason: source.to_string(),
            });
        }
        Err(error) => return Err(error),
    };
    if manifest.name().as_str() != expected_name || manifest.version() != expected_version {
        return Ok(true);
    }
    match crate::validation::validate(path, &manifest, namespace, /*logo*/ None) {
        Ok(_) => Ok(false),
        Err(error) if error.access_error().is_some() => {
            Err(InstallError::InstalledPackageUnreadable {
                path: path.to_path_buf(),
                reason: error.to_string(),
            })
        }
        Err(_) => Ok(true),
    }
}

/// Sweeps only the private recovery slots created by commit after a previous failed attempt.
pub(crate) fn sweep(data_dir: &Path) {
    let root = data_dir.join("plugins").join(".corrupt-staging");
    match check_directory_without_symlinks(&root) {
        Ok(()) => {}
        Err(source) if source.kind() == io::ErrorKind::NotFound => return,
        Err(source) => {
            ora_warn!(path = %root.display(), %source, "could not inspect plugin quarantine");
            return;
        }
    }
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(source) => {
            ora_warn!(path = %root.display(), %source, "could not list plugin quarantine");
            return;
        }
    };
    for entry in entries {
        match entry {
            Ok(entry) if entry.file_name().to_string_lossy().starts_with("version-") => {
                let path = entry.path();
                if check_directory_without_symlinks(&path).is_ok() {
                    remove_quarantined(&path);
                }
            }
            Ok(_) => {}
            Err(source) => {
                ora_warn!(path = %root.display(), %source, "could not enumerate plugin quarantine")
            }
        }
    }
}

/// Tries to remove a quarantined version without changing installation success.
fn remove_quarantined(path: &Path) {
    if let Err(source) = fs::remove_dir_all(path) {
        ora_warn!(path = %path.display(), %source, "could not remove quarantined plugin version");
    }
}

/// Preserves the path at which recovery encountered an I/O error.
fn at_path(path: &Path, source: io::Error) -> InstallError {
    InstallError::Io {
        path: PathBuf::from(path),
        source,
    }
}

/// Records that the on-disk version could not be classified safely.
fn read_error(path: &Path, source: io::Error) -> InstallError {
    InstallError::InstalledPackageUnreadable {
        path: path.to_path_buf(),
        reason: source.to_string(),
    }
}
