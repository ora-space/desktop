//! The temporary file that becomes the changed file.

use crate::helper::error::io_failure;
use crate::helper::files::Opened;
use ora_remote_protocol::{OperationId, RemoteError};
use rustix::fs::{CWD, RenameFlags, XattrFlags, renameat_with};
use rustix::io::Errno;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, fchown};
use std::path::{Path, PathBuf};

/// Complete new content next to the file it belongs to. It is removed unless it was put in place.
pub struct StagedFile(PathBuf);

/// Name of the temporary file of one operation, so that what an interruption left behind can be
/// found again.
pub fn staged_path(directory: &Path, operation: &OperationId) -> PathBuf {
    directory.join(format!(".ora-remote-{operation}.tmp"))
}

impl StagedFile {
    /// Writes the content down to the disk. `original` is the file it will replace.
    pub fn create(
        directory: &Path,
        operation: &OperationId,
        content: &[u8],
        original: Option<&Opened>,
    ) -> Result<Self, RemoteError> {
        let path = staged_path(directory, operation);
        // Until the original's permissions are set, nobody else may read its content here.
        let mode = if original.is_some() { 0o600 } else { 0o666 };
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&path)
            .map_err(|error| io_failure(path.display(), &error))?;
        let staged = Self(path);
        file.write_all(content)
            .and_then(|()| match original {
                Some(original) => adopt_attributes(&file, original),
                None => Ok(()),
            })
            .and_then(|()| file.sync_all())
            .map_err(|error| io_failure(staged.0.display(), &error))?;
        Ok(staged)
    }

    /// Replaces an existing file.
    pub fn replace(&self, path: &Path) -> Result<(), RemoteError> {
        fs::rename(&self.0, path).map_err(|error| io_failure(path.display(), &error))?;
        sync_parent(path);
        Ok(())
    }

    /// Creates the file, failing when something exists at `path` by now.
    pub fn create_at(&self, path: &Path) -> io::Result<()> {
        match renameat_with(CWD, &self.0, CWD, path, RenameFlags::NOREPLACE) {
            Ok(()) => {}
            // Old kernels and some network file systems lack this flag. A hard link has the same
            // guarantee; the temporary name is removed with `self`.
            Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => fs::hard_link(&self.0, path)?,
            Err(error) => return Err(error.into()),
        }
        sync_parent(path);
        Ok(())
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        // After a rename the name is gone already, which is the normal case.
        let _ = fs::remove_file(&self.0);
    }
}

/// Makes the new name survive a power failure where the file system can do that. The content is
/// in place either way, so a failure changes nothing about the result.
fn sync_parent(path: &Path) {
    if let Some(parent) = path.parent() {
        let _ = File::open(parent).and_then(|directory| directory.sync_all());
    }
}

/// Gives the new file the owner, extended attributes and permissions of the one it replaces, as
/// far as the account may.
fn adopt_attributes(file: &File, original: &Opened) -> io::Result<()> {
    let metadata = &original.metadata;
    let (user, group) = (metadata.uid(), metadata.gid());
    let keeps_owner = fchown(file, Some(user), Some(group)).is_ok();
    let keeps_group = keeps_owner || fchown(file, None, Some(group)).is_ok();
    copy_extended_attributes(file, &original.real_path);
    let mut mode = metadata.permissions().mode() & 0o7777;
    if !keeps_owner {
        // Programs must not start running with this account's rights.
        mode &= !0o4000;
    }
    if !keeps_group {
        // The group is another one now, so it only gets what everybody has.
        mode = (mode & !0o2070) | ((mode & 0o007) << 3);
    }
    file.set_permissions(Permissions::from_mode(mode))
}

/// Copies what the file system and the account's rights allow, access control lists among them.
fn copy_extended_attributes(file: &File, original: &Path) {
    let mut names = vec![0; 64 * 1024];
    let mut value = vec![0; 64 * 1024];
    let Ok(length) = rustix::fs::listxattr(original, names.as_mut_slice()) else {
        return;
    };
    for name in names[..length].split_inclusive(|byte| *byte == 0) {
        let Ok(name) = std::ffi::CStr::from_bytes_with_nul(name) else {
            continue;
        };
        if let Ok(length) = rustix::fs::getxattr(original, name, value.as_mut_slice()) {
            let _ = rustix::fs::fsetxattr(file, name, &value[..length], XattrFlags::empty());
        }
    }
}
