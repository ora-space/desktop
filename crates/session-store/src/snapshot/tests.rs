use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, SystemTime};

use pretty_assertions::assert_eq;
use rusqlite::Connection;

use super::{
    SnapshotCachePolicy, SnapshotManager, SnapshotManagerConfig,
    instance::sweep_published_instances,
};
use crate::cache_clock::NativeSessionClock;
use crate::{
    MAX_SNAPSHOT_BYTES, NativeSessionReader, NativeSessionReaderConfig, NativeStore,
    SessionStoreError,
};

#[derive(Debug)]
struct FakeClock {
    now: Mutex<Duration>,
}

impl FakeClock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            now: Mutex::new(Duration::ZERO),
        })
    }

    fn advance(&self, duration: Duration) {
        *self.now.lock().unwrap() += duration;
    }
}

impl NativeSessionClock for FakeClock {
    fn elapsed(&self) -> Duration {
        *self.now.lock().unwrap()
    }
}

fn wal_path(db: &Path) -> PathBuf {
    let mut raw = db.as_os_str().to_os_string();
    raw.push("-wal");
    PathBuf::from(raw)
}

/// Writes a static WAL-mode SQLite fixture (one checkpointed `keep` row `AAAA` plus one
/// uncheckpointed row in another table so the WAL stays non-empty) under `target`.
fn write_wal_fixture_files(target_db: &Path, other_value: &str) {
    if let Some(parent) = target_db.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let staging = tempfile::tempdir().unwrap();
    let staged_db = staging.path().join("opencode.db");
    let writer = Connection::open(&staged_db).unwrap();
    writer
        .pragma_update(/*schema_name*/ None, "journal_mode", "WAL")
        .unwrap();
    writer
        .execute_batch(&format!(
            "CREATE TABLE keep (id INTEGER PRIMARY KEY, v TEXT);
             CREATE TABLE other (id INTEGER PRIMARY KEY, v TEXT);
             INSERT INTO keep VALUES (1, 'AAAA');
             PRAGMA wal_checkpoint(TRUNCATE);
             INSERT INTO other VALUES (1, '{other_value}');"
        ))
        .unwrap();
    fs::copy(&staged_db, target_db).unwrap();
    fs::copy(staging.path().join("opencode.db-wal"), wal_path(target_db)).unwrap();
    drop(writer);
}

fn make_wal_fixture(dir: &Path, name: &str) -> PathBuf {
    let db = dir.join(format!("{name}.db"));
    write_wal_fixture_files(&db, "wal");
    db
}

fn manager_config(
    root: &Path,
    clock: Arc<FakeClock>,
    policy: SnapshotCachePolicy,
) -> SnapshotManagerConfig {
    SnapshotManagerConfig {
        root: Some(root.join("native-session-snapshots")),
        policy,
        clock,
        startup_sweep: true,
    }
}

fn test_manager(root: &Path, clock: Arc<FakeClock>) -> SnapshotManager {
    SnapshotManager::new_with_config(manager_config(root, clock, SnapshotCachePolicy::PRODUCTION))
}

fn query_keep(connection: &crate::sqlite::UntouchedConnection, db: &Path) -> String {
    connection
        .with(|conn| {
            conn.query_row("SELECT v FROM keep WHERE id = 1", [], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|source| SessionStoreError::Sqlite {
                path: db.to_path_buf(),
                source,
            })
        })
        .unwrap()
}

fn set_mtime(path: &Path, offset_secs: u64) {
    let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + offset_secs);
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(modified))
        .unwrap();
}

const PUBLISHED_INSTANCE_PREFIX: &str = "instance-";
const STAGING_PREFIX: &str = ".staging-";

fn snapshot_dirs(ora_root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(instances) = fs::read_dir(ora_root) else {
        return found;
    };
    for instance in instances.flatten() {
        let name = instance.file_name().to_string_lossy().into_owned();
        if !name.starts_with(PUBLISHED_INSTANCE_PREFIX) {
            continue;
        }
        let Ok(entries) = fs::read_dir(instance.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with("snapshot-") {
                found.push(entry.path());
            }
        }
    }
    found.sort();
    found
}

fn instance_dirs(ora_root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(ora_root) else {
        return Vec::new();
    };
    let mut found = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.file_path_name().starts_with(PUBLISHED_INSTANCE_PREFIX))
        .collect::<Vec<_>>();
    found.sort();
    found
}

fn holder_dirs(ora_root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(ora_root) else {
        return Vec::new();
    };
    let mut found = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.file_path_name().starts_with(STAGING_PREFIX))
        .collect::<Vec<_>>();
    found.sort();
    found
}

trait FileNameText {
    fn file_path_name(&self) -> String;
}

impl FileNameText for PathBuf {
    fn file_path_name(&self) -> String {
        self.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// `SnapshotFingerprint` equality includes both modification-time fields: changing only
/// `db_modified` or only `wal_modified` must make two otherwise identical fingerprints unequal.
#[test]
fn fingerprint_equality_includes_both_mtime_fields() {
    let root = tempfile::tempdir().unwrap();
    let db = make_wal_fixture(root.path(), "fingerprint");
    let wal = wal_path(&db);
    let base = crate::sqlite::snapshot_fingerprint(&db, &wal).unwrap();
    assert_eq!(base, base.clone());

    let mut db_mtime = base.clone();
    db_mtime.db_modified =
        Some(base.db_modified.expect("regular file has mtime") + Duration::from_secs(1));
    assert_ne!(base, db_mtime, "db_modified must participate in equality");

    let mut wal_mtime = base.clone();
    wal_mtime.wal_modified =
        Some(base.wal_modified.expect("regular file has mtime") + Duration::from_secs(1));
    assert_ne!(base, wal_mtime, "wal_modified must participate in equality");
}

/// An unchanged fingerprint reuses the same snapshot directory without copying; changing only
/// `db_modified`, only `wal_modified`, or the database bytes plus mtime invalidates it, copies
/// a fresh snapshot whose content reflects the change, and deletes the replaced directory.
#[test]
fn snapshot_reuse_requires_identical_fingerprint_including_mtimes() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let db = make_wal_fixture(root.path(), "reuse");
    let wal = wal_path(&db);
    let manager = test_manager(root.path(), Arc::clone(&clock));
    assert_eq!(manager.copy_count(), 0);

    let first = manager.open_connection(&db).unwrap();
    let dir1 = manager.cached_dir(&db).expect("cached after first open");
    assert_eq!(query_keep(&first, &db), "AAAA");
    drop(first);
    assert_eq!(manager.copy_count(), 1);

    let reused = manager.open_connection(&db).unwrap();
    assert_eq!(manager.cached_dir(&db).as_deref(), Some(dir1.as_path()));
    assert_eq!(manager.copy_count(), 1, "identical fingerprint must reuse");
    assert_eq!(query_keep(&reused, &db), "AAAA");
    drop(reused);

    // Only the database mtime changes: no content change, yet reuse is refused.
    set_mtime(&db, 10);
    let after_db_mtime = manager.open_connection(&db).unwrap();
    let dir2 = manager.cached_dir(&db).unwrap();
    assert_ne!(dir2, dir1);
    assert_eq!(manager.copy_count(), 2);
    assert!(
        !dir1.exists(),
        "replaced snapshot directory must be removed"
    );
    assert_eq!(query_keep(&after_db_mtime, &db), "AAAA");
    drop(after_db_mtime);

    // Only the WAL mtime changes: reuse is refused again.
    set_mtime(&wal, 20);
    let after_wal_mtime = manager.open_connection(&db).unwrap();
    let dir3 = manager.cached_dir(&db).unwrap();
    assert_ne!(dir3, dir2);
    assert_eq!(manager.copy_count(), 3);
    assert!(!dir2.exists());
    assert_eq!(query_keep(&after_wal_mtime, &db), "AAAA");
    drop(after_wal_mtime);

    // Equal-length raw content change plus a new database mtime: the new snapshot must contain
    // the changed `BBBB` value. A fingerprint comparison that ignored `db_modified` would reuse
    // the old copy and fail here, killing that mutation.
    let bytes = fs::read(&db).unwrap();
    let marker = b"AAAA";
    let positions = bytes
        .windows(marker.len())
        .enumerate()
        .filter_map(|(index, window)| (window == marker).then_some(index))
        .collect::<Vec<_>>();
    assert_eq!(positions.len(), 1, "fixture must contain one unique marker");
    let mut changed = bytes.clone();
    changed[positions[0]..positions[0] + 4].copy_from_slice(b"BBBB");
    fs::write(&db, changed).unwrap();
    set_mtime(&db, 30);
    let after_content = manager.open_connection(&db).unwrap();
    let dir4 = manager.cached_dir(&db).unwrap();
    assert_ne!(dir4, dir3);
    assert_eq!(manager.copy_count(), 4);
    assert!(!dir3.exists());
    assert_eq!(
        query_keep(&after_content, &db),
        "BBBB",
        "the refreshed snapshot must contain the changed database content"
    );
    drop(after_content);

    // A real append/checkpoint generation change (new WAL header and content) invalidates too.
    write_wal_fixture_files(&db, "second-generation");
    let after_generation = manager.open_connection(&db).unwrap();
    let dir5 = manager.cached_dir(&db).unwrap();
    assert_ne!(dir5, dir4);
    assert_eq!(manager.copy_count(), 5);
    assert!(!dir4.exists());
    assert_eq!(query_keep(&after_generation, &db), "AAAA");
}

/// WAL disappearance or a zero-byte WAL invalidates an existing cached snapshot and switches
/// to the `immutable=1` path without copying a new snapshot; a source that never had a WAL
/// never creates one either.
#[test]
fn wal_disappearance_or_zero_bytes_invalidates_snapshot_and_uses_immutable() {
    let clock = FakeClock::new();
    for zero_bytes in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let db = make_wal_fixture(root.path(), "wal_switch");
        let wal = wal_path(&db);
        let manager = test_manager(root.path(), Arc::clone(&clock));
        let first = manager.open_connection(&db).unwrap();
        let dir1 = manager.cached_dir(&db).unwrap();
        assert_eq!(query_keep(&first, &db), "AAAA");
        drop(first);

        if zero_bytes {
            fs::write(&wal, []).unwrap();
        } else {
            fs::remove_file(&wal).unwrap();
        }
        let immutable = manager.open_connection(&db).unwrap();
        assert_eq!(immutable.snapshot_db_path(), None);
        assert_eq!(manager.cached_len(), 0);
        assert!(
            !dir1.exists(),
            "invalidated snapshot directory must be removed"
        );
        assert_eq!(manager.copy_count(), 1, "immutable path must not copy");
        assert_eq!(query_keep(&immutable, &db), "AAAA");
        assert!(snapshot_dirs(&root.path().join("native-session-snapshots")).is_empty());
        drop(immutable);
    }

    // A fresh store with no WAL never creates any snapshot directory.
    let plain_root = tempfile::tempdir().unwrap();
    let plain_db = plain_root.path().join("plain.db");
    Connection::open(&plain_db)
        .unwrap()
        .execute_batch("CREATE TABLE keep (id INTEGER PRIMARY KEY, v TEXT); INSERT INTO keep VALUES (1, 'AAAA');")
        .unwrap();
    let plain_manager = test_manager(plain_root.path(), Arc::clone(&clock));
    let plain = plain_manager.open_connection(&plain_db).unwrap();
    assert_eq!(plain.snapshot_db_path(), None);
    assert_eq!(plain_manager.copy_count(), 0);
    assert!(snapshot_dirs(&plain_root.path().join("native-session-snapshots")).is_empty());
}

/// Concurrent misses for the same source path merge into a single copy; every caller receives a
/// connection backed by the same cached snapshot directory.
#[test]
fn concurrent_same_path_misses_copy_once() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let db = make_wal_fixture(root.path(), "concurrent");
    let manager = test_manager(root.path(), Arc::clone(&clock));
    let start = Arc::new(Barrier::new(5));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let manager = manager.clone();
        let db = db.clone();
        let barrier = Arc::clone(&start);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            let connection = manager.open_connection(&db).unwrap();
            assert_eq!(query_keep(&connection, &db), "AAAA");
        }));
    }
    start.wait();
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(manager.copy_count(), 1, "same path must be copied once");
    assert_eq!(manager.cached_len(), 1);
    assert_eq!(
        snapshot_dirs(&root.path().join("native-session-snapshots")).len(),
        1
    );
}

/// A copy whose source changed between the database and WAL copies returns
/// `SnapshotInconsistent` and never enters the cache; an oversized store returns
/// `StoreTooLarge` without copying or caching.
#[test]
fn failed_copies_are_not_cached() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let db = make_wal_fixture(root.path(), "inconsistent");
    let manager = test_manager(root.path(), Arc::clone(&clock));
    let db_for_hook = db.clone();
    let mut hook = || {
        let mut body = fs::read(&db_for_hook).unwrap();
        body.extend_from_slice(&[0u8; 64]);
        fs::write(&db_for_hook, body).unwrap();
    };
    let result = manager.open_with_hook(&db, &mut hook);
    assert!(matches!(
        result,
        Err(SessionStoreError::SnapshotInconsistent { .. })
    ));
    assert_eq!(manager.cached_len(), 0);
    assert!(snapshot_dirs(&root.path().join("native-session-snapshots")).is_empty());
    drop(result);

    // A subsequent normal open succeeds and caches.
    let connection = manager.open_connection(&db).unwrap();
    assert_eq!(manager.cached_len(), 1);
    assert_eq!(query_keep(&connection, &db), "AAAA");
    drop(connection);

    let too_large_root = tempfile::tempdir().unwrap();
    let too_large_db = too_large_root.path().join("big.db");
    Connection::open(&too_large_db)
        .unwrap()
        .execute_batch("CREATE TABLE keep (id INTEGER PRIMARY KEY, v TEXT);")
        .unwrap();
    let wal = wal_path(&too_large_db);
    let file = fs::File::create(&wal).unwrap();
    file.set_len(MAX_SNAPSHOT_BYTES + 1).unwrap();
    drop(file);
    let too_large = test_manager(too_large_root.path(), Arc::clone(&clock));
    let error = too_large.open_connection(&too_large_db).unwrap_err();
    assert!(matches!(
        error,
        SessionStoreError::StoreTooLarge { limit_bytes, .. } if limit_bytes == MAX_SNAPSHOT_BYTES
    ));
    assert_eq!(too_large.copy_count(), 0);
    assert_eq!(too_large.cached_len(), 0);
    assert!(snapshot_dirs(&too_large_root.path().join("native-session-snapshots")).is_empty());
}

fn create_directory_link(target: &Path, link: &Path) -> bool {
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status();
        matches!(status, Ok(status) if status.success())
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link);
        false
    }
}

/// A root directory occupied by a regular file or a symlink/junction is rejected without being
/// followed or reused; snapshot reads fail with the I/O error that maps to `read_failed`.
#[test]
fn snapshot_root_placeholders_are_rejected() {
    let fixture_root = tempfile::tempdir().unwrap();
    let db = make_wal_fixture(fixture_root.path(), "placeholder");

    let file_root = tempfile::tempdir().unwrap();
    let blocked = file_root.path().join("native-session-snapshots");
    fs::write(&blocked, b"not a directory").unwrap();
    let manager = SnapshotManager::new_with_config(manager_config(
        file_root.path(),
        FakeClock::new(),
        SnapshotCachePolicy::PRODUCTION,
    ));
    let error = manager.open_connection(&db).unwrap_err();
    assert!(matches!(error, SessionStoreError::Io { .. }));
    assert_eq!(
        fs::read(&blocked).unwrap(),
        b"not a directory",
        "the placeholder must not be overwritten"
    );

    let link_root = tempfile::tempdir().unwrap();
    let target = link_root.path().join("target");
    fs::create_dir(&target).unwrap();
    let link = link_root.path().join("native-session-snapshots");
    if create_directory_link(&target, &link) {
        let manager = SnapshotManager::new_with_config(manager_config(
            link_root.path(),
            FakeClock::new(),
            SnapshotCachePolicy::PRODUCTION,
        ));
        let error = manager.open_connection(&db).unwrap_err();
        assert!(matches!(error, SessionStoreError::Io { .. }));
        assert!(
            fs::read_dir(&target).unwrap().next().is_none(),
            "link target must stay untouched"
        );
    }
}

/// A no-WAL OpenCode store keeps using the immutable read path when the snapshot root cannot
/// be initialized; only the WAL branch requires the private snapshot manager.
#[test]
fn managed_reads_without_wal_work_when_snapshot_root_setup_fails() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("opencode.db");
    Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT,
                title TEXT, time_created INTEGER, time_updated INTEGER, tokens_input INTEGER,
                tokens_output INTEGER, tokens_reasoning INTEGER, tokens_cache_read INTEGER,
                tokens_cache_write INTEGER, cost REAL, model TEXT);
             CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT,
                seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT);
             INSERT INTO session_v2 VALUES ('ses_1', NULL, '/repo', 'One', 1767225600000,
                1767225600000, 0, 0, 0, 0, 0, NULL, NULL);
             INSERT INTO session_message VALUES ('m1', 'ses_1', 'user', 0, 1767225600000,
                1767225600000, '{\"text\":\"hello\"}');",
        )
        .unwrap();
    assert!(!wal_path(&db).exists());
    let blocked = root.path().join("native-session-snapshots");
    fs::write(&blocked, b"not a directory").unwrap();
    let clock = FakeClock::new();
    let mut config = NativeSessionReaderConfig::production();
    config.clock = Arc::clone(&clock) as Arc<dyn NativeSessionClock>;
    config.snapshot_root = Some(blocked.clone());
    config.sweep_interval = None;
    let reader = NativeSessionReader::with_config(config);
    let store = NativeStore::OpenCode {
        database: db.clone(),
    };

    let listed = reader.list_sessions(&store).unwrap();
    assert_eq!(listed.sessions.len(), 1);
    assert!(reader.session_summary(&store, "ses_1").unwrap().is_some());
    let read = reader.read_transcript(&store, "ses_1", 0, 50).unwrap();
    assert_eq!(read.transcript.entries.len(), 1);
    assert!(!wal_path(&db).exists());
    assert!(!root.path().join("opencode.db-shm").exists());
    assert_eq!(fs::read(&blocked).unwrap(), b"not a directory");
    reader.shutdown();

    let wal_root = tempfile::tempdir().unwrap();
    let wal_db = make_wal_fixture(wal_root.path(), "blocked_wal");
    let wal_blocked = wal_root.path().join("native-session-snapshots");
    fs::write(&wal_blocked, b"not a directory").unwrap();
    let mut wal_config = NativeSessionReaderConfig::production();
    wal_config.clock = Arc::clone(&clock) as Arc<dyn NativeSessionClock>;
    wal_config.snapshot_root = Some(wal_blocked);
    wal_config.sweep_interval = None;
    let wal_reader = NativeSessionReader::with_config(wal_config);
    let error = wal_reader
        .list_sessions(&NativeStore::OpenCode { database: wal_db })
        .unwrap_err();
    assert!(matches!(error, SessionStoreError::Io { .. }));
    wal_reader.shutdown();
}

/// Snapshot root, instance, holder and snapshot directories and files are owner-private:
/// 0700 directories and 0600 files on Unix (including resetting a 0644 source copy and any
/// SQLite sidecars), and a single current-user-only DACL on Windows.
#[test]
fn snapshot_files_and_directories_are_private_to_current_user() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let db = make_wal_fixture(root.path(), "private");
    let wal = wal_path(&db);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&db, fs::Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(&wal, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let source_before = (
        fs::read(&db).unwrap(),
        fs::read(&wal).unwrap(),
        fs::metadata(&db).unwrap().permissions(),
    );
    let source_entries = {
        let mut names = fs::read_dir(root.path())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        names
    };

    let manager = test_manager(root.path(), Arc::clone(&clock));
    let ora_root = root.path().join("native-session-snapshots");
    let connection = manager.open_connection(&db).unwrap();
    assert_eq!(query_keep(&connection, &db), "AAAA");
    let snapshot_dir = manager.cached_dir(&db).unwrap();
    let instance_dir = snapshot_dir.parent().unwrap().to_path_buf();
    let holders = holder_dirs(&ora_root);
    assert_eq!(holders.len(), 1);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&ora_root), 0o700);
        assert_eq!(mode(&instance_dir), 0o700);
        assert_eq!(mode(&snapshot_dir), 0o700);
        assert_eq!(mode(&holders[0]), 0o700);
        assert_eq!(mode(&snapshot_dir.join("opencode.db")), 0o600);
        assert_eq!(mode(&snapshot_dir.join("opencode.db-wal")), 0o600);
        for entry in fs::read_dir(&snapshot_dir).unwrap().flatten() {
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            if metadata.is_dir() {
                assert_eq!(mode(&path), 0o700, "directory {:?} must be 0700", path);
            } else {
                assert_eq!(
                    mode(&path) & 0o077,
                    0,
                    "snapshot file {:?} must be owner-only",
                    path
                );
            }
        }
    }
    #[cfg(windows)]
    {
        assert!(super::windows_fs::is_restricted_to_current_user(&ora_root).unwrap());
        assert!(super::windows_fs::is_restricted_to_current_user(&instance_dir).unwrap());
        assert!(super::windows_fs::is_restricted_to_current_user(&snapshot_dir).unwrap());
        assert!(super::windows_fs::is_restricted_to_current_user(&holders[0]).unwrap());
        for entry in fs::read_dir(&snapshot_dir).unwrap().flatten() {
            assert!(
                super::windows_fs::is_restricted_to_current_user(&entry.path()).unwrap(),
                "snapshot file {:?} must be restricted to the current user",
                entry.path()
            );
        }
    }

    // The external store is byte-for-byte unchanged, keeps its 0644 mode, and has no sidecars.
    assert_eq!(fs::read(&db).unwrap(), source_before.0);
    assert_eq!(fs::read(&wal).unwrap(), source_before.1);
    assert_eq!(fs::metadata(&db).unwrap().permissions(), source_before.2);
    let mut names_after = fs::read_dir(root.path())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    names_after.retain(|name| name != "native-session-snapshots");
    names_after.sort();
    assert_eq!(names_after, source_entries);
}

/// The snapshot cache keeps at most 4 entries by default, evicts LRU on the entry cap and
/// byte cap, and keeps an exactly-full byte cap without eviction.
#[test]
fn snapshot_cache_respects_entry_and_byte_limits_with_lru() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let dir = root.path().join("dbs");
    let databases = (0..5)
        .map(|index| make_wal_fixture(&dir, &format!("db{index}")))
        .collect::<Vec<_>>();
    let manager = test_manager(root.path(), Arc::clone(&clock));
    for db in &databases[..4] {
        drop(manager.open_connection(db).unwrap());
    }
    assert_eq!(manager.cached_len(), 4);
    let dirs = databases[..4]
        .iter()
        .map(|db| manager.cached_dir(db).unwrap())
        .collect::<Vec<_>>();
    // Touch database 0 so database 1 is least recently used.
    clock.advance(Duration::from_secs(1));
    drop(manager.open_connection(&databases[0]).unwrap());
    clock.advance(Duration::from_secs(1));
    drop(manager.open_connection(&databases[4]).unwrap());
    assert_eq!(manager.cached_len(), 4);
    assert!(manager.cached_dir(&databases[0]).is_some());
    assert!(manager.cached_dir(&databases[1]).is_none());
    assert!(
        !dirs[1].exists(),
        "evicted snapshot directory must be deleted"
    );
    assert!(manager.cached_dir(&databases[2]).is_some());
    assert!(manager.cached_dir(&databases[3]).is_some());
    assert!(manager.cached_dir(&databases[4]).is_some());

    // Byte cap: two copies fit exactly; inserting a third evicts the least recently used one.
    let byte_root = tempfile::tempdir().unwrap();
    let byte_dir = byte_root.path().join("dbs");
    let source = make_wal_fixture(&byte_dir, "base");
    let entry_bytes =
        fs::metadata(&source).unwrap().len() + fs::metadata(wal_path(&source)).unwrap().len();
    let mut byte_dbs = vec![source];
    for index in 1..3 {
        let db = byte_dir.join(format!("copy{index}.db"));
        fs::copy(&byte_dbs[0], &db).unwrap();
        fs::copy(wal_path(&byte_dbs[0]), wal_path(&db)).unwrap();
        byte_dbs.push(db);
    }
    let policy = SnapshotCachePolicy {
        max_bytes: entry_bytes * 2,
        max_entries: 10,
        ..SnapshotCachePolicy::PRODUCTION
    };
    let byte_manager = SnapshotManager::new_with_config(manager_config(
        byte_root.path(),
        Arc::clone(&clock),
        policy,
    ));
    drop(byte_manager.open_connection(&byte_dbs[0]).unwrap());
    drop(byte_manager.open_connection(&byte_dbs[1]).unwrap());
    assert_eq!(
        byte_manager.cached_len(),
        2,
        "exactly full byte cap keeps both entries"
    );
    assert_eq!(byte_manager.cached_bytes(), entry_bytes * 2);
    let first_dir = byte_manager.cached_dir(&byte_dbs[0]).unwrap();
    clock.advance(Duration::from_secs(1));
    drop(byte_manager.open_connection(&byte_dbs[0]).unwrap());
    clock.advance(Duration::from_secs(1));
    drop(byte_manager.open_connection(&byte_dbs[2]).unwrap());
    assert_eq!(byte_manager.cached_len(), 2);
    assert_eq!(byte_manager.cached_bytes(), entry_bytes * 2);
    assert!(byte_manager.cached_dir(&byte_dbs[0]).is_some());
    assert!(byte_manager.cached_dir(&byte_dbs[1]).is_none());
    assert!(byte_manager.cached_dir(&byte_dbs[2]).is_some());
    assert!(first_dir.exists());
}

/// Replacing a snapshot on fingerprint invalidation also defers deletion of the old directory
/// until the last connection that still references it closes, without interrupting its query.
#[test]
fn invalidation_defers_old_snapshot_until_connection_drops() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let db = make_wal_fixture(root.path(), "invalidate_inflight");
    let manager = test_manager(root.path(), Arc::clone(&clock));
    let held = manager.open_connection(&db).unwrap();
    let old_dir = manager.cached_dir(&db).unwrap();
    set_mtime(&db, 15);
    let replacement = manager.open_connection(&db).unwrap();
    let new_dir = manager.cached_dir(&db).unwrap();
    assert_ne!(new_dir, old_dir);
    assert!(
        old_dir.exists(),
        "old snapshot must survive while its connection is open"
    );
    assert_eq!(query_keep(&held, &db), "AAAA");
    assert_eq!(query_keep(&replacement, &db), "AAAA");
    drop(replacement);
    assert!(old_dir.exists());
    drop(held);
    assert!(!old_dir.exists());
}

/// Eviction removes the cache entry immediately but defers directory deletion until the last
/// in-flight connection drops; the in-flight query is not interrupted.
#[test]
fn eviction_defers_deletion_until_inflight_connection_drops() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let dir = root.path().join("dbs");
    let databases = (0..5)
        .map(|index| make_wal_fixture(&dir, &format!("db{index}")))
        .collect::<Vec<_>>();
    let manager = test_manager(root.path(), Arc::clone(&clock));
    let held = manager.open_connection(&databases[0]).unwrap();
    let held_dir = manager.cached_dir(&databases[0]).unwrap();
    for db in &databases[1..4] {
        clock.advance(Duration::from_secs(1));
        drop(manager.open_connection(db).unwrap());
    }
    assert_eq!(manager.cached_len(), 4);
    clock.advance(Duration::from_secs(1));
    drop(manager.open_connection(&databases[4]).unwrap());
    assert_eq!(manager.cached_len(), 4);
    assert!(manager.cached_dir(&databases[0]).is_none());
    assert!(
        held_dir.exists(),
        "in-flight connection's snapshot directory must survive eviction"
    );
    assert_eq!(query_keep(&held, &databases[0]), "AAAA");
    drop(held);
    assert!(
        !held_dir.exists(),
        "snapshot directory is deleted once the last connection closes"
    );
}

/// Idle expiry (15 s) is refreshed by reuse; absolute expiry (60 s) is not extended by hits and
/// both are enforced by the active sweep without requiring a subsequent read.
#[test]
fn snapshot_idle_and_absolute_expiry_are_active() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let db = make_wal_fixture(root.path(), "expiry");
    let manager = test_manager(root.path(), Arc::clone(&clock));

    drop(manager.open_connection(&db).unwrap());
    let dir1 = manager.cached_dir(&db).unwrap();
    assert_eq!(manager.copy_count(), 1);
    clock.advance(Duration::from_secs(14));
    drop(manager.open_connection(&db).unwrap());
    assert_eq!(manager.copy_count(), 1, "hit within idle TTL reuses");
    assert_eq!(manager.cached_dir(&db).as_deref(), Some(dir1.as_path()));
    clock.advance(Duration::from_secs(14));
    assert_eq!(manager.sweep_expired(), 0);
    clock.advance(Duration::from_secs(1));
    assert_eq!(manager.sweep_expired(), 1);
    assert_eq!(manager.cached_len(), 0);
    assert!(!dir1.exists());
    drop(manager.open_connection(&db).unwrap());
    assert_eq!(manager.copy_count(), 2);
    let dir2 = manager.cached_dir(&db).unwrap();
    assert_ne!(dir2, dir1);

    // Absolute cap: reuse every 10 seconds until the copy is 60 seconds old.
    let abs_root = tempfile::tempdir().unwrap();
    let abs_clock = FakeClock::new();
    let abs_db = make_wal_fixture(abs_root.path(), "absolute");
    let abs_manager = test_manager(abs_root.path(), Arc::clone(&abs_clock));
    drop(abs_manager.open_connection(&abs_db).unwrap());
    let abs_dir = abs_manager.cached_dir(&abs_db).unwrap();
    for _ in 0..5 {
        abs_clock.advance(Duration::from_secs(10));
        drop(abs_manager.open_connection(&abs_db).unwrap());
        assert_eq!(abs_manager.copy_count(), 1);
        assert_eq!(abs_manager.sweep_expired(), 0);
    }
    abs_clock.advance(Duration::from_secs(9));
    drop(abs_manager.open_connection(&abs_db).unwrap());
    assert_eq!(abs_manager.copy_count(), 1);
    abs_clock.advance(Duration::from_secs(1));
    assert_eq!(abs_manager.sweep_expired(), 1);
    assert_eq!(abs_manager.cached_len(), 0);
    assert!(!abs_dir.exists());
    drop(abs_manager.open_connection(&abs_db).unwrap());
    assert_eq!(abs_manager.copy_count(), 2);
    assert_ne!(abs_manager.cached_dir(&abs_db).unwrap(), abs_dir);
}

/// The host reader's background sweeper actively deletes expired snapshots without reads.
#[test]
fn reader_sweeper_removes_expired_snapshot_without_further_reads() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let staging = tempfile::tempdir().unwrap();
    let staged_db = staging.path().join("opencode.db");
    let writer = Connection::open(&staged_db).unwrap();
    writer
        .pragma_update(/*schema_name*/ None, "journal_mode", "WAL")
        .unwrap();
    writer
        .execute_batch(
            "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT,
                title TEXT, time_created INTEGER, time_updated INTEGER, tokens_input INTEGER,
                tokens_output INTEGER, tokens_reasoning INTEGER, tokens_cache_read INTEGER,
                tokens_cache_write INTEGER, cost REAL, model TEXT);
             CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT,
                seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT);
             INSERT INTO session_v2 VALUES ('ses_1', NULL, '/repo', 'One', 1767225600000,
                1767225600000, 0, 0, 0, 0, 0, NULL, NULL);
             PRAGMA wal_checkpoint(TRUNCATE);
             INSERT INTO session_v2 VALUES ('ses_2', NULL, '/repo', 'Two', 1767225600000,
                1767225600000, 0, 0, 0, 0, 0, NULL, NULL);",
        )
        .unwrap();
    let db = root.path().join("opencode.db");
    fs::copy(&staged_db, &db).unwrap();
    fs::copy(staging.path().join("opencode.db-wal"), wal_path(&db)).unwrap();
    drop(writer);
    let store = NativeStore::OpenCode {
        database: db.clone(),
    };
    let mut config = NativeSessionReaderConfig::production();
    config.clock = Arc::clone(&clock) as Arc<dyn NativeSessionClock>;
    config.snapshot_root = Some(root.path().join("native-session-snapshots"));
    config.sweep_interval = Some(Duration::from_millis(5));
    let reader = NativeSessionReader::with_config(config);
    let listed = reader.list_sessions(&store).unwrap();
    assert_eq!(listed.sessions.len(), 2);
    let ora_root = root.path().join("native-session-snapshots");
    assert_eq!(snapshot_dirs(&ora_root).len(), 1);
    clock.advance(Duration::from_secs(15));
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !snapshot_dirs(&ora_root).is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "background snapshot sweep did not run"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    reader.shutdown();
    assert!(instance_dirs(&ora_root).is_empty());
    assert!(holder_dirs(&ora_root).is_empty());
}

/// Normal shutdown clears the cache and deletes this instance's snapshot directories, instance
/// directory, lock file and hidden holder; in-flight connections keep their snapshot until the
/// last one closes, without being interrupted.
#[test]
fn shutdown_cleans_up_and_defers_until_inflight_connection_drops() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let db = make_wal_fixture(root.path(), "shutdown");
    let manager = test_manager(root.path(), Arc::clone(&clock));
    let held = manager.open_connection(&db).unwrap();
    let snapshot_dir = manager.cached_dir(&db).unwrap();
    let instance_dir = snapshot_dir.parent().unwrap().to_path_buf();
    let holder = holder_dirs(&root.path().join("native-session-snapshots"))
        .pop()
        .unwrap();

    manager.shutdown();
    assert_eq!(manager.cached_len(), 0);
    assert!(
        snapshot_dir.exists(),
        "in-flight snapshot must survive shutdown until closed"
    );
    assert_eq!(query_keep(&held, &db), "AAAA");
    drop(held);
    assert!(!snapshot_dir.exists());
    assert!(!instance_dir.exists());
    assert!(!holder.exists());
    assert!(!holder.join("instance.lock").exists());
    manager.shutdown();

    // With no outstanding references, shutdown removes everything immediately.
    let plain_root = tempfile::tempdir().unwrap();
    let plain_db = make_wal_fixture(plain_root.path(), "plain_shutdown");
    let plain_manager = test_manager(plain_root.path(), Arc::clone(&clock));
    drop(plain_manager.open_connection(&plain_db).unwrap());
    let plain_root_path = plain_root.path().join("native-session-snapshots");
    plain_manager.shutdown();
    assert!(snapshot_dirs(&plain_root_path).is_empty());
    assert!(instance_dirs(&plain_root_path).is_empty());
    assert!(holder_dirs(&plain_root_path).is_empty());
}

/// Startup sweeps remove terminated instances while skipping live locked instances; direct
/// sweeps leave staging directories and unrecognized entries untouched.
#[test]
fn startup_sweep_removes_terminated_instances_and_skips_live() {
    let root = tempfile::tempdir().unwrap();
    let ora_root = root.path().join("native-session-snapshots");
    fs::create_dir_all(&ora_root).unwrap();

    let seed = |name: &str| {
        (
            ora_root.join(format!("{STAGING_PREFIX}{name}")),
            ora_root.join(format!("{PUBLISHED_INSTANCE_PREFIX}{name}")),
        )
    };
    let (stale_holder, stale_dir) = seed("stale");
    fs::create_dir_all(stale_holder.join("instance")).unwrap();
    fs::write(stale_holder.join("instance.lock"), b"").unwrap();
    fs::rename(stale_holder.join("instance"), &stale_dir).unwrap();
    fs::create_dir_all(stale_dir.join("snapshot-old")).unwrap();
    fs::write(stale_dir.join("snapshot-old/opencode.db"), b"old").unwrap();

    let (live_holder, live_dir) = seed("live");
    fs::create_dir_all(live_holder.join("instance")).unwrap();
    fs::write(live_holder.join("instance.lock"), b"").unwrap();
    fs::rename(live_holder.join("instance"), &live_dir).unwrap();
    fs::create_dir_all(live_dir.join("snapshot-live")).unwrap();
    fs::write(live_dir.join("snapshot-live/opencode.db"), b"live").unwrap();
    let live_lock_path = live_holder.join("instance.lock");
    let live_lock = {
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0x1 | 0x2 | 0x4);
        }
        let file = options.open(&live_lock_path).unwrap();
        file.try_lock().unwrap();
        file
    };

    let fixture_db = root.path().join("fixture.db");
    write_wal_fixture_files(&fixture_db, "wal");
    let manager = test_manager(root.path(), FakeClock::new());
    assert!(!stale_dir.exists());
    assert!(!stale_holder.exists());
    assert!(live_dir.exists(), "live instance must not be swept");
    assert!(live_lock_path.exists());
    // The starting instance can still read and use its own snapshot.
    let connection = manager.open_connection(&fixture_db).unwrap();
    assert_eq!(query_keep(&connection, &fixture_db), "AAAA");
    drop(connection);
    drop(manager);
    assert_eq!(
        instance_dirs(&ora_root),
        vec![live_dir.clone()],
        "the manager's own instance is cleaned while the live instance remains"
    );
    assert_eq!(holder_dirs(&ora_root), vec![live_holder.clone()]);

    // Once the live lock is released, the next sweep removes the terminated instance.
    drop(live_lock);
    sweep_published_instances(&ora_root);
    assert!(!live_dir.exists());
    assert!(!live_holder.exists());
}

/// Concurrent startup sweep vs. new instance creation: while a new instance is still in its
/// hidden staging directory with a held lock, the sweep ignores it; after atomic publication it
/// sees the published directory and skips it because the lock is busy.
#[test]
fn sweep_vs_staging_publish_window_is_deterministic() {
    let root = tempfile::tempdir().unwrap();
    let ora_root = root.path().join("native-session-snapshots");
    fs::create_dir_all(&ora_root).unwrap();
    let holder = ora_root.join(".staging-window");
    fs::create_dir_all(holder.join("instance")).unwrap();
    fs::write(holder.join("instance.lock"), b"").unwrap();
    let lock_path = holder.join("instance.lock");
    let lock = {
        let mut options = fs::OpenOptions::new();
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
    // Still in staging: skipped entirely.
    sweep_published_instances(&ora_root);
    assert!(holder.exists());
    assert!(holder.join("instance").exists());

    // Atomic publish while the lock is held: the sweep finds the published directory and sees
    // a busy lock, so it skips it as a live instance.
    let published = ora_root.join("instance-window");
    fs::rename(holder.join("instance"), &published).unwrap();
    sweep_published_instances(&ora_root);
    assert!(published.exists());
    assert!(holder.exists());

    // Once the creator dies/releases, the same directory becomes sweepable.
    drop(lock);
    sweep_published_instances(&ora_root);
    assert!(!published.exists());
    assert!(!holder.exists());
}

/// Reusing a snapshot through the reader's list, summary and transcript page paths observes one
/// snapshot directory and one copy for the whole unchanged interaction.
#[test]
fn reader_reuses_one_snapshot_across_list_summary_and_pages() {
    let root = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let staging = tempfile::tempdir().unwrap();
    let staged_db = staging.path().join("opencode.db");
    let writer = Connection::open(&staged_db).unwrap();
    writer
        .pragma_update(/*schema_name*/ None, "journal_mode", "WAL")
        .unwrap();
    writer
        .execute_batch(
            "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT,
                title TEXT, time_created INTEGER, time_updated INTEGER, tokens_input INTEGER,
                tokens_output INTEGER, tokens_reasoning INTEGER, tokens_cache_read INTEGER,
                tokens_cache_write INTEGER, cost REAL, model TEXT);
             CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT,
                seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT);
             INSERT INTO session_v2 VALUES ('ses_1', NULL, '/repo', 'One', 1767225600000,
                1767225600000, 0, 0, 0, 0, 0, NULL, NULL);
             INSERT INTO session_message VALUES ('m1', 'ses_1', 'user', 0, 1767225600000,
                1767225600000, '{\"text\":\"hello\"}');
             INSERT INTO session_message VALUES ('m2', 'ses_1', 'assistant', 1, 1767225601000,
                1767225601000, '{\"agent\":\"build\",\"model\":{\"id\":\"m\"},\"content\":[{\"type\":\"text\",\"text\":\"hi\"}]}');
             PRAGMA wal_checkpoint(TRUNCATE);
             INSERT INTO session_message VALUES ('m3', 'ses_1', 'user', 2, 1767225602000,
                1767225602000, '{\"text\":\"later\"}');",
        )
        .unwrap();
    let db = root.path().join("opencode.db");
    fs::copy(&staged_db, &db).unwrap();
    fs::copy(staging.path().join("opencode.db-wal"), wal_path(&db)).unwrap();
    drop(writer);
    let store = NativeStore::OpenCode {
        database: db.clone(),
    };
    let mut config = NativeSessionReaderConfig::production();
    config.clock = Arc::clone(&clock) as Arc<dyn NativeSessionClock>;
    config.snapshot_root = Some(root.path().join("native-session-snapshots"));
    config.sweep_interval = None;
    let reader = NativeSessionReader::with_config(config);
    let ora_root = root.path().join("native-session-snapshots");

    assert_eq!(reader.list_sessions(&store).unwrap().sessions.len(), 1);
    let dir_after_list = snapshot_dirs(&ora_root);
    assert_eq!(dir_after_list.len(), 1);
    assert!(reader.session_summary(&store, "ses_1").unwrap().is_some());
    assert_eq!(snapshot_dirs(&ora_root), dir_after_list);
    let mut offset = 0;
    loop {
        let page = reader.read_transcript(&store, "ses_1", offset, 1).unwrap();
        assert_eq!(snapshot_dirs(&ora_root), dir_after_list);
        match page.next_offset {
            Some(next) => offset = next,
            None => break,
        }
    }
    reader.shutdown();
    assert!(snapshot_dirs(&ora_root).is_empty());
    assert!(instance_dirs(&ora_root).is_empty());
    assert!(holder_dirs(&ora_root).is_empty());
}
