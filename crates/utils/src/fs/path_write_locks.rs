use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use crate::path::{
    canonicalize_longest_existing_prefix, normalize_absolute, strip_verbatim_prefix,
};

/// Reports why an in-process write lock for a destination path could not be acquired.
#[derive(Debug, Eq, PartialEq)]
pub enum PathWriteLockError {
    /// Another operation in this process is already writing to the same resolved destination.
    Busy { path: PathBuf },
}

impl std::fmt::Display for PathWriteLockError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy { path } => write!(
                formatter,
                "another write is already in progress for {}",
                path.display()
            ),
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
    /// Resolves `path` into a canonical comparison key that matches equivalent spellings.
    ///
    /// Relative paths are anchored to the current directory, lexical `.` / `..` segments are
    /// collapsed before resolving the longest existing prefix so symlinks and directory aliases
    /// match even when the destination file does not exist yet. On Windows, case-folding ensures
    /// different casing of a not-yet-created file still collides on the same key.
    fn from_path(path: &Path) -> Self {
        let anchored = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        };
        let lexically_normalized = normalize_absolute(&anchored);
        let resolved = canonicalize_longest_existing_prefix(&lexically_normalized);
        let plain = strip_verbatim_prefix(&resolved);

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
/// sidecar lock files, which makes it suitable for arbitrary user-chosen export destinations.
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
        let key = PathLockKey::from_path(path);
        let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        if active.insert(key.clone()) {
            Ok(PathWriteGuard {
                active: Arc::clone(&self.active),
                key,
            })
        } else {
            Err(PathWriteLockError::Busy {
                path: path.to_path_buf(),
            })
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
    key: PathLockKey,
}

impl Drop for PathWriteGuard {
    fn drop(&mut self) {
        let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        active.remove(&self.key);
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
        let non_existent_parent_bounce = temp
            .path()
            .join("does-not-exist")
            .join("..")
            .join("out.json");
        let locks = PathWriteLocks::new();

        let _guard = locks.try_acquire(&canonical_target).expect("first lock");
        assert_eq!(
            locks.try_acquire(&dotted_target).unwrap_err(),
            PathWriteLockError::Busy {
                path: dotted_target,
            }
        );
        assert_eq!(
            locks.try_acquire(&non_existent_parent_bounce).unwrap_err(),
            PathWriteLockError::Busy {
                path: non_existent_parent_bounce,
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
