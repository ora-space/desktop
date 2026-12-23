//! Process-local transcript cache with byte-accounted LRU eviction and active expiry.
//!
//! Entries hold the fully parsed conversation of one JSONL session, keyed by harness, storage
//! root, native session id, and the parse-affecting limits. A cache entry is only reusable when
//! its recorded pre-parse candidate list matches the current candidates; the reader validates
//! readability and post-parse source stability around this cache. Same-key concurrent misses
//! merge through a per-key flight gate, and expiry is driven either by the lifecycle sweeper or
//! by explicit clock-driven sweeps. Nothing is persisted to disk.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::flight::Flight;
use crate::transcript_budget::{SourceCandidate, TranscriptLimits};
use crate::{ParsedTranscript, TRANSCRIPT_CACHE_ABSOLUTE_TTL, TRANSCRIPT_CACHE_IDLE_TTL};

/// Capacity and lifetime policy of the transcript cache. Production uses
/// [`TranscriptCachePolicy::PRODUCTION`]; tests may inject smaller bounds while asserting the
/// production constants separately.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TranscriptCachePolicy {
    /// Maximum combined source-byte charge of all retained entries.
    pub max_bytes: u64,
    /// Entry expires once this long after its last hit or write.
    pub idle_ttl: Duration,
    /// Entry expires once this long after it was written; hits never extend this absolute cap.
    pub absolute_ttl: Duration,
}

impl TranscriptCachePolicy {
    /// Production policy: 128 MiB of source bytes, 30 s idle, 120 s absolute.
    pub const PRODUCTION: Self = Self {
        max_bytes: crate::MAX_TRANSCRIPT_CACHE_BYTES,
        idle_ttl: TRANSCRIPT_CACHE_IDLE_TTL,
        absolute_ttl: TRANSCRIPT_CACHE_ABSOLUTE_TTL,
    };
}

impl Default for TranscriptCachePolicy {
    fn default() -> Self {
        Self::PRODUCTION
    }
}

/// Identity of one cached transcript session.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct TranscriptCacheKey {
    pub(crate) harness: &'static str,
    pub(crate) root: PathBuf,
    pub(crate) native_session_id: String,
    pub(crate) limits: TranscriptLimits,
}

/// The immutable parsed result and validation metadata stored for one transcript session.
pub(crate) struct CachedTranscript {
    pub(crate) parsed: Arc<ParsedTranscript>,
    /// Pre-parse candidates in canonical order (main file first, subagents path-ascending).
    pub(crate) candidates: Vec<SourceCandidate>,
    /// Files actually admitted by the session budget; all must remain openable for a hit.
    pub(crate) included_paths: Vec<PathBuf>,
    /// Generation token computed from the pre-read candidate stamps.
    pub(crate) generation: String,
    /// Source bytes charged by this parse, equal to the D1 session read bytes.
    pub(crate) charge_bytes: u64,
}

/// One cached entry plus its LRU/expiry bookkeeping.
struct CacheEntry {
    transcript: Arc<CachedTranscript>,
    created_at: Duration,
    last_used: Duration,
    access_seq: u64,
    charge_bytes: u64,
}

/// Outcome of checking the cache for one session key.
pub(crate) enum CacheAttempt {
    /// Fresh, non-expired entry whose candidate list matches the current source state.
    Hit(Arc<CachedTranscript>),
    /// Another caller is already parsing this key; wait for it and retry.
    Wait(Arc<Flight>),
    /// This caller owns the parse and must publish its outcome through the leader guard.
    Leader(FlightLeader),
    /// The cache has been shut down; parse without retaining anything.
    Bypass,
}

/// Owning guard for one cache-miss parse; publishing or dropping it wakes all waiters.
pub(crate) struct FlightLeader {
    cache: Arc<CacheInner>,
    key: TranscriptCacheKey,
    flight: Arc<Flight>,
    finished: bool,
}

impl FlightLeader {
    /// Publishes `transcript` (when retained) and wakes every waiter on this key.
    pub(crate) fn finish(mut self, transcript: Option<CachedTranscript>) {
        self.complete(transcript);
    }

    fn complete(&mut self, transcript: Option<CachedTranscript>) {
        if self.finished {
            return;
        }
        self.finished = true;
        {
            let mut state = lock_unpoisoned(&self.cache.state);
            if let Some(transcript) = transcript
                && !state.closed
            {
                state.insert(self.key.clone(), transcript);
            }
            state.flights.remove(&self.key);
        }
        self.flight.finish();
    }
}

impl Drop for FlightLeader {
    fn drop(&mut self) {
        self.complete(None);
    }
}

struct CacheInner {
    state: Mutex<CacheState>,
}

impl std::fmt::Debug for CacheInner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("TranscriptCache")
    }
}

struct CacheState {
    policy: TranscriptCachePolicy,
    clock: Arc<dyn crate::cache_clock::NativeSessionClock>,
    entries: HashMap<TranscriptCacheKey, CacheEntry>,
    flights: HashMap<TranscriptCacheKey, Arc<Flight>>,
    bytes: u64,
    seq: u64,
    closed: bool,
}

impl CacheState {
    fn is_expired(&self, entry: &CacheEntry, now: Duration) -> bool {
        now.saturating_sub(entry.last_used) >= self.policy.idle_ttl
            || now.saturating_sub(entry.created_at) >= self.policy.absolute_ttl
    }

    fn remove(&mut self, key: &TranscriptCacheKey) -> Option<CacheEntry> {
        let removed = self.entries.remove(key);
        if let Some(entry) = &removed {
            self.bytes = self.bytes.saturating_sub(entry.charge_bytes);
        }
        removed
    }

    fn insert(&mut self, key: TranscriptCacheKey, transcript: CachedTranscript) {
        let charge = transcript.charge_bytes;
        if charge > self.policy.max_bytes {
            // A single entry can never be cached when it exceeds the policy limit; production
            // D1 keeps every legal session at or below the 128 MiB cap.
            return;
        }
        let _ = self.remove(&key);
        while self.bytes.saturating_add(charge) > self.policy.max_bytes {
            let Some(victim) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.access_seq)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            let _ = self.remove(&victim);
        }
        self.seq = self.seq.saturating_add(1);
        let now = self.clock.elapsed();
        self.bytes = self.bytes.saturating_add(charge);
        self.entries.insert(
            key,
            CacheEntry {
                transcript: Arc::new(transcript),
                created_at: now,
                last_used: now,
                access_seq: self.seq,
                charge_bytes: charge,
            },
        );
    }
}

/// Shared in-memory transcript cache; clones share one cache and lifecycle.
#[derive(Clone, Debug)]
pub(crate) struct TranscriptCache {
    inner: Arc<CacheInner>,
}

impl TranscriptCache {
    /// Creates an empty cache using `policy` and `clock`.
    pub(crate) fn new(
        policy: TranscriptCachePolicy,
        clock: Arc<dyn crate::cache_clock::NativeSessionClock>,
    ) -> Self {
        Self {
            inner: Arc::new(CacheInner {
                state: Mutex::new(CacheState {
                    policy,
                    clock,
                    entries: HashMap::new(),
                    flights: HashMap::new(),
                    bytes: 0,
                    seq: 0,
                    closed: false,
                }),
            }),
        }
    }

    /// Checks the cache for `key` with the current candidate list, or claims the parse flight.
    pub(crate) fn lookup_or_claim(
        &self,
        key: TranscriptCacheKey,
        current_candidates: &[SourceCandidate],
    ) -> CacheAttempt {
        let mut state = lock_unpoisoned(&self.inner.state);
        if state.closed {
            return CacheAttempt::Bypass;
        }
        let now = state.clock.elapsed();
        if let Some(entry) = state.entries.get(&key) {
            let expired = state.is_expired(entry, now);
            let matches = entry.transcript.candidates == current_candidates;
            if !expired && matches {
                let transcript = Arc::clone(&entry.transcript);
                state.seq = state.seq.saturating_add(1);
                let seq = state.seq;
                if let Some(entry) = state.entries.get_mut(&key) {
                    entry.last_used = now;
                    entry.access_seq = seq;
                }
                return CacheAttempt::Hit(transcript);
            }
            let _ = state.remove(&key);
        }
        if let Some(flight) = state.flights.get(&key) {
            return CacheAttempt::Wait(Arc::clone(flight));
        }
        let flight = Arc::new(Flight::new());
        state.flights.insert(key.clone(), Arc::clone(&flight));
        CacheAttempt::Leader(FlightLeader {
            cache: Arc::clone(&self.inner),
            key,
            flight,
            finished: false,
        })
    }

    /// Removes every entry whose idle or absolute lifetime has elapsed at the clock's now.
    pub(crate) fn sweep_expired(&self) -> usize {
        let mut state = lock_unpoisoned(&self.inner.state);
        let now = state.clock.elapsed();
        let expired = state
            .entries
            .iter()
            .filter(|(_, entry)| state.is_expired(entry, now))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in &expired {
            let _ = state.remove(key);
        }
        expired.len()
    }

    /// Removes a single key immediately (used when a hit fails its readability validation).
    pub(crate) fn remove(&self, key: &TranscriptCacheKey) {
        let mut state = lock_unpoisoned(&self.inner.state);
        let _ = state.remove(key);
    }

    /// Stops accepting inserts and drops every retained entry; in-flight waiters still finish.
    pub(crate) fn clear(&self) -> usize {
        let mut state = lock_unpoisoned(&self.inner.state);
        state.closed = true;
        let count = state.entries.len();
        state.entries.clear();
        state.bytes = 0;
        count
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        lock_unpoisoned(&self.inner.state).entries.len()
    }

    #[cfg(test)]
    pub(crate) fn total_bytes(&self) -> u64 {
        lock_unpoisoned(&self.inner.state).bytes
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, key: &TranscriptCacheKey) -> bool {
        lock_unpoisoned(&self.inner.state).entries.contains_key(key)
    }
}

/// Locks a mutex without panicking on poisoning: cache bookkeeping stays usable after a panic
/// in another test thread or task.
fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
