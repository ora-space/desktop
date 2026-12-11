//! Read-only access to Claude Code's append-only JSONL session store.
//!
//! Layout: `<claude config>/projects/<encoded-cwd>/<session-uuid>.jsonl`, with subagent
//! transcripts in a sibling `<session-uuid>/subagents/agent-<id>.jsonl` directory. The encoded
//! directory name is never decoded: the authoritative `cwd` is read from the records themselves.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::fs_util::{is_real_dir, is_real_file};
use crate::json::{JsonlFile, parse_line};
use crate::timestamp::{cmp_optional_timestamp, normalize_utc_rfc3339};
use crate::transcript_cache::{
    CachedTranscript, TranscriptCacheKey, collect_file_stamps, get_or_parse,
};
use crate::{
    HARNESS_CLAUDE_CODE, ListTruncationReason, MAX_LIST_SCAN_FILE_BYTES, MAX_LIST_SCAN_TOTAL_BYTES,
    MAX_LIST_SCAN_WINDOW_BYTES, MAX_TRANSCRIPT_FILE_BYTES, NativePart, NativeSessionSummary,
    NativeTranscript, NativeTranscriptEntry, NativeUsage, SessionListRead, SessionStoreError,
    TranscriptRead, user_prompt_line,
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

/// Iterates every `<uuid>.jsonl` session file under the projects root, in stable order.
fn session_files(root: &Path) -> Result<Vec<PathBuf>, SessionStoreError> {
    let mut files = Vec::new();
    let projects = match fs::read_dir(root) {
        Ok(projects) => projects,
        // An absent store is simply an agent that has never run here.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(files),
        Err(source) => {
            return Err(SessionStoreError::Io {
                path: root.to_path_buf(),
                source,
            });
        }
    };
    for project in projects {
        let project = project.map_err(|source| SessionStoreError::Io {
            path: root.to_path_buf(),
            source,
        })?;
        let project_path = project.path();
        if !is_real_dir(&project_path) {
            continue;
        }
        for entry in fs::read_dir(&project_path).map_err(|source| SessionStoreError::Io {
            path: project_path.clone(),
            source,
        })? {
            let entry = entry.map_err(|source| SessionStoreError::Io {
                path: project_path.clone(),
                source,
            })?;
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "jsonl") && is_real_file(&path) {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Derives the list columns of one session file within the list-scan budget (root ADR D6).
///
/// Files up to [`MAX_LIST_SCAN_FILE_BYTES`] are scanned whole and their stats are exact.
/// Larger files are read as a head window (identity columns) plus a tail window (last
/// activity); counts and usage accumulated across the two windows are lower bounds and the
/// summary is marked `stats_truncated`.
fn summarize(path: &Path) -> Result<Option<NativeSessionSummary>, SessionStoreError> {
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
    if windowed {
        let mut head = JsonlFile::open(path)?;
        scan_window(
            &mut head,
            path,
            &mut summary,
            &mut counted_message_ids,
            MAX_LIST_SCAN_WINDOW_BYTES,
            /*identity*/ true,
        )?;
        let (mut tail, _) = JsonlFile::open_tail(path, MAX_LIST_SCAN_WINDOW_BYTES)?;
        scan_window(
            &mut tail,
            path,
            &mut summary,
            &mut counted_message_ids,
            u64::MAX,
            /*identity*/ false,
        )?;
    } else {
        let mut file = JsonlFile::open(path)?;
        scan_window(
            &mut file,
            path,
            &mut summary,
            &mut counted_message_ids,
            MAX_LIST_SCAN_FILE_BYTES,
            /*identity*/ true,
        )?;
    }
    summary.stats_truncated = windowed;
    // A file with no cwd and no timestamp is not a session transcript (for example a stray
    // index file); skip it rather than show an empty row.
    if summary.cwd.is_empty() && summary.created_at.is_none() {
        return Ok(None);
    }
    summary.subagent_count = count_subagents(path)?;
    Ok(Some(summary))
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
) -> Result<(), SessionStoreError> {
    let mut buffer = Vec::new();
    let mut scanned = 0usize;
    let mut bytes = 0u64;
    while let Some((read, line)) =
        file.read_complete_line(path, &mut buffer, byte_budget.saturating_sub(bytes))?
    {
        scanned += 1;
        bytes += read as u64;
        let Some(Value::Object(record)) = parse_line(line) else {
            if bytes >= byte_budget {
                break;
            }
            continue;
        };
        let text = |key: &str| record.get(key).and_then(Value::as_str);
        if identity && scanned <= SUMMARY_SCAN_LINES {
            if summary.cwd.is_empty()
                && let Some(cwd) = text("cwd")
            {
                summary.cwd = cwd.to_owned();
            }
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
        if bytes >= byte_budget {
            break;
        }
    }
    Ok(())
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
        spent += charge;
        if let Some(summary) = summarize(&path)? {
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

/// Reads one page of a session's transcript, merging subagent transcripts alongside the parent
/// within [`MAX_TRANSCRIPT_FILE_BYTES`] and reusing a short-lived in-memory parsed cache across
/// consecutive page requests.
pub(super) fn read_transcript(
    root: &Path,
    native_session_id: &str,
    offset_entries: usize,
    max_entries: usize,
) -> Result<TranscriptRead, SessionStoreError> {
    read_transcript_with_budget(
        root,
        native_session_id,
        offset_entries,
        max_entries,
        MAX_TRANSCRIPT_FILE_BYTES,
    )
}

/// Reads one page of a Claude session transcript under an explicit combined byte budget across
/// the main file and its subagent files (root ADR D6). Public for boundary tests; production
/// callers use [`read_transcript`] with [`MAX_TRANSCRIPT_FILE_BYTES`].
pub fn read_transcript_with_budget(
    root: &Path,
    native_session_id: &str,
    offset_entries: usize,
    max_entries: usize,
    total_budget: u64,
) -> Result<TranscriptRead, SessionStoreError> {
    read_transcript_cached(
        root,
        native_session_id,
        offset_entries,
        max_entries,
        total_budget,
    )
    .map(|(read, _)| read)
}

/// Core cached transcript reader returning `(page, cache_hit)` so tests can verify cache hits
/// and immediate invalidation on file modification.
fn read_transcript_cached(
    root: &Path,
    native_session_id: &str,
    offset_entries: usize,
    max_entries: usize,
    total_budget: u64,
) -> Result<(TranscriptRead, bool), SessionStoreError> {
    let path = find_session_file(root, native_session_id)?;
    let subagents = subagent_files(&path)?;
    let stamps = collect_file_stamps(
        std::iter::once(path.as_path()).chain(subagents.iter().map(PathBuf::as_path)),
    )?;
    // Generation tokens come from the pre-read stamps so a write landing during the parse still
    // changes the token the next page compares against.
    let mut generation = format!("claude:{}", stamps[0].token());
    for (subagent, stamp) in subagents.iter().zip(stamps.iter().skip(1)) {
        let agent_id = subagent
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        generation.push(';');
        generation.push_str(&agent_id);
        generation.push('=');
        generation.push_str(&stamp.token());
    }
    let key = TranscriptCacheKey {
        harness: HARNESS_CLAUDE_CODE,
        root: root.to_path_buf(),
        native_session_id: native_session_id.to_owned(),
        byte_budget: total_budget,
    };
    let (cached, cache_hit) = get_or_parse(key, stamps, || {
        parse_transcript(&path, &subagents, total_budget, &generation)
    })?;
    let total = cached.entries.len();
    let start = offset_entries.min(total);
    let end = start.saturating_add(max_entries).min(total);
    let has_more = end < total;
    Ok((
        TranscriptRead {
            transcript: NativeTranscript {
                harness: HARNESS_CLAUDE_CODE.to_owned(),
                native_session_id: native_session_id.to_owned(),
                entries: cached.entries[start..end].to_vec(),
                usage: cached.usage.clone(),
                skipped_entries: cached.skipped_entries,
                truncated: cached.truncated,
            },
            has_more,
            next_offset: has_more.then_some(end),
            generation: cached.generation.clone(),
        },
        cache_hit,
    ))
}

/// Parses the main session file and as many subagent files as fit within `total_budget`.
///
/// If a subagent file would exceed the remaining byte budget, further subagent files are skipped
/// and `truncated` is set to `true` so total bytes read stay strictly bounded (root ADR D6).
fn parse_transcript(
    path: &Path,
    subagents: &[PathBuf],
    total_budget: u64,
    generation: &str,
) -> Result<CachedTranscript, SessionStoreError> {
    let main_len = fs::symlink_metadata(path)
        .map_err(|source| SessionStoreError::Io {
            path: path.to_path_buf(),
            source,
        })?
        .len();
    let mut usage = NativeUsage::default();
    let mut skipped = 0usize;
    let mut entries = Vec::new();
    let mut truncated =
        read_file_with_budget(path, total_budget, &mut entries, &mut usage, &mut skipped)?;
    let mut remaining = total_budget.saturating_sub(main_len.min(total_budget));
    for subagent in subagents {
        let sub_len = fs::symlink_metadata(subagent)
            .map_err(|source| SessionStoreError::Io {
                path: subagent.clone(),
                source,
            })?
            .len();
        if remaining == 0 || sub_len > remaining {
            truncated = true;
            break;
        }
        let before = entries.len();
        truncated |=
            read_file_with_budget(subagent, remaining, &mut entries, &mut usage, &mut skipped)?;
        remaining = remaining.saturating_sub(sub_len.min(remaining));
        let agent_id = subagent
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        for entry in entries.iter_mut().skip(before) {
            entry.subagent_of = Some(agent_id.clone());
        }
    }
    // Subagent entries carry their own timestamps; a stable sort interleaves them with the
    // parent by time while keeping each file's internal order for equal timestamps.
    entries.sort_by(|left, right| {
        cmp_optional_timestamp(left.timestamp.as_deref(), right.timestamp.as_deref())
    });
    Ok(CachedTranscript {
        entries,
        usage,
        skipped_entries: skipped,
        truncated,
        generation: generation.to_owned(),
    })
}

/// Finds the session file for `native_session_id` across all project directories.
fn find_session_file(root: &Path, native_session_id: &str) -> Result<PathBuf, SessionStoreError> {
    session_files(root)?
        .into_iter()
        .find(|path| {
            path.file_stem()
                .is_some_and(|stem| stem == native_session_id)
        })
        .ok_or(SessionStoreError::UnsupportedLayout {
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
    summarize(&path)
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

/// Reads one JSONL file into ordered transcript entries within `byte_budget`, pairing tool
/// uses with their results. Returns whether the file exceeded `byte_budget` and only its tail
/// was read.
fn read_file_with_budget(
    path: &Path,
    byte_budget: u64,
    entries: &mut Vec<NativeTranscriptEntry>,
    usage: &mut NativeUsage,
    skipped: &mut usize,
) -> Result<bool, SessionStoreError> {
    let (mut file, truncated) = JsonlFile::open_tail(path, byte_budget)?;
    let mut buffer = Vec::new();
    // Claude repeats the message-level usage on every content block of one message, so usage
    // is counted once per distinct message id rather than once per line.
    let mut counted_message_ids: HashSet<String> = HashSet::new();
    while let Some((_, line)) = file.read_complete_line(path, &mut buffer, u64::MAX)? {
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
                    });
                }
            }
            // Progress, system, summary and file-history records are not conversation turns.
            _ => *skipped += 1,
        }
    }
    Ok(truncated)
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
    use std::path::Path;

    use super::{list_sessions, read_transcript};
    use crate::{HARNESS_CLAUDE_CODE, NativePart, NativeUsage};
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

    /// Asking for an unknown session reports an unsupported layout instead of panicking.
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

    /// Consecutive pagination calls reuse the in-memory transcript cache without re-parsing,
    /// and modifying either the main file or a subagent file invalidates the cache immediately.
    #[test]
    fn caches_parsed_transcript_across_pages_and_invalidates_on_modification() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-tmp-proj");
        let main = project.join("cached.jsonl");
        write(
            &main,
            &[
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"one"}}"#,
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:01Z","message":{"content":"two"}}"#,
                r#"{"type":"user","timestamp":"2026-01-01T00:00:02Z","message":{"content":"three"}}"#,
            ],
        );

        let (page1, hit1) = super::read_transcript_cached(
            root.path(),
            "cached",
            0,
            2,
            crate::MAX_TRANSCRIPT_FILE_BYTES,
        )
        .unwrap();
        assert!(!hit1, "first read must parse and populate the cache");
        assert_eq!(page1.transcript.entries.len(), 2);
        assert!(page1.has_more);

        // Second page hits the cache directly.
        let (page2, hit2) = super::read_transcript_cached(
            root.path(),
            "cached",
            2,
            2,
            crate::MAX_TRANSCRIPT_FILE_BYTES,
        )
        .unwrap();
        assert!(hit2, "second page must reuse cached transcript");
        assert_eq!(page2.transcript.entries.len(), 1);
        assert!(!page2.has_more);

        // Appending a new turn to the main file invalidates the cache immediately.
        write(
            &main,
            &[
                r#"{"type":"user","cwd":"/tmp/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"one"}}"#,
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:01Z","message":{"content":"two"}}"#,
                r#"{"type":"user","timestamp":"2026-01-01T00:00:02Z","message":{"content":"three"}}"#,
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:03Z","message":{"content":"four"}}"#,
            ],
        );
        let (page3, hit3) = super::read_transcript_cached(
            root.path(),
            "cached",
            0,
            10,
            crate::MAX_TRANSCRIPT_FILE_BYTES,
        )
        .unwrap();
        assert!(!hit3, "modified main file must invalidate cache");
        assert_eq!(page3.transcript.entries.len(), 4);

        // Adding a subagent file also changes the stamp set and invalidates the cache.
        write(
            &project
                .join("cached")
                .join("subagents")
                .join("agent-new.jsonl"),
            &[
                r#"{"type":"assistant","timestamp":"2026-01-01T00:00:04Z","message":{"content":"sub"}}"#,
            ],
        );
        let (page4, hit4) = super::read_transcript_cached(
            root.path(),
            "cached",
            0,
            10,
            crate::MAX_TRANSCRIPT_FILE_BYTES,
        )
        .unwrap();
        assert!(!hit4, "new subagent file must invalidate cache");
        assert_eq!(page4.transcript.entries.len(), 5);
    }
}
