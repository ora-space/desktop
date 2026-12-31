//! Directories that other users of this computer can neither read nor change.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use uuid::Uuid;

/// Locked for as long as the process that created the directory uses it.
const IN_USE_FILE: &str = "in-use";

/// A freshly created directory only the current user can enter, removed when dropped.
#[derive(Debug)]
pub(crate) struct PrivateDirectory {
    path: PathBuf,
    /// Tells other processes that the directory is in use. Released before the directory goes.
    in_use: Option<File>,
}

impl PrivateDirectory {
    /// Creates `<base>/<prefix><random>`. An existing directory is never adopted, so contents
    /// somebody else prepared cannot be picked up, and a place where another user could replace
    /// the new one is refused.
    pub(crate) fn create(base: &Path, prefix: &str) -> io::Result<Self> {
        let id = Uuid::new_v4().simple().to_string();
        let path = base.join(format!("{prefix}{}", &id[..16]));
        platform::create_private(&path)?;
        let mut directory = Self { path, in_use: None };
        if !is_exclusive(directory.path()) {
            return Err(io::Error::other("other users can change this directory"));
        }
        // The file gets its name only once it is locked, so nobody ever finds it unlocked while
        // the directory is in use.
        let unnamed = directory.path().join("starting");
        let in_use = File::create_new(&unnamed)?;
        in_use.try_lock()?;
        std::fs::rename(&unnamed, directory.path().join(IN_USE_FILE))?;
        directory.in_use = Some(in_use);
        Ok(directory)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for PrivateDirectory {
    /// Best effort: what stays behind holds no secret and is removed by a later start.
    fn drop(&mut self) {
        drop(self.in_use.take());
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Removes the directories with this prefix whose process ended without cleaning up. Best effort:
/// they only take space. Those of running processes and of other users stay. Blocking.
pub(crate) fn remove_leftovers(base: &Path, prefix: &str) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    for entry in entries.flatten() {
        let is_ours = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(prefix))
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && is_exclusive(&entry.path());
        if !is_ours {
            continue;
        }
        // A directory without the file is just being created by another process.
        let Ok(in_use) = File::open(entry.path().join(IN_USE_FILE)) else {
            continue;
        };
        if in_use.try_lock().is_ok() {
            drop(in_use);
            let _ = std::fs::remove_dir_all(entry.path());
        }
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

    use crate::windows_security::{OwnerOnly, is_owner_only, wide};

    /// Creates the directory with an access list for the user, the system and administrators.
    ///
    /// The list is set at creation and does not inherit, because a shared parent such as
    /// `C:\ProgramData` lets every user add files to the directories below it.
    pub(super) fn create_private(path: &Path) -> io::Result<()> {
        create_with(path, &OwnerOnly::new()?)
    }

    pub(super) fn create_with(path: &Path, security: &OwnerOnly) -> io::Result<()> {
        let path = wide(path.as_os_str());
        // SAFETY: `path` is NUL-terminated, and `security` keeps the descriptor its attributes
        // point to alive until after the call.
        if unsafe { CreateDirectoryW(path.as_ptr(), security.attributes()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Whether the directory belongs to the current user and still has an access list like the
    /// one set at creation, so one that another user made or opened up is told apart. Windows
    /// grants renaming a directory through that directory's own list, so its parents need no
    /// separate check.
    pub(crate) fn is_exclusive(directory: &Path) -> bool {
        directory.is_dir() && is_owner_only(directory.as_os_str())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use pretty_assertions::assert_eq;

    use super::{IN_USE_FILE, PrivateDirectory, is_exclusive, remove_leftovers};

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

        // Nothing is created where the result could be replaced.
        set_mode(base.path(), 0o777);
        assert!(PrivateDirectory::create(base.path(), "p-").is_err());
        assert_eq!(
            std::fs::read_dir(base.path()).expect("list base").count(),
            0
        );
    }

    /// What a crashed Ora left is removed; what a running one uses, what others could have
    /// changed, and what is not a directory of Ora stays.
    #[test]
    fn removes_only_what_a_crash_left() {
        let base = tempfile::tempdir().expect("temporary directory");
        let set_mode = |path: &std::path::Path, mode: u32| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
                .expect("change permissions");
        };
        set_mode(base.path(), 0o700);
        let left_behind = |name: &str| {
            let path = base.path().join(name);
            std::fs::create_dir(&path).expect("directory");
            set_mode(&path, 0o700);
            std::fs::write(path.join(IN_USE_FILE), b"").expect("file");
            path
        };
        let crashed = left_behind("p-crashed");
        std::fs::write(crashed.join("known_hosts"), b"key").expect("file");
        let open_to_others = left_behind("p-open");
        set_mode(&open_to_others, 0o770);
        let unrelated = left_behind("q-crashed");
        let starting = base.path().join("p-starting");
        std::fs::create_dir(&starting).expect("directory");
        set_mode(&starting, 0o700);
        let file = base.path().join("p-notes");
        std::fs::write(&file, b"").expect("file");
        let running = PrivateDirectory::create(base.path(), "p-").expect("create");

        remove_leftovers(base.path(), "p-");
        assert!(!crashed.exists());
        for kept in [&open_to_others, &unrelated, &starting, &file] {
            assert!(kept.exists(), "{}", kept.display());
        }
        assert!(running.path().join(IN_USE_FILE).exists());
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use pretty_assertions::assert_eq;

    use super::platform::{create_private, create_with};
    use super::{IN_USE_FILE, PrivateDirectory, is_exclusive, remove_leftovers};
    use crate::windows_security::OwnerOnly;

    /// What a crashed Ora left is removed. A directory with the same kind of name whose access
    /// list lets other users in is neither trusted nor removed, and one in use stays.
    #[test]
    fn removes_only_what_no_other_user_can_change() {
        let base = tempfile::tempdir().expect("temporary directory");
        let crashed = base.path().join("p-crashed");
        create_private(&crashed).expect("directory");
        let open_to_others = base.path().join("p-open");
        let everyone = OwnerOnly::open_to_everyone().expect("access list");
        create_with(&open_to_others, &everyone).expect("directory");
        for left_behind in [&crashed, &open_to_others] {
            std::fs::write(left_behind.join(IN_USE_FILE), b"").expect("file");
        }
        let running = PrivateDirectory::create(base.path(), "p-").expect("create");

        assert_eq!(
            [
                is_exclusive(&crashed),
                is_exclusive(&open_to_others),
                is_exclusive(running.path()),
            ],
            [true, false, true],
        );
        remove_leftovers(base.path(), "p-");
        assert_eq!([crashed.exists(), open_to_others.exists()], [false, true]);
        assert!(running.path().join(IN_USE_FILE).exists());
    }
}
