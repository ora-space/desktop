//! Host-owned native-session reader: transcript cache, snapshot manager, and active sweeper.
//!
//! The reader is the lifecycle object the Desktop backend holds for the process lifetime. It
//! owns the process-local JSONL transcript cache and the owner-private OpenCode snapshot cache,
//! starts the 5-second active-expiry sweeper when constructed, exposes explicit clock-driven
//! sweeps for deterministic tests, and stops the sweeper plus clears both caches on shutdown.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::cache_clock::{NativeSessionClock, SystemCacheClock};
use crate::snapshot::{
    SnapshotCachePolicy, SnapshotManager, SnapshotManagerConfig, default_snapshot_root,
};
use crate::transcript_budget::{
    SessionCandidates, SourceCandidate, TranscriptLimits, subagent_stem,
};
use crate::transcript_cache::{
    CacheAttempt, CachedTranscript, TranscriptCache, TranscriptCacheKey, TranscriptCachePolicy,
};
use crate::transcript_page::build_transcript_page;
use crate::{
    HARNESS_CLAUDE_CODE, HARNESS_CODEAGENTCLI, HARNESS_PI, NATIVE_SESSION_SWEEP_INTERVAL,
    NativeStore, SessionListRead, SessionStoreError, TranscriptRead,
};

/// Configuration of [`NativeSessionReader`]. Production uses [`Self::production`]; tests can
/// inject smaller budgets/policies, a temp snapshot root, a manual clock and disable or shorten
/// the background sweep interval.
pub struct NativeSessionReaderConfig {
    /// Per-file/session transcript window limits (production: 64 MiB / 128 MiB).
    pub transcript_limits: TranscriptLimits,
    /// Transcript cache capacity and TTL policy (production: 128 MiB, 30 s idle, 120 s absolute).
    pub transcript_cache: TranscriptCachePolicy,
    /// Snapshot cache capacity and TTL policy (production: 256 MiB / 4, 15 s idle, 60 s absolute).
    pub snapshot_cache: SnapshotCachePolicy,
    /// Ora snapshot root; production resolves the current user's application cache directory
    /// from the process environment. `None` disables snapshot setup (no-WAL reads still work).
    pub snapshot_root: Option<PathBuf>,
    /// Clock used for all cache expiry decisions.
    pub clock: Arc<dyn NativeSessionClock>,
    /// Background sweep interval; `None` disables the background thread (tests drive explicit
    /// sweeps instead).
    pub sweep_interval: Option<Duration>,
    /// Test-only observer invoked after pre-read stamps are collected and before a cache-miss
    /// parse runs, letting tests mutate the source mid-parse deterministically.
    #[cfg(test)]
    pub parse_observer: Option<Arc<dyn Fn(&Path) + Send + Sync>>,
}

impl NativeSessionReaderConfig {
    /// Production configuration: contract limits/policies, current user's cache root, system
    /// clock and the 5-second active sweep interval.
    pub fn production() -> Self {
        Self {
            transcript_limits: TranscriptLimits::PRODUCTION,
            transcript_cache: TranscriptCachePolicy::PRODUCTION,
            snapshot_cache: SnapshotCachePolicy::PRODUCTION,
            snapshot_root: default_snapshot_root(&crate::process_env_lookup),
            clock: Arc::new(SystemCacheClock::new()),
            sweep_interval: Some(NATIVE_SESSION_SWEEP_INTERVAL),
            #[cfg(test)]
            parse_observer: None,
        }
    }
}

impl Default for NativeSessionReaderConfig {
    fn default() -> Self {
        Self::production()
    }
}

struct SweeperStop {
    stopped: Mutex<bool>,
    ready: Condvar,
}

impl SweeperStop {
    fn new() -> Self {
        Self {
            stopped: Mutex::new(false),
            ready: Condvar::new(),
        }
    }

    fn stop(&self) {
        let mut stopped = lock_unpoisoned(&self.stopped);
        *stopped = true;
        self.ready.notify_all();
    }

    fn wait_for_stop(&self, interval: Duration) -> bool {
        let mut stopped = lock_unpoisoned(&self.stopped);
        while !*stopped {
            let (guard, timeout) = self
                .ready
                .wait_timeout(stopped, interval)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            stopped = guard;
            if *stopped {
                return true;
            }
            if timeout.timed_out() {
                return false;
            }
        }
        true
    }
}

struct ReaderInner {
    transcript_cache: TranscriptCache,
    snapshots: SnapshotManager,
    limits: TranscriptLimits,
    stop: Arc<SweeperStop>,
    sweeper: Mutex<Option<JoinHandle<()>>>,
    closed: AtomicBool,
    #[cfg(test)]
    parse_observer: Option<Arc<dyn Fn(&Path) + Send + Sync>>,
}

impl ReaderInner {
    fn sweep_expired(&self) -> usize {
        self.transcript_cache.sweep_expired() + self.snapshots.sweep_expired()
    }

    fn shutdown(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.stop.stop();
        let handle = {
            let mut sweeper = lock_unpoisoned(&self.sweeper);
            sweeper.take()
        };
        if let Some(handle) = handle {
            // The sweeper's temporary Arc upgrade can drop the last ReaderInner on the sweeper
            // thread itself; joining self would panic on Unix or hang on Windows.
            if handle.thread().id() != std::thread::current().id() {
                let _ = handle.join();
            }
        }
        let _ = self.transcript_cache.clear();
        self.snapshots.shutdown();
    }

    fn read_jsonl_transcript<C>(
        &self,
        context: JsonlReadContext<'_>,
        collect: impl Fn(&Path, &str) -> Result<C, SessionStoreError>,
        candidates_of: impl Fn(&C) -> SessionCandidates,
        parse: impl Fn(&C, TranscriptLimits) -> Result<FreshTranscript, SessionStoreError>,
    ) -> Result<TranscriptRead, SessionStoreError> {
        let JsonlReadContext {
            harness,
            root,
            native_session_id,
            offset_entries,
            max_entries,
        } = context;
        let key = TranscriptCacheKey {
            harness,
            root: root.to_path_buf(),
            native_session_id: native_session_id.to_owned(),
            limits: self.limits,
        };
        loop {
            let collected = collect(root, native_session_id)?;
            let candidates = candidates_of(&collected);
            let all_candidates = candidates.all();
            match self
                .transcript_cache
                .lookup_or_claim(key.clone(), &all_candidates)
            {
                CacheAttempt::Hit(entry) => {
                    if let Err(error) = verify_included_readable(&entry.included_paths) {
                        self.transcript_cache.remove(&key);
                        return Err(error);
                    }
                    let subagent_paths = subagent_map(&entry.candidates);
                    return Ok(build_transcript_page(
                        harness,
                        native_session_id,
                        &entry.parsed,
                        &subagent_paths,
                        entry.generation.clone(),
                        offset_entries,
                        max_entries,
                    ));
                }
                CacheAttempt::Wait(flight) => {
                    flight.wait();
                }
                CacheAttempt::Leader(leader) => {
                    #[cfg(test)]
                    if let Some(observer) = &self.parse_observer {
                        observer(&candidates.main.path);
                    }
                    let fresh = match parse(&collected, self.limits) {
                        Ok(fresh) => fresh,
                        Err(error) => {
                            leader.finish(None);
                            return Err(error);
                        }
                    };
                    // Re-collect candidates after parsing: a source that grew, appeared or
                    // disappeared mid-parse still returns this read's result but is never
                    // cached under the pre-parse fingerprint.
                    let stable = collect(root, native_session_id)
                        .map(|after| candidates_of(&after).all() == all_candidates)
                        .unwrap_or(false);
                    let parsed = Arc::new(fresh.parsed);
                    let generation = fresh.generation.clone();
                    if stable {
                        leader.finish(Some(CachedTranscript {
                            parsed: Arc::clone(&parsed),
                            candidates: all_candidates.clone(),
                            included_paths: fresh.included_paths,
                            generation: generation.clone(),
                            charge_bytes: fresh.charge_bytes,
                        }));
                    } else {
                        leader.finish(None);
                    }
                    let subagent_paths = subagent_map(&all_candidates);
                    return Ok(build_transcript_page(
                        harness,
                        native_session_id,
                        &parsed,
                        &subagent_paths,
                        generation,
                        offset_entries,
                        max_entries,
                    ));
                }
                CacheAttempt::Bypass => {
                    #[cfg(test)]
                    if let Some(observer) = &self.parse_observer {
                        observer(&candidates.main.path);
                    }
                    let fresh = parse(&collected, self.limits)?;
                    let subagent_paths = subagent_map(&all_candidates);
                    return Ok(build_transcript_page(
                        harness,
                        native_session_id,
                        &fresh.parsed,
                        &subagent_paths,
                        fresh.generation,
                        offset_entries,
                        max_entries,
                    ));
                }
            }
        }
    }
}

impl Drop for ReaderInner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Request parameters shared by the three cached JSONL harness readers.
struct JsonlReadContext<'a> {
    harness: &'static str,
    root: &'a Path,
    native_session_id: &'a str,
    offset_entries: usize,
    max_entries: usize,
}

/// Parsed result plus the bookkeeping needed to cache it.
struct FreshTranscript {
    parsed: crate::ParsedTranscript,
    included_paths: Vec<PathBuf>,
    generation: String,
    charge_bytes: u64,
}

/// Host-owned native-session reader holding both caches and the active expiry sweeper.
#[derive(Clone)]
pub struct NativeSessionReader {
    inner: Arc<ReaderInner>,
}

impl std::fmt::Debug for NativeSessionReader {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("NativeSessionReader")
    }
}

impl NativeSessionReader {
    /// Creates the production reader: contract limits/policies, current user's cache root,
    /// system clock, startup instance sweep and the running 5-second sweeper.
    pub fn new() -> Self {
        Self::with_config(NativeSessionReaderConfig::production())
    }

    /// Creates a reader with injected limits, policy, clock, snapshot root and sweep interval.
    pub fn with_config(config: NativeSessionReaderConfig) -> Self {
        let clock = Arc::clone(&config.clock);
        let transcript_cache = TranscriptCache::new(config.transcript_cache, Arc::clone(&clock));
        let snapshots = SnapshotManager::new_with_config(SnapshotManagerConfig {
            root: config.snapshot_root,
            policy: config.snapshot_cache,
            clock: Arc::clone(&clock),
            startup_sweep: true,
        });
        let stop = Arc::new(SweeperStop::new());
        let inner = Arc::new(ReaderInner {
            transcript_cache,
            snapshots,
            limits: config.transcript_limits,
            stop: Arc::clone(&stop),
            sweeper: Mutex::new(None),
            closed: AtomicBool::new(false),
            #[cfg(test)]
            parse_observer: config.parse_observer,
        });
        if let Some(interval) = config.sweep_interval {
            let weak = Arc::downgrade(&inner);
            let stop_for_thread = Arc::clone(&stop);
            let handle = std::thread::Builder::new()
                .name("native-session-cache-sweeper".to_owned())
                .spawn(move || sweep_loop(weak, stop_for_thread, interval))
                .ok();
            *lock_unpoisoned(&inner.sweeper) = handle;
        }
        Self { inner }
    }

    /// Lists sessions for `store`, using the lifecycle snapshot manager for OpenCode.
    pub fn list_sessions(&self, store: &NativeStore) -> Result<SessionListRead, SessionStoreError> {
        let read = match store {
            NativeStore::Claude { root } => crate::claude::list_sessions(root)?,
            NativeStore::OpenCode { database } => {
                crate::opencode::list_sessions_managed(database, &self.inner.snapshots).map(
                    |sessions| SessionListRead {
                        sessions,
                        truncated: false,
                        truncation_reason: None,
                    },
                )?
            }
            NativeStore::Pi { root } => crate::pi::list_sessions(root)?,
            NativeStore::CodeAgentCli { root } => crate::codeagent::list_sessions(root)?,
        };
        let capped = crate::cap_list(read.sessions);
        let truncation_reason = read.truncation_reason.or(capped.truncation_reason);
        Ok(SessionListRead {
            sessions: capped.sessions,
            truncated: truncation_reason.is_some(),
            truncation_reason,
        })
    }

    /// Returns the summary of one native session, using the lifecycle snapshot manager.
    pub fn session_summary(
        &self,
        store: &NativeStore,
        native_session_id: &str,
    ) -> Result<Option<crate::NativeSessionSummary>, SessionStoreError> {
        match store {
            NativeStore::Claude { root } => crate::claude::session_summary(root, native_session_id),
            NativeStore::OpenCode { database } => crate::opencode::session_summary_managed(
                database,
                native_session_id,
                &self.inner.snapshots,
            ),
            NativeStore::Pi { root } => crate::pi::session_summary(root, native_session_id),
            NativeStore::CodeAgentCli { root } => {
                crate::codeagent::session_summary(root, native_session_id)
            }
        }
    }

    /// Reads one transcript page. JSONL harnesses go through the validated transcript cache;
    /// OpenCode paging queries the reused fingerprinted snapshot.
    pub fn read_transcript(
        &self,
        store: &NativeStore,
        native_session_id: &str,
        offset_entries: usize,
        max_entries: usize,
    ) -> Result<TranscriptRead, SessionStoreError> {
        match store {
            NativeStore::Claude { root } => self.inner.read_jsonl_transcript(
                JsonlReadContext {
                    harness: HARNESS_CLAUDE_CODE,
                    root,
                    native_session_id,
                    offset_entries,
                    max_entries,
                },
                crate::claude::collect_transcript_session,
                |collected| collected.candidates.clone(),
                |collected, limits| {
                    let parsed = crate::claude::parse_collected_transcript(collected, limits)?;
                    let included_paths = parsed.plan.included_paths();
                    let charge_bytes = parsed.plan.charged_bytes;
                    Ok(FreshTranscript {
                        parsed: parsed.parsed,
                        included_paths,
                        generation: parsed.generation,
                        charge_bytes,
                    })
                },
            ),
            NativeStore::CodeAgentCli { root } => self.inner.read_jsonl_transcript(
                JsonlReadContext {
                    harness: HARNESS_CODEAGENTCLI,
                    root,
                    native_session_id,
                    offset_entries,
                    max_entries,
                },
                crate::codeagent::collect_transcript_session,
                |collected| collected.candidates.clone(),
                |collected, limits| {
                    let parsed = crate::codeagent::parse_collected_transcript(collected, limits)?;
                    let included_paths = parsed.plan.included_paths();
                    let charge_bytes = parsed.plan.charged_bytes;
                    Ok(FreshTranscript {
                        parsed: parsed.parsed,
                        included_paths,
                        generation: parsed.generation,
                        charge_bytes,
                    })
                },
            ),
            NativeStore::Pi { root } => self.inner.read_jsonl_transcript(
                JsonlReadContext {
                    harness: HARNESS_PI,
                    root,
                    native_session_id,
                    offset_entries,
                    max_entries,
                },
                crate::pi::collect_transcript_session,
                |collected| SessionCandidates {
                    main: collected.candidate.clone(),
                    subagents: Vec::new(),
                },
                |collected, limits| {
                    let parsed = crate::pi::parse_collected_transcript(collected, limits)?;
                    let included_paths = vec![collected.candidate.path.clone()];
                    Ok(FreshTranscript {
                        parsed: parsed.parsed,
                        included_paths,
                        generation: parsed.generation,
                        charge_bytes: parsed.charge_bytes,
                    })
                },
            ),
            NativeStore::OpenCode { database } => crate::opencode::read_transcript_managed(
                database,
                native_session_id,
                offset_entries,
                max_entries,
                &self.inner.snapshots,
            ),
        }
    }

    /// Drives one explicit expiry sweep over both caches using the injected clock; returns the
    /// total number of removed entries (tests use this instead of waiting for the 5 s thread).
    pub fn sweep_expired(&self) -> usize {
        self.inner.sweep_expired()
    }

    /// Stops the sweeper, clears the transcript cache, and shuts down the snapshot instance.
    /// Idempotent; in-flight snapshot connections keep their directories until they drop.
    pub fn shutdown(&self) {
        self.inner.shutdown();
    }

    #[cfg(test)]
    fn transcript_cache(&self) -> &TranscriptCache {
        &self.inner.transcript_cache
    }
}

impl Default for NativeSessionReader {
    fn default() -> Self {
        Self::new()
    }
}

fn sweep_loop(weak: Weak<ReaderInner>, stop: Arc<SweeperStop>, interval: Duration) {
    while !stop.wait_for_stop(interval) {
        if let Some(inner) = weak.upgrade() {
            let _ = inner.sweep_expired();
        }
    }
}

fn verify_included_readable(paths: &[PathBuf]) -> Result<(), SessionStoreError> {
    for path in paths {
        std::fs::File::open(path).map_err(|source| SessionStoreError::Io {
            path: path.clone(),
            source,
        })?;
    }
    Ok(())
}

fn subagent_map(candidates: &[SourceCandidate]) -> HashMap<String, PathBuf> {
    candidates
        .iter()
        .skip(1)
        .map(|candidate| (subagent_stem(&candidate.path), candidate.path.clone()))
        .collect()
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
