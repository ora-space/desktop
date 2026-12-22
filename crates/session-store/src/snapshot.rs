//! Owner-private, fingerprinted, bounded and actively expired OpenCode WAL snapshots.
//!
//! Snapshots live under the current user's application cache directory in the dedicated
//! `native-session-snapshots/` Ora subtree. Each Desktop instance owns one locked instance
//! directory published atomically from a hidden staging directory; the OS exclusive lock held
//! for the process lifetime proves liveness to the next startup's sweep. Cached snapshots are
//! reused only inside the same process for an identical full source fingerprint, bounded by
//! 256 MiB / 4 entries LRU and 15 s idle / 60 s absolute expiry, and removed on invalidation,
//! eviction, expiry, normal shutdown and terminated-instance startup sweeps.

pub(crate) mod instance;
pub(crate) mod private_fs;
pub(crate) use instance::SnapshotDir;
#[cfg(windows)]
mod windows_fs;

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::Connection;

use crate::cache_clock::{NativeSessionClock, SystemCacheClock};
use crate::flight::Flight;
pub use crate::snapshot::instance::default_snapshot_root;
use crate::snapshot::instance::{InstanceShared, sweep_published_instances};
use crate::sqlite::{
    DatabaseLayout, SnapshotFingerprint, UntouchedConnection, inspect_database_layout,
    snapshot_fingerprint, symlink_checked_metadata,
};
use crate::{
    MAX_SNAPSHOT_BYTES, SNAPSHOT_CACHE_ABSOLUTE_TTL, SNAPSHOT_CACHE_IDLE_TTL,
    SNAPSHOT_CACHE_MAX_ENTRIES, SessionStoreError,
};

/// Capacity and lifetime policy of the OpenCode snapshot cache. Production uses the contract
/// values; tests may inject smaller bounds while asserting the production constants separately.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SnapshotCachePolicy {
    /// Maximum combined copied bytes (`db_len + wal_len`) retained by the cache.
    pub max_bytes: u64,
    /// Maximum number of retained snapshot entries.
    pub max_entries: usize,
    /// Snapshot expires after this long since its last reuse.
    pub idle_ttl: Duration,
    /// Snapshot expires after this long since its copy was created; hits never extend this cap.
    pub absolute_ttl: Duration,
}

impl SnapshotCachePolicy {
    /// Production policy: 256 MiB, 4 entries, 15 s idle, 60 s absolute.
    pub const PRODUCTION: Self = Self {
        max_bytes: MAX_SNAPSHOT_BYTES,
        max_entries: SNAPSHOT_CACHE_MAX_ENTRIES,
        idle_ttl: SNAPSHOT_CACHE_IDLE_TTL,
        absolute_ttl: SNAPSHOT_CACHE_ABSOLUTE_TTL,
    };
}

impl Default for SnapshotCachePolicy {
    fn default() -> Self {
        Self::PRODUCTION
    }
}

/// Configuration used to create a snapshot manager; production uses defaults, tests inject a
/// private temp root, manual clock and optionally disable startup sweeping.
pub(crate) struct SnapshotManagerConfig {
    pub(crate) root: Option<PathBuf>,
    pub(crate) policy: SnapshotCachePolicy,
    pub(crate) clock: Arc<dyn NativeSessionClock>,
    pub(crate) startup_sweep: bool,
}

impl SnapshotManagerConfig {
    pub(crate) fn production() -> Self {
        Self {
            root: default_snapshot_root(&crate::process_env_lookup),
            policy: SnapshotCachePolicy::PRODUCTION,
            clock: Arc::new(SystemCacheClock::new()),
            startup_sweep: true,
        }
    }
}

#[derive(Clone)]
struct SetupFailure {
    path: PathBuf,
    kind: io::ErrorKind,
    message: Arc<str>,
}

impl SetupFailure {
    fn new(path: PathBuf, error: io::Error) -> Self {
        Self {
            path,
            kind: error.kind(),
            message: Arc::from(error.to_string()),
        }
    }

    fn to_error(&self) -> SessionStoreError {
        SessionStoreError::Io {
            path: self.path.clone(),
            source: io::Error::new(self.kind, self.message.to_string()),
        }
    }
}

struct CachedSnapshot {
    fingerprint: SnapshotFingerprint,
    dir: Arc<instance::SnapshotDir>,
    bytes: u64,
}

struct SnapshotEntry {
    snapshot: CachedSnapshot,
    created_at: Duration,
    last_used: Duration,
    access_seq: u64,
}

struct SnapshotCacheState {
    entries: HashMap<PathBuf, SnapshotEntry>,
    flights: HashMap<PathBuf, Arc<Flight>>,
    bytes: u64,
    seq: u64,
    closed: bool,
}

impl SnapshotCacheState {
    fn is_expired(
        &self,
        entry: &SnapshotEntry,
        now: Duration,
        policy: SnapshotCachePolicy,
    ) -> bool {
        now.saturating_sub(entry.last_used) >= policy.idle_ttl
            || now.saturating_sub(entry.created_at) >= policy.absolute_ttl
    }

    fn remove(&mut self, path: &Path) -> Option<CachedSnapshot> {
        let removed = self.entries.remove(path);
        if let Some(entry) = &removed {
            self.bytes = self.bytes.saturating_sub(entry.snapshot.bytes);
        }
        removed.map(|entry| entry.snapshot)
    }

    /// Inserts one snapshot, evicting least-recently-used entries until both the byte cap and
    /// entry cap are satisfied. Returns removed directory owners to release outside the lock.
    fn insert(
        &mut self,
        path: PathBuf,
        snapshot: CachedSnapshot,
        policy: SnapshotCachePolicy,
        now: Duration,
    ) -> Vec<CachedSnapshot> {
        let mut removed = Vec::new();
        if let Some(old) = self.remove(&path) {
            removed.push(old);
        }
        if policy.max_entries == 0 || snapshot.bytes > policy.max_bytes {
            removed.push(snapshot);
            return removed;
        }
        while self.entries.len() + 1 > policy.max_entries
            || self.bytes.saturating_add(snapshot.bytes) > policy.max_bytes
        {
            let Some(victim) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.access_seq)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(entry) = self.remove(&victim) {
                removed.push(entry);
            }
        }
        self.seq = self.seq.saturating_add(1);
        self.bytes = self.bytes.saturating_add(snapshot.bytes);
        self.entries.insert(
            path,
            SnapshotEntry {
                snapshot,
                created_at: now,
                last_used: now,
                access_seq: self.seq,
            },
        );
        removed
    }
}

struct ManagerState {
    instance: Arc<InstanceShared>,
    cache: Arc<Mutex<SnapshotCacheState>>,
    policy: SnapshotCachePolicy,
    clock: Arc<dyn NativeSessionClock>,
    closed: AtomicBool,
    #[cfg(test)]
    copies: std::sync::atomic::AtomicUsize,
}

/// Owning guard for one snapshot copy flight; publishing or dropping it wakes all waiters.
struct SnapshotFlightLeader {
    cache: Arc<Mutex<SnapshotCacheState>>,
    policy: SnapshotCachePolicy,
    clock: Arc<dyn NativeSessionClock>,
    path: PathBuf,
    flight: Arc<Flight>,
    finished: bool,
}

impl SnapshotFlightLeader {
    fn finish(mut self, snapshot: Option<CachedSnapshot>) {
        self.complete(snapshot);
    }

    fn complete(&mut self, snapshot: Option<CachedSnapshot>) {
        if self.finished {
            return;
        }
        self.finished = true;
        let mut removed = Vec::new();
        {
            let mut state = lock_unpoisoned(&self.cache);
            if let Some(snapshot) = snapshot
                && !state.closed
            {
                let now = self.clock.elapsed();
                removed = state.insert(self.path.clone(), snapshot, self.policy, now);
            }
            state.flights.remove(&self.path);
        }
        drop(removed);
        self.flight.finish();
    }
}

impl Drop for SnapshotFlightLeader {
    fn drop(&mut self) {
        self.complete(None);
    }
}

/// Snapshot cache and instance manager owned by the host's native-session lifecycle object.
#[derive(Clone)]
pub(crate) struct SnapshotManager {
    state: Option<Arc<ManagerState>>,
    failure: Option<SetupFailure>,
}

impl SnapshotManager {
    /// Builds a one-shot manager for low-level direct reads (same private root and cleanup
    /// rules, no startup sweep). The returned connection keeps the snapshot directory alive
    /// until it drops; the manager shuts its instance down when it drops.
    pub(crate) fn new_direct() -> Self {
        let mut config = SnapshotManagerConfig::production();
        config.startup_sweep = false;
        Self::new_with_config(config)
    }

    /// Builds a manager with an injected root, policy, clock and sweep toggle.
    pub(crate) fn new_with_config(config: SnapshotManagerConfig) -> Self {
        let Some(root) = config.root else {
            return Self {
                state: None,
                failure: Some(SetupFailure {
                    path: PathBuf::new(),
                    kind: io::ErrorKind::InvalidInput,
                    message: Arc::from("no per-user cache directory is available for snapshots"),
                }),
            };
        };
        if let Err(error) = instance::ensure_ora_root(&root) {
            return Self {
                state: None,
                failure: Some(SetupFailure::new(root, error)),
            };
        }
        if config.startup_sweep {
            sweep_published_instances(&root);
        }
        let instance = match InstanceShared::create(&root) {
            Ok(instance) => instance,
            Err(error) => {
                return Self {
                    state: None,
                    failure: Some(SetupFailure::new(root, error)),
                };
            }
        };
        Self {
            state: Some(Arc::new(ManagerState {
                instance,
                cache: Arc::new(Mutex::new(SnapshotCacheState {
                    entries: HashMap::new(),
                    flights: HashMap::new(),
                    bytes: 0,
                    seq: 0,
                    closed: false,
                })),
                policy: config.policy,
                clock: config.clock,
                closed: AtomicBool::new(false),
                #[cfg(test)]
                copies: std::sync::atomic::AtomicUsize::new(0),
            })),
            failure: None,
        }
    }

    fn state(&self) -> Result<&Arc<ManagerState>, SessionStoreError> {
        if let Some(failure) = &self.failure {
            return Err(failure.to_error());
        }
        match &self.state {
            Some(state) if !state.closed.load(Ordering::Acquire) => Ok(state),
            Some(_) | None => Err(SessionStoreError::Io {
                path: PathBuf::new(),
                source: io::Error::other("snapshot manager is shutting down"),
            }),
        }
    }

    /// Opens a read-only connection for `database`, reusing a cached snapshot only when the
    /// full source fingerprint is identical and the entry is neither idle- nor absolute-expired.
    pub(crate) fn open_connection(
        &self,
        database: &Path,
    ) -> Result<UntouchedConnection, SessionStoreError> {
        self.open_connection_with_hook(database, None)
    }

    fn open_connection_with_hook(
        &self,
        database: &Path,
        hook: Option<&mut dyn FnMut()>,
    ) -> Result<UntouchedConnection, SessionStoreError> {
        let mut hook = hook;
        loop {
            // Inspect the layout before touching the snapshot manager so a no-WAL database
            // keeps reading through `immutable=1` even when the snapshot root could not be
            // initialized; only the WAL branch requires the private snapshot manager.
            match inspect_database_layout(database)? {
                DatabaseLayout::Immutable { db_len } => {
                    // WAL disappeared or became zero bytes: invalidate any old snapshot and read
                    // directly with immutable=1 without creating a new snapshot.
                    if let Some(state) = &self.state {
                        state.invalidate(database);
                    }
                    return UntouchedConnection::open_immutable(database, db_len);
                }
                DatabaseLayout::Wal { wal_path } => {
                    let state = self.state()?;
                    let attempt = hook.take();
                    match state.try_open_wal(database, &wal_path, attempt)? {
                        WalAttempt::Opened(connection) => return Ok(connection),
                        WalAttempt::Retry => continue,
                    }
                }
            }
        }
    }

    /// Opens a WAL snapshot connection when the caller already inspected the layout as WAL.
    pub(crate) fn open_wal_connection(
        &self,
        database: &Path,
        wal_path: &Path,
        hook: Option<&mut dyn FnMut()>,
    ) -> Result<UntouchedConnection, SessionStoreError> {
        let state = self.state()?;
        let mut hook = hook;
        loop {
            let attempt = hook.take();
            match state.try_open_wal(database, wal_path, attempt)? {
                WalAttempt::Opened(connection) => return Ok(connection),
                WalAttempt::Retry => continue,
            }
        }
    }

    #[cfg(test)]
    fn open_with_hook(
        &self,
        database: &Path,
        hook: &mut dyn FnMut(),
    ) -> Result<UntouchedConnection, SessionStoreError> {
        self.open_connection_with_hook(database, Some(hook))
    }

    /// Removes every entry whose idle or absolute TTL has elapsed; returns the count removed.
    pub(crate) fn sweep_expired(&self) -> usize {
        let Some(state) = &self.state else {
            return 0;
        };
        let mut removed = Vec::new();
        {
            let mut cache = lock_unpoisoned(&state.cache);
            let now = state.clock.elapsed();
            let expired = cache
                .entries
                .iter()
                .filter(|(_, entry)| cache.is_expired(entry, now, state.policy))
                .map(|(path, _)| path.clone())
                .collect::<Vec<_>>();
            for path in expired {
                if let Some(snapshot) = cache.remove(&path) {
                    removed.push(snapshot);
                }
            }
        }
        let count = removed.len();
        drop(removed);
        count
    }

    /// Stops accepting new snapshots, drops every cached entry, and finalizes the instance once
    /// the last in-flight connection releases its shared snapshot directory.
    pub(crate) fn shutdown(&self) {
        if let Some(state) = &self.state {
            state.shutdown();
        }
    }

    #[cfg(test)]
    pub(crate) fn copy_count(&self) -> usize {
        self.state
            .as_ref()
            .map(|state| state.copies.load(Ordering::SeqCst))
            .unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn cached_len(&self) -> usize {
        self.state
            .as_ref()
            .map(|state| lock_unpoisoned(&state.cache).entries.len())
            .unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn cached_bytes(&self) -> u64 {
        self.state
            .as_ref()
            .map(|state| lock_unpoisoned(&state.cache).bytes)
            .unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn cached_dir(&self, database: &Path) -> Option<PathBuf> {
        self.state.as_ref().and_then(|state| {
            lock_unpoisoned(&state.cache)
                .entries
                .get(database)
                .map(|entry| entry.snapshot.dir.path().to_path_buf())
        })
    }
}

enum WalAttempt {
    Opened(UntouchedConnection),
    Retry,
}

impl ManagerState {
    /// Idempotently shuts the instance and cache down; called explicitly and on last owner
    /// drop so clones do not terminate the shared manager prematurely.
    fn shutdown(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.instance.begin_shutdown();
        let mut removed = Vec::new();
        {
            let mut cache = lock_unpoisoned(&self.cache);
            cache.closed = true;
            let paths = cache.entries.keys().cloned().collect::<Vec<_>>();
            for path in paths {
                if let Some(snapshot) = cache.remove(&path) {
                    removed.push(snapshot);
                }
            }
        }
        // Dropping the cache's shared directory owners outside both locks prevents a lock-order
        // inversion against the instance's finalize path.
        drop(removed);
    }

    fn invalidate(&self, database: &Path) {
        let removed = {
            let mut cache = lock_unpoisoned(&self.cache);
            cache.remove(database)
        };
        drop(removed);
    }

    fn try_open_wal(
        &self,
        database: &Path,
        wal_path: &Path,
        hook: Option<&mut dyn FnMut()>,
    ) -> Result<WalAttempt, SessionStoreError> {
        let current = snapshot_fingerprint(database, wal_path)?;
        if current.db_len.saturating_add(current.wal_len) > MAX_SNAPSHOT_BYTES {
            self.invalidate(database);
            return Err(SessionStoreError::StoreTooLarge {
                path: database.to_path_buf(),
                limit_bytes: MAX_SNAPSHOT_BYTES,
            });
        }
        let now = self.clock.elapsed();
        let mut removed = Vec::new();
        let probe = {
            let mut cache = lock_unpoisoned(&self.cache);
            if cache.closed {
                return Err(SessionStoreError::Io {
                    path: database.to_path_buf(),
                    source: io::Error::other("snapshot manager is shutting down"),
                });
            }
            let mut hit = None;
            if let Some(entry) = cache.entries.get(database) {
                let expired = cache.is_expired(entry, now, self.policy);
                let matches = entry.snapshot.fingerprint == current;
                if !expired && matches {
                    let dir = Arc::clone(&entry.snapshot.dir);
                    cache.seq = cache.seq.saturating_add(1);
                    let seq = cache.seq;
                    if let Some(entry) = cache.entries.get_mut(database) {
                        entry.last_used = now;
                        entry.access_seq = seq;
                    }
                    hit = Some(dir);
                } else if let Some(snapshot) = cache.remove(database) {
                    removed.push(snapshot);
                }
            }
            if let Some(dir) = hit {
                CacheProbe::Hit(dir)
            } else if let Some(flight) = cache.flights.get(database).cloned() {
                CacheProbe::Wait(flight)
            } else {
                let flight = Arc::new(Flight::new());
                cache
                    .flights
                    .insert(database.to_path_buf(), Arc::clone(&flight));
                CacheProbe::Leader(SnapshotFlightLeader {
                    cache: Arc::clone(&self.cache),
                    policy: self.policy,
                    clock: Arc::clone(&self.clock),
                    path: database.to_path_buf(),
                    flight,
                    finished: false,
                })
            }
        };
        drop(removed);
        match probe {
            CacheProbe::Hit(dir) => {
                let connection = open_snapshot_connection(&dir)?;
                Ok(WalAttempt::Opened(connection))
            }
            CacheProbe::Wait(flight) => {
                flight.wait();
                Ok(WalAttempt::Retry)
            }
            CacheProbe::Leader(leader) => {
                #[cfg(test)]
                self.copies
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                match copy_snapshot(&self.instance, database, wal_path, hook) {
                    Ok((dir, fingerprint)) => {
                        let connection = match open_snapshot_connection(&dir) {
                            Ok(connection) => connection,
                            Err(error) => {
                                leader.finish(None);
                                return Err(error);
                            }
                        };
                        let bytes = fingerprint.db_len.saturating_add(fingerprint.wal_len);
                        leader.finish(Some(CachedSnapshot {
                            fingerprint,
                            dir,
                            bytes,
                        }));
                        Ok(WalAttempt::Opened(connection))
                    }
                    Err(error) => {
                        leader.finish(None);
                        Err(error)
                    }
                }
            }
        }
    }
}

impl Drop for ManagerState {
    fn drop(&mut self) {
        self.shutdown();
    }
}

enum CacheProbe {
    Hit(Arc<instance::SnapshotDir>),
    Wait(Arc<Flight>),
    Leader(SnapshotFlightLeader),
}

fn open_snapshot_connection(
    dir: &Arc<instance::SnapshotDir>,
) -> Result<UntouchedConnection, SessionStoreError> {
    let db_path = dir.db_path();
    let connection = Connection::open(&db_path).map_err(|source| SessionStoreError::Sqlite {
        path: db_path.clone(),
        source,
    })?;
    private_fs::enforce_tree_private(dir.path()).map_err(|source| SessionStoreError::Io {
        path: dir.path().to_path_buf(),
        source,
    })?;
    Ok(UntouchedConnection::from_snapshot(
        connection,
        Arc::clone(dir),
    ))
}

/// Copies the source database and WAL into a fresh owner-private snapshot directory, verifies
/// the source fingerprint did not change mid-copy, and resets copied file permissions.
fn copy_snapshot(
    instance: &Arc<InstanceShared>,
    database: &Path,
    wal_path: &Path,
    mut hook: Option<&mut dyn FnMut()>,
) -> Result<(Arc<instance::SnapshotDir>, SnapshotFingerprint), SessionStoreError> {
    let _ = symlink_checked_metadata(database)?;
    let _ = symlink_checked_metadata(wal_path)?;
    let before = snapshot_fingerprint(database, wal_path)?;
    if before.db_len.saturating_add(before.wal_len) > MAX_SNAPSHOT_BYTES {
        return Err(SessionStoreError::StoreTooLarge {
            path: database.to_path_buf(),
            limit_bytes: MAX_SNAPSHOT_BYTES,
        });
    }
    let snapshot = instance
        .create_snapshot_dir()
        .map_err(|source| SessionStoreError::Io {
            path: database.to_path_buf(),
            source,
        })?;
    let snapshot_db = snapshot.db_path();
    fs::copy(database, &snapshot_db).map_err(|source| SessionStoreError::Io {
        path: database.to_path_buf(),
        source,
    })?;
    private_fs::enforce_file_private(&snapshot_db).map_err(|source| SessionStoreError::Io {
        path: snapshot_db.clone(),
        source,
    })?;
    if let Some(hook) = hook.as_mut() {
        hook();
    }
    let snapshot_wal = snapshot.wal_path();
    if let Err(source) = fs::copy(wal_path, &snapshot_wal) {
        // The live agent checkpointed and removed its WAL between the two copies.
        if source.kind() == io::ErrorKind::NotFound {
            return Err(SessionStoreError::SnapshotInconsistent {
                path: database.to_path_buf(),
            });
        }
        return Err(SessionStoreError::Io {
            path: wal_path.to_path_buf(),
            source,
        });
    }
    private_fs::enforce_file_private(&snapshot_wal).map_err(|source| SessionStoreError::Io {
        path: snapshot_wal,
        source,
    })?;
    let after = match snapshot_fingerprint(database, wal_path) {
        Ok(after) => after,
        Err(SessionStoreError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            return Err(SessionStoreError::SnapshotInconsistent {
                path: database.to_path_buf(),
            });
        }
        Err(error) => return Err(error),
    };
    if before != after {
        return Err(SessionStoreError::SnapshotInconsistent {
            path: database.to_path_buf(),
        });
    }
    private_fs::enforce_tree_private(snapshot.path()).map_err(|source| SessionStoreError::Io {
        path: snapshot.path().to_path_buf(),
        source,
    })?;
    Ok((snapshot, after))
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
