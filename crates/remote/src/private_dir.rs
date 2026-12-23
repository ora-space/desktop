//! Directories that other users of this computer can neither read nor change.

use std::io;
use std::path::{Path, PathBuf};

use uuid::Uuid;

/// A freshly created directory only the current user can enter, removed when dropped.
#[derive(Debug)]
pub(crate) struct PrivateDirectory(PathBuf);

impl PrivateDirectory {
    /// Creates `<base>/<prefix><random>`. An existing directory is never adopted, so contents
    /// somebody else prepared cannot be picked up.
    pub(crate) fn create(base: &Path, prefix: &str) -> io::Result<Self> {
        let id = Uuid::new_v4().simple().to_string();
        let path = base.join(format!("{prefix}{}", &id[..16]));
        platform::create_private(&path)?;
        Ok(Self(path))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for PrivateDirectory {
    /// Best effort: what stays behind holds no secret and is removed by a later start.
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) use platform::is_exclusive;

#[cfg(unix)]
mod platform {
    use std::io;
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
    use std::path::Path;

    /// Creates the directory with its final permissions, leaving no moment in which others enter.
    pub(super) fn create_private(path: &Path) -> io::Result<()> {
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }

    /// Whether no other user can replace anything on the way to `directory` or inside it.
    ///
    /// The directory itself must be closed to everyone else. Every parent must belong to the
    /// user or the system and be writable only by its owner, or be sticky like `/tmp`, where
    /// others may add entries but not rename existing ones.
    pub(crate) fn is_exclusive(directory: &Path) -> bool {
        // SAFETY: geteuid has no preconditions and cannot fail.
        let user = unsafe { libc::geteuid() };
        let Ok(directory) = directory.canonicalize() else {
            return false;
        };
        let Ok(own) = directory.metadata() else {
            return false;
        };
        if own.uid() != user || own.mode() & 0o077 != 0 {
            return false;
        }
        directory.ancestors().skip(1).all(|parent| {
            parent.metadata().is_ok_and(|metadata| {
                let sticky = metadata.mode() & 0o1000 != 0;
                (metadata.uid() == user || metadata.uid() == 0)
                    && (metadata.mode() & 0o022 == 0 || sticky)
            })
        })
    }
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::path::Path;

    use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;

    use crate::windows_security::{OwnerOnly, wide};

    /// Creates the directory with an access list for the user, the system and administrators.
    ///
    /// The list is set at creation and does not inherit, because a shared parent such as
    /// `C:\ProgramData` lets every user add files to the directories below it.
    pub(super) fn create_private(path: &Path) -> io::Result<()> {
        let security = OwnerOnly::new()?;
        let path = wide(path.as_os_str());
        // SAFETY: `path` is NUL-terminated, and `security` keeps the descriptor its attributes
        // point to alive until after the call.
        if unsafe { CreateDirectoryW(path.as_ptr(), security.attributes()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// The access list set at creation already keeps other users out; Windows grants renaming a
    /// directory through that directory's own list, so its parents need no separate check.
    pub(crate) fn is_exclusive(directory: &Path) -> bool {
        directory.is_dir()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use pretty_assertions::assert_eq;

    use super::{PrivateDirectory, is_exclusive};

    /// A directory another account could write to, or whose parent it could rename, is refused.
    #[test]
    fn detects_directories_others_can_change() {
        let base = tempfile::tempdir().expect("temporary directory");
        let set_mode = |path: &std::path::Path, mode: u32| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
                .expect("change permissions");
        };
        set_mode(base.path(), 0o755);
        let private = PrivateDirectory::create(base.path(), "p-").expect("create");
        assert_eq!(is_exclusive(private.path()), true);
        set_mode(private.path(), 0o770);
        assert_eq!(is_exclusive(private.path()), false);
        set_mode(private.path(), 0o700);
        set_mode(base.path(), 0o777);
        assert_eq!(is_exclusive(private.path()), false);
        set_mode(base.path(), 0o1777);
        assert_eq!(is_exclusive(private.path()), true);
        let path = private.path().to_owned();
        drop(private);
        assert_eq!(path.exists(), false);
    }
}
