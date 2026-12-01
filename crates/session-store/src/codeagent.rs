//! Read-only access to CodeAgentCLI's append-only JSONL session store.
//!
//! Layout: `<CODEAGENT3_CONFIG_DIR | ~/.cac>/projects/<encoded-cwd>/<session-uuid>.jsonl`, with
//! optional sibling `<session-uuid>/subagents/agent-<type>-<hash>.jsonl` transcripts.
//!
//! Key CodeAgentCLI quirks handled here:
//! - Directory names are a lossy encoding of `cwd` (`[^a-zA-Z0-9]` -> `-`); authoritative `cwd`
//!   is always read from records inside the file, and sibling directories without a main `.jsonl`
//!   are tolerated silently.
//! - Timestamps mix local offset (`+08:00` on system/user rows) and UTC (`Z` on assistant rows),
//!   so timestamps are normalized to UTC RFC 3339 before sorting or comparison.
//! - `type: "user"` is overloaded across genuine prompts (`isUserPrompt: true`), tool results
//!   (`toolUseResult` / `tool_result` blocks), and injected prompts; list prompts and transcript
//!   roles distinguish them explicitly.
//! - One assistant `message.id` streams across multiple JSONL lines (distinct `uuid`s); usage is
//!   deduplicated by `message.id` and parts sharing a `message.id` are merged into one entry.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use time::UtcOffset;
use time::format_description::well_known::Rfc3339;

use crate::json::{JsonlFile, parse_line};
use crate::{
    HARNESS_CODEAGENTCLI, NativePart, NativeSessionSummary, NativeTranscript,
    NativeTranscriptEntry, NativeUsage, SessionOrigin, SessionStoreError, TranscriptRead,
    infer_origin, user_prompt_line,
};

/// Bound on lines scanned while summarizing a session for the list.
const SUMMARY_SCAN_LINES: usize = 20_000;

/// Resolves the CodeAgentCLI data root: `$CODEAGENT3_CONFIG_DIR`, else `~/.cac`.
pub(super) fn config_dir(lookup: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    if let Some(dir) = lookup("CODEAGENT3_CONFIG_DIR")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    lookup("USERPROFILE")
        .or_else(|| lookup("HOME"))
        .map(|home| PathBuf::from(home).join(".cac"))
}

/// Normalizes mixed local-offset and UTC RFC 3339 timestamps into UTC so string comparisons order
/// events accurately across `system`/`user` (`+08:00`) and `assistant` (`Z`) rows.
fn normalize_timestamp(raw: &str) -> String {
    time::OffsetDateTime::parse(raw, &Rfc3339)
        .ok()
        .and_then(|dt| dt.to_offset(UtcOffset::UTC).format(&Rfc3339).ok())
        .unwrap_or_else(|| raw.to_owned())
}

/// Collects every primary `<sessionId>.jsonl` under `<root>/<encoded-cwd>/`, ignoring top-level
/// cache files (such as `.dashboard-recent-sessions-cache.json`) and orphan sibling directories.
fn session_files(root: &Path) -> Result<Vec<PathBuf>, SessionStoreError> {
    let mut files = Vec::new();
    let projects = match fs::read_dir(root) {
        Ok(projects) => projects,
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
        if !project_path.is_dir() {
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
            if path.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Returns true when a `user` record represents a tool-result callback rather than human input.
fn is_tool_result_record(record: &serde_json::Map<String, Value>) -> bool {
    if record.contains_key("toolUseResult") {
        return true;
    }
    let Some(Value::Array(items)) = record.get("message").and_then(|m| m.get("content")) else {
        return false;
    };
    !items.is_empty()
        && items
            .iter()
            .all(|item| item.get("type").and_then(Value::as_str) == Some("tool_result"))
}

/// Extracts human-readable prompt text from a `message` object, skipping injected XML blocks.
fn extract_prompt(message: Option<&Value>) -> Option<String> {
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

/// Summarizes one CodeAgentCLI session file into a list row without retaining transcript content.
fn summarize(path: &Path) -> Result<Option<NativeSessionSummary>, SessionStoreError> {
    let mut file = JsonlFile::open(path)?;
    let native_session_id = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut summary = NativeSessionSummary {
        harness: HARNESS_CODEAGENTCLI.to_owned(),
        native_session_id,
        origin: SessionOrigin::External,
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
    };
    let mut fallback_prompt: Option<String> = None;
    let mut last_prompt_cache: Option<String> = None;
    let mut counted_assistant_ids: HashSet<String> = HashSet::new();
    let mut line = String::new();
    let mut scanned = 0usize;

    while file.read_complete_line(path, &mut line)?.is_some() {
        scanned += 1;
        let Some(Value::Object(record)) = parse_line(&line) else {
            continue;
        };
        let text = |key: &str| record.get(key).and_then(Value::as_str);
        if summary.cwd.is_empty()
            && let Some(cwd) = text("cwd")
        {
            summary.origin = infer_origin(cwd);
            summary.cwd = cwd.to_owned();
        }
        if let Some(raw_ts) = text("timestamp") {
            let utc = normalize_timestamp(raw_ts);
            if summary.created_at.as_ref().is_none_or(|cur| utc < *cur) {
                summary.created_at = Some(utc.clone());
            }
            if summary.updated_at.as_ref().is_none_or(|cur| utc > *cur) {
                summary.updated_at = Some(utc);
            }
        }
        match text("type") {
            Some("ai-title") => {
                if let Some(title) = text("aiTitle").map(str::trim).filter(|t| !t.is_empty()) {
                    summary.title = Some(title.to_owned());
                }
            }
            Some("last-prompt") => {
                if let Some(prompt) = text("lastPrompt")
                    .or_else(|| text("prompt"))
                    .and_then(user_prompt_line)
                {
                    last_prompt_cache = Some(prompt);
                }
            }
            Some("cost-state") => {
                if let Some(cost) = record.get("totalCostUSD").and_then(Value::as_f64) {
                    summary.usage.cost_usd = Some(cost);
                }
            }
            Some("user") if !is_tool_result_record(&record) => {
                let is_explicit = record
                    .get("isUserPrompt")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if is_explicit {
                    summary.message_count += 1;
                    if summary.first_prompt.is_none() {
                        summary.first_prompt = extract_prompt(record.get("message"));
                    }
                } else if fallback_prompt.is_none() {
                    fallback_prompt = extract_prompt(record.get("message"));
                }
                if summary.model.is_none() {
                    summary.model = record
                        .get("message")
                        .and_then(|m| m.get("model"))
                        .and_then(|m| m.get("modelID"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                }
            }
            Some("assistant") => {
                if let Some(model) = text("_cac_modelId").or_else(|| {
                    record
                        .get("message")
                        .and_then(|m| m.get("model"))
                        .and_then(Value::as_str)
                }) {
                    summary.model = Some(model.to_owned());
                }
                if let Some(message) = record.get("message") {
                    let msg_id = message.get("id").and_then(Value::as_str);
                    let is_new =
                        msg_id.is_none_or(|id| counted_assistant_ids.insert(id.to_owned()));
                    if is_new {
                        summary.message_count += 1;
                        if let Some(usage) = message.get("usage") {
                            accumulate_usage(usage, &mut summary.usage);
                        }
                    }
                }
            }
            _ => {}
        }
        if scanned >= SUMMARY_SCAN_LINES {
            break;
        }
    }

    if summary.first_prompt.is_none() {
        summary.first_prompt = fallback_prompt.or(last_prompt_cache);
    }
    if summary.cwd.is_empty() && summary.created_at.is_none() {
        return Ok(None);
    }
    summary.subagent_count = count_subagents(path)?;
    Ok(Some(summary))
}

/// Summarizes every CodeAgentCLI session file under `root`, newest activity first.
pub(super) fn list_sessions(root: &Path) -> Result<Vec<NativeSessionSummary>, SessionStoreError> {
    let mut summaries = Vec::new();
    for path in session_files(root)? {
        if let Some(summary) = summarize(&path)? {
            summaries.push(summary);
        }
    }
    summaries.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
    Ok(summaries)
}

/// Counts user-visible subagent transcripts beside a session, skipping internal compaction and
/// session-memory background agents.
fn count_subagents(session_path: &Path) -> Result<usize, SessionStoreError> {
    let directory = subagents_dir(session_path);
    let Ok(entries) = fs::read_dir(&directory) else {
        return Ok(0);
    };
    Ok(entries
        .flatten()
        .filter(|entry| is_visible_subagent_name(&entry.file_name().to_string_lossy()))
        .count())
}

/// Returns true for subagent filenames that belong to user-visible delegated work.
fn is_visible_subagent_name(name: &str) -> bool {
    name.starts_with("agent-")
        && name.ends_with(".jsonl")
        && !name.starts_with("agent-acompact-")
        && !name.starts_with("agent-asession_memory-")
}

/// Builds the `<session-uuid>/subagents` directory next to a primary session file.
fn subagents_dir(session_path: &Path) -> PathBuf {
    let stem = session_path
        .file_stem()
        .map(PathBuf::from)
        .unwrap_or_default();
    session_path
        .parent()
        .unwrap_or(session_path)
        .join(stem)
        .join("subagents")
}

/// Finds `<session-id>.jsonl` across project subdirectories under `root`.
fn find_session_file(root: &Path, native_session_id: &str) -> Result<PathBuf, SessionStoreError> {
    let target = format!("{native_session_id}.jsonl");
    for path in session_files(root)? {
        if path.file_name().and_then(|n| n.to_str()) == Some(target.as_str()) {
            return Ok(path);
        }
    }
    Err(SessionStoreError::UnsupportedLayout {
        path: root.join(target),
    })
}

/// One parsed JSONL event retained briefly while deduplicating by `uuid` and ordering via `parentUuid`.
struct RawEvent {
    uuid: Option<String>,
    parent_uuid: Option<String>,
    record: serde_json::Map<String, Value>,
}

/// Reads one page of a CodeAgentCLI transcript, merging streamed assistant chunks by `message.id`
/// and interleaving visible subagent transcripts in timestamp order.
pub(super) fn read_transcript(
    root: &Path,
    native_session_id: &str,
    offset_entries: usize,
    max_entries: usize,
) -> Result<TranscriptRead, SessionStoreError> {
    let path = find_session_file(root, native_session_id)?;
    let mut entries = Vec::new();
    let mut usage = NativeUsage::default();
    let mut skipped_entries = 0usize;

    read_file_entries(&path, None, &mut entries, &mut usage, &mut skipped_entries)?;
    append_subagents(&path, &mut entries, &mut usage, &mut skipped_entries)?;

    let total = entries.len();
    let start = offset_entries.min(total);
    let end = start.saturating_add(max_entries).min(total);
    let has_more = end < total;
    Ok(TranscriptRead {
        transcript: NativeTranscript {
            harness: HARNESS_CODEAGENTCLI.to_owned(),
            native_session_id: native_session_id.to_owned(),
            entries: entries[start..end].to_vec(),
            usage,
            skipped_entries,
        },
        has_more,
        next_offset: has_more.then_some(end),
    })
}

/// Reads one JSONL file, deduplicates by `uuid`, orders along `parentUuid` when possible,
/// and merges streamed assistant chunks that share a `message.id`.
fn read_file_entries(
    path: &Path,
    subagent_of: Option<&str>,
    entries: &mut Vec<NativeTranscriptEntry>,
    usage: &mut NativeUsage,
    skipped: &mut usize,
) -> Result<(), SessionStoreError> {
    let mut file = JsonlFile::open(path)?;
    let mut line = String::new();
    let mut seen_uuids: HashSet<String> = HashSet::new();
    let mut raw_events: Vec<RawEvent> = Vec::new();

    while file.read_complete_line(path, &mut line)?.is_some() {
        let Some(Value::Object(record)) = parse_line(&line) else {
            continue;
        };
        let uuid = record
            .get("uuid")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(id) = &uuid
            && !seen_uuids.insert(id.clone())
        {
            continue;
        }
        let parent_uuid = record
            .get("parentUuid")
            .and_then(Value::as_str)
            .map(str::to_owned);
        raw_events.push(RawEvent {
            uuid,
            parent_uuid,
            record,
        });
    }

    let ordered = order_by_parent_chain(raw_events);
    let mut counted_message_ids: HashSet<String> = HashSet::new();
    let mut assistant_slot: HashMap<String, usize> = HashMap::new();

    for event in ordered {
        let record = &event.record;
        let record_type = record
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let timestamp = record
            .get("timestamp")
            .and_then(Value::as_str)
            .map(normalize_timestamp);
        match record_type {
            "cost-state" => {
                if let Some(cost) = record.get("totalCostUSD").and_then(Value::as_f64) {
                    usage.cost_usd = Some(cost);
                }
                *skipped += 1;
            }
            "assistant" => {
                let Some(message) = record.get("message") else {
                    *skipped += 1;
                    continue;
                };
                let msg_id = message.get("id").and_then(Value::as_str).map(str::to_owned);
                if msg_id
                    .as_deref()
                    .is_none_or(|id| counted_message_ids.insert(id.to_owned()))
                    && let Some(u) = message.get("usage")
                {
                    accumulate_usage(u, usage);
                }
                let parts = content_parts(message.get("content"));
                if parts.is_empty() {
                    continue;
                }
                let model = record
                    .get("_cac_modelId")
                    .and_then(Value::as_str)
                    .or_else(|| message.get("model").and_then(Value::as_str))
                    .map(str::to_owned);
                // Merge streamed chunks that share the same `message.id` into a single entry.
                if let Some(id) = msg_id {
                    if let Some(&slot) = assistant_slot.get(&id) {
                        entries[slot].parts.extend(parts);
                        if entries[slot].model.is_none() {
                            entries[slot].model = model;
                        }
                    } else {
                        let slot = entries.len();
                        assistant_slot.insert(id, slot);
                        entries.push(NativeTranscriptEntry {
                            role: "assistant".to_owned(),
                            timestamp,
                            model,
                            parts,
                            subagent_of: subagent_of.map(str::to_owned),
                        });
                    }
                } else {
                    entries.push(NativeTranscriptEntry {
                        role: "assistant".to_owned(),
                        timestamp,
                        model,
                        parts,
                        subagent_of: subagent_of.map(str::to_owned),
                    });
                }
            }
            "user" => {
                let Some(message) = record.get("message") else {
                    *skipped += 1;
                    continue;
                };
                let parts = content_parts(message.get("content"));
                if parts.is_empty() {
                    continue;
                }
                let role = if is_tool_result_record(record) {
                    "tool"
                } else {
                    "user"
                };
                entries.push(NativeTranscriptEntry {
                    role: role.to_owned(),
                    timestamp,
                    model: None,
                    parts,
                    subagent_of: subagent_of.map(str::to_owned),
                });
            }
            _ => *skipped += 1,
        }
    }
    Ok(())
}

/// Orders events by walking `parentUuid` links from roots while preserving file order for ties
/// and any unlinked metadata lines.
fn order_by_parent_chain(events: Vec<RawEvent>) -> Vec<RawEvent> {
    if events.len() <= 1 {
        return events;
    }
    let mut children: HashMap<String, Vec<usize>> = HashMap::new();
    let mut known_uuids: HashSet<String> = HashSet::new();
    for event in &events {
        if let Some(id) = &event.uuid {
            known_uuids.insert(id.clone());
        }
    }
    let mut roots: Vec<usize> = Vec::new();
    for (idx, event) in events.iter().enumerate() {
        match event.parent_uuid.as_deref() {
            Some(parent) if known_uuids.contains(parent) => {
                children.entry(parent.to_owned()).or_default().push(idx);
            }
            _ => roots.push(idx),
        }
    }
    let mut order: Vec<usize> = Vec::with_capacity(events.len());
    let mut visited = vec![false; events.len()];
    let mut stack: Vec<usize> = Vec::new();
    for root in roots {
        if visited[root] {
            continue;
        }
        stack.push(root);
        while let Some(idx) = stack.pop() {
            if visited[idx] {
                continue;
            }
            visited[idx] = true;
            order.push(idx);
            if let Some(id) = &events[idx].uuid
                && let Some(kids) = children.get(id)
            {
                // Push in reverse so the earliest child is visited first.
                for &kid in kids.iter().rev() {
                    if !visited[kid] {
                        stack.push(kid);
                    }
                }
            }
        }
    }
    for (idx, seen) in visited.iter().enumerate() {
        if !seen {
            order.push(idx);
        }
    }
    let mut slots: Vec<Option<RawEvent>> = events.into_iter().map(Some).collect();
    order
        .into_iter()
        .filter_map(|idx| slots[idx].take())
        .collect()
}

/// Reads visible subagent transcripts beside `session_path` and interleaves them by timestamp.
fn append_subagents(
    session_path: &Path,
    entries: &mut Vec<NativeTranscriptEntry>,
    usage: &mut NativeUsage,
    skipped: &mut usize,
) -> Result<(), SessionStoreError> {
    let directory = subagents_dir(session_path);
    let Ok(dir_entries) = fs::read_dir(&directory) else {
        return Ok(());
    };
    let mut subagent_files: Vec<PathBuf> = dir_entries
        .flatten()
        .map(|e| e.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(is_visible_subagent_name)
        })
        .collect();
    subagent_files.sort();
    if subagent_files.is_empty() {
        return Ok(());
    }
    for path in subagent_files {
        let label = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "subagent".to_owned());
        read_file_entries(&path, Some(&label), entries, usage, skipped)?;
    }
    entries.sort_by(|left, right| left.timestamp.cmp(&right.timestamp));
    Ok(())
}

/// Converts a CodeAgentCLI message's `content` into transcript parts.
fn content_parts(content: Option<&Value>) -> Vec<NativePart> {
    let Some(content) = content else {
        return Vec::new();
    };
    match content {
        Value::String(text) if !text.trim().is_empty() => {
            vec![NativePart::Text { text: text.clone() }]
        }
        Value::Array(items) => items.iter().filter_map(content_part).collect(),
        _ => Vec::new(),
    }
}

/// Converts one CodeAgentCLI content block into a `NativePart`.
fn content_part(item: &Value) -> Option<NativePart> {
    match item.get("type").and_then(Value::as_str)? {
        "text" => item
            .get("text")
            .and_then(Value::as_str)
            .filter(|t| !t.trim().is_empty())
            .map(|t| NativePart::Text { text: t.to_owned() }),
        "thinking" => item
            .get("thinking")
            .and_then(Value::as_str)
            .filter(|t| !t.trim().is_empty())
            .map(|t| NativePart::Thinking { text: t.to_owned() }),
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

/// Flattens a tool result's `content` (string or array of text blocks) into displayable text.
fn tool_result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| {
                (item.get("type").and_then(Value::as_str) == Some("text"))
                    .then(|| item.get("text").and_then(Value::as_str))
                    .flatten()
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Accumulates token counters from one assistant message's `usage` object.
fn accumulate_usage(usage: &Value, total: &mut NativeUsage) {
    let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    total.input_tokens = total.input_tokens.saturating_add(count("input_tokens"));
    total.output_tokens = total.output_tokens.saturating_add(count("output_tokens"));
    total.cache_read_tokens = total
        .cache_read_tokens
        .saturating_add(count("cache_read_input_tokens"));
    total.cache_write_tokens = total
        .cache_write_tokens
        .saturating_add(count("cache_creation_input_tokens"));
}

#[cfg(test)]
mod tests {
    use super::{config_dir, list_sessions, normalize_timestamp, read_transcript};
    use crate::{HARNESS_CODEAGENTCLI, NativePart};
    use pretty_assertions::assert_eq;
    use std::ffi::OsString;

    /// Precedence honours `CODEAGENT3_CONFIG_DIR`, falling back to `~/.cac`.
    #[test]
    fn resolves_config_dir_with_cli_precedence() {
        let custom = config_dir(&|name| {
            (name == "CODEAGENT3_CONFIG_DIR").then(|| OsString::from("D:/custom/.cac"))
        });
        assert_eq!(custom, Some("D:/custom/.cac".into()));

        let home =
            config_dir(&|name| (name == "USERPROFILE").then(|| OsString::from("C:/Users/me")));
        assert_eq!(home, Some("C:/Users/me/.cac".into()));
    }

    /// Local-offset timestamps (`+08:00`) and UTC timestamps (`Z`) normalize to comparable UTC.
    #[test]
    fn normalizes_mixed_timezone_timestamps_to_utc() {
        let local = normalize_timestamp("2026-11-30T15:21:01.305+08:00");
        let utc = normalize_timestamp("2026-11-30T07:21:25.779Z");
        assert_eq!(local, "2026-11-30T07:21:01.305Z");
        assert!(local < utc);
    }

    /// Distinguishes `isUserPrompt` vs `toolUseResult`, merges streamed assistant `message.id`
    /// chunks, ignores orphan sibling directories and `agent-asession_memory-*` subagents.
    #[test]
    fn lists_and_reads_codeagent_session_shapes() {
        let dir = tempfile::tempdir().unwrap();
        let projects = dir.path().join("projects");
        let proj = projects.join("C--Users-w00576782");
        let sid = "93a504a8-3790-48bd-9628-f46ca840d55a";
        // Orphan directory without a main .jsonl and internal memory subagent must not crash.
        std::fs::create_dir_all(
            proj.join("04a24619-7a38-4ca7-ab69-5d84e69f6734")
                .join("subagents"),
        )
        .unwrap();
        std::fs::create_dir_all(proj.join(sid).join("subagents")).unwrap();
        std::fs::write(
            proj.join(sid)
                .join("subagents")
                .join("agent-asession_memory-abc123.jsonl"),
            "{}\n",
        )
        .unwrap();
        std::fs::write(projects.join(".dashboard-recent-sessions-cache.json"), "{}").unwrap();

        let lines = [
            r#"{"type":"system","subtype":"init","uuid":"u0","parentUuid":null,"sessionId":"93a504a8-3790-48bd-9628-f46ca840d55a","cwd":"C:\\Users\\w00576782","timestamp":"2026-11-30T15:21:01.305+08:00","version":"1.2615.02.05"}"#,
            r#"{"type":"user","uuid":"u1","parentUuid":"u0","sessionId":"93a504a8-3790-48bd-9628-f46ca840d55a","cwd":"C:\\Users\\w00576782","timestamp":"2026-11-30T15:21:02.000+08:00","isUserPrompt":true,"message":{"role":"user","content":"分析会话文件结构","model":{"modelID":"AI_Coding_DeepSeek_Auto","providerID":"openai"}}}"#,
            r#"{"type":"assistant","uuid":"u2","parentUuid":"u1","sessionId":"93a504a8-3790-48bd-9628-f46ca840d55a","timestamp":"2026-11-30T07:21:25.779Z","_cac_modelId":"AI_Coding_DeepSeek_Auto","message":{"id":"msg_1796023282989","role":"assistant","model":"AI_Coding_DeepSeek_Auto","content":[{"type":"thinking","thinking":"Inspecting .cac"}],"usage":{"input_tokens":500,"output_tokens":40}}}"#,
            r#"{"type":"assistant","uuid":"u3","parentUuid":"u2","sessionId":"93a504a8-3790-48bd-9628-f46ca840d55a","timestamp":"2026-11-30T07:21:26.100Z","_cac_modelId":"AI_Coding_DeepSeek_Auto","message":{"id":"msg_1796023282989","role":"assistant","model":"AI_Coding_DeepSeek_Auto","content":[{"type":"tool_use","id":"chatcmpl-tool-1","name":"Read","input":{"file_path":"~/.cac/.cac.json"}}],"usage":{"input_tokens":500,"output_tokens":40}}}"#,
            r#"{"type":"user","uuid":"u4","parentUuid":"u3","sessionId":"93a504a8-3790-48bd-9628-f46ca840d55a","timestamp":"2026-11-30T15:21:27.000+08:00","toolUseResult":{"ok":true},"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"chatcmpl-tool-1","content":"{\"projects\":{}}"}]}}"#,
            r#"{"type":"ai-title","aiTitle":"CodeAgent 会话路径调研","sessionId":"93a504a8-3790-48bd-9628-f46ca840d55a"}"#,
        ];
        std::fs::write(
            proj.join(format!("{sid}.jsonl")),
            format!("{}\n", lines.join("\n")),
        )
        .unwrap();

        let listed = list_sessions(&projects).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].harness, HARNESS_CODEAGENTCLI);
        assert_eq!(listed[0].cwd, "C:\\Users\\w00576782");
        assert_eq!(listed[0].title.as_deref(), Some("CodeAgent 会话路径调研"));
        assert_eq!(listed[0].first_prompt.as_deref(), Some("分析会话文件结构"));
        assert_eq!(listed[0].model.as_deref(), Some("AI_Coding_DeepSeek_Auto"));
        assert_eq!(
            listed[0].created_at.as_deref(),
            Some("2026-11-30T07:21:01.305Z")
        );
        assert_eq!(
            listed[0].updated_at.as_deref(),
            Some("2026-11-30T07:21:27Z")
        );
        assert_eq!(listed[0].usage.input_tokens, 500);
        assert_eq!(listed[0].message_count, 2);
        assert_eq!(listed[0].subagent_count, 0);

        let read = read_transcript(&projects, sid, 0, 50).unwrap();
        assert_eq!(read.transcript.entries.len(), 3);
        assert_eq!(read.transcript.entries[0].role, "user");
        // Streamed thinking + tool_use chunks sharing `msg_1796023282989` are merged into one entry.
        assert_eq!(read.transcript.entries[1].role, "assistant");
        assert_eq!(read.transcript.entries[1].parts.len(), 2);
        assert_eq!(read.transcript.entries[2].role, "tool");
        assert_eq!(
            read.transcript.entries[2].parts,
            vec![NativePart::ToolResult {
                tool_use_id: "chatcmpl-tool-1".to_owned(),
                text: r#"{"projects":{}}"#.to_owned(),
                is_error: false,
            }]
        );
    }
}
