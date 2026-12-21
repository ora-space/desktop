//! Owns `plugins/cache/`, which holds downloaded release archives and nothing durable.
//!
//! A `.orax` file below the cache is a transfer artifact: it exists only between a verified
//! download and the commit or failure of the install that requested it. The one durable resident
//! of this directory is the derived marketplace index (`registry_index.json`), which the registry
//! crate rewrites atomically and every marketplace listing read depends on. Every rule here
//! therefore matches release archives by extension and never deletes anything else.
//!
//! Each archive is addressed as `<cache>/<namespace>/<name>-<version>.orax`. The namespace is a
//! directory level, not a filename prefix, because both a namespace and a plugin name may contain
//! hyphens: `foo` + `bar-baz` and `foo-bar` + `baz` would otherwise share one cache path and two
//! concurrent installs from different sources could unpack each other's bytes.

use super::InstallError;
use ora_domain::PluginNamespace;
use ora_logging::ora_warn;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

// Sweep only while the profile has no transfers in flight. Even an empty namespace
// directory may be needed by a downloader that has yet to open its temporary file.
static ACTIVE_INSTALLS: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());

pub(super) struct CacheGuard {
    data_dir: PathBuf,
    archive_path: PathBuf,
}

impl CacheGuard {
    /// Reserves the cache for a transfer, sweeping stale archives before the first one starts.
    pub(super) fn begin(data_dir: &Path, archive_path: PathBuf) -> Result<Self, InstallError> {
        let mut active = ACTIVE_INSTALLS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !active.contains_key(data_dir) {
            sweep_leftovers(data_dir)?;
        }
        *active.entry(data_dir.to_path_buf()).or_default() += 1;
        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            archive_path,
        })
    }
}

impl Drop for CacheGuard {
    fn drop(&mut self) {
        let mut active = ACTIVE_INSTALLS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        remove_archive_file(&self.archive_path);
        if let Some(count) = active.get_mut(&self.data_dir) {
            *count -= 1;
            if *count == 0 {
                active.remove(&self.data_dir);
                if let Err(error) = sweep_leftovers(&self.data_dir) {
                    ora_warn!(%error, "failed to sweep idle plugin cache");
                }
            }
        }
    }
}

/// Sub-directory of a plugin data directory that holds downloaded release archives.
const CACHE_ROOT: &str = "cache";
/// Extension of a downloaded release archive, which is the only file kind the cache owns.
const RELEASE_EXTENSION: &str = "orax";

/// Returns `<data-dir>/plugins/cache`, the directory every transfer artifact lands in.
fn cache_root(data_dir: &Path) -> PathBuf {
    data_dir.join("plugins").join(CACHE_ROOT)
}

/// Returns whether `entry` is a downloaded release archive this module may delete.
///
/// The check is the extension plus a regular-file check, so an in-progress download staged as
/// `<destination>.tmp`, the durable `registry_index.json`, and a directory that merely happens to
/// end in `.orax` are all outside the cache's cleanup authority by construction.
fn is_release_archive(entry: &std::fs::DirEntry) -> bool {
    entry
        .path()
        .extension()
        .is_some_and(|extension| extension == RELEASE_EXTENSION)
        && entry.file_type().is_ok_and(|file_type| file_type.is_file())
}

/// Builds the cache path one release archive is downloaded into.
///
/// The namespace comes from the installing source rather than the package, so it is always a
/// validated single path segment and cannot escape the cache directory.
pub(super) fn release_archive_path(
    data_dir: &Path,
    namespace: &PluginNamespace,
    name: &str,
    version: &str,
) -> PathBuf {
    cache_root(data_dir)
        .join(namespace.as_str())
        .join(format!("{name}-{version}.{RELEASE_EXTENSION}"))
}

/// Deletes every leftover release archive before a new transfer starts.
///
/// The sweep is the crash-recovery half of the cache contract: a process that dies between its
/// download and its cleanup leaves an archive nothing will ever read, so an idle profile's cache
/// is swept before the next transfer begins. Both the namespace directories written by
/// the current layout and archives written directly into the cache root by the pre-namespace
/// layout are covered, so an upgraded installation cleans up its old residue instead of keeping it
/// forever. An archive that cannot be removed is reported and skipped: it is stale by definition,
/// and refusing an install over it would trade a hygiene failure for a usability failure.
fn sweep_leftovers(data_dir: &Path) -> Result<(), InstallError> {
    let cache_dir = cache_root(data_dir);
    let entries = match std::fs::read_dir(&cache_dir) {
        Ok(entries) => entries,
        // No cache directory means this profile has never downloaded a release.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(InstallError::Io {
                path: cache_dir,
                source,
            });
        }
    };
    for entry in entries {
        let entry = entry.map_err(|source| InstallError::Io {
            path: cache_dir.clone(),
            source,
        })?;
        let path = entry.path();
        if is_release_archive(&entry) {
            remove_archive_file(&path);
            continue;
        }
        if entry.file_type().is_ok_and(|file_type| file_type.is_dir()) {
            sweep_namespace_directory(&path);
        }
    }
    Ok(())
}

/// Deletes every release archive below one namespace directory, then the directory itself when it
/// is left empty, so a finished install leaves the cache holding only the derived index.
fn sweep_namespace_directory(namespace_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(namespace_dir) else {
        return;
    };
    for entry in entries.flatten() {
        if is_release_archive(&entry) {
            remove_archive_file(&entry.path());
        }
    }
    remove_empty_directory(namespace_dir);
}

/// Removes one plugin directory an install emptied, leaving it in place when anything remains.
///
/// Callers pass either a cache namespace directory produced by [`release_archive_path`] or the
/// installed `<namespace>/<name>` parent of a failed install, so the directory removed is never
/// the cache root that holds the durable marketplace index. A directory that still holds anything
/// is the normal case — another archive, installed versions, or a concurrent install
/// materializing one — so `remove_dir`'s refusal is the expected outcome and only an unexpected
/// failure is worth reporting.
pub(super) fn remove_empty_directory(directory: &Path) {
    match std::fs::remove_dir(directory) {
        Ok(()) => {}
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
            ) => {}
        Err(error) => ora_warn!(
            path = %directory.display(),
            %error,
            "failed to remove an empty plugin directory"
        ),
    }
}

/// Removes one downloaded archive file, reporting a failure without failing the install.
///
/// This leaves the containing directory alone. The bytes
/// have already served their purpose whether the install committed or failed, so an unremovable
/// file is a hygiene problem to surface in logs rather than a reason to tell a user whose package
/// is installed and working that the install failed.
fn remove_archive_file(archive_path: &Path) {
    match std::fs::remove_file(archive_path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => ora_warn!(
            path = %archive_path.display(),
            %error,
            "failed to remove a downloaded plugin release archive"
        ),
    }
}
