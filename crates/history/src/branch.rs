use crate::clock::{HistoryClock, format_timestamp};
use crate::error::HistoryError;
use crate::handoff::{
    CLOSE_MARKER, collect_turns, render_branch_preamble, render_turn_summary_with_number,
    render_turn_with_number,
};
use crate::path::{history_path, pending_history_path, temp_history_path};
use crate::reader::{HistoryIntegrity, SessionHistory, read_session_history};
use crate::record::{HistoryLine, HistoryRecord, SessionMeta};
use agent_client_protocol_schema::v1::{ContentBlock, SessionUpdate};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

/// Fixed UTF-8 byte hard limit for branch transcript injection.
///
/// Known model context capacity may only tighten this limit. Regular cross-agent
/// switches and same-agent rebuilds do not use this budget.
pub const BRANCH_TRANSCRIPT_MAX_BYTES: usize = 128 * 1024;

/// Fixed per-turn user prefix budget when summarizing earlier branch turns.
const SUMMARY_USER_PREFIX_BYTES: usize = 512;

/// Half-open `[start_seq, end_seq)` interval mapped to the session that originally produced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRange {
    pub source_session_id: String,
    pub start_seq: u32,
    pub end_seq: u32,
}

/// Distinguishes branching after a completed turn from editing an existing user message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchForkKind {
    /// Fork immediately after a completed turn (`TurnEnded.seq + 1`) in the current session.
    AfterTurn,
    /// Replace a user message starting at its first record's `seq` in the current session.
    Edit,
}

/// Failure modes when validating a cutoff or copying a branch snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchError {
    /// The parent history file could not be read.
    Unreadable(String),
    /// The requested `cutoff_seq` does not match a valid turn boundary.
    InvalidBranchAnchor { cutoff_seq: u32 },
    /// The requested `cutoff_seq` does not match the first record of a user message.
    InvalidEditAnchor { cutoff_seq: u32 },
    /// Writing the child snapshot failed.
    Write(String),
}

impl std::fmt::Display for BranchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreadable(error) => write!(f, "history is unreadable: {error}"),
            Self::InvalidBranchAnchor { cutoff_seq } => {
                write!(f, "cutoff_seq {cutoff_seq} is not a turn boundary")
            }
            Self::InvalidEditAnchor { cutoff_seq } => {
                write!(
                    f,
                    "cutoff_seq {cutoff_seq} is not the start of a user message"
                )
            }
            Self::Write(error) => write!(f, "failed to write branch snapshot: {error}"),
        }
    }
}

impl std::error::Error for BranchError {}

/// Outcome of copying an immutable prefix into a child session history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchSnapshot {
    /// Number of parent records written into the child snapshot (excluding child `Meta`).
    pub copied_records: usize,
    /// Whether the child inherited a non-empty prefix that must be handed to its agent
    /// before the first prompt is delivered.
    pub has_prefix: bool,
    /// Highest inherited `seq` copied from the source (including any tail `Gap`), or `0`.
    pub prefix_end_seq: u32,
    /// Next free `seq` for child appends.
    pub next_seq: u32,
    /// True when source damage forced a supplementary `Gap` record into the snapshot.
    pub supplemented_gap: bool,
    /// Per-record provenance ranges for the exact inherited records kept in the snapshot.
    pub source_ranges: Vec<SourceRange>,
}

/// Rendered branch transcript together with how many turns were kept/summarized/omitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchTranscript {
    pub text: String,
    pub total_turns: usize,
    pub kept_turns: usize,
    pub summarized_turns: usize,
    pub omitted_turns: usize,
    pub max_bytes: usize,
}

/// Failure modes when rendering a branch transcript under the byte budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchTranscriptError {
    /// Even the most recent complete turn exceeds the configured byte budget.
    TooLarge {
        total_turns: usize,
        max_bytes: usize,
        required_bytes: usize,
    },
}

impl std::fmt::Display for BranchTranscriptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge {
                total_turns,
                max_bytes,
                required_bytes,
            } => write!(
                f,
                "branch transcript requires {required_bytes} bytes for the most recent turn ({total_turns} turns total), exceeding the {max_bytes}-byte limit"
            ),
        }
    }
}

impl std::error::Error for BranchTranscriptError {}

/// Validates that `cutoff_seq` points at a legal boundary in the currently opened history.
pub fn validate_branch_anchor(
    history: &SessionHistory,
    cutoff_seq: u32,
    kind: BranchForkKind,
) -> Result<(), BranchError> {
    match kind {
        BranchForkKind::AfterTurn => {
            let valid = cutoff_seq > 1
                && history.lines.iter().any(|line| {
                    matches!(line.record, HistoryRecord::TurnEnded { .. })
                        && line.seq.checked_add(1) == Some(cutoff_seq)
                });
            if valid {
                Ok(())
            } else {
                Err(BranchError::InvalidBranchAnchor { cutoff_seq })
            }
        }
        BranchForkKind::Edit => match user_message_blocks_at(history, cutoff_seq) {
            Some(blocks) if !blocks.is_empty() => Ok(()),
            _ => Err(BranchError::InvalidEditAnchor { cutoff_seq }),
        },
    }
}

/// Returns the first record `seq` of each user prompt turn in `history`.
pub fn user_message_start_seqs(history: &SessionHistory) -> Vec<u32> {
    let mut starts = Vec::new();
    let mut in_user_prompt = true;
    for line in &history.lines {
        match &line.record {
            HistoryRecord::TurnEnded { .. } => in_user_prompt = true,
            HistoryRecord::Update { update, .. } if matches!(update.as_ref(), SessionUpdate::UserMessageChunk(chunk) if !chunk.message_id.as_ref().is_some_and(|id|id.0.starts_with("ora.steer.v1/"))) => {
                if in_user_prompt {
                    starts.push(line.seq);
                    in_user_prompt = false;
                }
            }
            HistoryRecord::Update { .. } => in_user_prompt = false,
            HistoryRecord::Meta(_)
            | HistoryRecord::AgentSwitched(_)
            | HistoryRecord::HandoffDelivered { .. }
            | HistoryRecord::Gap { .. }
            | HistoryRecord::PromptRetried => {}
        }
    }
    starts
}

/// Returns the original user-message content blocks starting at `cutoff_seq`, if `seq`
/// is the first record of a user message in the current history.
///
/// A multi-block prompt (for example text plus inline images) is recorded as consecutive
/// `UserMessageChunk` updates. Only the first record's `seq` is a valid edit anchor.
pub fn user_message_blocks_at(
    history: &SessionHistory,
    cutoff_seq: u32,
) -> Option<Vec<ContentBlock>> {
    let mut in_user_prompt = true;
    let mut started = false;
    let mut blocks = Vec::new();
    for line in &history.lines {
        match &line.record {
            HistoryRecord::TurnEnded { .. } => {
                if started {
                    break;
                }
                in_user_prompt = true;
            }
            HistoryRecord::Meta(_)
            | HistoryRecord::AgentSwitched(_)
            | HistoryRecord::HandoffDelivered { .. }
            | HistoryRecord::Gap { .. } => {}
            HistoryRecord::Update { update, .. } => {
                if let SessionUpdate::UserMessageChunk(chunk) = update.as_ref() {
                    if chunk
                        .message_id
                        .as_ref()
                        .is_some_and(|id| id.0.starts_with("ora.steer.v1/"))
                    {
                        if started {
                            break;
                        }
                        in_user_prompt = false;
                        continue;
                    }
                    if !started && line.seq == cutoff_seq && in_user_prompt {
                        started = true;
                        blocks.push(chunk.content.clone());
                        continue;
                    }
                    if started {
                        if line.seq == cutoff_seq.saturating_add(blocks.len() as u32) {
                            blocks.push(chunk.content.clone());
                            continue;
                        }
                        break;
                    }
                    in_user_prompt = false;
                } else if started {
                    break;
                } else {
                    in_user_prompt = false;
                }
            }
            HistoryRecord::PromptRetried => {
                if started {
                    break;
                }
            }
        }
    }
    started.then_some(blocks)
}

/// Copies the immutable prefix `seq < cutoff_seq` from the currently opened session into a new
/// independent child history file.
pub fn create_branch_snapshot(
    root: &Path,
    child_meta: &SessionMeta,
    parent_session_id: &str,
    parent_ranges: &[SourceRange],
    cutoff_seq: u32,
    clock: impl HistoryClock,
) -> Result<BranchSnapshot, BranchError> {
    let parent_history = read_session_history(root, parent_session_id)
        .map_err(|error| BranchError::Unreadable(error.to_string()))?;
    create_branch_snapshot_from_history(
        root,
        &parent_history,
        parent_session_id,
        parent_ranges,
        child_meta,
        cutoff_seq,
        clock,
    )
}

/// Copies `seq < cutoff_seq` from an already-loaded history into a child file.
pub fn create_branch_snapshot_from_history(
    root: &Path,
    parent_history: &SessionHistory,
    parent_session_id: &str,
    parent_ranges: &[SourceRange],
    child_meta: &SessionMeta,
    cutoff_seq: u32,
    clock: impl HistoryClock,
) -> Result<BranchSnapshot, BranchError> {
    let mut copied: Vec<HistoryLine> = parent_history
        .lines
        .iter()
        .filter(|line| {
            line.seq > 0
                && line.seq < cutoff_seq
                && !matches!(
                    line.record,
                    HistoryRecord::Meta(_)
                        | HistoryRecord::AgentSwitched(_)
                        | HistoryRecord::HandoffDelivered { .. }
                )
        })
        .cloned()
        .collect();
    copied.sort_by_key(|line| line.seq);

    let max_copied_seq = copied.iter().map(|line| line.seq).max().unwrap_or(0);
    let at = format_timestamp(clock.now_local());
    let mut out_lines = Vec::with_capacity(copied.len() + 2);
    out_lines.push(HistoryLine::new(
        at.clone(),
        0,
        HistoryRecord::Meta(child_meta.clone()),
    ));
    out_lines.extend(copied);

    let mut supplemented_gap = false;
    let mut max_seq = max_copied_seq;
    if let HistoryIntegrity::Damaged { unreadable_lines } = parent_history.integrity {
        let gap_seq = if max_seq == 0 {
            1
        } else {
            max_seq.saturating_add(1)
        };
        let count = unreadable_lines.get();
        let noun = if count == 1 { "record" } else { "records" };
        out_lines.push(HistoryLine::new(
            at,
            gap_seq,
            HistoryRecord::Gap {
                reason: format!(
                    "{count} parent history {noun} could not be decoded before this fork point"
                ),
            },
        ));
        max_seq = gap_seq;
        supplemented_gap = true;
    }

    let source_ranges = source_ranges_for_snapshot(parent_session_id, parent_ranges, max_seq);
    let prefix_end_seq = max_seq;
    let has_prefix = prefix_end_seq > 0;
    write_snapshot_atomic(root, &child_meta.session_id, &out_lines)?;
    Ok(BranchSnapshot {
        copied_records: out_lines.len() - 1,
        has_prefix,
        prefix_end_seq,
        next_seq: max_seq.saturating_add(1),
        supplemented_gap,
        source_ranges,
    })
}

/// Clips ancestor source ranges to `[1, prefix_end_seq + 1)` and fills the rest with the
/// currently opened session, as required for branch provenance.
fn source_ranges_for_snapshot(
    parent_session_id: &str,
    parent_ranges: &[SourceRange],
    prefix_end_seq: u32,
) -> Vec<SourceRange> {
    if prefix_end_seq == 0 {
        return Vec::new();
    }
    let upper = prefix_end_seq.saturating_add(1);
    let mut clipped: Vec<SourceRange> = parent_ranges
        .iter()
        .filter_map(|range| {
            let start = range.start_seq.max(1);
            let end = range.end_seq.min(upper);
            (start < end).then(|| SourceRange {
                source_session_id: range.source_session_id.clone(),
                start_seq: start,
                end_seq: end,
            })
        })
        .collect();
    clipped.sort_by_key(|range| range.start_seq);
    let mut ranges: Vec<SourceRange> = Vec::new();
    let mut cursor = 1u32;
    for range in clipped {
        if range.start_seq > cursor {
            push_range(&mut ranges, parent_session_id, cursor, range.start_seq);
        }
        push_range(
            &mut ranges,
            &range.source_session_id,
            range.start_seq,
            range.end_seq,
        );
        cursor = cursor.max(range.end_seq);
    }
    if cursor < upper {
        push_range(&mut ranges, parent_session_id, cursor, upper);
    }
    ranges
}

fn push_range(
    ranges: &mut Vec<SourceRange>,
    source_session_id: &str,
    start_seq: u32,
    end_seq: u32,
) {
    if start_seq >= end_seq {
        return;
    }
    if let Some(last) = ranges.last_mut()
        && last.source_session_id == source_session_id
        && last.end_seq == start_seq
    {
        last.end_seq = end_seq;
        return;
    }
    ranges.push(SourceRange {
        source_session_id: source_session_id.to_string(),
        start_seq,
        end_seq,
    });
}

/// Clears the pending marker after the branch snapshot's session row has been committed.
///
/// Once the row exists the snapshot is authoritative history and startup cleanup must keep it,
/// even if the database is later replaced by an older copy. A missing marker is already committed;
/// other removal failures are returned to the caller.
pub fn mark_branch_snapshot_committed(root: &Path, session_id: &str) -> Result<(), HistoryError> {
    let path = pending_history_path(root, session_id)?;
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(HistoryError::Remove { path, source }),
    }
}

/// Writes `lines` as newline-delimited JSON into a new child history file atomically.
///
/// The pending marker is created before the snapshot becomes visible so startup cleanup can
/// distinguish an interrupted branch creation from a committed history left behind by a missing
/// or restored database. Callers clear the marker with [`mark_branch_snapshot_committed`] after
/// the child session row commits.
fn write_snapshot_atomic(
    root: &Path,
    child_session_id: &str,
    lines: &[HistoryLine],
) -> Result<(), BranchError> {
    let path = history_path(root, child_session_id)
        .map_err(|error| BranchError::Write(error.to_string()))?;
    let parent = path.parent().ok_or_else(|| {
        BranchError::Write(
            HistoryError::InvalidSessionId {
                session_id: child_session_id.to_string(),
            }
            .to_string(),
        )
    })?;
    std::fs::create_dir_all(parent).map_err(|_| {
        BranchError::Write(format!("failed to create history directory {parent:?}"))
    })?;
    let pending_path = pending_history_path(root, child_session_id)
        .map_err(|error| BranchError::Write(error.to_string()))?;
    let temp_path = temp_history_path(root, child_session_id)
        .map_err(|error| BranchError::Write(error.to_string()))?;
    if let Err(source) = std::fs::write(&pending_path, b"") {
        return Err(BranchError::Write(format!(
            "failed to create pending marker {pending_path:?}: {source}"
        )));
    }
    let write_result = (|| -> Result<(), HistoryError> {
        let mut file: File = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&temp_path)
            .map_err(|source| HistoryError::Open {
                path: temp_path.clone(),
                source,
            })?;
        let mut buffer = Vec::new();
        for line in lines {
            serde_json::to_writer(&mut buffer, line).map_err(HistoryError::Encode)?;
            buffer.push(b'\n');
        }
        file.write_all(&buffer)
            .and_then(|()| file.flush())
            .map_err(|source| HistoryError::Append {
                path: temp_path.clone(),
                source,
            })
    })();
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temp_path);
        let _ = std::fs::remove_file(&pending_path);
        return Err(BranchError::Write(error.to_string()));
    }
    if let Err(source) = std::fs::rename(&temp_path, &path) {
        let _ = std::fs::remove_file(&temp_path);
        let _ = std::fs::remove_file(&pending_path);
        return Err(BranchError::Write(format!(
            "failed to rename snapshot into {path:?}: {source}"
        )));
    }
    Ok(())
}

/// Resolves which session originally produced `seq` in `session_id`.
pub fn resolve_origin_session<'a>(
    session_id: &'a str,
    ranges: &'a [SourceRange],
    seq: u32,
) -> &'a str {
    ranges
        .iter()
        .find(|range| seq >= range.start_seq && seq < range.end_seq)
        .map_or(session_id, |range| range.source_session_id.as_str())
}

/// Streaming check for whether history at or after `cutoff_seq` recorded any tool call.
pub fn has_tool_calls_after_seq(
    root: &Path,
    session_id: &str,
    cutoff_seq: u32,
) -> Result<bool, HistoryError> {
    let path = history_path(root, session_id)?;
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(source) => return Err(HistoryError::Read { path, source }),
    };
    let reader = BufReader::new(file);
    for line in reader.lines() {
        let Ok(line) = line else {
            continue;
        };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<HistoryLine>(&line) else {
            continue;
        };
        if parsed.seq < cutoff_seq {
            continue;
        }
        if let HistoryRecord::Update { update, .. } = parsed.record
            && matches!(
                update.as_ref(),
                SessionUpdate::ToolCall(_) | SessionUpdate::ToolCallUpdate(_)
            )
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Renders a branch handoff transcript within `max_bytes` UTF-8 bytes.
///
/// Keeps the most recent complete turns first; summarizes earlier turns with a bounded user
/// prefix, omitted assistant body, and tool names/status; and folds the oldest remaining turns
/// into an explicit range notice. Rejects when the newest turn plus required framing cannot fit.
/// Never silently truncates turn text.
pub fn render_branch_transcript(
    history: &SessionHistory,
    max_bytes: usize,
) -> Result<Option<BranchTranscript>, BranchTranscriptError> {
    render_branch_transcript_with(history, max_bytes, std::string::ToString::to_string)
}

/// Renders a branch handoff transcript after applying `transform` to each turn's visible text,
/// so budget convergence accounts for pre-send rewrites such as quoting skill mentions.
pub fn render_branch_transcript_with<F>(
    history: &SessionHistory,
    max_bytes: usize,
    transform: F,
) -> Result<Option<BranchTranscript>, BranchTranscriptError>
where
    F: Fn(&str) -> String,
{
    let mut turns = collect_turns(history);
    if turns.is_empty() && history.integrity == HistoryIntegrity::Complete {
        return Ok(None);
    }
    for turn in &mut turns {
        turn.transform_text(&transform);
    }
    let total_turns = turns.len();
    let preamble = render_branch_preamble(history.integrity);
    let base_bytes = preamble.len() + CLOSE_MARKER.len();
    if total_turns == 0 {
        if base_bytes > max_bytes {
            return Err(BranchTranscriptError::TooLarge {
                total_turns,
                max_bytes,
                required_bytes: base_bytes,
            });
        }
        return Ok(Some(BranchTranscript {
            text: format!("{preamble}{CLOSE_MARKER}"),
            total_turns: 0,
            kept_turns: 0,
            summarized_turns: 0,
            omitted_turns: 0,
            max_bytes,
        }));
    }

    let full: Vec<String> = turns
        .iter()
        .enumerate()
        .map(|(index, turn)| render_turn_with_number(index + 1, turn))
        .collect();
    let summary: Vec<String> = turns
        .iter()
        .enumerate()
        .map(|(index, turn)| {
            render_turn_summary_with_number(index + 1, turn, SUMMARY_USER_PREFIX_BYTES)
        })
        .collect();
    let full_prefix = prefix_lengths(&full);
    let summary_prefix = prefix_lengths(&summary);
    let total_full_bytes = full_prefix[total_turns];
    let all_full_bytes = base_bytes + total_full_bytes;

    if all_full_bytes <= max_bytes {
        let mut text = preamble;
        for turn in &full {
            text.push_str(turn);
        }
        text.push_str(CLOSE_MARKER);
        return Ok(Some(BranchTranscript {
            text,
            total_turns,
            kept_turns: total_turns,
            summarized_turns: 0,
            omitted_turns: 0,
            max_bytes,
        }));
    }

    // Start with the newest complete turn kept and every older turn omitted.
    let mut full_start = total_turns - 1;
    let mut summary_start = full_start;
    let required_newest = base_bytes
        + convergence_notice(full_start, summary_start, total_turns, max_bytes).len()
        + full[full_start].len();
    if required_newest > max_bytes {
        return Err(BranchTranscriptError::TooLarge {
            total_turns,
            max_bytes,
            required_bytes: required_newest,
        });
    }

    // Keep as many recent complete turns as fit with the explicit omitted-range notice.
    while full_start > 0 {
        let candidate = full_start - 1;
        let notice = convergence_notice(candidate, candidate, total_turns, max_bytes);
        let bytes = base_bytes + notice.len() + (full_prefix[total_turns] - full_prefix[candidate]);
        if bytes <= max_bytes {
            full_start = candidate;
            summary_start = candidate;
        } else {
            break;
        }
    }

    // Summarize the newest remaining older turns while the budget allows.
    while summary_start > 0 {
        let candidate = summary_start - 1;
        let notice = convergence_notice(full_start, candidate, total_turns, max_bytes);
        let bytes = base_bytes
            + notice.len()
            + (summary_prefix[full_start] - summary_prefix[candidate])
            + (full_prefix[total_turns] - full_prefix[full_start]);
        if bytes <= max_bytes {
            summary_start = candidate;
        } else {
            break;
        }
    }

    let notice = convergence_notice(full_start, summary_start, total_turns, max_bytes);
    let mut text = preamble;
    text.push_str(&notice);
    for turn in &summary[summary_start..full_start] {
        text.push_str(turn);
    }
    for turn in &full[full_start..] {
        text.push_str(turn);
    }
    text.push_str(CLOSE_MARKER);
    if text.len() > max_bytes {
        return Err(BranchTranscriptError::TooLarge {
            total_turns,
            max_bytes,
            required_bytes: text.len(),
        });
    }
    Ok(Some(BranchTranscript {
        text,
        total_turns,
        kept_turns: total_turns - full_start,
        summarized_turns: full_start - summary_start,
        omitted_turns: summary_start,
        max_bytes,
    }))
}

fn prefix_lengths(parts: &[String]) -> Vec<usize> {
    let mut prefix = Vec::with_capacity(parts.len() + 1);
    prefix.push(0);
    for part in parts {
        prefix.push(prefix.last().copied().unwrap_or(0) + part.len());
    }
    prefix
}

fn convergence_notice(
    full_start: usize,
    summary_start: usize,
    total_turns: usize,
    max_bytes: usize,
) -> String {
    if full_start == 0 && summary_start == 0 {
        return String::new();
    }
    let mut ranges = format!("kept full Turns {}-{}", full_start + 1, total_turns);
    if summary_start < full_start {
        ranges.push_str(&format!(
            "; summarized Turns {}-{} (user prefix truncated at {SUMMARY_USER_PREFIX_BYTES} bytes, assistant responses omitted, tool names/status kept)",
            summary_start + 1,
            full_start
        ));
    }
    if summary_start > 0 {
        ranges.push_str(&format!("; omitted Turns 1-{summary_start}"));
    }
    format!("\n_Branch transcript convergence (limit {max_bytes} bytes): {ranges}._\n")
}
