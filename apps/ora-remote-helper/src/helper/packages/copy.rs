//! The files of one package on disk.

use ora_remote_protocol::{PackageFile, PackageManifest};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// Creates every file empty with its final permissions.
pub fn lay_out(directory: &Path, manifest: &PackageManifest) -> io::Result<()> {
    crate::helper::private_directory::create(directory)?;
    let parents: BTreeSet<_> = manifest
        .files()
        .iter()
        .filter_map(|file| file.path.parent())
        .collect();
    for parent in parents {
        crate::helper::private_directory::create(&parent.to_path(directory))?;
    }
    for file in manifest.files() {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(if file.executable { 0o700 } else { 0o600 })
            .open(file.path.to_path(directory))?;
    }
    Ok(())
}

/// Whether every file of the package is present and unmodified. Other files do not matter:
/// programs may have left caches. Nothing was forced to the disk when the copy was made, because
/// this check also finds what a power failure destroyed.
pub fn is_intact(directory: &Path, manifest: &PackageManifest) -> bool {
    let is_directory = fs::symlink_metadata(directory).is_ok_and(|metadata| metadata.is_dir());
    is_directory
        && manifest
            .files()
            .iter()
            .all(|file| is_unmodified(directory, file).unwrap_or(false))
}

fn is_unmodified(directory: &Path, file: &PackageFile) -> io::Result<bool> {
    let path = file.path.to_path(directory);
    let metadata = fs::symlink_metadata(&path)?;
    let executable = metadata.permissions().mode() & 0o100 != 0;
    Ok(metadata.is_file()
        && metadata.len() == file.size
        && executable == file.executable
        && ora_utils::hash::sha256_file(&path)? == file.sha256.as_str())
}
