use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use crate::path::strip_verbatim_prefix;

/// Reports why an in-process write lock for a destination path could not be acquired.
#[derive(Debug, Eq, PartialEq)]
pub enum PathWriteLockError {
    /// A concurrent write owns the destination, or its resolved location changed during acquisition.
    Busy { path: PathBuf },
    /// The supplied path does not identify a writable directory entry.
    MissingFileName { path: PathBuf },
    /// The parent directory or an existing destination could not be resolved.
    Unavailable {
        path: PathBuf,
        kind: io::ErrorKind,
        raw_os_error: Option<i32>,
    },
}

impl std::fmt::Display for PathWriteLockError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy { path } => write!(
                formatter,
                "another write is already in progress for {}",
                path.display()
            ),
            Self::MissingFileName { path } => {
                write!(
                    formatter,
                    "write destination has no file name: {}",
                    path.display()
                )
            }
            Self::Unavailable {
                path,
                kind,
                raw_os_error,
            } => {
                let source = raw_os_error
                    .map(io::Error::from_raw_os_error)
                    .unwrap_or_else(|| io::Error::from(*kind));
                write!(
                    formatter,
                    "cannot resolve write destination {}: {source}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for PathWriteLockError {}

/// Platform-normalized key identifying one target filesystem location inside this process.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct PathLockKey {
    #[cfg(windows)]
    normalized_wide: Vec<u16>,
    #[cfg(not(windows))]
    normalized_path: PathBuf,
}

impl PathLockKey {
    /// Resolves the destination's directory entry and any distinct canonical target.
    fn for_destination(path: &Path) -> Result<Vec<Self>, PathWriteLockError> {
        let file_name = path
            .file_name()
            .ok_or_else(|| PathWriteLockError::MissingFileName {
                path: path.to_path_buf(),
            })?;
        let unavailable = |source: io::Error| PathWriteLockError::Unavailable {
            path: path.to_path_buf(),
            kind: source.kind(),
            raw_os_error: source.raw_os_error(),
        };
        let parent = path
            .parent()
            .filter(|directory| !directory.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        // Let the filesystem interpret the parent, including `..` after a symlink.
        let entry = parent.canonicalize().map_err(unavailable)?.join(file_name);
        let entry_key = Self::from_resolved_path(&entry);
        match fs::symlink_metadata(&entry) {
            Ok(_) => {
                // A write may follow a link, while an atomic publish may replace the link itself.
                // Hold both locations. Canonicalization also rejects an existing dangling link.
                let target = entry.canonicalize().map_err(unavailable)?;
                let target_key = Self::from_resolved_path(&target);
                if entry_key == target_key {
                    Ok(vec![entry_key])
                } else {
                    Ok(vec![entry_key, target_key])
                }
            }
            Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(vec![entry_key]),
            Err(source) => Err(unavailable(source)),
        }
    }

    /// Normalizes an already-resolved path for comparison, including Windows case folding.
    fn from_resolved_path(path: &Path) -> Self {
        let plain = strip_verbatim_prefix(path);

        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;

            let mut normalized_wide = Vec::new();
            for decoded in char::decode_utf16(plain.as_os_str().encode_wide()) {
                match decoded {
                    Ok(character) => {
                        for lowered in character.to_lowercase() {
                            let mut buf = [0u16; 2];
                            normalized_wide.extend_from_slice(lowered.encode_utf16(&mut buf));
                        }
                    }
                    Err(unpaired) => normalized_wide.push(unpaired.unpaired_surrogate()),
                }
            }
            Self { normalized_wide }
        }

        #[cfg(not(windows))]
        {
            Self {
                normalized_path: plain,
            }
        }
    }
}

/// Tracks in-flight writes by resolved destination path so overlapping writes are rejected.
///
/// Unlike [`super::ExclusiveFileLock`], this registry stays entirely in memory and creates no
/// sidecar lock files, which makes it suitable for user-chosen export destinations. It compares
/// resolved path names and does not coalesce distinct hard links to one file. It assumes external
/// processes do not change the directory or symlink used to resolve a destination during a write.
#[derive(Clone, Debug, Default)]
pub struct PathWriteLocks {
    active: Arc<Mutex<HashSet<PathLockKey>>>,
}

impl PathWriteLocks {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires exclusive in-process write ownership for `path` without blocking.
    pub fn try_acquire(&self, path: &Path) -> Result<PathWriteGuard, PathWriteLockError> {
        self.try_acquire_resolved(path, PathLockKey::for_destination(path)?)
    }

    /// Reserves the resolved keys and verifies they still identify the destination.
    fn try_acquire_resolved(
        &self,
        path: &Path,
        keys: Vec<PathLockKey>,
    ) -> Result<PathWriteGuard, PathWriteLockError> {
        let busy = || PathWriteLockError::Busy {
            path: path.to_path_buf(),
        };
        {
            let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
            if keys.iter().any(|key| active.contains(key)) {
                return Err(busy());
            }
            active.extend(keys.iter().cloned());
        }
        let guard = PathWriteGuard {
            active: Arc::clone(&self.active),
            keys,
        };

        // An atomic publish may have replaced an intermediate link before we reserved the old keys.
        // Recheck while the keys are held, without holding the registry mutex during filesystem I/O.
        if PathLockKey::for_destination(path)? == guard.keys {
            Ok(guard)
        } else {
            Err(busy())
        }
    }

    /// Runs `operation` while holding an exclusive in-process write lock for `path`.
    ///
    /// The guard is held for the entire duration of `operation` and released automatically on
    /// return or unwind.
    pub fn with_lock<T, E>(
        &self,
        path: &Path,
        operation: impl FnOnce() -> Result<T, E>,
    ) -> Result<Result<T, E>, PathWriteLockError> {
        let _guard = self.try_acquire(path)?;
        Ok(operation())
    }
}

/// Releases a destination path from [`PathWriteLocks`] when dropped.
#[derive(Debug)]
pub struct PathWriteGuard {
    active: Arc<Mutex<HashSet<PathLockKey>>>,
    keys: Vec<PathLockKey>,
}

impl Drop for PathWriteGuard {
    fn drop(&mut self) {
        let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        for key in &self.keys {
            active.remove(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PathWriteLockError, PathWriteLocks};
    use pretty_assertions::assert_eq;
    use std::sync::mpsc;
    use std::thread;
    use tempfile::TempDir;

    /// Rejects overlapping acquisitions for the same path and allows re-acquisition after drop.
    #[test]
    fn rejects_overlapping_writes_to_the_same_path_until_released() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join("export.log");
        let locks = PathWriteLocks::new();

        let first = locks.try_acquire(&path).expect("first lock");
        let second = locks.try_acquire(&path).unwrap_err();
        assert_eq!(second, PathWriteLockError::Busy { path: path.clone() });

        drop(first);
        assert!(locks.try_acquire(&path).is_ok());
    }

    /// Allows concurrent writes targeting distinct destinations without blocking each other.
    #[test]
    fn allows_concurrent_writes_to_different_paths() {
        let temp = TempDir::new().expect("temp dir");
        let first_path = temp.path().join("first.log");
        let second_path = temp.path().join("second.log");
        let locks = PathWriteLocks::new();

        let _first = locks.try_acquire(&first_path).expect("first lock");
        let _second = locks.try_acquire(&second_path).expect("second lock");
    }

    /// Treats lexically equivalent and symlink-aliased spellings of one destination as the same lock.
    #[test]
    fn normalizes_equivalent_path_spellings_to_one_lock() {
        let temp = TempDir::new().expect("temp dir");
        let nested = temp.path().join("nested");
        std::fs::create_dir_all(&nested).expect("nested dir");
        let canonical_target = temp.path().join("out.json");
        let dotted_target = temp
            .path()
            .join("nested")
            .join("..")
            .join(".")
            .join("out.json");
        let locks = PathWriteLocks::new();

        let _guard = locks.try_acquire(&canonical_target).expect("first lock");
        assert_eq!(
            locks.try_acquire(&dotted_target).unwrap_err(),
            PathWriteLockError::Busy {
                path: dotted_target,
            }
        );

        #[cfg(unix)]
        {
            let alias = temp.path().join("alias");
            std::os::unix::fs::symlink(temp.path(), &alias).expect("symlink");
            let aliased_target = alias.join("out.json");
            assert_eq!(
                locks.try_acquire(&aliased_target).unwrap_err(),
                PathWriteLockError::Busy {
                    path: aliased_target,
                }
            );
        }

        #[cfg(windows)]
        {
            let upper_target = temp.path().join("OUT.JSON");
            assert_eq!(
                locks.try_acquire(&upper_target).unwrap_err(),
                PathWriteLockError::Busy { path: upper_target }
            );
        }
    }

    /// Covers filesystem ordering for a parent traversal through a relative symlink.
    #[cfg(unix)]
    #[test]
    fn follows_directory_symlink_before_resolving_parent_component() {
        let temp = TempDir::new().expect("temp dir");
        let redirected = temp.path().join("redirected");
        std::fs::create_dir_all(redirected.join("child")).expect("target parent");
        let alias = temp.path().join("alias");
        std::os::unix::fs::symlink("redirected/child", &alias).expect("relative symlink");

        let target = redirected.join("out.json");
        let alternate = alias.join("..").join("out.json");
        let locks = PathWriteLocks::new();
        let _target_lock = locks.try_acquire(&target).expect("direct target lock");

        assert_eq!(
            locks.try_acquire(&alternate).unwrap_err(),
            PathWriteLockError::Busy { path: alternate }
        );
        assert!(locks.try_acquire(&temp.path().join("out.json")).is_ok());
    }

    /// Verifies a dangling final symlink is rejected before a write can create its target.
    #[cfg(unix)]
    #[test]
    fn rejects_dangling_file_symlinks_without_running_the_write() {
        let temp = TempDir::new().expect("temp dir");
        let target = temp.path().join("target.json");
        let link = temp.path().join("alias.json");
        std::os::unix::fs::symlink("target.json", &link).expect("relative symlink");
        let locks = PathWriteLocks::new();

        let error = locks
            .with_lock(&link, || std::fs::write(&link, "{}"))
            .unwrap_err();
        assert!(matches!(
            error,
            PathWriteLockError::Unavailable {
                kind: std::io::ErrorKind::NotFound,
                ..
            }
        ));
        assert!(!target.exists());
        assert!(locks.try_acquire(&target).is_ok());
    }

    /// Keeps both names locked while a writer atomically replaces the directory entry.
    #[cfg(unix)]
    #[test]
    fn holds_the_link_and_its_target_even_after_replacing_the_link() {
        let temp = TempDir::new().expect("temp dir");
        let target = temp.path().join("target.json");
        std::fs::write(&target, "{}").expect("link target");
        let link = temp.path().join("alias.json");
        std::os::unix::fs::symlink("target.json", &link).expect("relative symlink");
        let locks = PathWriteLocks::new();
        let target_guard = locks.try_acquire(&target).expect("target lock");
        assert_eq!(
            locks.try_acquire(&link).unwrap_err(),
            PathWriteLockError::Busy { path: link.clone() }
        );
        drop(target_guard);
        let link_guard = locks.try_acquire(&link).expect("link lock");
        assert_eq!(
            locks.try_acquire(&target).unwrap_err(),
            PathWriteLockError::Busy {
                path: target.clone()
            }
        );

        let replacement = temp.path().join("replacement.json");
        std::fs::write(&replacement, "[]").expect("replacement file");
        std::fs::rename(&replacement, &link).expect("replace the link entry");
        assert_eq!(
            locks.try_acquire(&link).unwrap_err(),
            PathWriteLockError::Busy { path: link.clone() }
        );
        drop(link_guard);

        assert!(locks.try_acquire(&target).is_ok());
        assert!(locks.try_acquire(&link).is_ok());
    }

    /// Rejects stale keys when a completed writer replaces an intermediate symlink before reservation.
    #[cfg(unix)]
    #[test]
    fn rejects_stale_keys_after_an_intermediate_link_is_replaced() {
        use super::PathLockKey;

        let temp = TempDir::new().unwrap();
        let first = temp.path().join("first.json");
        let middle = temp.path().join("middle.json");
        let target = temp.path().join("target.json");
        let replacement = temp.path().join("replacement.json");
        std::fs::write(&target, "{}").unwrap();
        std::fs::write(&replacement, "[]").unwrap();
        std::os::unix::fs::symlink("middle.json", &first).unwrap();
        std::os::unix::fs::symlink("target.json", &middle).unwrap();

        let locks = PathWriteLocks::new();
        let stale_keys = PathLockKey::for_destination(&first).unwrap();
        locks
            .with_lock(&middle, || std::fs::rename(&replacement, &middle))
            .unwrap()
            .unwrap();
        let middle_guard = locks.try_acquire(&middle).unwrap();

        assert_eq!(
            locks.try_acquire_resolved(&first, stale_keys).unwrap_err(),
            PathWriteLockError::Busy {
                path: first.clone()
            }
        );
        assert!(locks.try_acquire(&target).is_ok());
        drop(middle_guard);
        let _retry = locks.try_acquire(&first).unwrap();
        assert_eq!(
            locks.try_acquire(&middle).unwrap_err(),
            PathWriteLockError::Busy { path: middle }
        );
    }

    /// Preserves the I/O error and releases reserved keys if the parent disappears before recheck.
    #[test]
    fn reports_an_unavailable_destination_after_recheck() {
        use super::PathLockKey;

        let temp = TempDir::new().unwrap();
        let parent = temp.path().join("parent");
        let destination = parent.join("out.json");
        std::fs::create_dir(&parent).unwrap();
        let keys = PathLockKey::for_destination(&destination).unwrap();
        std::fs::remove_dir(&parent).unwrap();

        let locks = PathWriteLocks::new();
        assert!(matches!(
            locks.try_acquire_resolved(&destination, keys),
            Err(PathWriteLockError::Unavailable {
                path,
                kind: std::io::ErrorKind::NotFound,
                ..
            }) if path == destination
        ));
        std::fs::create_dir(&parent).unwrap();
        assert!(locks.try_acquire(&destination).is_ok());
    }

    /// Refuses paths with no resolvable parent instead of registering a guessed lock key.
    #[test]
    fn rejects_missing_destination_parent() {
        let temp = TempDir::new().expect("temp dir");
        let destination = temp.path().join("missing").join("out.json");
        let locks = PathWriteLocks::new();
        assert!(matches!(
            locks.try_acquire(&destination),
            Err(PathWriteLockError::Unavailable {
                kind: std::io::ErrorKind::NotFound,
                ..
            })
        ));
    }

    /// Holds the lock for the full duration of `with_lock` across threads and releases it on error or panic.
    #[test]
    fn with_lock_holds_exclusion_during_operation_and_releases_on_exit() {
        let temp = TempDir::new().expect("temp dir");
        let same_path = temp.path().join("shared.json");
        let other_path = temp.path().join("other.json");
        let locks = PathWriteLocks::new();

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let worker_locks = locks.clone();
        let worker_path = same_path.clone();
        let handle = thread::spawn(move || {
            worker_locks.with_lock(&worker_path, || -> Result<(), &'static str> {
                entered_tx.send(()).expect("signal entered");
                release_rx.recv().expect("wait release");
                Ok(())
            })
        });

        entered_rx.recv().expect("worker entered critical section");

        // Overlapping write to the same destination must fail while the worker is still inside `with_lock`.
        assert_eq!(
            locks
                .with_lock(&same_path, || Ok::<(), ()>(()))
                .unwrap_err(),
            PathWriteLockError::Busy {
                path: same_path.clone(),
            }
        );

        // Concurrent write to a different destination must still proceed immediately.
        assert_eq!(
            locks.with_lock(&other_path, || Ok::<&str, ()>("ok")),
            Ok(Ok("ok"))
        );

        release_tx.send(()).expect("release worker");
        assert_eq!(handle.join().expect("join worker"), Ok(Ok(())));

        // Error inside the operation still releases the lock.
        assert_eq!(
            locks.with_lock(&same_path, || Err::<(), &str>("boom")),
            Ok(Err("boom"))
        );
        assert!(locks.try_acquire(&same_path).is_ok());

        // Panic inside the operation still releases the lock.
        let panic_locks = locks.clone();
        let panic_path = same_path.clone();
        let panic_result = std::panic::catch_unwind(move || {
            let _ = panic_locks.with_lock(&panic_path, || -> Result<(), ()> {
                panic!("simulated write panic");
            });
        });
        assert!(panic_result.is_err());
        assert!(locks.try_acquire(&same_path).is_ok());
    }
}
