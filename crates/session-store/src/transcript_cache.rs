//! Short-lived in-memory cache for parsed JSONL transcripts.
//!
//! Paginating a JSONL session (especially Claude Code sessions with subagent files or Pi Agent
//! tree files) otherwise re-reads and re-parses every file from scratch on each page request.
//! This cache stays strictly in memory (never written to disk), validates every lookup against
//! source file metadata (`path`, `len`, `mtime`), and enforces both a tight capacity bound and
//! a short TTL.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use crate::{NativeTranscriptEntry, NativeUsage, SessionStoreError};

/// Maximum number of parsed transcripts retained simultaneously in memory.
const MAX_CACHED_TRANSCRIPTS: usize = 8;

/// How long a parsed transcript stays cached before it is evicted.
const TRANSCRIPT_TTL: Duration = Duration::from_secs(30);

/// Cache key scoping a parsed transcript to one harness, store root, session id, and byte budget.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct TranscriptCacheKey {
    pub(crate) harness: &'static str,
    pub(crate) root: PathBuf,
    pub(crate) native_session_id: String,
    pub(crate) byte_budget: u64,
}

/// Metadata fingerprint for one source file contributing to a parsed transcript.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FileStamp {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

impl FileStamp {
    /// Formats the stamp as `{len}:{mtime_nanos}`, matching `crate::file_stamp`'s token shape.
    pub(crate) fn token(&self) -> String {
        let mtime = self
            .modified
            .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        format!("{}:{mtime}", self.len)
    }
}

/// Captures `symlink_metadata` stamps for every file in `paths` (order-sensitive).
pub(crate) fn collect_file_stamps<'a>(
    paths: impl IntoIterator<Item = &'a Path>,
) -> Result<Vec<FileStamp>, SessionStoreError> {
    let mut stamps = Vec::new();
    for path in paths {
        let meta = fs::symlink_metadata(path).map_err(|source| SessionStoreError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        stamps.push(FileStamp {
            path: path.to_path_buf(),
            len: meta.len(),
            modified: meta.modified().ok(),
        });
    }
    Ok(stamps)
}

/// Parsed transcript payload shared across pagination requests.
#[derive(Clone, Debug)]
pub(crate) struct CachedTranscript {
    pub(crate) entries: Vec<NativeTranscriptEntry>,
    pub(crate) usage: NativeUsage,
    pub(crate) skipped_entries: usize,
    pub(crate) truncated: bool,
    pub(crate) generation: String,
}

/// One cached transcript entry alongside its validating file stamps and timestamps.
struct CacheEntry {
    stamps: Vec<FileStamp>,
    transcript: Arc<CachedTranscript>,
    created_at: Instant,
    last_used: Instant,
}

/// Bounded, TTL-expiring in-memory cache of parsed transcripts.
pub(crate) struct TranscriptCache {
    entries: HashMap<TranscriptCacheKey, CacheEntry>,
    max_entries: usize,
    ttl: Duration,
}

impl TranscriptCache {
    /// Creates an empty cache with explicit capacity and TTL bounds.
    pub(crate) fn new(max_entries: usize, ttl: Duration) -> Self {
        Self {
            entries: HashMap::new(),
            max_entries: max_entries.max(1),
            ttl,
        }
    }

    /// Looks up `key` and returns the cached transcript when it has not expired and every source
    /// file's stamp still matches; stale entries are dropped immediately.
    pub(crate) fn get(
        &mut self,
        key: &TranscriptCacheKey,
        stamps: &[FileStamp],
        now: Instant,
    ) -> Option<Arc<CachedTranscript>> {
        self.prune_expired(now);
        let stale = self
            .entries
            .get(key)
            .is_some_and(|entry| entry.stamps.as_slice() != stamps);
        if stale {
            self.entries.remove(key);
            return None;
        }
        let entry = self.entries.get_mut(key)?;
        entry.last_used = now;
        Some(Arc::clone(&entry.transcript))
    }

    /// Inserts `transcript` under `key`, evicting expired or least-recently-used entries to stay
    /// within capacity.
    pub(crate) fn insert(
        &mut self,
        key: TranscriptCacheKey,
        stamps: Vec<FileStamp>,
        transcript: Arc<CachedTranscript>,
        now: Instant,
    ) {
        self.prune_expired(now);
        self.entries.remove(&key);
        while self.entries.len() >= self.max_entries {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k.clone());
            let Some(oldest) = oldest else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.entries.insert(
            key,
            CacheEntry {
                stamps,
                transcript,
                created_at: now,
                last_used: now,
            },
        );
    }

    /// Drops entries older than `self.ttl`.
    fn prune_expired(&mut self, now: Instant) {
        let ttl = self.ttl;
        self.entries
            .retain(|_, entry| now.saturating_duration_since(entry.created_at) < ttl);
    }
}

/// Process-wide read-only transcript cache shared across stateless `NativeStore` calls.
pub(crate) fn global_cache() -> &'static Mutex<TranscriptCache> {
    static CACHE: OnceLock<Mutex<TranscriptCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(TranscriptCache::new(MAX_CACHED_TRANSCRIPTS, TRANSCRIPT_TTL)))
}

/// Looks up `key` in the global cache; on a miss, runs `parse` and caches its result.
/// Returns `(transcript, cache_hit)`.
pub(crate) fn get_or_parse(
    key: TranscriptCacheKey,
    stamps: Vec<FileStamp>,
    parse: impl FnOnce() -> Result<CachedTranscript, SessionStoreError>,
) -> Result<(Arc<CachedTranscript>, bool), SessionStoreError> {
    let now = Instant::now();
    if let Ok(mut cache) = global_cache().lock()
        && let Some(cached) = cache.get(&key, &stamps, now)
    {
        return Ok((cached, true));
    }
    let parsed = Arc::new(parse()?);
    if let Ok(mut cache) = global_cache().lock() {
        cache.insert(key, stamps, Arc::clone(&parsed), now);
    }
    Ok((parsed, false))
}

#[cfg(test)]
mod tests {
    use super::{CachedTranscript, FileStamp, TranscriptCache, TranscriptCacheKey};
    use crate::{HARNESS_CLAUDE_CODE, NativeUsage};
    use pretty_assertions::assert_eq;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn sample_key(id: &str) -> TranscriptCacheKey {
        TranscriptCacheKey {
            harness: HARNESS_CLAUDE_CODE,
            root: PathBuf::from("/store"),
            native_session_id: id.to_owned(),
            byte_budget: 1024,
        }
    }

    fn sample_stamp(len: u64) -> Vec<FileStamp> {
        vec![FileStamp {
            path: PathBuf::from("/store/s.jsonl"),
            len,
            modified: None,
        }]
    }

    fn sample_transcript(skipped: usize) -> Arc<CachedTranscript> {
        Arc::new(CachedTranscript {
            entries: Vec::new(),
            usage: NativeUsage::default(),
            skipped_entries: skipped,
            truncated: false,
            generation: String::new(),
        })
    }

    /// Matching stamps hit the cache; modified file stamps invalidate immediately; TTL expiry and
    /// LRU eviction keep memory bounded.
    #[test]
    fn hits_on_matching_stamps_and_invalidates_on_change_expiry_or_eviction() {
        let mut cache = TranscriptCache::new(2, Duration::from_secs(10));
        let t0 = Instant::now();
        let k1 = sample_key("s1");
        let k2 = sample_key("s2");
        let k3 = sample_key("s3");

        cache.insert(k1.clone(), sample_stamp(100), sample_transcript(1), t0);
        let hit = cache
            .get(&k1, &sample_stamp(100), t0 + Duration::from_secs(1))
            .expect("cache hit");
        assert_eq!(hit.skipped_entries, 1);

        // File length change invalidates immediately.
        assert!(
            cache
                .get(&k1, &sample_stamp(200), t0 + Duration::from_secs(2))
                .is_none()
        );

        // LRU eviction keeps capacity bounded at 2.
        cache.insert(
            k1.clone(),
            sample_stamp(200),
            sample_transcript(2),
            t0 + Duration::from_secs(2),
        );
        cache.insert(
            k2.clone(),
            sample_stamp(100),
            sample_transcript(3),
            t0 + Duration::from_secs(3),
        );
        // Touch k1 so k2 is least recently used.
        assert!(
            cache
                .get(&k1, &sample_stamp(200), t0 + Duration::from_secs(4))
                .is_some()
        );
        cache.insert(
            k3.clone(),
            sample_stamp(100),
            sample_transcript(4),
            t0 + Duration::from_secs(5),
        );
        assert!(
            cache
                .get(&k2, &sample_stamp(100), t0 + Duration::from_secs(5))
                .is_none()
        );
        assert!(
            cache
                .get(&k1, &sample_stamp(200), t0 + Duration::from_secs(5))
                .is_some()
        );

        // Expiry removes k1 after 10s from its insertion at t0+2.
        assert!(
            cache
                .get(&k1, &sample_stamp(200), t0 + Duration::from_secs(13))
                .is_none()
        );
    }
}
