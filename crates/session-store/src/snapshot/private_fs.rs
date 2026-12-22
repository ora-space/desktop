//! Owner-private directory and file helpers for the Ora snapshot subtree.
//!
//! Every directory the snapshot cache creates is a real directory owned by the current user,
//! created with mode 0700 on Unix and a protected current-user-only DACL on Windows. Links and
//! reparse points (including NTFS junctions) are rejected instead of followed. Snapshot files
//! are explicitly reset to 0600 after `fs::copy` because copying preserves the source mode bits.

use std::fs;
use std::io;
use std::path::Path;

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

/// Creates `path` as an owner-private real directory, or verifies and tightens an existing one.
pub(crate) fn ensure_private_dir(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => {
            verify_owned_real_dir(path)?;
            enforce_dir_private(path)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match create_private_dir(path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            verify_owned_real_dir(path)?;
            enforce_dir_private(path)
        }
        Err(error) => Err(error),
    }
}

/// Creates the user cache ancestors if absent, then ensures the Ora snapshot root is private.
pub(crate) fn ensure_private_root(root: &Path) -> io::Result<()> {
    if let Some(parent) = root.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    ensure_private_dir(root)
}

/// Verifies `path` is a real directory owned by the current user, rejecting links and reparse
/// points without following them.
pub(crate) fn verify_owned_real_dir(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if is_link_or_reparse(&metadata) || !metadata.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "snapshot path is not a real directory",
        ));
    }
    if !is_owned_by_current_user(path, &metadata)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "snapshot path is owned by another user",
        ));
    }
    Ok(())
}

/// Reports whether `metadata` (from `symlink_metadata`) denotes a link or reparse point.
pub(crate) fn is_link_or_reparse(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT covers symlinks, mount points and NTFS junctions.
        metadata.file_attributes() & 0x0000_0400 != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        fs::DirBuilder::new().mode(0o700).create(path)?;
        // Mode bits can still be reduced by a restrictive umask; set the exact mode explicitly.
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
    }
    #[cfg(windows)]
    {
        fs::create_dir(path)?;
        super::windows_fs::restrict_to_current_user(
            path,
            super::windows_fs::AccessControlTarget::Directory,
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        fs::create_dir(path)
    }
}

/// Sets directory permissions to owner-only (0700 on Unix, current-user DACL on Windows).
pub(crate) fn enforce_dir_private(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
    }
    #[cfg(windows)]
    {
        super::windows_fs::restrict_to_current_user(
            path,
            super::windows_fs::AccessControlTarget::Directory,
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(())
    }
}

/// Resets a snapshot file's permissions to owner-only after a copy or SQLite sidecar creation.
pub(crate) fn enforce_file_private(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
    }
    #[cfg(windows)]
    {
        super::windows_fs::restrict_to_current_user(
            path,
            super::windows_fs::AccessControlTarget::File,
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(())
    }
}

/// Walks `root` without following links and enforces owner-only permissions on every real file
/// and directory inside it, including SQLite sidecars created in the snapshot directory.
pub(crate) fn enforce_tree_private(root: &Path) -> io::Result<()> {
    enforce_dir_private(root)?;
    enforce_entries_private(root)
}

fn enforce_entries_private(directory: &Path) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if is_link_or_reparse(&metadata) {
            // Never follow a link created inside the snapshot directory.
            continue;
        }
        if metadata.file_type().is_dir() {
            enforce_dir_private(&path)?;
            enforce_entries_private(&path)?;
        } else if metadata.file_type().is_file() {
            enforce_file_private(&path)?;
        }
    }
    Ok(())
}

/// Removes a snapshot directory tree; a missing directory is already gone and not an error.
pub(crate) fn remove_dir_all_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn is_owned_by_current_user(path: &Path, metadata: &fs::Metadata) -> io::Result<bool> {
    #[cfg(unix)]
    {
        let _ = path;
        // Effective uid is the identity the process runs as; the owner must match exactly.
        Ok(owner_matches(metadata.uid(), unsafe { libc::geteuid() }))
    }
    #[cfg(windows)]
    {
        let _ = metadata;
        super::windows_fs::is_owned_by_current_user(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, metadata);
        Ok(true)
    }
}

/// Pure owner comparison so wrong-owner rejection can be asserted without requiring a second
/// local user or elevation.
#[cfg(unix)]
fn owner_matches(actual_uid: u32, effective_uid: u32) -> bool {
    actual_uid == effective_uid
}

#[cfg(test)]
mod tests {
    use super::{ensure_private_dir, verify_owned_real_dir};
    use pretty_assertions::assert_eq;

    /// A created private directory is a real directory owned by the current user; a regular
    /// file placeholder is rejected.
    #[test]
    fn private_directories_are_real_and_owned_by_the_current_user() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("private");
        ensure_private_dir(&directory).unwrap();
        verify_owned_real_dir(&directory).unwrap();

        let file = root.path().join("placeholder");
        std::fs::write(&file, b"not a directory").unwrap();
        let error = verify_owned_real_dir(&file).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }

    /// On Unix the directory is created with exact 0700 permissions regardless of umask.
    #[cfg(unix)]
    #[test]
    fn unix_private_directory_is_0700() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("private");
        ensure_private_dir(&directory).unwrap();
        let mode = std::fs::symlink_metadata(&directory)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
    }

    /// An owner different from the effective user is rejected by the ownership predicate.
    #[cfg(unix)]
    #[test]
    fn rejects_a_different_owner() {
        assert!(super::owner_matches(1000, 1000));
        assert!(!super::owner_matches(1000, 1001));
    }

    /// A directory symlink is rejected without being traversed.
    #[test]
    fn symlinked_directory_placeholder_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = root.path().join("link");
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&target, &link).is_ok();
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_dir(&target, &link).is_ok();
        #[cfg(not(any(unix, windows)))]
        let created = false;
        if created {
            assert!(verify_owned_real_dir(&link).is_err());
        }
    }
}
