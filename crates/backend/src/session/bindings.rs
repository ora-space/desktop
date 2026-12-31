//! Bounded, read-only projection of existing binding facts, owned by the session domain.

mod oversized;
mod scan;

#[cfg(test)]
pub(crate) use oversized::{MAX_NESTING_DEPTH, MAX_NUMBER_TOKEN_BYTES, MAX_TOP_LEVEL_STRING_BYTES};
pub(crate) use scan::{BindingLimits, HistoryScanOutcome, ScanStats};
#[cfg(test)]
pub(crate) use scan::{scan_history_file, scan_opened_history_file, scan_stream};

use ora_application::SessionRepository;
use ora_contracts::{
    BindingHistoryFileLimit, BindingHistoryState, SessionBindingSegment, SessionBindings,
};
use ora_db::SqliteSessionRepository;
use ora_domain::{Session, SessionId};
use ora_history::history_path;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// Collects every `(agent_ref, agent_session_id)` pair Ora's binding facts can prove: each
/// visible session's current binding plus its readable history segments (including ids that
/// were rotated away), and whether that knowledge is complete.
///
/// `complete` is false when any session's history is not fully readable (missing, corrupted,
/// unsupported, or hitting one of the streaming protection limits): an old binding may sit past
/// the unreadable part, so "no match found" must not be treated as "proven external". A repository
/// failure fails the whole projection so callers can fail closed rather than guess ownership.
pub(crate) struct OwnedAgentSessionIds {
    /// Current bindings and readable history segments, as raw `(agent_ref, id)` pairs.
    pub pairs: Vec<(String, String)>,
    /// True only when every session's binding history was fully readable.
    pub complete: bool,
    /// Visible Ora sessions whose history exceeded the abnormal-file protection limit.
    pub oversized_files: Vec<(String, BindingHistoryFileLimit)>,
}

/// In-process read-only cache of per-file binding projections, keyed by `(path, len, mtime)`.
///
/// Never persisted to disk. Append-only history writes strictly grow `len`, invalidating cached
/// projections immediately; missing or unreadable files evict stale entries and fail closed.
#[derive(Debug, Default)]
pub(crate) struct BindingProjectionCache {
    entries: Mutex<HashMap<PathBuf, CachedProjection>>,
    #[cfg(test)]
    scans: std::sync::atomic::AtomicUsize,
}

#[derive(Debug, Clone)]
struct CachedProjection {
    session_id: String,
    workspace_id: String,
    len: u64,
    modified: SystemTime,
    limits: BindingLimits,
    state: BindingHistoryState,
    pairs: Vec<(String, String)>,
    file_limit_exceeded: Option<BindingHistoryFileLimit>,
}

impl BindingProjectionCache {
    /// Creates an empty in-process projection cache.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Projects one visible session's history by opening the file first, checking the handle's
    /// metadata against the `(path, len, mtime)` cache, and scanning from the same handle on miss.
    fn project_session(
        &self,
        repository: &SqliteSessionRepository,
        root: &Path,
        session: &Session,
        limits: BindingLimits,
    ) -> CachedHistoryOutcome {
        let Ok(path) = history_path(root, session.id.as_ref()) else {
            return CachedHistoryOutcome::unavailable();
        };
        let Ok(file) = File::open(&path) else {
            self.remove(&path);
            return CachedHistoryOutcome::unavailable();
        };
        let Ok(open_meta) = file.metadata() else {
            self.remove(&path);
            return CachedHistoryOutcome::unavailable();
        };
        let open_len = open_meta.len();
        let open_modified = open_meta.modified().ok();
        if let Some(modified) = open_modified
            && let Some(hit) = self.lookup(&path, session, open_len, modified, limits)
        {
            return hit;
        }

        #[cfg(test)]
        self.scans
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        let outcome =
            scan::scan_opened_with_owner(file, open_len, session, limits, Some(repository));
        let pairs: Vec<(String, String)> = outcome
            .segments
            .into_iter()
            .map(|segment| (segment.agent_ref, segment.agent_session_id))
            .collect();
        let result = CachedHistoryOutcome {
            state: outcome.state,
            pairs,
            file_limit_exceeded: outcome.file_limit_exceeded,
        };

        if result.state == BindingHistoryState::Unavailable {
            self.remove(&path);
            return result;
        }

        // Only cache when file length and mtime stayed stable across the scan, so an in-flight
        // append is never memorized under its pre-append fingerprint.
        if let (Some(open_mod), Ok(post_meta)) = (open_modified, std::fs::metadata(&path))
            && let Ok(post_mod) = post_meta.modified()
            && open_len == post_meta.len()
            && open_mod == post_mod
        {
            self.insert(
                path,
                CachedProjection {
                    session_id: session.id.as_ref().to_owned(),
                    workspace_id: session.workspace_id.as_ref().to_owned(),
                    len: post_meta.len(),
                    modified: post_mod,
                    limits,
                    state: result.state.clone(),
                    pairs: result.pairs.clone(),
                    file_limit_exceeded: result.file_limit_exceeded.clone(),
                },
            );
        }
        result
    }

    /// Returns a cached projection only when identity, fingerprint, and limits all match.
    fn lookup(
        &self,
        path: &Path,
        session: &Session,
        len: u64,
        modified: SystemTime,
        limits: BindingLimits,
    ) -> Option<CachedHistoryOutcome> {
        let guard = self.entries.lock().ok()?;
        let entry = guard.get(path)?;
        if entry.session_id == session.id.as_ref()
            && entry.workspace_id == session.workspace_id.as_ref()
            && entry.len == len
            && entry.modified == modified
            && entry.limits == limits
        {
            Some(CachedHistoryOutcome {
                state: entry.state.clone(),
                pairs: entry.pairs.clone(),
                file_limit_exceeded: entry.file_limit_exceeded.clone(),
            })
        } else {
            None
        }
    }

    /// Inserts or refreshes one file's cached projection.
    fn insert(&self, path: PathBuf, entry: CachedProjection) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.insert(path, entry);
        }
    }

    /// Removes one path from the cache when the file becomes missing or unreadable.
    fn remove(&self, path: &Path) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.remove(path);
        }
    }

    /// Drops cache entries for sessions that are no longer visible in the session repository.
    fn retain_paths(&self, visible_paths: &HashSet<PathBuf>) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.retain(|path, _| visible_paths.contains(path));
        }
    }

    /// Reports how many actual file scans this cache performed; used to verify cache hits in tests.
    #[cfg(test)]
    pub(crate) fn scan_count(&self) -> usize {
        self.scans.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Reports how many file entries remain cached; used to verify pruning on session deletion.
    #[cfg(test)]
    pub(crate) fn cached_len(&self) -> usize {
        self.entries.lock().map(|guard| guard.len()).unwrap_or(0)
    }
}

struct CachedHistoryOutcome {
    state: BindingHistoryState,
    pairs: Vec<(String, String)>,
    file_limit_exceeded: Option<BindingHistoryFileLimit>,
}

impl CachedHistoryOutcome {
    fn unavailable() -> Self {
        Self {
            state: BindingHistoryState::Unavailable,
            pairs: Vec::new(),
            file_limit_exceeded: None,
        }
    }
}

/// Projects all Ora-owned `(agent_ref, agent_session_id)` pairs using the default production bounds.
#[cfg(test)]
pub(crate) fn owned_agent_session_ids(
    repository: &SqliteSessionRepository,
    root: &Path,
    cache: &BindingProjectionCache,
) -> Result<OwnedAgentSessionIds, ora_application::RepositoryError> {
    owned_agent_session_ids_with_limits(repository, root, cache, BindingLimits::DEFAULT)
}

/// Projects all Ora-owned `(agent_ref, agent_session_id)` pairs under explicit `limits`.
pub(crate) fn owned_agent_session_ids_with_limits(
    repository: &SqliteSessionRepository,
    root: &Path,
    cache: &BindingProjectionCache,
    limits: BindingLimits,
) -> Result<OwnedAgentSessionIds, ora_application::RepositoryError> {
    let mut pairs = Vec::new();
    let mut complete = true;
    let mut oversized_files = Vec::new();
    let mut visible_paths = HashSet::new();

    for session in repository.list_sessions()? {
        if let Ok(path) = history_path(root, session.id.as_ref()) {
            visible_paths.insert(path);
        }
        if !session.agent_session_id.trim().is_empty() {
            pairs.push((
                session.agent_ref.to_string(),
                session.agent_session_id.clone(),
            ));
        }
        let outcome = cache.project_session(repository, root, &session, limits);
        if outcome.state != BindingHistoryState::Readable {
            complete = false;
        }
        if let Some(limit) = outcome.file_limit_exceeded {
            oversized_files.push((session.id.as_ref().to_owned(), limit));
        }
        pairs.extend(outcome.pairs);
    }
    cache.retain_paths(&visible_paths);
    Ok(OwnedAgentSessionIds {
        pairs,
        complete,
        oversized_files,
    })
}

/// Rechecks the row after file IO, retrying once rather than locking a prompt across disk reads.
pub(super) fn read(repository: &SqliteSessionRepository, root: &Path, id: &str) -> SessionBindings {
    read_with_limits(repository, root, id, BindingLimits::DEFAULT)
}

/// Reads one session's diagnostic bindings under explicit `limits`, preserving row consistency.
pub(super) fn read_with_limits(
    repository: &SqliteSessionRepository,
    root: &Path,
    id: &str,
    limits: BindingLimits,
) -> SessionBindings {
    read_consistent(repository, id, |session| {
        read_history_with_limits(repository, root, session, limits)
    })
}

/// Separates the bounded consistency loop from file IO so race outcomes can be exercised directly.
pub(super) fn read_consistent(
    repository: &SqliteSessionRepository,
    id: &str,
    mut history: impl FnMut(&Session) -> HistoryScanOutcome,
) -> SessionBindings {
    let session_id = SessionId::new(id);
    for _ in 0..2 {
        let before = match repository.find_session(&session_id) {
            Ok(Some(session)) => session,
            Ok(None) => {
                return SessionBindings::NotFound {
                    session_id: id.into(),
                };
            }
            Err(_) => {
                return SessionBindings::Unavailable {
                    session_id: id.into(),
                };
            }
        };
        let HistoryScanOutcome {
            state: history,
            mut segments,
            file_limit_exceeded,
            stats: _,
        } = history(&before);
        let after = match repository.find_session(&session_id) {
            Ok(Some(session)) => session,
            Ok(None) => {
                return SessionBindings::NotFound {
                    session_id: id.into(),
                };
            }
            Err(_) => {
                return SessionBindings::Unavailable {
                    session_id: id.into(),
                };
            }
        };
        // Audit timestamps additionally detect A -> B -> A changes when binding ids are reused.
        if before.agent_ref != after.agent_ref
            || before.agent_session_id != after.agent_session_id
            || before.workspace_id != after.workspace_id
            || before.audit_fields != after.audit_fields
        {
            continue;
        }
        if !after.agent_session_id.trim().is_empty() {
            // An incomplete prefix cannot prove which occurrence is current when ids recur.
            match segments.last_mut() {
                Some(last)
                    if history == BindingHistoryState::Readable
                        && last.agent_ref == after.agent_ref.as_str()
                        && last.agent_session_id == after.agent_session_id =>
                {
                    last.current = true
                }
                _ => segments.push(SessionBindingSegment {
                    key: "live".into(),
                    agent_ref: after.agent_ref.to_string(),
                    agent_session_id: after.agent_session_id,
                    recorded_at: None,
                    current: true,
                }),
            }
        }
        return SessionBindings::Available {
            session_id: id.into(),
            history,
            segments,
            file_limit_exceeded,
        };
    }
    SessionBindings::Retry {
        session_id: id.into(),
    }
}

/// Streams one session's history file under `limits` and preserves uncertainty on path/IO failures.
fn read_history_with_limits(
    repository: &SqliteSessionRepository,
    root: &Path,
    session: &Session,
    limits: BindingLimits,
) -> HistoryScanOutcome {
    let Ok(path) = history_path(root, session.id.as_ref()) else {
        return HistoryScanOutcome {
            state: BindingHistoryState::Unavailable,
            segments: Vec::new(),
            file_limit_exceeded: None,
            stats: ScanStats::default(),
        };
    };
    scan::scan_with_owner(&path, session, limits, Some(repository))
}
