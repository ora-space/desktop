//! Short-lived in-memory reuse of private SQLite WAL snapshots.
//!
//! Taking a snapshot copies both the main database and its WAL into a private temporary directory.
//! Reusing that snapshot while the source fingerprint stays unchanged lets consecutive list,
//! summary, and transcript pagination calls avoid copying the database on every request, while
//! invalidating and deleting the temporary directory as soon as the source changes, the TTL
//! elapses, or the cache evicts the entry.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::SnapshotFingerprint;

/// Maximum number of database snapshots retained simultaneously in memory.
const MAX_CACHED_SNAPSHOTS: usize = 4;

/// How long an unchanged snapshot stays reusable before its temporary directory is reclaimed.
const SNAPSHOT_TTL: Duration = Duration::from_secs(15);

/// A private temporary directory holding a materialized read-only SQLite snapshot.
///
/// Connections hold an `Arc<CachedSnapshot>` declared after their `rusqlite::Connection`, so
/// SQLite file handles always close before `TempDir::drop` deletes the directory (critical on
/// Windows where open handles block directory removal).
pub(super) struct CachedSnapshot {
    _dir: tempfile::TempDir,
    db_path: PathBuf,
}

impl CachedSnapshot {
    /// Wraps a newly created temporary directory and the database path inside it.
    pub(super) fn new(dir: tempfile::TempDir, db_path: PathBuf) -> Self {
        Self { _dir: dir, db_path }
    }

    /// Returns the path of the materialized database copy inside the private directory.
    pub(super) fn db_path(&self) -> &Path {
        &self.db_path
    }
}

/// One cached snapshot entry with its validating source fingerprint and freshness timestamps.
struct CacheEntry {
    fingerprint: SnapshotFingerprint,
    snapshot: Arc<CachedSnapshot>,
    created_at: Instant,
    last_used: Instant,
}

/// Bounded, TTL-expiring cache of private SQLite snapshots keyed by original database path.
pub(super) struct SnapshotCache {
    entries: HashMap<PathBuf, CacheEntry>,
    max_entries: usize,
    ttl: Duration,
}

impl SnapshotCache {
    /// Creates an empty cache with explicit capacity and TTL bounds.
    pub(super) fn new(max_entries: usize, ttl: Duration) -> Self {
        Self {
            entries: HashMap::new(),
            max_entries: max_entries.max(1),
            ttl,
        }
    }

    /// Returns a reusable snapshot when `db_path` matches `fingerprint` and has not expired.
    ///
    /// Expired entries across the cache and any stale entry for `db_path` whose fingerprint no
    /// longer matches are dropped immediately so their temporary directories are reclaimed.
    pub(super) fn get(
        &mut self,
        db_path: &Path,
        fingerprint: &SnapshotFingerprint,
        now: Instant,
    ) -> Option<Arc<CachedSnapshot>> {
        self.prune_expired(now);
        let stale = self
            .entries
            .get(db_path)
            .is_some_and(|entry| &entry.fingerprint != fingerprint);
        if stale {
            self.entries.remove(db_path);
            return None;
        }
        let entry = self.entries.get_mut(db_path)?;
        entry.last_used = now;
        Some(Arc::clone(&entry.snapshot))
    }

    /// Stores `snapshot` under `db_path`, evicting expired or least-recently-used entries to stay
    /// within capacity.
    pub(super) fn insert(
        &mut self,
        db_path: PathBuf,
        fingerprint: SnapshotFingerprint,
        snapshot: Arc<CachedSnapshot>,
        now: Instant,
    ) {
        self.prune_expired(now);
        self.entries.remove(&db_path);
        while self.entries.len() >= self.max_entries {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone());
            let Some(oldest) = oldest else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.entries.insert(
            db_path,
            CacheEntry {
                fingerprint,
                snapshot,
                created_at: now,
                last_used: now,
            },
        );
    }

    /// Removes any cached snapshot for `db_path` (for example when the live WAL disappears).
    pub(super) fn invalidate(&mut self, db_path: &Path) {
        self.entries.remove(db_path);
    }

    /// Drops every entry older than `self.ttl` so its temporary directory is cleaned up.
    fn prune_expired(&mut self, now: Instant) {
        let ttl = self.ttl;
        self.entries
            .retain(|_, entry| now.saturating_duration_since(entry.created_at) < ttl);
    }
}

/// Process-wide in-memory cache shared by stateless `NativeStore::OpenCode` readers.
pub(super) fn global_cache() -> &'static Mutex<SnapshotCache> {
    static CACHE: OnceLock<Mutex<SnapshotCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(SnapshotCache::new(MAX_CACHED_SNAPSHOTS, SNAPSHOT_TTL)))
}

#[cfg(test)]
mod tests {
    use super::{CachedSnapshot, SnapshotCache};
    use crate::sqlite::SnapshotFingerprint;
    use pretty_assertions::assert_eq;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// Builds a dummy fingerprint differentiated by `salt`.
    fn fingerprint(salt: u32) -> SnapshotFingerprint {
        SnapshotFingerprint {
            db_len: 4096,
            db_modified: None,
            db_change_counter: 1,
            db_version_valid_for: 1,
            wal_len: 4152,
            wal_modified: None,
            wal_header_len: 32,
            wal_magic: 0x377f_0682,
            wal_checkpoint_seq: 1,
            wal_salt1: salt,
            wal_salt2: salt.wrapping_add(1),
        }
    }

    /// Creates a real temporary directory wrapped in `CachedSnapshot` and returns its path.
    fn make_snapshot() -> (Arc<CachedSnapshot>, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let dir_path = dir.path().to_path_buf();
        let db_path = dir_path.join("opencode.db");
        std::fs::write(&db_path, []).unwrap();
        (Arc::new(CachedSnapshot::new(dir, db_path)), dir_path)
    }

    /// Matching fingerprints reuse the same snapshot directory; changing the fingerprint drops
    /// the stale entry and deletes its temporary directory immediately.
    #[test]
    fn reuses_matching_snapshot_and_cleans_up_on_invalidation() {
        let mut cache = SnapshotCache::new(4, Duration::from_secs(15));
        let key = PathBuf::from("/store/opencode.db");
        let fp1 = fingerprint(1);
        let (snap1, dir1) = make_snapshot();
        let t0 = Instant::now();
        cache.insert(key.clone(), fp1.clone(), snap1, t0);
        assert!(dir1.exists());

        // Same fingerprint hits and returns the exact same snapshot path.
        let hit = cache
            .get(&key, &fp1, t0 + Duration::from_secs(1))
            .expect("cache hit");
        assert_eq!(hit.db_path(), dir1.join("opencode.db"));
        drop(hit);

        // Changed fingerprint misses and cleans up the old temporary directory.
        let fp2 = fingerprint(2);
        assert!(cache.get(&key, &fp2, t0 + Duration::from_secs(2)).is_none());
        assert!(!dir1.exists(), "invalidated snapshot dir must be removed");
    }

    /// Expired entries are evicted and cleaned up once TTL elapses, and dropping the cache cleans
    /// up every remaining temporary directory.
    #[test]
    fn cleans_up_snapshots_on_expiry_eviction_and_drop() {
        let mut cache = SnapshotCache::new(2, Duration::from_secs(10));
        let t0 = Instant::now();
        let (s1, d1) = make_snapshot();
        let (s2, d2) = make_snapshot();
        let (s3, d3) = make_snapshot();
        cache.insert(PathBuf::from("/a.db"), fingerprint(1), s1, t0);
        cache.insert(
            PathBuf::from("/b.db"),
            fingerprint(2),
            s2,
            t0 + Duration::from_secs(1),
        );
        // Touch `/a.db` so `/b.db` becomes least recently used.
        assert!(
            cache
                .get(
                    &PathBuf::from("/a.db"),
                    &fingerprint(1),
                    t0 + Duration::from_secs(2)
                )
                .is_some()
        );
        // Inserting a third entry into a 2-slot cache evicts `/b.db`.
        cache.insert(
            PathBuf::from("/c.db"),
            fingerprint(3),
            s3,
            t0 + Duration::from_secs(3),
        );
        assert!(d1.exists());
        assert!(!d2.exists(), "LRU entry must be evicted and removed");
        assert!(d3.exists());

        // Past `/a.db`'s TTL, looking it up expires and deletes `d1`.
        assert!(
            cache
                .get(
                    &PathBuf::from("/a.db"),
                    &fingerprint(1),
                    t0 + Duration::from_secs(11)
                )
                .is_none()
        );
        assert!(!d1.exists(), "expired snapshot dir must be removed");
        assert!(d3.exists());

        // Dropping the cache reclaims any remaining snapshots.
        drop(cache);
        assert!(
            !d3.exists(),
            "remaining snapshot dir must be removed on drop"
        );
    }
}
