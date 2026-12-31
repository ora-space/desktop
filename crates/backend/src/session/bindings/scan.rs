//! Streaming, bounded JSONL scanner for session binding history projection.
//!
//! Only `Meta`, `AgentSwitched`, and `Gap` lines are fully decoded and retained. Conversation body
//! records (`Update`, `TurnEnded`, `PromptRetried`, `HandoffDelivered`) are validated in constant
//! memory without deserializing `SessionUpdate` payloads, allowing same-`seq` `Update` refreshes
//! while still failing closed on binding/gap `seq` conflicts and three independent resource bounds.

use super::oversized::{OversizedOutcome, validate_oversized_non_binding_line};
use ora_contracts::{BindingHistoryFileLimit, BindingHistoryState, SessionBindingSegment};
use ora_db::SqliteSessionRepository;
use ora_domain::Session;
use ora_history::{HistoryLine, HistoryRecord, SCHEMA_VERSION, relative_history_file};
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

/// Default single-line buffer cap (1 MiB) so one oversized line cannot trigger unbounded allocation.
pub(crate) const DEFAULT_MAX_LINE_BYTES: usize = 1024 * 1024;
/// Default total raw byte budget (8 MiB) for matched `Meta`, `AgentSwitched`, and `Gap` records.
pub(crate) const DEFAULT_MAX_MATCHED_BYTES: u64 = 8 * 1024 * 1024;
/// Default abnormal history file protection cap (1 GiB).
pub(crate) const DEFAULT_MAX_FILE_BYTES: u64 = 1024 * 1024 * 1024;
/// Upper bound on disjoint non-binding `seq` intervals retained in memory; normal files stay at O(switches).
const MAX_NON_BINDING_SEQ_RANGES: usize = 65_536;

/// Hard bounds governing streaming binding history projection; injectable for deterministic tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BindingLimits {
    pub max_line_bytes: usize,
    pub max_matched_bytes: u64,
    pub max_file_bytes: u64,
}

impl BindingLimits {
    /// Production limits declared by the streaming binding projection ADR.
    pub const DEFAULT: Self = Self {
        max_line_bytes: DEFAULT_MAX_LINE_BYTES,
        max_matched_bytes: DEFAULT_MAX_MATCHED_BYTES,
        max_file_bytes: DEFAULT_MAX_FILE_BYTES,
    };
}

/// Observable resource usage recorded during one streaming history scan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ScanStats {
    /// Peak allocated byte capacity of the reusable single-line buffer during the scan.
    pub line_buffer_high_water: usize,
    /// Total raw bytes consumed from the stream, including discarded non-binding lines.
    pub scanned_bytes: u64,
    /// Upper bound on parser-side allocation across oversized-line validations, derived from the
    /// validator's reader-enforced caps rather than measured: longest buffered top-level token plus
    /// deepest nesting, so it stays within those caps whatever the line length.
    pub validator_peak_bytes: usize,
    /// Total bytes examined by newline searches while streaming oversized tails; stays O(tail
    /// length) so a regression to whole-buffer searches per one-byte read is observable.
    pub tail_newline_search_bytes: u64,
}

/// Result of projecting one session's binding history file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HistoryScanOutcome {
    pub state: BindingHistoryState,
    pub segments: Vec<SessionBindingSegment>,
    pub file_limit_exceeded: Option<BindingHistoryFileLimit>,
    pub stats: ScanStats,
}

/// Streams a session history file from disk and projects its binding segments under `limits`.
#[cfg(test)]
pub(crate) fn scan_history_file(
    path: &Path,
    session: &Session,
    limits: BindingLimits,
) -> HistoryScanOutcome {
    scan_with_owner(path, session, limits, None)
}

/// Validates legacy identity only when the caller supplied its authoritative repository.
pub(crate) fn scan_with_owner(
    path: &Path,
    session: &Session,
    limits: BindingLimits,
    owner: Option<&SqliteSessionRepository>,
) -> HistoryScanOutcome {
    let Ok(file) = File::open(path) else {
        return unavailable();
    };
    let Ok(metadata) = file.metadata() else {
        return unavailable();
    };
    scan_opened_with_owner(file, metadata.len(), session, limits, owner)
}

/// Streams an already-opened history file handle under `limits`, using `prechecked_len` only as an
/// early-exit hint while enforcing the byte budget across the full scan.
#[cfg(test)]
pub(crate) fn scan_opened_history_file(
    file: File,
    prechecked_len: u64,
    session: &Session,
    limits: BindingLimits,
) -> HistoryScanOutcome {
    scan_opened_with_owner(file, prechecked_len, session, limits, None)
}

/// Validates legacy identity only when the caller supplied its authoritative repository.
pub(crate) fn scan_opened_with_owner(
    file: File,
    prechecked_len: u64,
    session: &Session,
    limits: BindingLimits,
    owner: Option<&SqliteSessionRepository>,
) -> HistoryScanOutcome {
    if prechecked_len > limits.max_file_bytes {
        return HistoryScanOutcome {
            state: BindingHistoryState::Incomplete,
            segments: Vec::new(),
            file_limit_exceeded: build_file_limit(session, limits.max_file_bytes),
            stats: ScanStats::default(),
        };
    }
    scan_reader(
        BufReader::new(file.take(limits.max_file_bytes.saturating_add(1))),
        session,
        owner,
        limits,
    )
}

/// Streams JSONL lines from any byte reader under `limits`, capping underlying reads to `max_file_bytes + 1`
/// so a growing stream stops immediately at the budget boundary.
#[cfg(test)]
pub(crate) fn scan_stream<R: Read>(
    reader: R,
    session: &Session,
    limits: BindingLimits,
) -> HistoryScanOutcome {
    let bounded = reader.take(limits.max_file_bytes.saturating_add(1));
    scan_reader(BufReader::new(bounded), session, None, limits)
}

/// Streams JSONL lines from a buffered reader under `limits`, tracking observable resource stats.
fn scan_reader<R: BufRead>(
    mut reader: R,
    session: &Session,
    owner: Option<&SqliteSessionRepository>,
    limits: BindingLimits,
) -> HistoryScanOutcome {
    let mut state = BindingHistoryState::Readable;
    let mut binding_records = BTreeMap::new();
    let mut non_binding_seqs = SeqRangeSet::default();
    let mut conflicts = HashSet::new();
    let mut line_buf = Vec::with_capacity(limits.max_line_bytes);
    let mut line_buffer_high_water = line_buf.capacity();
    let mut scanned_bytes = 0u64;
    let mut matched_bytes = 0u64;
    let mut validator_peak_bytes = 0usize;
    let mut tail_newline_search_bytes = 0u64;
    let mut file_limit_exceeded = None;

    loop {
        let remaining_file_bytes = limits.max_file_bytes.saturating_sub(scanned_bytes);
        let read_result = read_bounded_line(
            &mut reader,
            &mut line_buf,
            limits.max_line_bytes,
            remaining_file_bytes,
        );
        line_buffer_high_water = line_buffer_high_water.max(line_buf.capacity());

        match read_result {
            Err(_) => return unavailable(),
            Ok(BoundedLine::Eof) => break,
            Ok(BoundedLine::FileLimitExceeded { bytes_read }) => {
                scanned_bytes = scanned_bytes.saturating_add(bytes_read);
                state = BindingHistoryState::Incomplete;
                file_limit_exceeded = build_file_limit(session, limits.max_file_bytes);
                break;
            }
            Ok(BoundedLine::Unterminated { bytes_read }) => {
                scanned_bytes = scanned_bytes.saturating_add(bytes_read);
                if !line_buf.iter().all(u8::is_ascii_whitespace) {
                    state = BindingHistoryState::Incomplete;
                }
                break;
            }
            Ok(BoundedLine::PrefixFull { bytes_read }) => {
                scanned_bytes = scanned_bytes.saturating_add(bytes_read);
                let tail_budget = limits.max_file_bytes.saturating_sub(scanned_bytes);
                let validation =
                    validate_oversized_non_binding_line(&line_buf, &mut reader, tail_budget);
                validator_peak_bytes = validator_peak_bytes.max(validation.peak_bytes);
                tail_newline_search_bytes =
                    tail_newline_search_bytes.saturating_add(validation.newline_search_bytes);
                match validation.outcome {
                    OversizedOutcome::IoError => return unavailable(),
                    OversizedOutcome::FileLimitExceeded { tail_bytes } => {
                        scanned_bytes = scanned_bytes.saturating_add(tail_bytes);
                        state = BindingHistoryState::Incomplete;
                        file_limit_exceeded = build_file_limit(session, limits.max_file_bytes);
                        break;
                    }
                    OversizedOutcome::Invalid { tail_bytes } => {
                        scanned_bytes = scanned_bytes.saturating_add(tail_bytes);
                        state = BindingHistoryState::Incomplete;
                        break;
                    }
                    OversizedOutcome::ValidNonBinding { seq, tail_bytes } => {
                        scanned_bytes = scanned_bytes.saturating_add(tail_bytes);
                        if binding_records.contains_key(&seq) {
                            conflicts.insert(seq);
                            state = BindingHistoryState::Incomplete;
                        }
                        non_binding_seqs.insert(seq);
                    }
                }
            }
            Ok(BoundedLine::Complete { bytes_read }) => {
                scanned_bytes = scanned_bytes.saturating_add(bytes_read);
                if line_buf.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                match classify_complete_line(&line_buf) {
                    LineKind::NonBinding { seq } => {
                        if binding_records.contains_key(&seq) {
                            conflicts.insert(seq);
                            state = BindingHistoryState::Incomplete;
                        }
                        non_binding_seqs.insert(seq);
                    }
                    LineKind::Invalid => {
                        state = BindingHistoryState::Incomplete;
                    }
                    LineKind::BindingOrGap => {
                        if matched_bytes.saturating_add(bytes_read) > limits.max_matched_bytes {
                            state = BindingHistoryState::Incomplete;
                            break;
                        }
                        matched_bytes = matched_bytes.saturating_add(bytes_read);
                        let Ok(line) = serde_json::from_slice::<HistoryLine>(&line_buf) else {
                            state = BindingHistoryState::Incomplete;
                            continue;
                        };
                        if matches!(line.record, HistoryRecord::Gap { .. }) {
                            state = BindingHistoryState::Incomplete;
                        }
                        if non_binding_seqs.contains(line.seq) {
                            conflicts.insert(line.seq);
                            state = BindingHistoryState::Incomplete;
                        }
                        if let Some(prior) = binding_records.insert(line.seq, line.clone())
                            && prior != line
                        {
                            conflicts.insert(line.seq);
                            state = BindingHistoryState::Incomplete;
                        }
                    }
                }
            }
        }
    }

    let stats = ScanStats {
        line_buffer_high_water,
        scanned_bytes,
        validator_peak_bytes,
        tail_newline_search_bytes,
    };
    project_binding_records(
        session,
        owner,
        binding_records,
        conflicts,
        state,
        file_limit_exceeded,
        stats,
    )
}

/// Validates `Meta` identity and ordered `AgentSwitched` chain from collected binding records.
fn project_binding_records(
    session: &Session,
    owner: Option<&SqliteSessionRepository>,
    records: BTreeMap<u32, HistoryLine>,
    conflicts: HashSet<u32>,
    mut state: BindingHistoryState,
    file_limit_exceeded: Option<BindingHistoryFileLimit>,
    stats: ScanStats,
) -> HistoryScanOutcome {
    let mut segments: Vec<SessionBindingSegment> = Vec::new();
    let mut identity_verified = false;

    let mut legacy = false;
    for (seq, mut line) in records {
        if conflicts.contains(&seq) {
            identity_verified = false;
            continue;
        }
        if legacy {
            line.record.qualify_task_bindings();
        }
        let (agent_ref, agent_session_id) = match line.record {
            HistoryRecord::Meta(mut meta) => {
                legacy = meta.schema_version == 1;
                let valid_scope = if legacy {
                    match owner.map(|repo| repo.owns_legacy_history(session, &meta.workspace_id)) {
                        Some(Ok(owns_history)) => owns_history,
                        None => false,
                        Some(Err(_)) => {
                            return HistoryScanOutcome {
                                state: BindingHistoryState::Unavailable,
                                segments: Vec::new(),
                                file_limit_exceeded,
                                stats,
                            };
                        }
                    }
                } else {
                    meta.workspace_id == session.workspace_id.as_ref()
                };
                if seq != 0
                    || identity_verified
                    || !segments.is_empty()
                    || meta.session_id != session.id.as_ref()
                    || !valid_scope
                {
                    return HistoryScanOutcome {
                        state: BindingHistoryState::Incomplete,
                        segments: Vec::new(),
                        file_limit_exceeded,
                        stats,
                    };
                }
                if !legacy && meta.schema_version != SCHEMA_VERSION {
                    return HistoryScanOutcome {
                        state: BindingHistoryState::Unsupported,
                        segments: Vec::new(),
                        file_limit_exceeded: None,
                        stats,
                    };
                }
                if legacy {
                    meta.agent_ref.qualify_legacy();
                }
                identity_verified = true;
                (meta.agent_ref, meta.agent_session_id)
            }
            HistoryRecord::AgentSwitched(switch) if identity_verified => {
                if segments
                    .last()
                    .is_none_or(|last| last.agent_ref != switch.from.as_str())
                {
                    state = BindingHistoryState::Incomplete;
                    identity_verified = false;
                    continue;
                }
                (switch.to, switch.agent_session_id)
            }
            HistoryRecord::AgentSwitched(_) => {
                state = BindingHistoryState::Incomplete;
                continue;
            }
            HistoryRecord::Gap { .. }
            | HistoryRecord::Update { .. }
            | HistoryRecord::PromptRetried
            | HistoryRecord::TurnEnded { .. }
            | HistoryRecord::HandoffDelivered { .. } => continue,
        };

        if agent_session_id.trim().is_empty() {
            // An initial unbound session is legitimate; a switch without a target is not.
            if seq != 0 {
                state = BindingHistoryState::Incomplete;
            }
            continue;
        }
        let recorded_at =
            time::OffsetDateTime::parse(&line.at, &time::format_description::well_known::Rfc3339)
                .ok()
                .map(|_| line.at);
        if recorded_at.is_none() {
            state = BindingHistoryState::Incomplete;
        }
        segments.push(SessionBindingSegment {
            key: format!("history:{seq}"),
            agent_ref: agent_ref.to_string(),
            agent_session_id,
            recorded_at,
            current: false,
        });
    }

    if !identity_verified {
        state = BindingHistoryState::Incomplete;
    }

    HistoryScanOutcome {
        state,
        segments,
        file_limit_exceeded,
        stats,
    }
}

/// Compact set of `u32` sequence numbers used by non-binding records.
///
/// Contiguous sequences merge into one inclusive interval, keeping memory proportional to switch
/// count rather than line count while failing closed if an adversarial file fragments past the cap.
#[derive(Default)]
struct SeqRangeSet {
    ranges: BTreeMap<u32, u32>,
    overflowed: bool,
}

impl SeqRangeSet {
    /// Records one non-binding record sequence number, merging adjacent intervals.
    fn insert(&mut self, seq: u32) {
        if self.overflowed {
            return;
        }
        let mut start = seq;
        let mut end = seq;

        if let Some((&prev_start, &prev_end)) = self.ranges.range(..=seq).next_back() {
            if prev_end >= seq {
                return;
            }
            if prev_end.checked_add(1) == Some(seq) {
                start = prev_start;
            }
        }
        if let Some(next_start) = seq.checked_add(1)
            && let Some(next_end) = self.ranges.remove(&next_start)
        {
            end = next_end;
        }
        self.ranges.insert(start, end);
        if self.ranges.len() > MAX_NON_BINDING_SEQ_RANGES {
            self.overflowed = true;
        }
    }

    /// Returns true if `seq` was already seen on a non-binding record (or the set overflowed).
    fn contains(&self, seq: u32) -> bool {
        if self.overflowed {
            return true;
        }
        self.ranges
            .range(..=seq)
            .next_back()
            .is_some_and(|(_, &end)| end >= seq)
    }
}

/// Outcome of reading up to one line under both the per-line buffer cap and remaining file budget.
enum BoundedLine {
    Eof,
    Complete { bytes_read: u64 },
    Unterminated { bytes_read: u64 },
    PrefixFull { bytes_read: u64 },
    FileLimitExceeded { bytes_read: u64 },
}

/// Reads one newline-delimited line into `buf` without ever growing `buf` past `max_line_bytes`.
///
/// When a line fills `max_line_bytes` without reaching `\n`, the remaining tail stays unconsumed
/// in `reader` so the caller can stream-validate it in constant memory.
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_line_bytes: usize,
    remaining_file_bytes: u64,
) -> io::Result<BoundedLine> {
    buf.clear();
    let mut bytes_read = 0u64;

    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(if bytes_read == 0 {
                BoundedLine::Eof
            } else {
                BoundedLine::Unterminated { bytes_read }
            });
        }

        let newline_pos = available.iter().position(|&byte| byte == b'\n');
        let room = max_line_bytes.saturating_sub(buf.len());
        let budget_left = remaining_file_bytes.saturating_sub(bytes_read);

        if let Some(pos) = newline_pos
            && pos < room
        {
            let chunk_len = pos + 1;
            if chunk_len as u64 > budget_left {
                return Ok(BoundedLine::FileLimitExceeded { bytes_read });
            }
            buf.extend_from_slice(&available[..chunk_len]);
            reader.consume(chunk_len);
            bytes_read = bytes_read.saturating_add(chunk_len as u64);
            return Ok(BoundedLine::Complete { bytes_read });
        }

        let take = available.len().min(room);
        if take == 0 || take as u64 > budget_left {
            return Ok(BoundedLine::FileLimitExceeded { bytes_read });
        }
        buf.extend_from_slice(&available[..take]);
        reader.consume(take);
        bytes_read = bytes_read.saturating_add(take as u64);

        if buf.len() == max_line_bytes {
            return Ok(BoundedLine::PrefixFull { bytes_read });
        }
    }
}

/// Classification of one complete JSONL line without decoding `SessionUpdate` payloads.
enum LineKind {
    BindingOrGap,
    NonBinding { seq: u32 },
    Invalid,
}

/// Minimal header deserialized from complete JSONL lines; unknown fields are skipped in-place.
#[derive(Deserialize)]
struct LineHeader<'a> {
    #[serde(borrow)]
    at: Cow<'a, str>,
    seq: u32,
    #[serde(borrow, rename = "type")]
    record_type: Cow<'a, str>,
}

/// Classifies a complete line via lightweight header parsing so `Update` bodies are never allocated.
///
/// UTF-8 and the leading `{` are checked before deserialization: the derived header would otherwise
/// accept positional arrays, and serde_json skips UTF-8 validation inside ignored string values.
fn classify_complete_line(raw: &[u8]) -> LineKind {
    let Ok(text) = std::str::from_utf8(raw) else {
        return LineKind::Invalid;
    };
    if !text.trim_start().starts_with('{') {
        return LineKind::Invalid;
    }
    let Ok(header) = serde_json::from_str::<LineHeader<'_>>(text) else {
        return LineKind::Invalid;
    };
    let _ = &header.at;
    match header.record_type.as_ref() {
        "meta" | "agentSwitched" | "gap" => LineKind::BindingOrGap,
        "update" | "turnEnded" | "promptRetried" | "handoffDelivered" => {
            LineKind::NonBinding { seq: header.seq }
        }
        _ => LineKind::Invalid,
    }
}

/// Builds an `Unavailable` outcome when a history file cannot be opened or read.
fn unavailable() -> HistoryScanOutcome {
    HistoryScanOutcome {
        state: BindingHistoryState::Unavailable,
        segments: Vec::new(),
        file_limit_exceeded: None,
        stats: ScanStats::default(),
    }
}

/// Builds the controlled relative history file limit detail without exposing host absolute paths.
fn build_file_limit(session: &Session, max_bytes: u64) -> Option<BindingHistoryFileLimit> {
    relative_history_file(session.id.as_ref())
        .ok()
        .map(|history_file| BindingHistoryFileLimit {
            history_file,
            max_bytes,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seq_range_set_merges_adjacent_intervals_and_deduplicates() {
        let mut set = SeqRangeSet::default();
        set.insert(5);
        set.insert(7);
        set.insert(6);
        set.insert(6);
        assert!(set.contains(5));
        assert!(set.contains(6));
        assert!(set.contains(7));
        assert!(!set.contains(4));
        assert!(!set.contains(8));
    }

    #[test]
    fn seq_range_set_fails_closed_for_every_seq_once_fragmented_past_the_cap() {
        let mut set = SeqRangeSet::default();
        for i in 0..MAX_NON_BINDING_SEQ_RANGES as u32 {
            set.insert(i * 2);
        }
        // Exactly at the cap: disjoint even seqs are remembered, odd seqs stay absent.
        assert!(set.contains(0));
        assert!(set.contains((MAX_NON_BINDING_SEQ_RANGES as u32 - 1) * 2));
        assert!(!set.contains(1));
        assert!(!set.contains(u32::MAX));

        // One more disjoint range overflows the cap: every lookup must report a conflict so any
        // later binding record fails closed instead of trusting an incomplete memory.
        set.insert(MAX_NON_BINDING_SEQ_RANGES as u32 * 2);
        assert!(set.contains(1));
        assert!(set.contains(u32::MAX));
        set.insert(1);
        assert!(set.contains(3));
    }
}
