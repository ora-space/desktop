//! Read-only access to Pi Agent's append-only tree-structured JSONL session store.
//!
//! Layout: `<pi-sessions-dir>/<encoded-cwd>/<timestamp>_<session-id>.jsonl`.
//! Each line after the `session` header carries `id` and `parentId`, forming a tree when a user
//! forks or navigates to an earlier turn. This reader lists every session under the standard Pi
//! session directory and projects the active branch (the latest leaf back to the root) as a
//! linear transcript, while reporting total leaf count in `branch_count`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::fs_util::{is_real_dir, is_real_file};
use crate::json::{JsonlFile, parse_line};
use crate::timestamp::{cmp_optional_timestamp, normalize_utc_rfc3339};
use crate::transcript_cache::{
    CachedTranscript, TranscriptCacheKey, collect_file_stamps, get_or_parse,
};
use crate::{
    HARNESS_PI, ListTruncationReason, MAX_LIST_SCAN_FILE_BYTES, MAX_LIST_SCAN_TOTAL_BYTES,
    MAX_LIST_SCAN_WINDOW_BYTES, MAX_TRANSCRIPT_FILE_BYTES, NativePart, NativeSessionSummary,
    NativeTranscript, NativeTranscriptEntry, NativeUsage, SessionListRead, SessionStoreError,
    TranscriptRead, user_prompt_line,
};

/// Minimal typed view of a Pi JSONL line used during list summarization.
///
/// Deserializing into ignored-field structs instead of `serde_json::Value` avoids allocating
/// `BTreeMap`s for large `content` arrays (thinking, tool arguments, base64 images) on every row.
/// Fields are owned `String`s so escaped characters never fail zero-copy borrowing.
#[derive(Deserialize)]
struct SummaryRecord {
    #[serde(rename = "type")]
    record_type: Option<String>,
    id: Option<String>,
    #[serde(rename = "parentId")]
    parent_id: Option<String>,
    timestamp: Option<String>,
    cwd: Option<String>,
    name: Option<String>,
    provider: Option<String>,
    #[serde(rename = "modelId")]
    model_id: Option<String>,
    usage: Option<PiUsage>,
    message: Option<SummaryMessage>,
}

/// Minimal typed view of a `message` payload during list summarization.
#[derive(Deserialize)]
struct SummaryMessage {
    role: Option<String>,
    model: Option<String>,
    usage: Option<PiUsage>,
}

/// Typed Pi usage counters so summary scans never construct generic JSON maps.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PiUsage {
    #[serde(default)]
    input: u64,
    #[serde(default)]
    output: u64,
    #[serde(default)]
    reasoning: u64,
    #[serde(default)]
    cache_read: u64,
    #[serde(default)]
    cache_write: u64,
    cost: Option<PiCost>,
}

/// Typed Pi cost block carrying `total`.
#[derive(Deserialize)]
struct PiCost {
    total: Option<f64>,
}

/// Resolves the Pi Agent sessions directory following Pi CLI precedence:
/// `PI_CODING_AGENT_SESSION_DIR` > `PI_CODING_AGENT_DIR/sessions` > `~/.pi/agent/sessions`.
pub(super) fn sessions_dir(lookup: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    if let Some(dir) = lookup("PI_CODING_AGENT_SESSION_DIR")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    if let Some(agent_dir) = lookup("PI_CODING_AGENT_DIR")
        && !agent_dir.is_empty()
    {
        return Some(PathBuf::from(agent_dir).join("sessions"));
    }
    lookup("USERPROFILE")
        .or_else(|| lookup("HOME"))
        .map(|home| {
            PathBuf::from(home)
                .join(".pi")
                .join("agent")
                .join("sessions")
        })
}

/// Collects every `*.jsonl` session file directly under `root` or one encoded-cwd directory down.
fn session_files(root: &Path) -> Result<Vec<PathBuf>, SessionStoreError> {
    let mut files = Vec::new();
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(files),
        Err(source) => {
            return Err(SessionStoreError::Io {
                path: root.to_path_buf(),
                source,
            });
        }
    };
    for entry in entries {
        let entry = entry.map_err(|source| SessionStoreError::Io {
            path: root.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if is_real_file(&path) && path.extension().is_some_and(|ext| ext == "jsonl") {
            files.push(path);
            continue;
        }
        if !is_real_dir(&path) {
            continue;
        }
        for child in fs::read_dir(&path).map_err(|source| SessionStoreError::Io {
            path: path.clone(),
            source,
        })? {
            let child = child.map_err(|source| SessionStoreError::Io {
                path: path.clone(),
                source,
            })?;
            let child_path = child.path();
            if is_real_file(&child_path) && child_path.extension().is_some_and(|ext| ext == "jsonl")
            {
                files.push(child_path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Extracts the session UUID from a Pi filename `<timestamp>_<uuid>.jsonl`, if present.
fn id_from_filename(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let id = stem.rsplit_once('_').map(|(_, tail)| tail).unwrap_or(stem);
    (!id.is_empty()).then(|| id.to_owned())
}

/// Ultra-light metadata struct for rows whose payload never affects summary columns.
/// `serde_json` skips unknown fields without allocating them, so even megabyte `toolResult` rows
/// parse accurately regardless of key ordering.
#[derive(Deserialize)]
struct EntryLink {
    id: Option<String>,
    #[serde(rename = "parentId")]
    parent_id: Option<String>,
    timestamp: Option<String>,
}

/// Summarizes one Pi session file within the list-scan budget (root ADR D6).
///
/// Files up to [`MAX_LIST_SCAN_FILE_BYTES`] are scanned whole; larger files are read as a head
/// window (identity columns) plus a tail window (last activity). Counts, usage and branch
/// leaves accumulated across the windows are lower bounds, marked `stats_truncated`.
///
/// When windowed, only entries observed inside the tail window (which runs to EOF) are counted
/// as candidate leaves: head-window nodes may have children in the unread middle, so counting
/// them could overcount branches rather than forming a lower bound.
fn summarize(path: &Path) -> Result<Option<NativeSessionSummary>, SessionStoreError> {
    let len = fs::symlink_metadata(path)
        .map_err(|source| SessionStoreError::Io {
            path: path.to_path_buf(),
            source,
        })?
        .len();
    let mut summary = NativeSessionSummary {
        harness: HARNESS_PI.to_owned(),
        native_session_id: id_from_filename(path).unwrap_or_default(),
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
    let mut candidate_leaf_ids: HashSet<String> = HashSet::new();
    let mut parent_ids: HashSet<String> = HashSet::new();
    let windowed = len > MAX_LIST_SCAN_FILE_BYTES;
    if windowed {
        let mut head = JsonlFile::open(path)?;
        // Head nodes may have children in the unread middle, so do not record them as candidate
        // leaves; keep their `parentId` references in case they link earlier nodes.
        scan_window(
            &mut head,
            path,
            &mut summary,
            /*entry_ids*/ None,
            &mut parent_ids,
            MAX_LIST_SCAN_WINDOW_BYTES,
            /*identity*/ true,
        )?;
        let (mut tail, _) = JsonlFile::open_tail(path, MAX_LIST_SCAN_WINDOW_BYTES)?;
        // Tail runs to EOF: any tail entry with no child in the tail is provably a leaf of the
        // full append-only tree, making the count a true lower bound (`<= actual_branch_count`).
        scan_window(
            &mut tail,
            path,
            &mut summary,
            Some(&mut candidate_leaf_ids),
            &mut parent_ids,
            u64::MAX,
            /*identity*/ false,
        )?;
    } else {
        let mut file = JsonlFile::open(path)?;
        scan_window(
            &mut file,
            path,
            &mut summary,
            Some(&mut candidate_leaf_ids),
            &mut parent_ids,
            MAX_LIST_SCAN_FILE_BYTES,
            /*identity*/ true,
        )?;
    }
    summary.stats_truncated = windowed;
    if summary.native_session_id.is_empty() && summary.created_at.is_none() {
        return Ok(None);
    }
    let leaf_count = candidate_leaf_ids
        .iter()
        .filter(|id| !parent_ids.contains(*id))
        .count();
    summary.branch_count = leaf_count.max(1);
    Ok(Some(summary))
}

/// Scans complete lines into the summary until `byte_budget` is consumed, skipped malformed
/// lines included; identity columns are only read while `identity` is set. Pass `entry_ids`
/// as `None` for head windows whose nodes may have children in the unread middle.
fn scan_window(
    file: &mut JsonlFile,
    path: &Path,
    summary: &mut NativeSessionSummary,
    mut entry_ids: Option<&mut HashSet<String>>,
    parent_ids: &mut HashSet<String>,
    byte_budget: u64,
    identity: bool,
) -> Result<(), SessionStoreError> {
    let mut buffer = Vec::new();
    let mut bytes = 0u64;
    while let Some((read, line)) =
        file.read_complete_line(path, &mut buffer, byte_budget.saturating_sub(bytes))?
    {
        bytes += read as u64;
        // Fast path: skip JSON deserialization entirely for rows that never affect title, prompt,
        // model, or usage (`toolResult`, `system`, `thinking_level_change`, `custom`, `context_edit`,
        // `label`, and subsequent `user` rows once `first_prompt` is known).
        let is_tool_result = line.contains("\"role\":\"toolResult\"");
        let is_system = line.contains("\"role\":\"system\"");
        let is_subsequent_user =
            summary.first_prompt.is_some() && line.contains("\"role\":\"user\"");
        if is_tool_result
            || is_system
            || is_subsequent_user
            || line.contains("\"type\":\"thinking_level_change\"")
            || line.contains("\"type\":\"custom\"")
            || line.contains("\"type\":\"context_edit\"")
            || line.contains("\"type\":\"label\"")
        {
            if is_subsequent_user {
                summary.message_count += 1;
            }
            if let Ok(link) = serde_json::from_str::<EntryLink>(line.trim_end()) {
                if let Some(id) = link.id
                    && let Some(ids) = entry_ids.as_deref_mut()
                {
                    ids.insert(id);
                }
                if let Some(parent) = link.parent_id {
                    parent_ids.insert(parent);
                }
                if let Some(ts) = link.timestamp {
                    let normalized = normalize_utc_rfc3339(&ts);
                    if summary.created_at.is_none() {
                        summary.created_at = Some(normalized.clone());
                    }
                    summary.updated_at = Some(normalized);
                }
            }
            if bytes >= byte_budget {
                break;
            }
            continue;
        }
        // Only the very first user message needs `content` parsed to extract `first_prompt`.
        if identity && summary.first_prompt.is_none() && line.contains("\"role\":\"user\"") {
            if let Some(Value::Object(record)) = parse_line(line) {
                if let Some(ts) = record.get("timestamp").and_then(Value::as_str) {
                    let normalized = normalize_utc_rfc3339(ts);
                    if summary.created_at.is_none() {
                        summary.created_at = Some(normalized.clone());
                    }
                    summary.updated_at = Some(normalized);
                }
                if let Some(id) = record.get("id").and_then(Value::as_str)
                    && let Some(ids) = entry_ids.as_deref_mut()
                {
                    ids.insert(id.to_owned());
                }
                if let Some(parent) = record.get("parentId").and_then(Value::as_str) {
                    parent_ids.insert(parent.to_owned());
                }
                if let Some(message) = record.get("message") {
                    summary.message_count += 1;
                    summary.first_prompt = message_first_prompt(message.get("content"));
                }
            }
            if bytes >= byte_budget {
                break;
            }
            continue;
        }

        let Ok(record) = serde_json::from_str::<SummaryRecord>(line.trim_end()) else {
            if bytes >= byte_budget {
                break;
            }
            continue;
        };
        if let Some(ts) = record.timestamp {
            let normalized = normalize_utc_rfc3339(&ts);
            if summary.created_at.is_none() {
                summary.created_at = Some(normalized.clone());
            }
            summary.updated_at = Some(normalized);
        }
        let rec_type = record.record_type.as_deref();
        if let Some(id) = record.id.as_deref()
            && rec_type != Some("session")
            && let Some(ids) = entry_ids.as_deref_mut()
        {
            ids.insert(id.to_owned());
        }
        if let Some(parent) = record.parent_id {
            parent_ids.insert(parent);
        }
        match rec_type {
            Some("session") if identity => {
                if let Some(id) = record.id {
                    summary.native_session_id = id;
                }
                if let Some(cwd) = record.cwd {
                    summary.cwd = cwd;
                }
            }
            Some("session_info") if identity => {
                if let Some(name) = record
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                {
                    summary.title = Some(name.to_owned());
                }
            }
            Some("model_change") => {
                if let Some(model) =
                    format_model(record.provider.as_deref(), record.model_id.as_deref())
                {
                    summary.model = Some(model);
                }
            }
            Some("usage") => {
                if let Some(usage) = record.usage {
                    accumulate_typed_usage(&usage, &mut summary.usage);
                }
            }
            Some("message") => {
                if let Some(message) = record.message {
                    match message.role.as_deref() {
                        Some("user") => summary.message_count += 1,
                        Some("assistant") => {
                            summary.message_count += 1;
                            if let Some(model) = message.model {
                                summary.model = Some(model);
                            }
                            if let Some(usage) = message.usage {
                                accumulate_typed_usage(&usage, &mut summary.usage);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        if bytes >= byte_budget {
            break;
        }
    }

    Ok(())
}

/// Accumulates typed Pi usage counters into `total` without constructing intermediate JSON values.
fn accumulate_typed_usage(usage: &PiUsage, total: &mut NativeUsage) {
    total.input_tokens = total.input_tokens.saturating_add(usage.input);
    total.output_tokens = total.output_tokens.saturating_add(usage.output);
    total.reasoning_tokens = total.reasoning_tokens.saturating_add(usage.reasoning);
    total.cache_read_tokens = total.cache_read_tokens.saturating_add(usage.cache_read);
    total.cache_write_tokens = total.cache_write_tokens.saturating_add(usage.cache_write);
    if let Some(cost) = usage.cost.as_ref().and_then(|c| c.total)
        && cost > 0.0
    {
        total.cost_usd = Some(total.cost_usd.unwrap_or(0.0) + cost);
    }
}

/// Formats `provider` + `modelId` without duplicating a provider prefix already inside `modelId`.
fn format_model(provider: Option<&str>, model_id: Option<&str>) -> Option<String> {
    let model = model_id.map(str::trim).filter(|s| !s.is_empty())?;
    match provider.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) if !model.starts_with(p) => Some(format!("{p}/{model}")),
        _ => Some(model.to_owned()),
    }
}

/// Extracts the first human prompt line from a Pi user message's `content`.
fn message_first_prompt(content: Option<&Value>) -> Option<String> {
    match content? {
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

/// Summarizes Pi sessions under `root` within the total scan budget, newest-mtime first.
pub(super) fn list_sessions(root: &Path) -> Result<SessionListRead, SessionStoreError> {
    list_sessions_with_budget(root, MAX_LIST_SCAN_TOTAL_BYTES)
}

/// Scans files newest-mtime first until the total byte budget is exhausted; remaining files
/// are dropped and the read is flagged truncated (root ADR D6). Each file's own scan stays
/// within the head/tail windows, so a bounded budget keeps the list responsive. Public for
/// boundary tests; production callers use [`list_sessions`] with [`MAX_LIST_SCAN_TOTAL_BYTES`].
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
    summaries.sort_by(|left, right| {
        cmp_optional_timestamp(right.updated_at.as_deref(), left.updated_at.as_deref())
    });
    Ok(SessionListRead {
        sessions: summaries,
        truncated,
        truncation_reason: truncated.then_some(ListTruncationReason::ScanBudget),
    })
}

/// One parsed tree node kept while reconstructing the active branch of a Pi session.
struct TreeNode {
    id: String,
    parent_id: Option<String>,
    record: serde_json::Map<String, Value>,
}

/// Reads the authoritative `id` from a Pi file's leading `session` header within the head-window
/// byte cap, returning `None` when the file starts with a non-session record or has no header.
fn header_session_id(path: &Path, buffer: &mut Vec<u8>) -> Result<Option<String>, SessionStoreError> {
    let mut file = JsonlFile::open(path)?;
    let mut remaining = MAX_LIST_SCAN_WINDOW_BYTES;
    while let Some((read, line)) = file.read_complete_line(path, buffer, remaining)? {
        remaining = remaining.saturating_sub(read as u64);
        let Some(Value::Object(header)) = parse_line(line) else {
            continue;
        };
        if header.get("type").and_then(Value::as_str) == Some("session")
            && let Some(id) = header
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
        {
            return Ok(Some(id.to_owned()));
        }
        return Ok(None);
    }
    Ok(None)
}

/// Locates the JSONL file owning `native_session_id`.
///
/// The `session` header `id` is authoritative (matching `summarize`): a file whose filename ends
/// with `native_session_id` is only accepted when its header either matches `native_session_id`
/// or has no `session` header at all. Files with a conflicting header id are skipped so lookup
/// never returns another session's summary or transcript.
fn find_session_file(root: &Path, native_session_id: &str) -> Result<PathBuf, SessionStoreError> {
    let files = session_files(root)?;
    let mut buffer = Vec::new();
    let mut checked_filename_matches = HashSet::new();
    for (idx, path) in files.iter().enumerate() {
        if id_from_filename(path).as_deref() != Some(native_session_id) {
            continue;
        }
        checked_filename_matches.insert(idx);
        match header_session_id(path, &mut buffer)? {
            Some(header_id) if header_id == native_session_id => return Ok(path.clone()),
            Some(_) => continue,
            None => return Ok(path.clone()),
        }
    }
    // Fallback for sessions whose filename does not end with their header id.
    for (idx, path) in files.into_iter().enumerate() {
        if checked_filename_matches.contains(&idx) {
            continue;
        }
        if header_session_id(&path, &mut buffer)?.as_deref() == Some(native_session_id) {
            return Ok(path);
        }
    }
    Err(SessionStoreError::UnsupportedLayout {
        path: root.join(format!("{native_session_id}.jsonl")),
    })
}

/// Summarizes the one session `native_session_id` names, or `None` when no file carries that
/// id. Only that file is scanned, within the same list-scan windows as the list.
pub(super) fn session_summary(
    root: &Path,
    native_session_id: &str,
) -> Result<Option<NativeSessionSummary>, SessionStoreError> {
    let path = match find_session_file(root, native_session_id) {
        Ok(path) => path,
        Err(SessionStoreError::UnsupportedLayout { .. }) => return Ok(None),
        Err(error) => return Err(error),
    };
    Ok(summarize(&path)?.filter(|summary| summary.native_session_id == native_session_id))
}

/// Reads one page of the active branch of a Pi session transcript, reusing a short-lived
/// in-memory parsed cache across consecutive page requests.
pub(super) fn read_transcript(
    root: &Path,
    native_session_id: &str,
    offset_entries: usize,
    max_entries: usize,
) -> Result<TranscriptRead, SessionStoreError> {
    let path = find_session_file(root, native_session_id)?;
    let stamps = collect_file_stamps([path.as_path()])?;
    let key = TranscriptCacheKey {
        harness: HARNESS_PI,
        root: root.to_path_buf(),
        native_session_id: native_session_id.to_owned(),
        byte_budget: MAX_TRANSCRIPT_FILE_BYTES,
    };
    let (cached, _) = get_or_parse(key, stamps, || parse_transcript(&path))?;
    let total = cached.entries.len();
    let start = offset_entries.min(total);
    let end = start.saturating_add(max_entries).min(total);
    let has_more = end < total;
    Ok(TranscriptRead {
        transcript: NativeTranscript {
            harness: HARNESS_PI.to_owned(),
            native_session_id: native_session_id.to_owned(),
            entries: cached.entries[start..end].to_vec(),
            usage: cached.usage.clone(),
            skipped_entries: cached.skipped_entries,
            truncated: cached.truncated,
        },
        has_more,
        next_offset: has_more.then_some(end),
        generation: cached.generation.clone(),
    })
}

/// Parses one Pi session file's active branch within [`MAX_TRANSCRIPT_FILE_BYTES`].
fn parse_transcript(path: &Path) -> Result<CachedTranscript, SessionStoreError> {
    // Over the byte cap the tree is rebuilt from the tail window only; nodes whose parents
    // fall outside the window become roots of their own branch (root ADR D6).
    let (mut file, truncated) = JsonlFile::open_capped(path)?;
    let mut buffer = Vec::new();
    let mut nodes: Vec<TreeNode> = Vec::new();
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    let mut has_children: HashSet<String> = HashSet::new();

    while let Some((_, line)) = file.read_complete_line(path, &mut buffer, u64::MAX)? {
        let Some(Value::Object(record)) = parse_line(line) else {
            continue;
        };
        if record.get("type").and_then(Value::as_str) == Some("session") {
            continue;
        }
        let Some(id) = record.get("id").and_then(Value::as_str).map(str::to_owned) else {
            continue;
        };
        let parent_id = record
            .get("parentId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(parent) = &parent_id {
            has_children.insert(parent.clone());
        }
        let idx = nodes.len();
        index_by_id.insert(id.clone(), idx);
        nodes.push(TreeNode {
            id,
            parent_id,
            record,
        });
    }

    let branch_indices = active_branch(&nodes, &index_by_id, &has_children);
    let leaf_id = branch_indices
        .last()
        .map(|&idx| nodes[idx].id.as_str())
        .unwrap_or("");
    let generation = format!("pi:{}:{leaf_id}", crate::file_stamp(&path)?);
    let mut entries = Vec::new();
    let mut usage = NativeUsage::default();
    let mut skipped_entries = 0usize;

    for idx in branch_indices {
        let record = &nodes[idx].record;
        let record_type = record
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let timestamp = record
            .get("timestamp")
            .and_then(Value::as_str)
            .map(normalize_utc_rfc3339);
        match record_type {
            "usage" => {
                if let Some(u) = record.get("usage") {
                    accumulate_usage(u, &mut usage);
                }
                skipped_entries += 1;
            }
            "message" => {
                let Some(message) = record.get("message") else {
                    skipped_entries += 1;
                    continue;
                };
                if let Some(entry) = map_message(message, timestamp, &mut usage) {
                    entries.push(entry);
                } else {
                    skipped_entries += 1;
                }
            }
            _ => skipped_entries += 1,
        }
    }

    Ok(CachedTranscript {
        entries,
        usage,
        skipped_entries,
        truncated,
        generation,
    })
}

/// Walks from the latest conversation leaf back to the root, yielding node indices in chronological
/// order. Preferring a `message` leaf avoids truncating the conversation if an extension appended
/// a trailing `custom` record attached to an older node.
fn active_branch(
    nodes: &[TreeNode],
    index_by_id: &HashMap<String, usize>,
    has_children: &HashSet<String>,
) -> Vec<usize> {
    let leaf_idx = nodes
        .iter()
        .enumerate()
        .rev()
        .find(|(_, node)| {
            !has_children.contains(&node.id)
                && node.record.get("type").and_then(Value::as_str) == Some("message")
        })
        .or_else(|| {
            nodes
                .iter()
                .enumerate()
                .rev()
                .find(|(_, node)| !has_children.contains(&node.id))
        })
        .map(|(idx, _)| idx);
    let Some(leaf_idx) = leaf_idx else {
        return (0..nodes.len()).collect();
    };
    let mut chain = Vec::new();
    let mut visited = HashSet::new();
    let mut cursor = Some(leaf_idx);
    while let Some(idx) = cursor {
        if !visited.insert(idx) {
            break;
        }
        chain.push(idx);
        cursor = nodes[idx]
            .parent_id
            .as_deref()
            .and_then(|parent| index_by_id.get(parent).copied());
    }
    chain.reverse();
    chain
}

/// Maps one Pi `message` payload into a transcript entry; `system` rows return `None`.
fn map_message(
    message: &Value,
    timestamp: Option<String>,
    usage: &mut NativeUsage,
) -> Option<NativeTranscriptEntry> {
    match message.get("role").and_then(Value::as_str)? {
        "user" => {
            let parts = content_parts(message.get("content"));
            (!parts.is_empty()).then_some(NativeTranscriptEntry {
                role: "user".to_owned(),
                timestamp,
                model: None,
                parts,
                subagent_of: None,
            })
        }
        "assistant" => {
            if let Some(u) = message.get("usage") {
                accumulate_usage(u, usage);
            }
            let parts = content_parts(message.get("content"));
            (!parts.is_empty()).then_some(NativeTranscriptEntry {
                role: "assistant".to_owned(),
                timestamp,
                model: message
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                parts,
                subagent_of: None,
            })
        }
        "toolResult" => {
            let tool_use_id = message
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let is_error = message
                .get("isError")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut parts = vec![NativePart::ToolResult {
                tool_use_id,
                text: collect_text(message.get("content")),
                is_error,
            }];
            parts.extend(collect_images(message.get("content")));
            Some(NativeTranscriptEntry {
                role: "tool".to_owned(),
                timestamp,
                model: None,
                parts,
                subagent_of: None,
            })
        }
        _ => None,
    }
}

/// Converts Pi message `content` (string or typed array) into displayable `NativePart`s.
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

/// Converts one Pi content block into a `NativePart`.
fn content_part(item: &Value) -> Option<NativePart> {
    match item.get("type").and_then(Value::as_str)? {
        "text" => item
            .get("text")
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .map(|text| NativePart::Text {
                text: text.to_owned(),
            }),
        "thinking" => item
            .get("thinking")
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .map(|text| NativePart::Thinking {
                text: text.to_owned(),
            }),
        "toolCall" => Some(NativePart::ToolUse {
            id: item.get("id").and_then(Value::as_str)?.to_owned(),
            name: item.get("name").and_then(Value::as_str)?.to_owned(),
            input: item.get("arguments").cloned().unwrap_or(Value::Null),
        }),
        "image" => Some(NativePart::Image {
            mime_type: item
                .get("mimeType")
                .and_then(Value::as_str)
                .unwrap_or("image/png")
                .to_owned(),
            data: item.get("data").and_then(Value::as_str)?.to_owned(),
        }),
        _ => None,
    }
}

/// Joins all text blocks inside a Pi `toolResult` content array.
fn collect_text(content: Option<&Value>) -> String {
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

/// Extracts any inline image attachments embedded inside a Pi `toolResult`.
fn collect_images(content: Option<&Value>) -> Vec<NativePart> {
    let Some(Value::Array(items)) = content else {
        return Vec::new();
    };
    items
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("image"))
        .filter_map(content_part)
        .collect()
}

/// Accumulates Pi's camelCase usage object (including nested `cost.total`) into `total`.
fn accumulate_usage(usage: &Value, total: &mut NativeUsage) {
    let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    total.input_tokens = total.input_tokens.saturating_add(count("input"));
    total.output_tokens = total.output_tokens.saturating_add(count("output"));
    total.reasoning_tokens = total.reasoning_tokens.saturating_add(count("reasoning"));
    total.cache_read_tokens = total.cache_read_tokens.saturating_add(count("cacheRead"));
    total.cache_write_tokens = total.cache_write_tokens.saturating_add(count("cacheWrite"));
    if let Some(cost) = usage
        .get("cost")
        .and_then(|c| c.get("total"))
        .and_then(Value::as_f64)
        && cost > 0.0
    {
        total.cost_usd = Some(total.cost_usd.unwrap_or(0.0) + cost);
    }
}

#[cfg(test)]
mod tests {
    use super::{list_sessions, read_transcript, sessions_dir};
    use crate::{HARNESS_PI, NativePart};
    use pretty_assertions::assert_eq;
    use std::ffi::OsString;

    /// Directory precedence honours `PI_CODING_AGENT_SESSION_DIR`, then `PI_CODING_AGENT_DIR`,
    /// then the user's home directory.
    #[test]
    fn resolves_sessions_dir_with_cli_precedence() {
        let direct = sessions_dir(&|name| {
            (name == "PI_CODING_AGENT_SESSION_DIR").then(|| OsString::from("/custom/sessions"))
        });
        assert_eq!(direct, Some("/custom/sessions".into()));

        let agent = sessions_dir(&|name| {
            (name == "PI_CODING_AGENT_DIR").then(|| OsString::from("/custom/agent"))
        });
        assert_eq!(agent, Some("/custom/agent/sessions".into()));

        let home = sessions_dir(&|name| (name == "HOME").then(|| OsString::from("/home/u")));
        assert_eq!(home, Some("/home/u/.pi/agent/sessions".into()));
    }

    /// Reads a branched Pi v3 JSONL fixture, follows the latest active leaf, counts branches,
    /// parses thinking/toolCall/toolResult/image parts, and accumulates usage + cost.
    #[test]
    fn lists_and_reads_branched_pi_session() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("--C--repo--");
        std::fs::create_dir_all(&project).unwrap();
        let id = "01a2270e-d805-77e5-9ab7-daa76c9cab00";
        let file = project.join(format!("2026-11-29T11-26-53-957Z_{id}.jsonl"));
        let lines = [
            r#"{"type":"session","version":3,"id":"01a2270e-d805-77e5-9ab7-daa76c9cab00","timestamp":"2026-11-29T11:26:53.957Z","cwd":"C:\\repo"}"#,
            r#"{"type":"model_change","id":"m1","parentId":null,"timestamp":"2026-11-29T11:26:54Z","provider":"magpie","modelId":"glm-5.4"}"#,
            r#"{"type":"session_info","id":"s1","parentId":"m1","timestamp":"2026-11-29T11:26:54Z","name":"Inspect circus"}"#,
            r#"{"type":"message","id":"u1","parentId":"s1","timestamp":"2026-11-29T11:26:55Z","message":{"role":"user","content":[{"type":"text","text":"Check the repo"},{"type":"image","mimeType":"image/png","data":"AAAA"}]}}"#,
            r#"{"type":"message","id":"a_old","parentId":"u1","timestamp":"2026-11-29T11:26:56Z","message":{"role":"assistant","model":"glm-5.4","content":[{"type":"text","text":"abandoned branch"}],"usage":{"input":5,"output":5,"cost":{"total":0.001}}}}"#,
            r#"{"type":"message","id":"a_new","parentId":"u1","timestamp":"2026-11-29T11:26:57Z","message":{"role":"assistant","model":"glm-5.4","content":[{"type":"thinking","thinking":"Inspecting files"},{"type":"toolCall","id":"call_1","name":"read","arguments":{"path":"README.md"}}],"usage":{"input":100,"output":20,"reasoning":10,"cost":{"total":0.02}}}}"#,
            r#"{"type":"message","id":"tr_1","parentId":"a_new","timestamp":"2026-11-29T11:26:58Z","message":{"role":"toolResult","toolCallId":"call_1","toolName":"read","content":[{"type":"text","text":"hello world"}],"isError":false}}"#,
        ];
        std::fs::write(&file, format!("{}\n", lines.join("\n"))).unwrap();

        let listed = list_sessions(dir.path()).unwrap().sessions;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].harness, HARNESS_PI);
        assert_eq!(listed[0].title.as_deref(), Some("Inspect circus"));
        assert_eq!(listed[0].first_prompt.as_deref(), Some("Check the repo"));
        assert_eq!(listed[0].branch_count, 2);
        assert_eq!(listed[0].message_count, 3);
        assert_eq!(listed[0].usage.input_tokens, 105);

        let read = read_transcript(dir.path(), id, 0, 50).unwrap();
        assert_eq!(read.transcript.entries.len(), 3);
        // Active branch follows `tr_1 -> a_new -> u1`, excluding `a_old`.
        assert_eq!(read.transcript.entries[0].role, "user");
        assert_eq!(read.transcript.entries[0].parts.len(), 2);
        assert_eq!(
            read.transcript.entries[0].parts[1],
            NativePart::Image {
                mime_type: "image/png".to_owned(),
                data: "AAAA".to_owned(),
            }
        );
        assert_eq!(read.transcript.entries[1].role, "assistant");
        assert_eq!(read.transcript.entries[2].role, "tool");
        assert_eq!(read.transcript.usage.input_tokens, 100);
        assert!(read.generation.ends_with(":tr_1"));

        // Appending a new branch leaf changes the active leaf and generation token.
        let mut extended = lines.to_vec();
        extended.push(
            r#"{"type":"message","id":"a_branch2","parentId":"u1","timestamp":"2026-11-29T11:27:00Z","message":{"role":"assistant","model":"glm-5.4","content":[{"type":"text","text":"new branch"}]}}"#,
        );
        std::fs::write(&file, format!("{}\n", extended.join("\n"))).unwrap();
        let after = read_transcript(dir.path(), id, 0, 50).unwrap();
        assert_ne!(read.generation, after.generation);
        assert!(after.generation.ends_with(":a_branch2"));

        // Exhausting the list scan budget reports `ScanBudget`.
        let capped = super::list_sessions_with_budget(dir.path(), 10).unwrap();
        assert!(capped.truncated);
        assert_eq!(
            capped.truncation_reason,
            Some(crate::ListTruncationReason::ScanBudget)
        );
    }

    /// Mixed timezone offsets in Pi JSONL normalize to UTC RFC 3339 and sort chronologically.
    #[test]
    fn normalizes_mixed_timezone_timestamps_to_utc() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("--C--repo--");
        std::fs::create_dir_all(&project).unwrap();
        // 2026-01-01T02:00:00+08:00 == 2025-12-31T18:00:00Z (older)
        std::fs::write(
            project.join("2026-01-01T02-00-00_plus8.jsonl"),
            concat!(
                r#"{"type":"session","version":3,"id":"plus8","timestamp":"2026-01-01T02:00:00+08:00","cwd":"C:\\repo"}"#,
                "\n",
                r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-01-01T02:01:00+08:00","message":{"role":"user","content":"earlier"}}"#,
                "\n",
            ),
        )
        .unwrap();
        // 2025-12-31T20:00:00-05:00 == 2026-01-01T01:00:00Z (newer)
        std::fs::write(
            project.join("2025-12-31T20-00-00_minus5.jsonl"),
            concat!(
                r#"{"type":"session","version":3,"id":"minus5","timestamp":"2025-12-31T20:00:00-05:00","cwd":"C:\\repo"}"#,
                "\n",
                r#"{"type":"message","id":"u2","parentId":null,"timestamp":"2025-12-31T20:05:00-05:00","message":{"role":"user","content":"later"}}"#,
                "\n",
            ),
        )
        .unwrap();

        let listed = list_sessions(dir.path()).unwrap().sessions;
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].native_session_id, "minus5");
        assert_eq!(listed[0].created_at.as_deref(), Some("2026-01-01T01:00:00Z"));
        assert_eq!(listed[0].updated_at.as_deref(), Some("2026-01-01T01:05:00Z"));
        assert_eq!(listed[1].native_session_id, "plus8");
        assert_eq!(listed[1].created_at.as_deref(), Some("2025-12-31T18:00:00Z"));
        assert_eq!(listed[1].updated_at.as_deref(), Some("2025-12-31T18:01:00Z"));

        let transcript = read_transcript(dir.path(), "minus5", 0, 10).unwrap();
        assert_eq!(
            transcript.transcript.entries[0].timestamp.as_deref(),
            Some("2026-01-01T01:05:00Z")
        );
    }

    /// A Pi file whose filename ends with a different id than its `session` header id must never
    /// be returned for the filename id; the header id is authoritative across list, summary, and
    /// transcript reads.
    #[test]
    fn filename_id_mismatch_uses_authoritative_header_id() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("--C--repo--");
        std::fs::create_dir_all(&project).unwrap();
        // Filename suggests `filename-id`, but the authoritative session header declares `header-id`.
        std::fs::write(
            project.join("2026-11-29T11-26-53-957Z_filename-id.jsonl"),
            concat!(
                r#"{"type":"session","version":3,"id":"header-id","timestamp":"2026-11-29T11:26:53Z","cwd":"C:\\repo-a"}"#,
                "\n",
                r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-11-29T11:26:54Z","message":{"role":"user","content":"from header-id"}}"#,
                "\n",
            ),
        )
        .unwrap();

        let listed = list_sessions(dir.path()).unwrap().sessions;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].native_session_id, "header-id");

        // Looking up the filename id must NOT return `header-id`'s summary or transcript.
        assert_eq!(super::session_summary(dir.path(), "filename-id").unwrap(), None);
        assert!(read_transcript(dir.path(), "filename-id", 0, 10).is_err());

        // Looking up the authoritative header id succeeds.
        let summary = super::session_summary(dir.path(), "header-id")
            .unwrap()
            .expect("header-id summary");
        assert_eq!(summary.native_session_id, "header-id");
        assert_eq!(summary.cwd, "C:\\repo-a");
        let transcript = read_transcript(dir.path(), "header-id", 0, 10).unwrap();
        assert_eq!(transcript.transcript.entries.len(), 1);

        // When another file actually owns `filename-id` in its header, lookup skips the
        // mismatched filename and finds the real owner.
        std::fs::write(
            project.join("2026-11-29T12-00-00-000Z_other-name.jsonl"),
            concat!(
                r#"{"type":"session","version":3,"id":"filename-id","timestamp":"2026-11-29T12:00:00Z","cwd":"C:\\repo-b"}"#,
                "\n",
                r#"{"type":"message","id":"u2","parentId":null,"timestamp":"2026-11-29T12:00:01Z","message":{"role":"user","content":"real filename-id"}}"#,
                "\n",
            ),
        )
        .unwrap();
        let found = super::session_summary(dir.path(), "filename-id")
            .unwrap()
            .expect("real filename-id summary");
        assert_eq!(found.native_session_id, "filename-id");
        assert_eq!(found.cwd, "C:\\repo-b");
    }

    /// Directories named `*.jsonl` under the Pi root or project folders are safely skipped.
    #[test]
    fn skips_directories_named_jsonl() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("top-fake.jsonl")).unwrap();
        let project = dir.path().join("--C--repo--");
        std::fs::create_dir_all(project.join("nested-fake.jsonl")).unwrap();
        std::fs::write(
            project.join("2026-11-29T11-26-53-957Z_real.jsonl"),
            concat!(
                r#"{"type":"session","version":3,"id":"real","timestamp":"2026-11-29T11:26:53Z","cwd":"C:\\repo"}"#,
                "\n",
                r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-11-29T11:26:54Z","message":{"role":"user","content":"hi"}}"#,
                "\n",
            ),
        )
        .unwrap();

        let listed = list_sessions(dir.path()).unwrap().sessions;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].native_session_id, "real");
    }

    /// Symlinked directories and `*.jsonl` files under the Pi store root are skipped.
    #[test]
    fn skips_symlinked_dirs_and_session_files() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("2026-11-29T11-26-53-957Z_escaped.jsonl");
        std::fs::write(
            &outside_file,
            r#"{"type":"session","version":3,"id":"escaped","timestamp":"2026-11-29T11:26:53Z","cwd":"C:\\outside"}"#,
        )
        .unwrap();
        let project = dir.path().join("--C--repo--");
        std::fs::create_dir_all(&project).unwrap();
        let link_file = project.join("2026-11-29T11-26-53-957Z_escaped.jsonl");
        let link_dir = dir.path().join("linked-project");
        #[cfg(windows)]
        let file_res = std::os::windows::fs::symlink_file(&outside_file, &link_file);
        #[cfg(unix)]
        let file_res = std::os::unix::fs::symlink(&outside_file, &link_file);
        if let Err(err) = file_res {
            if err.kind() == std::io::ErrorKind::PermissionDenied || err.raw_os_error() == Some(1314)
            {
                return;
            }
            panic!("unexpected symlink error: {err}");
        }
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(outside.path(), &link_dir).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), &link_dir).unwrap();

        assert_eq!(list_sessions(dir.path()).unwrap().sessions, Vec::new());
    }
}
