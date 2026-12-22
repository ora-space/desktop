//! Per-process snapshot instance lifecycle: private root, OS-held liveness lock, atomic
//! publication from a hidden staging directory, startup sweep of terminated instances, and
//! deferred snapshot-directory cleanup through shared ownership.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use ora_logging::ora_warn;

use super::private_fs;
use crate::SNAPSHOT_ROOT_DIRECTORY_NAME;

/// Name of the per-instance OS liveness lock file inside the published instance directory.
pub(crate) const INSTANCE_LOCK_FILE_NAME: &str = "instance.lock";
/// Prefix of published instance directories that the startup sweep is allowed to inspect.
const PUBLISHED_INSTANCE_PREFIX: &str = "instance-";
/// Prefix of hidden initialization (staging) directories outside the sweep scope.
const STAGING_PREFIX: &str = ".staging-";
/// Prefix of retired directories used to move a cleaned instance out of the sweep scope.
const RETIRED_PREFIX: &str = ".retired-";
/// Prefix of snapshot directories owned by one instance.
const SNAPSHOT_PREFIX: &str = "snapshot-";

static NEXT_UNIQUE_ID: AtomicU64 = AtomicU64::new(0);

fn unique_suffix() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let sequence = NEXT_UNIQUE_ID.fetch_add(1, Ordering::Relaxed);
    format!("{}-{nanos}-{sequence}", std::process::id())
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Resolves the Ora snapshot root under the current user's application cache directory.
///
/// All platforms use one dedicated subtree under the per-user cache directory:
/// `native-session-snapshots/` (on Windows under `%LOCALAPPDATA%`, on macOS under
/// `~/Library/Caches`, and on other Unix hosts under `$XDG_CACHE_HOME` or `~/.cache`). Shared
/// temporary directories and `$XDG_RUNTIME_DIR` are deliberately never consulted.
pub fn default_snapshot_root(
    lookup: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let nonempty = |name: &str| {
        lookup(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let cache_directory = if cfg!(windows) {
        nonempty("LOCALAPPDATA")
            .or_else(|| nonempty("USERPROFILE").map(|home| home.join("AppData").join("Local")))
    } else if cfg!(target_os = "macos") {
        nonempty("HOME").map(|home| home.join("Library").join("Caches"))
    } else {
        nonempty("XDG_CACHE_HOME").or_else(|| nonempty("HOME").map(|home| home.join(".cache")))
    };
    cache_directory.map(|directory| directory.join(SNAPSHOT_ROOT_DIRECTORY_NAME))
}

struct InstanceState {
    root: PathBuf,
    holder_path: PathBuf,
    published_path: PathBuf,
    lock: Option<InstanceLock>,
    closing: bool,
    live_dirs: usize,
    cleanup_failed: bool,
    finalized: bool,
}

/// Shared state of one live Desktop instance's snapshot area.
pub(crate) struct InstanceShared {
    state: Mutex<InstanceState>,
}

impl InstanceShared {
    /// Creates a hidden staging container holding the OS liveness lock file and a staged
    /// instance directory, then atomically publishes the staged instance directory into the
    /// sweep scope. Keeping the open lock file outside the published directory lets Windows
    /// rename the published directory cleanly.
    pub(crate) fn create(root: &Path) -> io::Result<Arc<Self>> {
        let suffix = unique_suffix();
        let holder = root.join(format!("{STAGING_PREFIX}{suffix}"));
        private_fs::ensure_private_dir(&holder)?;
        let staged_instance = holder.join("instance");
        private_fs::ensure_private_dir(&staged_instance)?;
        let lock_path = holder.join(INSTANCE_LOCK_FILE_NAME);
        let lock = match InstanceLock::try_acquire(&lock_path) {
            Ok(lock) => lock,
            Err(error) => {
                let _ = private_fs::remove_dir_all_if_present(&holder);
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "snapshot instance lock unavailable at {}: {error}",
                        lock_path.display()
                    ),
                ));
            }
        };
        if let Err(error) = private_fs::enforce_file_private(&lock_path) {
            drop(lock);
            let _ = private_fs::remove_dir_all_if_present(&holder);
            return Err(error);
        }
        let published = root.join(format!("{PUBLISHED_INSTANCE_PREFIX}{suffix}"));
        if let Err(error) = fs::rename(&staged_instance, &published) {
            drop(lock);
            let _ = private_fs::remove_dir_all_if_present(&holder);
            return Err(error);
        }
        if let Err(error) = private_fs::verify_owned_real_dir(&published) {
            drop(lock);
            let _ = private_fs::remove_dir_all_if_present(&holder);
            let _ = private_fs::remove_dir_all_if_present(&published);
            return Err(error);
        }
        Ok(Arc::new(Self {
            state: Mutex::new(InstanceState {
                root: root.to_path_buf(),
                holder_path: holder,
                published_path: published,
                lock: Some(lock),
                closing: false,
                live_dirs: 0,
                cleanup_failed: false,
                finalized: false,
            }),
        }))
    }

    /// Creates a new snapshot directory inside the live instance and registers it as live.
    pub(crate) fn create_snapshot_dir(self: &Arc<Self>) -> io::Result<Arc<SnapshotDir>> {
        let path = {
            let mut state = lock_unpoisoned(&self.state);
            if state.closing {
                return Err(io::Error::other("snapshot instance is shutting down"));
            }
            let path = state
                .published_path
                .join(format!("{SNAPSHOT_PREFIX}{}", unique_suffix()));
            private_fs::ensure_private_dir(&path)?;
            state.live_dirs += 1;
            path
        };
        Ok(Arc::new(SnapshotDir {
            path,
            instance: Arc::clone(self),
        }))
    }

    /// Marks the instance as closing; finalizes now when no snapshot directory is still alive.
    pub(crate) fn begin_shutdown(&self) {
        let mut state = lock_unpoisoned(&self.state);
        state.closing = true;
        if state.live_dirs == 0 {
            self.finalize_locked(&mut state);
        }
    }

    fn snapshot_dir_dropped(&self, deletion_failed: bool) {
        let mut state = lock_unpoisoned(&self.state);
        state.live_dirs = state.live_dirs.saturating_sub(1);
        state.cleanup_failed |= deletion_failed;
        if state.closing && state.live_dirs == 0 && !state.cleanup_failed {
            self.finalize_locked(&mut state);
        }
    }

    /// Moves a fully cleaned instance directory out of the sweep scope, deletes the lock file
    /// and hidden holder directory while the OS lock is still held, then releases the lock and
    /// removes the retired directory. Only called after every snapshot directory is gone.
    fn finalize_locked(&self, state: &mut InstanceState) {
        if state.finalized {
            return;
        }
        state.finalized = true;
        let published = state.published_path.clone();
        let retired = state
            .root
            .join(format!("{RETIRED_PREFIX}{}", unique_suffix()));
        if let Err(error) = fs::rename(&published, &retired) {
            ora_warn!(
                error = %error,
                path = %published.display(),
                "native session snapshot instance could not be moved out of the sweep scope"
            );
            // Keep the lock handle so a future startup sweep can retry after this process exits.
            return;
        }
        let lock_path = state.holder_path.join(INSTANCE_LOCK_FILE_NAME);
        if let Err(error) = fs::remove_file(&lock_path)
            && error.kind() != io::ErrorKind::NotFound
        {
            ora_warn!(
                error = %error,
                path = %lock_path.display(),
                "native session snapshot instance lock file could not be removed"
            );
        }
        if let Err(error) = private_fs::remove_dir_all_if_present(&state.holder_path) {
            ora_warn!(
                error = %error,
                path = %state.holder_path.display(),
                "native session snapshot staging holder could not be removed"
            );
        }
        let lock = state.lock.take();
        drop(lock);
        if let Err(error) = private_fs::remove_dir_all_if_present(&retired) {
            ora_warn!(
                error = %error,
                path = %retired.display(),
                "retired native session snapshot instance could not be removed"
            );
        }
    }
}

impl Drop for InstanceShared {
    fn drop(&mut self) {
        let mut state = lock_unpoisoned(&self.state);
        state.closing = true;
        if state.live_dirs == 0 && !state.cleanup_failed {
            self.finalize_locked(&mut state);
        }
    }
}

/// Shared-ownership guard for one snapshot directory; the last owner removes the directory.
pub(crate) struct SnapshotDir {
    path: PathBuf,
    instance: Arc<InstanceShared>,
}

impl SnapshotDir {
    /// Returns the snapshot directory path.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the copied SQLite database path inside the snapshot directory.
    pub(crate) fn db_path(&self) -> PathBuf {
        self.path.join("opencode.db")
    }

    /// Returns the copied WAL path inside the snapshot directory.
    pub(crate) fn wal_path(&self) -> PathBuf {
        self.path.join("opencode.db-wal")
    }
}

impl std::fmt::Debug for SnapshotDir {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SnapshotDir")
            .field("path", &self.path)
            .finish()
    }
}

impl Drop for SnapshotDir {
    fn drop(&mut self) {
        let deletion_failed = match private_fs::remove_dir_all_if_present(&self.path) {
            Ok(()) => false,
            Err(error) => {
                ora_warn!(
                    error = %error,
                    path = %self.path.display(),
                    "native session snapshot directory could not be removed"
                );
                true
            }
        };
        self.instance.snapshot_dir_dropped(deletion_failed);
    }
}

/// Ensures the Ora root exists and is an owner-private real directory.
pub(crate) fn ensure_ora_root(root: &Path) -> io::Result<()> {
    private_fs::ensure_private_root(root)
}

/// Sweeps every published instance directory under `root` whose OS liveness lock can be taken
/// non-blockingly. Staging directories, unknown entries, links and live instances are skipped.
pub(crate) fn sweep_published_instances(root: &Path) {
    let _ = sweep_published_instances_with_after_remove(root, |_| Ok(()));
}

/// Testable sweep core; `after_remove` runs after each snapshot directory is deleted so tests
/// can replay an interrupted cleanup and verify the directory stays sweepable.
fn sweep_published_instances_with_after_remove(
    root: &Path,
    mut after_remove: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                ora_warn!(error = %error, "failed to enumerate native session snapshot root");
                continue;
            }
        };
        let name = entry.file_name();
        let name_text = name.to_string_lossy();
        if name_text.starts_with(RETIRED_PREFIX) {
            // A crash between retiring and deleting an emptied instance leaves an empty
            // `.retired-*` directory behind. Reclaim only empty real directories; never touch
            // links or directories that still contain data.
            let path = entry.path();
            if let Ok(metadata) = fs::symlink_metadata(&path)
                && !private_fs::is_link_or_reparse(&metadata)
                && metadata.file_type().is_dir()
            {
                let _ = fs::remove_dir(&path);
            }
            continue;
        }
        let Some(suffix) = name_text.strip_prefix(PUBLISHED_INSTANCE_PREFIX) else {
            continue;
        };
        if suffix.is_empty() {
            continue;
        }
        let path = entry.path();
        let holder = root.join(format!("{STAGING_PREFIX}{suffix}"));
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                ora_warn!(error = %error, path = %path.display(), "cannot inspect snapshot instance directory");
                continue;
            }
        };
        if private_fs::is_link_or_reparse(&metadata) || !metadata.file_type().is_dir() {
            continue;
        }
        if let Err(error) = private_fs::verify_owned_real_dir(&path) {
            ora_warn!(
                error = %error,
                path = %path.display(),
                "skipping snapshot instance directory not owned by the current user"
            );
            continue;
        }
        if let Err(error) = private_fs::verify_owned_real_dir(&holder) {
            ora_warn!(
                error = %error,
                path = %holder.display(),
                "skipping snapshot instance whose liveness holder is unavailable"
            );
            continue;
        }
        let lock_path = holder.join(INSTANCE_LOCK_FILE_NAME);
        match fs::symlink_metadata(&lock_path) {
            Ok(metadata)
                if private_fs::is_link_or_reparse(&metadata) || !metadata.file_type().is_file() =>
            {
                continue;
            }
            Ok(_) => {}
            Err(_) => continue,
        }
        let lock = match InstanceLock::try_acquire(&lock_path) {
            Ok(lock) => lock,
            // A busy lock belongs to a live instance; an unjudgeable lock is skipped too.
            Err(InstanceLockError::Busy) => continue,
            Err(error) => {
                ora_warn!(error = %error, path = %lock_path.display(), "cannot acquire stale snapshot instance lock");
                continue;
            }
        };
        if let Err(error) = cleanup_instance_dir(&path, &holder, root, lock, &mut after_remove) {
            ora_warn!(
                error = %error,
                path = %path.display(),
                "stale native session snapshot instance cleanup failed; it remains sweepable"
            );
        }
    }
    Ok(())
}

fn cleanup_instance_dir(
    directory: &Path,
    holder: &Path,
    root: &Path,
    lock: InstanceLock,
    after_remove: &mut impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let mut remaining_unknown = false;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_text = name.to_string_lossy();
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if private_fs::is_link_or_reparse(&metadata) {
            // Never follow links inside an instance directory.
            remaining_unknown = true;
            continue;
        }
        if metadata.file_type().is_dir() && name_text.starts_with(SNAPSHOT_PREFIX) {
            private_fs::remove_dir_all_if_present(&path)?;
            after_remove(&path)?;
        } else {
            remaining_unknown = true;
        }
    }
    if remaining_unknown {
        return Ok(());
    }
    let retired = root.join(format!("{RETIRED_PREFIX}{}", unique_suffix()));
    fs::rename(directory, &retired)?;
    // The published directory is now out of the sweep scope; remove the lock file and its
    // hidden holder while the OS lock is still held, then release the lock and delete retired.
    let lock_path = holder.join(INSTANCE_LOCK_FILE_NAME);
    if let Err(error) = fs::remove_file(&lock_path)
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(error);
    }
    private_fs::remove_dir_all_if_present(holder)?;
    drop(lock);
    private_fs::remove_dir_all_if_present(&retired)
}

/// Removes a directory symlink using the platform call: Windows treats a directory symlink as
/// a directory entry (`remove_dir`), while Unix unlinks it like a file (`remove_file`).
#[cfg(test)]
fn remove_directory_link(link: &Path) {
    #[cfg(windows)]
    std::fs::remove_dir(link).unwrap();
    #[cfg(not(windows))]
    std::fs::remove_file(link).unwrap();
}

#[cfg(test)]
mod tests {
    use super::{
        INSTANCE_LOCK_FILE_NAME, PUBLISHED_INSTANCE_PREFIX, RETIRED_PREFIX, STAGING_PREFIX,
        default_snapshot_root, remove_directory_link, sweep_published_instances_with_after_remove,
    };
    use crate::SNAPSHOT_ROOT_DIRECTORY_NAME;
    use pretty_assertions::assert_eq;
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    /// Resolution uses the per-user application cache directory on every platform and never
    /// falls back to shared temp or XDG_RUNTIME_DIR.
    #[test]
    fn snapshot_root_uses_user_cache_and_never_temp_or_runtime_dir() {
        let lookup = |values: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                values
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| OsString::from(value))
            }
        };
        #[cfg(windows)]
        {
            let root = default_snapshot_root(&lookup(&[
                ("LOCALAPPDATA", r"C:\Users\me\AppData\Local"),
                ("TEMP", r"C:\Users\me\AppData\Local\Temp"),
                ("XDG_RUNTIME_DIR", r"C:\runtime"),
            ]))
            .unwrap();
            assert_eq!(
                root,
                PathBuf::from(r"C:\Users\me\AppData\Local").join(SNAPSHOT_ROOT_DIRECTORY_NAME)
            );
            let fallback = default_snapshot_root(&lookup(&[
                ("USERPROFILE", r"C:\Users\me"),
                ("TEMP", r"C:\temp"),
            ]))
            .unwrap();
            assert_eq!(
                fallback,
                PathBuf::from(r"C:\Users\me\AppData\Local").join(SNAPSHOT_ROOT_DIRECTORY_NAME)
            );
        }
        #[cfg(target_os = "macos")]
        {
            let root = default_snapshot_root(&lookup(&[
                ("HOME", "/Users/me"),
                ("TMPDIR", "/tmp"),
                ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ]))
            .unwrap();
            assert_eq!(
                root,
                PathBuf::from("/Users/me/Library/Caches").join(SNAPSHOT_ROOT_DIRECTORY_NAME)
            );
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let root = default_snapshot_root(&lookup(&[
                ("XDG_CACHE_HOME", "/home/me/.cache-custom"),
                ("TMPDIR", "/tmp"),
                ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ]))
            .unwrap();
            assert_eq!(
                root,
                PathBuf::from("/home/me/.cache-custom").join(SNAPSHOT_ROOT_DIRECTORY_NAME)
            );
            let fallback = default_snapshot_root(&lookup(&[
                ("HOME", "/home/me"),
                ("TMPDIR", "/tmp"),
                ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ]))
            .unwrap();
            assert_eq!(
                fallback,
                PathBuf::from("/home/me/.cache").join(SNAPSHOT_ROOT_DIRECTORY_NAME)
            );
        }
    }

    /// Creates a stale published instance with its hidden liveness-lock holder.
    fn seed_instance(root: &Path, name: &str, snapshots: &[&str]) -> (PathBuf, PathBuf) {
        let holder = root.join(format!("{STAGING_PREFIX}{name}"));
        std::fs::create_dir_all(holder.join("instance")).unwrap();
        std::fs::write(holder.join(INSTANCE_LOCK_FILE_NAME), b"").unwrap();
        let directory = root.join(format!("{PUBLISHED_INSTANCE_PREFIX}{name}"));
        std::fs::rename(holder.join("instance"), &directory).unwrap();
        for snapshot in snapshots {
            let snapshot_dir = directory.join(format!("snapshot-{snapshot}"));
            std::fs::create_dir_all(&snapshot_dir).unwrap();
            std::fs::write(snapshot_dir.join("opencode.db"), snapshot.as_bytes()).unwrap();
        }
        (holder, directory)
    }

    /// Startup sweep reclaims empty `.retired-*` crash leftovers but keeps retired directories
    /// that still contain data.
    #[test]
    fn sweep_reclaims_empty_retired_directories_only() {
        let root = tempfile::tempdir().unwrap();
        let empty = root.path().join(format!("{RETIRED_PREFIX}empty"));
        std::fs::create_dir(&empty).unwrap();
        let non_empty = root.path().join(format!("{RETIRED_PREFIX}data"));
        std::fs::create_dir(&non_empty).unwrap();
        std::fs::write(non_empty.join("keep"), b"data").unwrap();
        let _ = sweep_published_instances_with_after_remove(root.path(), |_| Ok(()));
        assert!(!empty.exists());
        assert!(non_empty.join("keep").exists());
    }

    /// A stale published instance (lock free because its process terminated) is deleted together
    /// with all snapshot dirs, its lock file and the instance directory.
    #[test]
    fn sweep_removes_terminated_published_instance() {
        let root = tempfile::tempdir().unwrap();
        let (holder, stale) = seed_instance(root.path(), "stale", &["one", "two"]);
        let _ = sweep_published_instances_with_after_remove(root.path(), |_| Ok(()));
        assert!(!stale.exists());
        assert!(!holder.exists());
        assert!(
            std::fs::read_dir(root.path())
                .unwrap()
                .flatten()
                .all(|entry| !entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(RETIRED_PREFIX))
        );
    }

    /// Holding the instance liveness lock marks the instance alive and makes the sweep skip it.
    #[test]
    fn sweep_skips_a_live_locked_instance() {
        let root = tempfile::tempdir().unwrap();
        let (holder, live) = seed_instance(root.path(), "live", &["one"]);
        let lock_path = holder.join(INSTANCE_LOCK_FILE_NAME);
        let file = {
            let mut options = std::fs::OpenOptions::new();
            options.read(true).write(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                options.share_mode(0x1 | 0x2 | 0x4);
            }
            let file = options.open(&lock_path).unwrap();
            file.try_lock().unwrap();
            file
        };
        let _ = sweep_published_instances_with_after_remove(root.path(), |_| Ok(()));
        assert!(live.exists());
        assert!(live.join("snapshot-one").join("opencode.db").exists());
        drop(file);
        let _ = sweep_published_instances_with_after_remove(root.path(), |_| Ok(()));
        assert!(!live.exists());
        assert!(!holder.exists());
    }

    /// Staging directories, links, unknown entries and unrelated temp files are skipped without
    /// following links or deleting anything unrelated.
    #[test]
    fn sweep_skips_staging_links_unknown_entries_and_unrelated_files() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("keep.txt");
        std::fs::write(&outside_file, b"keep").unwrap();

        let staging = root.path().join(format!("{STAGING_PREFIX}creating"));
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("keep.txt"), b"staging").unwrap();

        let unrelated = root.path().join("unrelated.tmp");
        std::fs::write(&unrelated, b"unrelated").unwrap();

        let (_holder, stale) = seed_instance(root.path(), "links", &["one"]);
        // A link inside the stale instance is not followed and keeps the directory unremoved.
        let link = stale.join("snapshot-link");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(outside.path(), &link).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(outside.path(), &link).is_ok();
        #[cfg(not(any(unix, windows)))]
        let linked = false;
        if linked {
            let _ = sweep_published_instances_with_after_remove(root.path(), |_| Ok(()));
            assert!(outside_file.exists());
            assert!(
                stale.exists(),
                "instance with an unrecognized link stays untouched"
            );
            remove_directory_link(&link);
        }

        // A published directory backed by a symlink is skipped too.
        let linked_instance = root
            .path()
            .join(format!("{PUBLISHED_INSTANCE_PREFIX}linked"));
        let link_created = {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&stale, &linked_instance).is_ok()
            }
            #[cfg(windows)]
            {
                std::os::windows::fs::symlink_dir(&stale, &linked_instance).is_ok()
            }
            #[cfg(not(any(unix, windows)))]
            {
                false
            }
        };
        let _ = sweep_published_instances_with_after_remove(root.path(), |_| Ok(()));
        assert!(staging.exists());
        assert!(unrelated.exists());
        assert!(outside_file.exists());
        if link_created {
            assert!(std::fs::symlink_metadata(&linked_instance).is_ok());
        }
    }

    /// An interrupted cleanup leaves the published instance and remaining snapshots inside the
    /// sweep scope; the next startup relocks it and completes the cleanup.
    #[test]
    fn interrupted_sweep_stays_sweepable_and_finishes_on_next_start() {
        let root = tempfile::tempdir().unwrap();
        let (holder, stale) = seed_instance(root.path(), "interrupted", &["one", "two"]);
        let mut removed = 0usize;
        let _ = sweep_published_instances_with_after_remove(root.path(), |_| {
            removed += 1;
            if removed == 1 {
                Err(std::io::Error::other(
                    "simulated crash after first snapshot",
                ))
            } else {
                Ok(())
            }
        });
        assert_eq!(removed, 1);
        assert!(
            stale.exists(),
            "instance directory must stay in the sweep scope"
        );
        assert!(holder.join(INSTANCE_LOCK_FILE_NAME).exists());
        assert_eq!(
            std::fs::read_dir(&stale)
                .unwrap()
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().starts_with("snapshot-"))
                .count(),
            1
        );

        let _ = sweep_published_instances_with_after_remove(root.path(), |_| Ok(()));
        assert!(!stale.exists());
        assert!(!holder.exists());
    }
}

/// Why an instance liveness lock could not be taken.
enum InstanceLockError {
    Busy,
    Io(io::Error),
}

impl std::fmt::Display for InstanceLockError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => formatter.write_str("snapshot instance lock is held by a live process"),
            Self::Io(error) => error.fmt(formatter),
        }
    }
}

/// OS exclusive lock held for the entire process lifetime over the instance lock file.
///
/// The lock is opened with delete sharing on Windows so the fully cleaned instance directory
/// can be atomically renamed out of the sweep scope while the lock is still held, then the
/// handle is dropped before the retired directory is removed.
struct InstanceLock {
    file: fs::File,
}

impl InstanceLock {
    fn try_acquire(path: &Path) -> Result<Self, InstanceLockError> {
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE: rename/delete can proceed
            // while the lock is held, and LockFileEx still excludes every other locker.
            options.share_mode(0x1 | 0x2 | 0x4);
        }
        ora_utils::fs::refuse_final_link(&mut options);
        let file = options.open(path).map_err(InstanceLockError::Io)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { file }),
            Err(fs::TryLockError::WouldBlock) => Err(InstanceLockError::Busy),
            Err(fs::TryLockError::Error(source)) => Err(InstanceLockError::Io(source)),
        }
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}
