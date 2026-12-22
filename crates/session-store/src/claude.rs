//! Read-only access to Claude Code's append-only JSONL session store.
//!
//! Layout: `<claude config>/projects/<encoded-cwd>/<session-uuid>.jsonl`, with subagent
//! transcripts in a sibling `<session-uuid>/subagents/agent-<id>.jsonl` directory. The encoded
//! directory name is never decoded: the authoritative `cwd` is read from the records themselves.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::fs_util::{is_real_dir, is_real_file, project_jsonl_files as session_files};
use crate::json::{CompleteLine, JsonlFile, parse_line};
use crate::timestamp::{cmp_optional_timestamp, normalize_utc_rfc3339};
use crate::transcript_budget::{
    SessionCandidates, SessionPlan, SourceCandidate, TranscriptLimits, plan_session, subagent_stem,
};
use crate::transcript_page::build_transcript_page;
use crate::{
    HARNESS_CLAUDE_CODE, ListTruncationReason, MAX_LIST_SCAN_FILE_BYTES, MAX_LIST_SCAN_TOTAL_BYTES,
    MAX_LIST_SCAN_WINDOW_BYTES, NativePart, NativeSessionSummary, NativeTranscriptEntry,
    NativeUsage, ParsedTranscript, SessionListRead, SessionStoreError, TranscriptRead,
    user_prompt_line,
};

/// Number of leading lines scanned to derive list columns without reading whole transcripts.
const SUMMARY_SCAN_LINES: usize = 400;

/// Resolves the Claude Code config directory the same way the CLI does, reading variables
/// through `lookup` so callers can inject an environment in tests.
pub(super) fn config_dir(lookup: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    if let Some(dir) = lookup("CLAUDE_CONFIG_DIR")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    lookup("USERPROFILE")
        .or_else(|| lookup("HOME"))
        .map(|home| PathBuf::from(home).join(".claude"))
}

/// Derives the list columns of one session file within the list-scan budget (root ADR D6).
///
/// Files up to [`MAX_LIST_SCAN_FILE_BYTES`] are scanned whole and their stats are exact only
/// when the reader reaches end of file; larger files are read as a head window (identity
/// columns) plus a tail window (last activity). Counts and usage accumulated across windows
/// are lower bounds and the summary is marked `stats_truncated`. The returned byte count is
/// what the caller charges against the harness scan budget, including concurrent growth.
fn summarize(
    path: &Path,
    scan_budget: u64,
) -> Result<(Option<NativeSessionSummary>, u64), SessionStoreError> {
    summarize_with_budget(path, scan_budget, || {})
}

/// Summarize with a test hook between opening the tail window and reading it, so concurrent
/// appends can be exercised against the strict per-file budget.
#[cfg(test)]
fn summarize_with_hook(
    path: &Path,
    scan_budget: u64,
    after_open: impl FnOnce(),
) -> Result<(Option<NativeSessionSummary>, u64), SessionStoreError> {
    summarize_with_budget(path, scan_budget, after_open)
}

/// Summarizes one session file within `scan_budget`, invoking `after_open` once the read
/// windows are opened so tests can exercise concurrent appends against the strict budget.
fn summarize_with_budget(
    path: &Path,
    scan_budget: u64,
    after_open: impl FnOnce(),
) -> Result<(Option<NativeSessionSummary>, u64), SessionStoreError> {
    let len = fs::symlink_metadata(path)
        .map_err(|source| SessionStoreError::Io {
            path: path.to_path_buf(),
            source,
        })?
        .len();
    let native_session_id = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut summary = NativeSessionSummary {
        harness: HARNESS_CLAUDE_CODE.to_owned(),
        native_session_id,
        cwd: String::new(),
        title: None,
        first_prompt: None,
        model: None,
        created_at: None,
        updated_at: None,
        usage: NativeUsage::default(),
        subagent_count: 0,
        message_count: 0,
        branch_count: 1,
        source_path: path.to_string_lossy().into_owned(),
        stats_truncated: false,
    };
    let mut counted_message_ids: HashSet<String> = HashSet::new();
    let windowed = len > MAX_LIST_SCAN_FILE_BYTES;
    let (consumed, reached_eof, saw_record, saw_typed_record) = if windowed {
        let head_budget = MAX_LIST_SCAN_WINDOW_BYTES.min(scan_budget);
        let mut head = JsonlFile::open(path)?;
        let head = scan_window(
            &mut head,
            path,
            &mut summary,
            &mut counted_message_ids,
            head_budget,
            /*identity*/ true,
        )?;
        // The tail window is capped by the remaining file budget, and the open's discarded
        // fragment is charged so concurrent appends can never push the read past it.
        let tail_window = MAX_LIST_SCAN_WINDOW_BYTES.min(scan_budget.saturating_sub(head.bytes));
        let (mut tail, _, tail_skipped) = JsonlFile::open_tail(path, tail_window)?;
        after_open();
        let tail = scan_window(
            &mut tail,
            path,
            &mut summary,
            &mut counted_message_ids,
            tail_window.saturating_sub(tail_skipped),
            /*identity*/ false,
        )?;
        (
            head.bytes
                .saturating_add(tail_skipped)
                .saturating_add(tail.bytes),
            false,
            head.saw_record || tail.saw_record,
            head.saw_typed_record || tail.saw_typed_record,
        )
    } else {
        let full_budget = MAX_LIST_SCAN_FILE_BYTES.min(scan_budget);
        let mut file = JsonlFile::open(path)?;
        after_open();
        let scan = scan_window(
            &mut file,
            path,
            &mut summary,
            &mut counted_message_ids,
            full_budget,
            /*identity*/ true,
        )?;
        (
            scan.bytes,
            scan.reached_eof,
            scan.saw_record,
            scan.saw_typed_record,
        )
    };
    summary.stats_truncated = windowed || !reached_eof;
    // A file with no session signal at all (no cwd, timestamp, title, prompt, model or
    // conversation row) is not a transcript, such as a stray index file; skip it rather than
    // show an empty row. A windowed file with session activity is never dropped: its strict
    // head window may not reach the first record, and D6 requires truncation to be explicit,
    // so the row stays with its file-name id and `stats_truncated`. A windowed file whose
    // windows yielded no complete record at all is unknown rather than non-session (one
    // oversized record can span both windows and hide every field), and a complete record
    // carrying a `type` discriminator marks a real transcript's bookkeeping rows even when
    // they carry no list-column signal.
    let has_session_signal = !summary.cwd.is_empty()
        || summary.created_at.is_some()
        || summary.updated_at.is_some()
        || summary.title.is_some()
        || summary.first_prompt.is_some()
        || summary.model.is_some()
        || summary.message_count > 0;
    let keep_windowed = windowed && (has_session_signal || !saw_record || saw_typed_record);
    if summary.cwd.is_empty() && summary.created_at.is_none() && !keep_windowed {
        return Ok((None, consumed));
    }
    summary.subagent_count = count_subagents(path)?;
    Ok((Some(summary), consumed))
}

/// Outcome of scanning one list window of a session file.
struct WindowScan {
    /// Conservative upper bound of the bytes the scan could have consumed.
    bytes: u64,
    /// Whether the scan reached end of file rather than stopping on the byte budget.
    reached_eof: bool,
    /// Whether any complete JSON object record was parsed in the window.
    saw_record: bool,
    /// Whether any parsed record carried a string `type` discriminator.
    saw_typed_record: bool,
}

/// Scans complete lines into the summary until `byte_budget` is consumed, skipped malformed
/// lines included, so a file of bad lines cannot extend the scan past the budget.
///
/// Identity columns are only read while `identity` is set and within the leading line window;
/// last activity, message counts and deduplicated usage accumulate on every pass, so a tail
/// window can follow a head window without double-counting shared message ids.
fn scan_window(
    file: &mut JsonlFile,
    path: &Path,
    summary: &mut NativeSessionSummary,
    counted_message_ids: &mut HashSet<String>,
    byte_budget: u64,
    identity: bool,
) -> Result<WindowScan, SessionStoreError> {
    let mut buffer = Vec::new();
    let mut scanned = 0usize;
    let mut bytes = 0u64;
    let mut saw_record = false;
    let mut saw_typed_record = false;
    let reached_eof = loop {
        let line = match file.read_complete_line_bounded(
            path,
            &mut buffer,
            byte_budget.saturating_sub(bytes),
        )? {
            CompleteLine::Line { read, text } => {
                scanned += 1;
                bytes += read as u64;
                text
            }
            CompleteLine::End => break true,
            CompleteLine::Budget => break false,
        };
        let Some(Value::Object(record)) = parse_line(line) else {
            continue;
        };
        saw_record = true;
        if record.get("type").and_then(Value::as_str).is_some() {
            saw_typed_record = true;
        }
        let text = |key: &str| record.get(key).and_then(Value::as_str);
        // `cwd` is identity data, but a windowed file's head window may never reach the record
        // carrying it; filling it on every pass (tail window included) keeps the row identifiable
        // instead of hiding the session (root ADR D6).
        if summary.cwd.is_empty()
            && let Some(cwd) = text("cwd")
        {
            summary.cwd = cwd.to_owned();
        }
        if identity && scanned <= SUMMARY_SCAN_LINES {
            if summary.created_at.is_none()
                && let Some(timestamp) = text("timestamp")
            {
                summary.created_at = Some(normalize_utc_rfc3339(timestamp));
            }
            match text("type") {
                // Claude Code stores the title it generated for the session in `ai-title`
                // records (`aiTitle`). Older builds wrote a `summary` record instead; both are
                // accepted so a store written by either version shows a title.
                Some("ai-title") if summary.title.is_none() => {
                    summary.title = text("aiTitle").map(str::to_owned);
                }
                Some("summary") if summary.title.is_none() => {
                    summary.title = text("summary").map(str::to_owned);
                }
                Some("user") if summary.first_prompt.is_none() => {
                    summary.first_prompt = first_text(record.get("message"));
                }
                Some("assistant") if summary.model.is_none() => {
                    summary.model = record
                        .get("message")
                        .and_then(|message| message.get("model"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                }
                _ => {}
            }
        }
        // The newest timestamp and the usage total are tracked across the scanned windows.
        if let Some(timestamp) = text("timestamp") {
            summary.updated_at = Some(normalize_utc_rfc3339(timestamp));
        }
        // `cost-state` is a running snapshot of the whole session's cost; the last one wins.
        if text("type") == Some("cost-state")
            && let Some(cost) = record.get("totalCostUSD").and_then(Value::as_f64)
        {
            summary.usage.cost_usd = Some(cost);
        }
        if matches!(text("type"), Some("user" | "assistant")) {
            summary.message_count += 1;
        }
        if text("type") == Some("assistant")
            && let Some(message) = record.get("message")
            && let Some(message_id) = message.get("id").and_then(Value::as_str)
            && counted_message_ids.insert(message_id.to_owned())
            && let Some(message_usage) = message.get("usage")
        {
            accumulate_usage(message_usage, &mut summary.usage);
        }
    };
    // Charge a conservative upper bound of what the scan could have consumed: bytes returned
    // plus skipped or budget-exhausted bytes. The length is re-read from the open handle so
    // concurrent growth never undercharges and an external agent deleting or renaming the file
    // mid-scan cannot fail the list with a path lookup error while the handle stays readable
    // (circus#2309). The budget caps the charge.
    let len_exit = file.metadata_len(path)?;
    Ok(WindowScan {
        bytes: bytes.max(byte_budget.min(len_exit)),
        reached_eof,
        saw_record,
        saw_typed_record,
    })
}

/// Extracts the first user-visible text from a message's content, skipping injected XML blocks.
fn first_text(message: Option<&Value>) -> Option<String> {
    match message?.get("content")? {
        Value::String(text) => user_prompt_line(text),
        Value::Array(items) => items.iter().find_map(|item| {
            (item.get("type").and_then(Value::as_str) == Some("text"))
                .then(|| item.get("text").and_then(Value::as_str))
                .flatten()
                .and_then(user_prompt_line)
        }),
        _ => None,
    }
}

/// Counts subagent transcripts beside a session, excluding internal compaction runs and
/// symlinks.
fn count_subagents(session_path: &Path) -> Result<usize, SessionStoreError> {
    Ok(subagent_files(session_path)?.len())
}

/// Returns the `<session-uuid>/subagents` directory when both segments are real directories
/// (never following a symlinked session directory or subagents directory outside the store).
fn real_subagents_dir(session_path: &Path) -> Option<PathBuf> {
    let stem = session_path
        .file_stem()
        .map(PathBuf::from)
        .unwrap_or_default();
    let session_dir = session_path.parent().unwrap_or(session_path).join(stem);
    if !is_real_dir(&session_dir) {
        return None;
    }
    let directory = session_dir.join("subagents");
    is_real_dir(&directory).then_some(directory)
}

/// Summarizes every session file under the projects root within the total scan budget.
pub(super) fn list_sessions(root: &Path) -> Result<SessionListRead, SessionStoreError> {
    list_sessions_with_budget(root, MAX_LIST_SCAN_TOTAL_BYTES)
}

/// Scans files newest-mtime first until the total byte budget is exhausted; remaining files
/// are dropped and the read is flagged truncated (root ADR D6). Public for boundary tests;
/// production callers use [`list_sessions`] with [`MAX_LIST_SCAN_TOTAL_BYTES`].
pub fn list_sessions_with_budget(
    root: &Path,
    total_budget: u64,
) -> Result<SessionListRead, SessionStoreError> {
    list_sessions_with_budget_inner(root, total_budget, |_| {})
}

/// Runs the list scan with `after_open` invoked once each session file's read window is open
/// and before its scan finishes, so tests can race an external removal or rename against the
/// scan (circus#2309).
#[cfg(test)]
fn list_sessions_with_budget_and_hook(
    root: &Path,
    total_budget: u64,
    after_open: impl FnMut(&Path),
) -> Result<SessionListRead, SessionStoreError> {
    list_sessions_with_budget_inner(root, total_budget, after_open)
}

/// Scans files newest-mtime first, calling `after_open` once each file's read window is open.
fn list_sessions_with_budget_inner<F: FnMut(&Path)>(
    root: &Path,
    total_budget: u64,
    mut after_open: F,
) -> Result<SessionListRead, SessionStoreError> {
    let mut files = session_files(root)?;
    crate::sort_by_mtime_desc(&mut files);
    let mut summaries = Vec::new();
    let mut spent = 0u64;
    let mut truncated = false;
    for path in files {
        let charge = fs::symlink_metadata(&path)
            .map(|meta| meta.len().min(MAX_LIST_SCAN_FILE_BYTES))
            .unwrap_or(0);
        if spent.saturating_add(charge) > total_budget {
            truncated = true;
            break;
        }
        let (summary, consumed) =
            match summarize_with_budget(&path, total_budget.saturating_sub(spent), || {
                after_open(&path)
            }) {
                Ok(result) => result,
                // A session the external agent removed after enumeration is simply gone: skip it
                // but still charge its admission estimate so budget accounting stays conservative
                // (circus#2309). Other I/O errors remain fatal.
                Err(SessionStoreError::Io { source, .. })
                    if source.kind() == std::io::ErrorKind::NotFound =>
                {
                    spent = spent.saturating_add(charge);
                    continue;
                }
                Err(error) => return Err(error),
            };
        spent = spent.saturating_add(consumed);
        if let Some(summary) = summary {
            summaries.push(summary);
        }
    }
    // Newest activity first, which is how the session list is presented.
    summaries.sort_by(|left, right| {
        cmp_optional_timestamp(right.updated_at.as_deref(), left.updated_at.as_deref())
    });
    Ok(SessionListRead {
        sessions: summaries,
        truncated,
        truncation_reason: truncated.then_some(ListTruncationReason::ScanBudget),
    })
}

/// Reads one page of a session's transcript, merging subagent transcripts alongside the parent.
///
/// Every file carries its own [`crate::MAX_TRANSCRIPT_FILE_BYTES`] tail window (root ADR D6), so
/// an oversized subagent file loses only its own older entries and no sibling file is dropped.
pub(super) fn read_transcript(
    root: &Path,
    native_session_id: &str,
    offset_entries: usize,
    max_entries: usize,
) -> Result<TranscriptRead, SessionStoreError> {
    read_transcript_inner(root, native_session_id, offset_entries, max_entries, || {})
}

/// Transcript read with a test hook between taking the generation stamps and parsing, so the
/// pre-read stamp ordering can be exercised deterministically against files that change
/// mid-read (circus#1925).
#[cfg(test)]
pub(super) fn read_transcript_with_hook(
    root: &Path,
    native_session_id: &str,
    offset_entries: usize,
    max_entries: usize,
    between_stamps_and_parse: impl FnOnce(),
) -> Result<TranscriptRead, SessionStoreError> {
    read_transcript_inner(
        root,
        native_session_id,
        offset_entries,
        max_entries,
        between_stamps_and_parse,
    )
}

/// Pre-read identity of one Claude Code session: main file plus every eligible subagent file
/// collected before parsing, sorted path-ascending for generation/cache order.
pub(crate) struct CollectedTranscript {
    pub(crate) candidates: SessionCandidates,
}

/// Parsed result of one Claude Code session read plus the budget plan that produced it.
pub(crate) struct ParsedSession {
    pub(crate) parsed: ParsedTranscript,
    pub(crate) plan: SessionPlan,
    pub(crate) generation: String,
}

/// Collects the main file and every eligible subagent file with `(path, len, mtime)` identity
/// before any file is parsed, so generation tokens and cache candidates share one source.
pub(crate) fn collect_transcript_session(
    root: &Path,
    native_session_id: &str,
) -> Result<CollectedTranscript, SessionStoreError> {
    let path = find_session_file(root, native_session_id)?;
    let main = SourceCandidate::from_path(&path)?;
    let subagents = subagent_files(&path)?
        .into_iter()
        .map(|path| SourceCandidate::from_path(&path))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(CollectedTranscript {
        candidates: SessionCandidates { main, subagents },
    })
}

/// Parses a pre-collected session under `limits`: the main file first (at most 64 MiB), then
/// subagents in descending source-mtime order until the 128 MiB session budget is exhausted.
/// Dropped older subagents stay in the generation token but contribute no entries or bytes.
pub(crate) fn parse_collected_transcript(
    collected: &CollectedTranscript,
    limits: TranscriptLimits,
) -> Result<ParsedSession, SessionStoreError> {
    let mut generation = format!("claude:{}", collected.candidates.main.stamp());
    for subagent in &collected.candidates.subagents {
        generation.push(';');
        generation.push_str(&subagent_stem(&subagent.path));
        generation.push('=');
        generation.push_str(&subagent.stamp());
    }
    let plan = plan_session(&collected.candidates, limits);
    let mut usage = NativeUsage::default();
    let mut skipped = 0usize;
    let mut entries = Vec::new();
    let mut truncated = plan.truncated
        | read_file(
            &plan.main.path,
            &mut entries,
            &mut usage,
            &mut skipped,
            plan.main.window_bytes,
            || {},
        )?;
    for subagent in &plan.subagents {
        let before = entries.len();
        truncated |= read_file(
            &subagent.path,
            &mut entries,
            &mut usage,
            &mut skipped,
            subagent.window_bytes,
            || {},
        )?;
        let agent_id = subagent_stem(&subagent.path);
        for entry in entries.iter_mut().skip(before) {
            entry.subagent_of = Some(agent_id.clone());
            // Claude Code has no richer sidecar label; page assembly adds the stable stem.
            entry.subagent_label = None;
        }
    }
    // Subagent entries carry their own timestamps; a stable sort interleaves them with the
    // parent by time while keeping each file's internal order for equal timestamps.
    entries.sort_by(|left, right| {
        cmp_optional_timestamp(left.timestamp.as_deref(), right.timestamp.as_deref())
    });
    Ok(ParsedSession {
        parsed: ParsedTranscript {
            entries,
            usage,
            skipped_entries: skipped,
            truncated,
        },
        plan,
        generation,
    })
}

/// Reads one transcript page with a hook between the generation stamps and parsing.
fn read_transcript_inner(
    root: &Path,
    native_session_id: &str,
    offset_entries: usize,
    max_entries: usize,
    between_stamps_and_parse: impl FnOnce(),
) -> Result<TranscriptRead, SessionStoreError> {
    let collected = collect_transcript_session(root, native_session_id)?;
    between_stamps_and_parse();
    let parsed = parse_collected_transcript(&collected, TranscriptLimits::PRODUCTION)?;
    let subagent_paths = collected.candidates.subagent_paths();
    Ok(build_transcript_page(
        HARNESS_CLAUDE_CODE,
        native_session_id,
        &parsed.parsed,
        &subagent_paths,
        parsed.generation,
        offset_entries,
        max_entries,
    ))
}

/// Finds the session file for `native_session_id` across all project directories.
fn find_session_file(root: &Path, native_session_id: &str) -> Result<PathBuf, SessionStoreError> {
    session_files(root)?
        .into_iter()
        .find(|path| {
            path.file_stem()
                .is_some_and(|stem| stem == native_session_id)
        })
        .ok_or(SessionStoreError::SessionNotFound {
            path: root.join(native_session_id),
        })
}

/// Summarizes the one session file `native_session_id` names, or `None` when no file carries
/// that id. Only that file is scanned, within the same list-scan windows as the list.
pub(super) fn session_summary(
    root: &Path,
    native_session_id: &str,
) -> Result<Option<NativeSessionSummary>, SessionStoreError> {
    let Some(path) = session_files(root)?.into_iter().find(|path| {
        path.file_stem()
            .is_some_and(|stem| stem == native_session_id)
    }) else {
        return Ok(None);
    };
    Ok(summarize(&path, MAX_LIST_SCAN_FILE_BYTES)?.0)
}

/// Lists subagent transcript files beside a session, excluding internal compaction runs and
/// skipping symlinks or non-file entries.
fn subagent_files(session_path: &Path) -> Result<Vec<PathBuf>, SessionStoreError> {
    let Some(directory) = real_subagents_dir(session_path) else {
        return Ok(Vec::new());
    };
    let Ok(entries) = fs::read_dir(directory) else {
        return Ok(Vec::new());
    };
    let mut files = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            is_real_file(path)
                && path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("agent-"))
                && !path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("agent-acompact-"))
        })
        .collect::<Vec<_>>();
    files.sort();
    Ok(files)
}

/// Reads one JSONL file into ordered transcript entries, pairing tool uses with their results.
/// Returns whether the file exceeded its own transcript byte cap and only its tail was read.
fn read_file(
    path: &Path,
    entries: &mut Vec<NativeTranscriptEntry>,
    usage: &mut NativeUsage,
    skipped: &mut usize,
    byte_budget: u64,
    after_open: impl FnOnce(),
) -> Result<bool, SessionStoreError> {
    let (mut file, open_truncated, open_skipped) = JsonlFile::open_tail(path, byte_budget)?;
    after_open();
    let mut buffer = Vec::new();
    // The open itself discarded an initial fragment inside the window; charge it so the
    // cumulative budget bounds total consumption, concurrent appends included.
    let mut remaining = byte_budget.saturating_sub(open_skipped);
    // A read that stops on the budget cannot prove the file ended, so the transcript is a
    // truncated tail even when the file was under the cap at open time (concurrent append).
    let mut budget_stopped = false;
    // Claude repeats the message-level usage on every content block of one message, so usage
    // is counted once per distinct message id rather than once per line.
    let mut counted_message_ids: HashSet<String> = HashSet::new();
    loop {
        if remaining == 0 {
            // Exact budget exhaustion at end of file is not truncation; unread bytes prove a
            // concurrent append grew the file past the cap.
            budget_stopped = file.has_unread_bytes(path)?;
            break;
        }
        let (read, line) = match file.read_complete_line_bounded(path, &mut buffer, remaining)? {
            CompleteLine::Line { read, text } => (read, text),
            CompleteLine::End => break,
            CompleteLine::Budget => {
                budget_stopped = true;
                break;
            }
        };
        remaining = remaining.saturating_sub(read as u64);
        let Some(Value::Object(record)) = parse_line(line) else {
            continue;
        };
        let record_type = record
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let timestamp = || {
            record
                .get("timestamp")
                .and_then(Value::as_str)
                .map(normalize_utc_rfc3339)
        };
        match record_type {
            "assistant" => {
                let Some(message) = record.get("message") else {
                    continue;
                };
                let message_id = message.get("id").and_then(Value::as_str);
                if message_id.is_none_or(|id| counted_message_ids.insert(id.to_owned()))
                    && let Some(message_usage) = message.get("usage")
                {
                    accumulate_usage(message_usage, usage);
                }
                let Some(parts) = content_parts(message.get("content")) else {
                    continue;
                };
                if !parts.is_empty() {
                    entries.push(NativeTranscriptEntry {
                        role: "assistant".to_owned(),
                        timestamp: timestamp(),
                        model: message
                            .get("model")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        parts,
                        subagent_of: None,
                        subagent_label: None,
                    });
                }
            }
            "user" => {
                let Some(message) = record.get("message") else {
                    continue;
                };
                let Some(parts) = content_parts(message.get("content")) else {
                    continue;
                };
                if !parts.is_empty() {
                    entries.push(NativeTranscriptEntry {
                        role: "user".to_owned(),
                        timestamp: timestamp(),
                        model: None,
                        parts,
                        subagent_of: None,
                        subagent_label: None,
                    });
                }
            }
            // Progress, system, summary and file-history records are not conversation turns.
            _ => *skipped += 1,
        }
    }
    Ok(open_truncated || budget_stopped)
}

/// Converts a message's `content` into transcript parts; `None` means no displayable content.
fn content_parts(content: Option<&Value>) -> Option<Vec<NativePart>> {
    let parts = match content? {
        Value::String(text) => {
            return (!text.trim().is_empty())
                .then(|| vec![NativePart::Text { text: text.clone() }]);
        }
        Value::Array(items) => items.iter().filter_map(content_part).collect::<Vec<_>>(),
        _ => return None,
    };
    (!parts.is_empty()).then_some(parts)
}

/// Converts one content block into a transcript part.
fn content_part(item: &Value) -> Option<NativePart> {
    match item.get("type").and_then(Value::as_str)? {
        "text" => item
            .get("text")
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .map(|text| NativePart::Text {
                text: text.to_owned(),
            }),
        "thinking" => {
            item.get("thinking")
                .and_then(Value::as_str)
                .map(|text| NativePart::Thinking {
                    text: text.to_owned(),
                })
        }
        "tool_use" => Some(NativePart::ToolUse {
            id: item.get("id").and_then(Value::as_str)?.to_owned(),
            name: item.get("name").and_then(Value::as_str)?.to_owned(),
            input: item.get("input").cloned().unwrap_or(Value::Null),
        }),
        "tool_result" => Some(NativePart::ToolResult {
            tool_use_id: item.get("tool_use_id").and_then(Value::as_str)?.to_owned(),
            text: tool_result_text(item.get("content")),
            is_error: item
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }),
        "image" => {
            let source = item.get("source")?;
            (source.get("type").and_then(Value::as_str) == Some("base64")).then_some(())?;
            Some(NativePart::Image {
                mime_type: source
                    .get("media_type")
                    .and_then(Value::as_str)
                    .unwrap_or("image/png")
                    .to_owned(),
                data: source.get("data").and_then(Value::as_str)?.to_owned(),
            })
        }
        _ => None,
    }
}

/// Flattens a tool result's `content` into displayable text.
fn tool_result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Adds one message's usage counters to the running total.
fn accumulate_usage(message_usage: &Value, usage: &mut NativeUsage) {
    let field = |name: &str| message_usage.get(name).and_then(Value::as_u64).unwrap_or(0);
    usage.input_tokens += field("input_tokens");
    usage.output_tokens += field("output_tokens");
    usage.cache_read_tokens += field("cache_read_input_tokens");
    usage.cache_write_tokens += field("cache_creation_input_tokens");
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::Path;

    use super::{
        JsonlFile, list_sessions, read_file, read_transcript, scan_window, summarize_with_hook,
    };
    use crate::{
        HARNESS_CLAUDE_CODE, MAX_LIST_SCAN_FILE_BYTES, MAX_LIST_SCAN_TOTAL_BYTES, NativePart,
        NativeSessionSummary, NativeUsage,
    };
    use pretty_assertions::assert_eq;

    /// Writes a session file under a project directory. Like the agent's own files, every line
    /// ends with a newline, including the last.
    fn write(path: &Path, lines: &[&str]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut contents = lines.join("\n");
        contents.push('\n');
        std::fs::write(path, contents).unwrap();
    }

    /// A session file yields a summary from its leading records, newest activity first.
    #[test]
    fn summarizes_session_files_newest_first() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        write(
            &project.join("older.jsonl"),
            &[
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"role":"user","content":"first question"}}"#,
            ],
        );
        write(
            &project.join("newer.jsonl"),
            &[
                r#"{"type":"summary","summary":"Fix the build","timestamp":"2026-01-02T00:00:00Z"}"#,
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-02T00:00:01Z","message":{"content":"make it pass"}}"#,
                r#"{"type":"assistant","timestamp":"2026-01-02T00:00:05Z","message":{"id":"m1","model":"claude-sonnet","content":[{"type":"text","text":"on it"}],"usage":{"input_tokens":10,"output_tokens":5}}}"#,
            ],
        );
        // A file without cwd or timestamp is not a session and must not appear.
        write(&project.join("stray.jsonl"), &[r#"{"type":"other"}"#]);
        let sessions = list_sessions(&root.path()).unwrap().sessions;
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].native_session_id, "newer");
        assert_eq!(sessions[0].title.as_deref(), Some("Fix the build"));
        assert_eq!(sessions[0].first_prompt.as_deref(), Some("make it pass"));
        assert_eq!(sessions[0].cwd, "/tmp/proj");
        assert_eq!(sessions[0].harness, HARNESS_CLAUDE_CODE);
        assert_eq!(sessions[1].native_session_id, "older");
    }

    /// The list reports a session's token usage, counted once per message, and the newest
    /// timestamp even when those records sit past the leading identity window.
    #[test]
    fn summarizes_usage_and_last_activity_from_the_whole_file() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        let mut lines = vec![r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"q"}}"#.to_owned()];
        // More records than the identity window, each a distinct message with usage.
        for index in 0..450 {
            lines.push(format!(
                r#"{{"type":"assistant","timestamp":"2026-01-01T00:{:02}:{:02}Z","message":{{"id":"m{index}","model":"m","content":[{{"type":"text","text":"a"}}],"usage":{{"input_tokens":2,"output_tokens":1}}}}}}"#,
                1 + index / 60,
                index % 60
            ));
        }
        write(
            &project.join("usage.jsonl"),
            &lines.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        let sessions = list_sessions(&root.path()).unwrap().sessions;
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].usage.input_tokens, 900);
        assert_eq!(sessions[0].usage.output_tokens, 450);
        assert_eq!(
            sessions[0].updated_at.as_deref(),
            Some("2026-01-01T00:08:29Z")
        );
    }

    /// Tool uses and results are paired, and usage is counted once per message, not per block.
    ///
    /// Claude repeats the message-level `usage` on every content block of one assistant
    /// message, and a single message can also be written as several rows sharing one
    /// `message.id` (streaming partial writes). Both must count the tokens exactly once.
    #[test]
    fn reads_tool_calls_and_counts_usage_per_message() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        write(
            &project.join("bbb.jsonl"),
            &[
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"hi"}}"#,
                // Two content blocks of one message repeat the same usage: counted once.
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:01Z","message":{"id":"msg_1","model":"claude-sonnet","content":[{"type":"tool_use","id":"toolu_1","name":"Read","input":{"file_path":"/tmp/a.rs"}},{"type":"text","text":"reading"}],"usage":{"input_tokens":100,"output_tokens":20,"cache_read_input_tokens":7}}}"#,
                r#"{"type":"user","timestamp":"2026-01-01T00:00:02Z","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"file body","is_error":false}]}}"#,
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:03Z","message":{"id":"msg_2","model":"claude-sonnet","content":[{"type":"text","text":"done"}],"usage":{"input_tokens":1,"output_tokens":2}}}"#,
            ],
        );
        let read = read_transcript(&root.path(), "bbb", 0, 100).unwrap();
        assert_eq!(read.transcript.entries.len(), 4);
        assert_eq!(
            read.transcript.entries[1].parts,
            vec![
                NativePart::ToolUse {
                    id: "toolu_1".to_owned(),
                    name: "Read".to_owned(),
                    input: serde_json::json!({"file_path": "/tmp/a.rs"}),
                },
                NativePart::Text {
                    text: "reading".to_owned()
                },
            ]
        );
        assert_eq!(
            read.transcript.entries[1].model.as_deref(),
            Some("claude-sonnet")
        );
        assert_eq!(
            read.transcript.entries[2].parts,
            vec![NativePart::ToolResult {
                tool_use_id: "toolu_1".to_owned(),
                text: "file body".to_owned(),
                is_error: false,
            }]
        );
        assert_eq!(
            read.transcript.usage,
            NativeUsage {
                input_tokens: 101,
                output_tokens: 22,
                cache_read_tokens: 7,
                ..NativeUsage::default()
            }
        );
        assert!(!read.has_more);
        assert_eq!(read.next_offset, None);
    }

    /// A message written as several rows that share one id is counted once for usage.
    #[test]
    fn counts_usage_once_across_rows_sharing_a_message_id() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        write(
            &project.join("bbb2.jsonl"),
            &[
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"hi"}}"#,
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:01Z","message":{"id":"msg_1","model":"claude-sonnet","content":[{"type":"tool_use","id":"toolu_1","name":"Read","input":{}}],"usage":{"input_tokens":100,"output_tokens":20}}}"#,
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:01Z","message":{"id":"msg_1","model":"claude-sonnet","content":[{"type":"text","text":"reading"}],"usage":{"input_tokens":100,"output_tokens":20}}}"#,
            ],
        );
        let read = read_transcript(&root.path(), "bbb2", 0, 100).unwrap();
        assert_eq!(
            read.transcript.usage,
            NativeUsage {
                input_tokens: 100,
                output_tokens: 20,
                ..NativeUsage::default()
            }
        );
    }

    /// A second page continues where the first stopped.
    #[test]
    fn pages_through_entries() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        write(
            &project.join("ccc.jsonl"),
            &[
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"one"}}"#,
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:01Z","message":{"content":"two"}}"#,
                r#"{"type":"user","timestamp":"2026-01-01T00:00:02Z","message":{"content":"three"}}"#,
            ],
        );
        let first = read_transcript(&root.path(), "ccc", 0, 2).unwrap();
        assert_eq!(first.transcript.entries.len(), 2);
        assert!(first.has_more);
        assert_eq!(first.next_offset, Some(2));
        let second = read_transcript(&root.path(), "ccc", 2, 2).unwrap();
        assert_eq!(second.transcript.entries.len(), 1);
        assert!(!second.has_more);
    }

    /// A tail line without a newline is an in-flight write and is left for the next scan.
    #[test]
    fn ignores_partial_tail_line() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        let path = project.join("ddd.jsonl");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            &path,
            concat!(
                "{\"type\":\"user\",\"cwd\":\"/tmp/proj\",\"timestamp\":\"2026-01-01T00:00:00Z\",\"message\":{\"content\":\"a\"}}\n",
                "{\"type\":\"user\",\"message\":{\"content\":\"half",
            ),
        )
        .unwrap();
        let read = read_transcript(&root.path(), "ddd", 0, 100).unwrap();
        assert_eq!(read.transcript.entries.len(), 1);
    }

    /// Subagent transcripts are merged, tagged with their agent id, and counted in the summary.
    #[test]
    fn merges_subagent_transcripts() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        write(
            &project.join("eee.jsonl"),
            &[
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"delegate"}}"#,
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:09Z","message":{"content":"done"}}"#,
            ],
        );
        write(
            &project.join("eee").join("subagents").join("agent-a1.jsonl"),
            &[
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:04Z","message":{"content":"sub work"}}"#,
            ],
        );
        // Internal compaction runs are not subagents and must be ignored.
        write(
            &project
                .join("eee")
                .join("subagents")
                .join("agent-acompact-x.jsonl"),
            &[
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:05Z","message":{"content":"compact"}}"#,
            ],
        );
        let read = read_transcript(&root.path(), "eee", 0, 100).unwrap();
        assert_eq!(read.transcript.entries.len(), 3);
        assert_eq!(
            read.transcript.entries[1].subagent_of.as_deref(),
            Some("agent-a1")
        );
        assert_eq!(
            read.transcript.entries[1].parts[0],
            NativePart::Text {
                text: "sub work".to_owned()
            }
        );
        let sessions = list_sessions(&root.path()).unwrap().sessions;
        assert_eq!(sessions[0].subagent_count, 1);
    }

    /// Asking for an unknown session reports it as not found instead of panicking.
    #[test]
    fn unknown_session_is_reported() {
        let root = tempfile::tempdir().unwrap();
        assert!(read_transcript(&root.path(), "missing", 0, 10).is_err());
    }

    /// Generation stays stable across pages and changes when main or subagent files grow.
    #[test]
    fn transcript_generation_changes_on_main_or_subagent_growth() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        let main = project.join("gen.jsonl");
        write(
            &main,
            &[
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"one"}}"#,
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:01Z","message":{"content":"two"}}"#,
            ],
        );
        let page1 = read_transcript(root.path(), "gen", 0, 1).unwrap();
        let page2 = read_transcript(root.path(), "gen", 1, 1).unwrap();
        assert_eq!(page1.generation, page2.generation);

        write(
            &project.join("gen").join("subagents").join("agent-s1.jsonl"),
            &[
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:02Z","message":{"content":"sub"}}"#,
            ],
        );
        let after_subagent = read_transcript(root.path(), "gen", 0, 1).unwrap();
        assert_ne!(page1.generation, after_subagent.generation);

        write(
            &main,
            &[
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"one"}}"#,
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:01Z","message":{"content":"two"}}"#,
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:03Z","message":{"content":"three"}}"#,
            ],
        );
        let after_main = read_transcript(root.path(), "gen", 0, 1).unwrap();
        assert_ne!(after_subagent.generation, after_main.generation);
    }

    /// Generation is exactly the pre-read `symlink_metadata` stamps of the main file and every
    /// subagent file, in listing order, so a write landing during the parse still changes the
    /// token the next page compares against.
    #[test]
    fn generation_pins_pre_read_stamps_of_main_and_subagent_files() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        let main = project.join("gen.jsonl");
        write(
            &main,
            &[
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"one"}}"#,
            ],
        );
        let subagent = project.join("gen").join("subagents").join("agent-s1.jsonl");
        write(
            &subagent,
            &[
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:01Z","message":{"content":"sub"}}"#,
            ],
        );
        let stamp = |path: &std::path::Path| {
            let meta = std::fs::symlink_metadata(path).unwrap();
            let mtime = meta
                .modified()
                .ok()
                .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            format!("{}:{mtime}", meta.len())
        };
        let expected = format!("claude:{};agent-s1={}", stamp(&main), stamp(&subagent));
        let read = read_transcript(root.path(), "gen", 0, 10).unwrap();
        assert_eq!(read.generation, expected);
    }

    /// A write landing between the generation stamps and the parse shows up in the entries but
    /// not in the token: the token pins the pre-read stamps, so the next page detects the drift.
    /// Taking the stamps after the parse instead fails this test deterministically.
    #[test]
    fn generation_stamps_are_taken_before_parsing() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        let main = project.join("race.jsonl");
        let first_line = r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"one"}}"#;
        write(&main, &[first_line]);
        let subagent = project
            .join("race")
            .join("subagents")
            .join("agent-s1.jsonl");
        write(
            &subagent,
            &[
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:01Z","message":{"content":"sub"}}"#,
            ],
        );
        let stamp = |path: &std::path::Path| {
            let meta = std::fs::symlink_metadata(path).unwrap();
            let mtime = meta
                .modified()
                .ok()
                .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            format!("{}:{mtime}", meta.len())
        };
        let expected = format!("claude:{};agent-s1={}", stamp(&main), stamp(&subagent));
        let late_subagent = project
            .join("race")
            .join("subagents")
            .join("agent-s2.jsonl");
        let read = super::read_transcript_with_hook(root.path(), "race", 0, 10, || {
            // The main file grows after the stamps were taken but before the parse.
            write(
                &main,
                &[
                    first_line,
                    r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:02Z","message":{"content":"late"}}"#,
                ],
            );
            // A brand-new subagent file appears mid-read: it must not be read or tokenized.
            write(
                &late_subagent,
                &[
                    r#"{"type":"assistant","timestamp":"2026-01-01T00:00:03Z","message":{"content":"late sub"}}"#,
                ],
            );
        })
        .unwrap();
        // The token still pins the pre-read stamps of the main file and the subagent files
        // known before the read; the mid-read growth is drift the next page will surface.
        assert_eq!(read.generation, expected);
        // The parse ran after the hook, so the appended main entry is in this page…
        assert!(
            read.transcript.entries.iter().any(|entry| {
                entry.subagent_of.is_none()
                    && entry.parts.contains(&NativePart::Text {
                        text: "late".to_owned(),
                    })
            }),
            "the parse must observe the write that landed after the stamps"
        );
        // …while the subagent created mid-read is neither read nor part of the token.
        assert!(
            read.transcript
                .entries
                .iter()
                .all(|entry| entry.subagent_of.as_deref() != Some("agent-s2"))
        );
        assert!(!read.generation.contains("agent-s2"));
    }

    /// Exhausting the list scan byte budget marks `ScanBudget` truncation.
    #[test]
    fn list_sessions_with_budget_reports_scan_budget_reason() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        write(
            &project.join("a.jsonl"),
            &[
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"first"}}"#,
            ],
        );
        write(
            &project.join("b.jsonl"),
            &[
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-02T00:00:00Z","message":{"content":"second"}}"#,
            ],
        );
        let read = super::list_sessions_with_budget(root.path(), 120).unwrap();
        assert!(read.truncated);
        assert_eq!(
            read.truncation_reason,
            Some(crate::ListTruncationReason::ScanBudget)
        );
    }

    /// Removing or renaming a session file while its scan is running must not fail the list:
    /// the exit size check reads the open handle, and the rest of the sessions still show.
    #[test]
    fn list_survives_session_files_deleted_or_renamed_mid_scan() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        let deleted = project.join("deleted.jsonl");
        let renamed = project.join("renamed.jsonl");
        let survivor = project.join("survivor.jsonl");
        let paths = [
            (&deleted, "deleted"),
            (&renamed, "renamed"),
            (&survivor, "survivor"),
        ];
        for (path, id) in paths {
            let line = format!(
                r#"{{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{{"role":"user","content":"{id} question"}}}}"#
            );
            write(path, &[&line]);
        }
        let moved = project.join("renamed.moved");
        let deleted_hook = deleted.clone();
        let renamed_hook = renamed.clone();
        let moved_hook = moved.clone();
        let read = super::list_sessions_with_budget_and_hook(
            root.path(),
            MAX_LIST_SCAN_TOTAL_BYTES,
            move |path| {
                if path == deleted_hook.as_path() {
                    std::fs::remove_file(path).unwrap();
                } else if path == renamed_hook.as_path() {
                    std::fs::rename(path, &moved_hook).unwrap();
                }
            },
        )
        .unwrap();
        assert!(!read.truncated);
        let mut ids: Vec<&str> = read
            .sessions
            .iter()
            .map(|summary| summary.native_session_id.as_str())
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, vec!["deleted", "renamed", "survivor"]);
        for (_, id) in paths {
            let summary = read
                .sessions
                .iter()
                .find(|summary| summary.native_session_id == id)
                .unwrap();
            let prompt = format!("{id} question");
            assert_eq!(summary.first_prompt.as_deref(), Some(prompt.as_str()));
            assert_eq!(summary.cwd, "/tmp/proj");
            assert_eq!(summary.message_count, 1);
        }
        assert!(!deleted.exists());
        assert!(!renamed.exists());
        assert!(moved.exists());
        assert!(survivor.exists());
    }

    /// A session deleted after enumeration but before its turn is skipped instead of failing
    /// the whole list, and the other sessions still show (circus#2309).
    #[test]
    fn list_skips_session_deleted_before_its_turn() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        let pending = project.join("z_pending.jsonl");
        let survivor = project.join("m_survivor.jsonl");
        let trigger = project.join("a_trigger.jsonl");
        for (path, id) in [
            (&pending, "pending"),
            (&survivor, "survivor"),
            (&trigger, "trigger"),
        ] {
            let line = format!(
                r#"{{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{{"role":"user","content":"{id} question"}}}}"#
            );
            write(path, &[&line]);
        }
        let pending_hook = pending.clone();
        let trigger_hook = trigger.clone();
        let read = super::list_sessions_with_budget_and_hook(
            root.path(),
            MAX_LIST_SCAN_TOTAL_BYTES,
            move |path| {
                if path == trigger_hook.as_path() {
                    std::fs::remove_file(&pending_hook).unwrap();
                }
            },
        )
        .unwrap();
        assert!(!read.truncated);
        let mut ids: Vec<&str> = read
            .sessions
            .iter()
            .map(|summary| summary.native_session_id.as_str())
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, vec!["a_trigger", "m_survivor"]);
        assert!(!pending.exists());
        assert!(survivor.exists());
        assert!(trigger.exists());
    }

    /// Timestamps with mixed timezone offsets normalize to UTC RFC 3339 and sort chronologically
    /// even when their raw strings would sort in the opposite order.
    #[test]
    fn normalizes_mixed_timezone_timestamps_to_utc_and_sorts_chronologically() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        // 2026-01-01T02:00:00+08:00 == 2025-12-31T18:00:00Z (older chronologically, larger raw string)
        write(
            &project.join("plus8.jsonl"),
            &[
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T02:00:00+08:00","message":{"content":"earlier"}}"#,
            ],
        );
        // 2025-12-31T20:00:00-05:00 == 2026-01-01T01:00:00Z (newer chronologically, smaller raw string)
        write(
            &project.join("minus5.jsonl"),
            &[
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2025-12-31T20:00:00-05:00","message":{"content":"later"}}"#,
            ],
        );
        write(
            &project
                .join("minus5")
                .join("subagents")
                .join("agent-tz.jsonl"),
            &[
                // 2026-01-01T08:30:00+08:00 == 2026-01-01T00:30:00Z (before parent's 01:00:00Z)
                r#"{"type":"assistant","timestamp":"2026-01-01T08:30:00+08:00","message":{"content":"sub earlier"}}"#,
            ],
        );

        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].native_session_id, "minus5");
        assert_eq!(
            sessions[0].created_at.as_deref(),
            Some("2026-01-01T01:00:00Z")
        );
        assert_eq!(
            sessions[0].updated_at.as_deref(),
            Some("2026-01-01T01:00:00Z")
        );
        assert_eq!(sessions[1].native_session_id, "plus8");
        assert_eq!(
            sessions[1].updated_at.as_deref(),
            Some("2025-12-31T18:00:00Z")
        );

        let transcript = read_transcript(root.path(), "minus5", 0, 10).unwrap();
        assert_eq!(
            transcript
                .transcript
                .entries
                .iter()
                .map(|entry| entry.timestamp.as_deref())
                .collect::<Vec<_>>(),
            vec![Some("2026-01-01T00:30:00Z"), Some("2026-01-01T01:00:00Z")]
        );
    }

    /// A directory named `*.jsonl` (or a directory inside `subagents/`) is safely skipped instead
    /// of causing an I/O error.
    #[test]
    fn skips_directories_named_jsonl() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        std::fs::create_dir_all(project.join("fake-session.jsonl")).unwrap();
        write(
            &project.join("real.jsonl"),
            &[
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"ok"}}"#,
            ],
        );
        std::fs::create_dir_all(
            project
                .join("real")
                .join("subagents")
                .join("agent-dir.jsonl"),
        )
        .unwrap();

        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].native_session_id, "real");
        assert_eq!(sessions[0].subagent_count, 0);
        assert_eq!(
            read_transcript(root.path(), "real", 0, 10)
                .unwrap()
                .transcript
                .entries
                .len(),
            1
        );
    }

    /// Symlinked directories and `*.jsonl` files under the projects root are skipped rather than
    /// followed outside the store.
    #[test]
    fn skips_symlinked_dirs_and_session_files() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("escaped.jsonl");
        write(
            &outside_file,
            &[
                r#"{"type":"user","cwd":"/outside","timestamp":"2026-01-01T00:00:00Z","message":{"content":"secret"}}"#,
            ],
        );
        let project = root.path().join("-tmp-proj");
        std::fs::create_dir_all(&project).unwrap();
        let link_file = project.join("escaped.jsonl");
        let link_dir = root.path().join("linked-project");
        #[cfg(windows)]
        let file_res = std::os::windows::fs::symlink_file(&outside_file, &link_file);
        #[cfg(unix)]
        let file_res = std::os::unix::fs::symlink(&outside_file, &link_file);
        if let Err(err) = file_res {
            if err.kind() == std::io::ErrorKind::PermissionDenied
                || err.raw_os_error() == Some(1314)
            {
                return;
            }
            panic!("unexpected symlink error: {err}");
        }
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(outside.path(), &link_dir).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), &link_dir).unwrap();

        assert_eq!(list_sessions(root.path()).unwrap().sessions, Vec::new());
    }

    /// Symlinked subagent directories and subagent files are skipped rather than followed
    /// outside the store, so an outside transcript is never merged into a session or counted.
    #[test]
    fn skips_symlinked_subagent_directories_and_files() {
        const MAIN_LINE: &str = r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"hi"}}"#;
        let outside = tempfile::tempdir().unwrap();
        let outside_session = outside.path().join("session-dir");
        let outside_subagents = outside_session.join("subagents");
        std::fs::create_dir_all(&outside_subagents).unwrap();
        let outside_file = outside_subagents.join("agent-outside.jsonl");
        write(
            &outside_file,
            &[
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:01Z","message":{"content":"secret"}}"#,
            ],
        );
        // No subagent may reach the outside file, whichever link the store plants.
        let assert_no_subagents = |root: &Path, id: &str| {
            let sessions = list_sessions(root).unwrap().sessions;
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].subagent_count, 0);
            let read = read_transcript(root, id, 0, 10).unwrap();
            assert_eq!(read.transcript.entries.len(), 1);
            assert!(
                read.transcript
                    .entries
                    .iter()
                    .all(|entry| entry.subagent_of.is_none())
            );
        };

        // The `<session-uuid>` directory itself is a symlink.
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        write(&project.join("s1.jsonl"), &[MAIN_LINE]);
        if !try_symlink_dir(&outside_session, &project.join("s1")) {
            return;
        }
        assert_no_subagents(root.path(), "s1");

        // A real session directory whose `subagents` directory is a symlink.
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        write(&project.join("s2.jsonl"), &[MAIN_LINE]);
        std::fs::create_dir_all(project.join("s2")).unwrap();
        if !try_symlink_dir(&outside_subagents, &project.join("s2").join("subagents")) {
            return;
        }
        assert_no_subagents(root.path(), "s2");

        // A real `subagents` directory holding a symlinked subagent file.
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        write(&project.join("s3.jsonl"), &[MAIN_LINE]);
        let subagents = project.join("s3").join("subagents");
        std::fs::create_dir_all(&subagents).unwrap();
        if !try_symlink_file(&outside_file, &subagents.join("agent-link.jsonl")) {
            return;
        }
        assert_no_subagents(root.path(), "s3");
    }

    /// The window budget charges the bytes already scanned: a line that fits the whole window
    /// but not what is left of it must stay unread.
    #[test]
    fn scan_window_charges_already_scanned_bytes_against_the_budget() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("budget.jsonl");
        let first = r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"q"}}"#;
        let first_len = first.len() as u64 + 1;
        let budget = first_len + 400;
        let remaining = budget - first_len;
        let second = assistant_line_of_len(remaining + 10);
        let second_len = second.len() as u64 + 1;
        assert!(second_len > remaining, "second line must overflow the rest");
        assert!(
            second_len <= budget,
            "second line must fit the whole window"
        );
        std::fs::write(&path, format!("{first}\n{second}\n")).unwrap();

        let mut file = JsonlFile::open(&path).unwrap();
        let mut summary = summary_for(&path);
        let mut counted = HashSet::new();
        scan_window(
            &mut file,
            &path,
            &mut summary,
            &mut counted,
            budget,
            /*identity*/ true,
        )
        .unwrap();
        assert_eq!(summary.message_count, 1);
        assert_eq!(summary.usage, NativeUsage::default());
    }

    /// A line that exactly fills the remaining budget is still scanned: the boundary is
    /// inclusive, so an off-by-one budget check cannot drop the last in-window line.
    #[test]
    fn scan_window_reads_a_line_that_exactly_fills_the_remaining_budget() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("exact.jsonl");
        let first = r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"q"}}"#;
        let first_len = first.len() as u64 + 1;
        let budget = first_len + 400;
        let second = assistant_line_of_len(budget - first_len);
        assert_eq!(second.len() as u64 + 1, budget - first_len);
        std::fs::write(&path, format!("{first}\n{second}\n")).unwrap();

        let mut file = JsonlFile::open(&path).unwrap();
        let mut summary = summary_for(&path);
        let mut counted = HashSet::new();
        scan_window(
            &mut file,
            &path,
            &mut summary,
            &mut counted,
            budget,
            /*identity*/ true,
        )
        .unwrap();
        assert_eq!(summary.message_count, 2);
        assert_eq!(summary.usage.input_tokens, 11);
    }

    /// The first `cwd` observed in a list scan is authoritative: a later record carrying a
    /// different `cwd` must not overwrite it.
    #[test]
    fn first_cwd_in_scan_wins_over_later_records() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        write(
            &project.join("first-cwd.jsonl"),
            &[
                r#"{"type":"user","cwd":"/first/project","timestamp":"2026-01-01T00:00:00Z","message":{"content":"first"}}"#,
                r#"{"type":"user","cwd":"/second/project","timestamp":"2026-01-01T00:00:01Z","message":{"content":"second"}}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].cwd, "/first/project");
    }

    /// Claude transcript entries interleave by normalized instant, while missing and unparsable
    /// timestamps stay in their fixed leading class and never break the order.
    #[test]
    fn transcript_orders_mixed_fractional_and_unparsable_timestamps() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        write(
            &project.join("order.jsonl"),
            &[
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:00.001Z","message":{"id":"m1","model":"m","content":[{"type":"text","text":"fraction"}]}}"#,
                r#"{"type":"user","timestamp":"2026-01-01T00:00:00Z","message":{"content":"whole"}}"#,
                r#"{"type":"user","timestamp":"2026-01-01T02:00:00+08:00","message":{"content":"offset-earliest"}}"#,
                r#"{"type":"user","message":{"content":"missing"}}"#,
                r#"{"type":"user","timestamp":"not-a-timestamp","message":{"content":"unparsable"}}"#,
            ],
        );
        let transcript = read_transcript(root.path(), "order", 0, 20).unwrap();
        let entries = transcript.transcript.entries;
        let texts: Vec<&str> = entries
            .iter()
            .map(|entry| match &entry.parts[0] {
                NativePart::Text { text } => text.as_str(),
                other => panic!("expected text part, got {other:?}"),
            })
            .collect();
        assert_eq!(
            texts,
            vec![
                "missing",
                "unparsable",
                "offset-earliest",
                "whole",
                "fraction"
            ]
        );
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.timestamp.as_deref())
                .collect::<Vec<_>>(),
            vec![
                None,
                Some("not-a-timestamp"),
                Some("2025-12-31T18:00:00Z"),
                Some("2026-01-01T00:00:00Z"),
                Some("2026-01-01T00:00:00.001Z"),
            ]
        );
    }

    /// Appends landing after the list tail window was opened, but before it is read, stay
    /// outside the scan: the tail read is capped by the remaining file budget (the discarded
    /// fragment included), and the charge equals the full 8 MiB per-file cap.
    #[test]
    fn list_tail_window_growth_after_open_stays_within_the_file_budget() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        std::fs::create_dir_all(&project).unwrap();
        let head = serde_json::json!({
            "type": "user", "cwd": "/tmp/proj", "sessionId": "grow",
            "timestamp": "2026-01-01T00:00:00Z",
            "message": {"role": "user", "content": "head question"}
        });
        let huge = serde_json::json!({
            "type": "assistant", "sessionId": "grow",
            "timestamp": "2026-01-01T00:00:01Z",
            "message": {"id": "m_huge", "model": "m",
                "content": [{"type": "text", "text": "x".repeat(10 * 1024 * 1024)}]}
        });
        let tail_user = serde_json::json!({
            "type": "user", "sessionId": "grow",
            "timestamp": "2026-01-01T00:00:02Z",
            "message": {"role": "user", "content": "tail question"}
        });
        let tail_assistant = serde_json::json!({
            "type": "assistant", "sessionId": "grow",
            "timestamp": "2026-01-01T00:00:03Z",
            "message": {"id": "m_tail", "model": "m",
                "content": [{"type": "text", "text": "tail answer"}],
                "usage": {"input_tokens": 7, "output_tokens": 2}}
        });
        let mut body = String::new();
        for line in [head, huge, tail_user, tail_assistant] {
            body.push_str(&line.to_string());
            body.push('\n');
        }
        assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
        let path = project.join("grow.jsonl");
        std::fs::write(&path, body).unwrap();

        let grown = path.clone();
        let (summary, consumed) = summarize_with_hook(&path, MAX_LIST_SCAN_FILE_BYTES, move || {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&grown)
                .unwrap();
            use std::io::Write;
            writeln!(
                file,
                "{}",
                serde_json::json!({
                    "type": "assistant", "sessionId": "grow",
                    "timestamp": "2099-01-01T00:00:00Z",
                    "message": {"id": "m_late", "model": "m",
                        "content": [{"type": "text", "text": "late"}],
                        "usage": {"input_tokens": 999, "output_tokens": 999}}
                })
            )
            .unwrap();
        })
        .unwrap();
        assert_eq!(consumed, MAX_LIST_SCAN_FILE_BYTES);
        let summary = summary.unwrap();
        assert!(summary.stats_truncated);
        assert_eq!(summary.cwd, "/tmp/proj");
        assert_eq!(summary.updated_at.as_deref(), Some("2026-01-01T00:00:03Z"));
        assert_eq!(summary.usage.input_tokens, 7);
        assert_eq!(summary.message_count, 3);
    }

    /// Transcript tail reads charge the open's discarded fragment and stop at the byte budget
    /// even when the file grows between opening the window and reading it.
    #[test]
    fn transcript_tail_window_growth_after_open_stays_within_the_byte_budget() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("tx.jsonl");
        let padding = format!(
            "{{\"type\":\"progress\",\"text\":\"{}\"}}\n",
            "a".repeat(1600)
        );
        let tail = concat!(
            r#"{"type":"assistant","timestamp":"2026-01-01T00:00:02Z","message":{"id":"m_tail","model":"m","content":[{"type":"text","text":"tail"}]}}"#,
            "\n"
        );
        let body = format!("{padding}{tail}");
        let budget = 1024u64;
        assert!(body.len() as u64 > budget);
        assert!(
            body.len() - tail.len() > (body.len() as u64 - budget) as usize,
            "the tail window must start inside the padding line"
        );
        std::fs::write(&path, body).unwrap();

        let grown = path.clone();
        let mut entries = Vec::new();
        let mut usage = NativeUsage::default();
        let mut skipped = 0usize;
        let truncated = read_file(
            &path,
            &mut entries,
            &mut usage,
            &mut skipped,
            budget,
            move || {
                let mut file = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&grown)
                    .unwrap();
                use std::io::Write;
                writeln!(
                    file,
                    "{}",
                    serde_json::json!({
                        "type": "assistant",
                        "timestamp": "2099-01-01T00:00:00Z",
                        "message": {"id": "m_late", "model": "m",
                            "content": [{"type": "text", "text": "late"}],
                            "usage": {"input_tokens": 999, "output_tokens": 999}}
                    })
                )
                .unwrap();
            },
        )
        .unwrap();
        assert!(truncated);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].parts,
            vec![NativePart::Text {
                text: "tail".to_owned()
            }]
        );
        assert_eq!(usage, NativeUsage::default());
    }

    /// A transcript opened under the byte cap whose file grows past the cap before the read
    /// finishes stops on the budget and reports truncation, without reading the appended record.
    #[test]
    fn transcript_growth_after_open_past_the_byte_budget_sets_truncated() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("grow-tx.jsonl");
        let first = concat!(
            r#"{"type":"user","timestamp":"2026-01-01T00:00:00Z","message":{"id":"m_first","content":"first"}}"#,
            "\n"
        );
        let budget = 1024u64;
        assert!((first.len() as u64) < budget);
        std::fs::write(&path, first).unwrap();

        let grown = path.clone();
        let mut entries = Vec::new();
        let mut usage = NativeUsage::default();
        let mut skipped = 0usize;
        let truncated = read_file(
            &path,
            &mut entries,
            &mut usage,
            &mut skipped,
            budget,
            move || {
                let mut file = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&grown)
                    .unwrap();
                use std::io::Write;
                writeln!(
                    file,
                    "{}",
                    serde_json::json!({
                        "type": "assistant",
                        "timestamp": "2099-01-01T00:00:00Z",
                        "message": {"id": "m_late", "model": "m",
                            "content": [{"type": "text", "text": "x".repeat(budget as usize)}],
                            "usage": {"input_tokens": 999, "output_tokens": 999}}
                    })
                )
                .unwrap();
            },
        )
        .unwrap();
        assert!(truncated);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].parts,
            vec![NativePart::Text {
                text: "first".to_owned()
            }]
        );
        assert_eq!(usage, NativeUsage::default());
    }

    /// Builds an assistant record whose serialized line is exactly `len` bytes including its
    /// trailing newline, carrying usage so a read can be observed.
    fn assistant_line_of_len(len: u64) -> String {
        let build = |filler: usize| {
            serde_json::json!({
                "type": "assistant",
                "timestamp": "2026-01-01T00:00:01Z",
                "message": {"id": "m1", "model": "m",
                    "content": [{"type": "text", "text": "x".repeat(filler)}],
                    "usage": {"input_tokens": 11, "output_tokens": 0}}
            })
            .to_string()
        };
        let base = build(0).len() as u64 + 1;
        let line = build((len - base) as usize);
        assert_eq!(line.len() as u64 + 1, len);
        line
    }

    /// An empty summary for `path`, matching the state `summarize` starts from.
    fn summary_for(path: &Path) -> NativeSessionSummary {
        NativeSessionSummary {
            harness: HARNESS_CLAUDE_CODE.to_owned(),
            native_session_id: "budget".to_owned(),
            cwd: String::new(),
            title: None,
            first_prompt: None,
            model: None,
            created_at: None,
            updated_at: None,
            usage: NativeUsage::default(),
            subagent_count: 0,
            message_count: 0,
            branch_count: 1,
            source_path: path.to_string_lossy().into_owned(),
            stats_truncated: false,
        }
    }

    /// Creates a directory symlink, reporting whether the host allowed it: Windows without
    /// Developer Mode returns 1314, and the case is skipped rather than failed.
    fn try_symlink_dir(target: &Path, link: &Path) -> bool {
        #[cfg(windows)]
        let result = std::os::windows::fs::symlink_dir(target, link);
        #[cfg(unix)]
        let result = std::os::unix::fs::symlink(target, link);
        match result {
            Ok(()) => true,
            Err(err)
                if err.kind() == std::io::ErrorKind::PermissionDenied
                    || err.raw_os_error() == Some(1314) =>
            {
                false
            }
            Err(err) => panic!("unexpected symlink error: {err}"),
        }
    }

    /// Creates a file symlink, reporting whether the host allowed it (see [`try_symlink_dir`]).
    fn try_symlink_file(target: &Path, link: &Path) -> bool {
        #[cfg(windows)]
        let result = std::os::windows::fs::symlink_file(target, link);
        #[cfg(unix)]
        let result = std::os::unix::fs::symlink(target, link);
        match result {
            Ok(()) => true,
            Err(err)
                if err.kind() == std::io::ErrorKind::PermissionDenied
                    || err.raw_os_error() == Some(1314) =>
            {
                false
            }
            Err(err) => panic!("unexpected symlink error: {err}"),
        }
    }
}
