//! Read-only access to Pi Agent's append-only tree-structured JSONL session store.
//!
//! Layout: `<pi-sessions-dir>/<encoded-cwd>/<timestamp>_<session-id>.jsonl`.
//! Each line after the `session` header carries `id` and `parentId`, forming a tree when a user
//! forks or navigates to an earlier turn. This reader lists every session under the standard Pi
//! session directory and projects the active branch (the latest leaf back to the root) as a
//! linear transcript, while reporting total leaf count in `branch_count`.

mod transcript;

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::{self, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

pub(super) use self::transcript::read_transcript;
#[cfg(test)]
pub(super) use self::transcript::read_transcript_with_hook;
pub(crate) use self::transcript::{collect_transcript_session, parse_collected_transcript};
use crate::fs_util::{is_real_dir, is_real_file};
use crate::json::{CompleteLine, JsonlFile, parse_line};
use crate::timestamp::{cmp_optional_timestamp, normalize_utc_rfc3339};
use crate::{
    HARNESS_PI, ListTruncationReason, MAX_LIST_SCAN_FILE_BYTES, MAX_LIST_SCAN_TOTAL_BYTES,
    MAX_LIST_SCAN_WINDOW_BYTES, NativeSessionSummary, NativeUsage, SessionListRead,
    SessionStoreError, user_prompt_line,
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

/// String field that ignores a value of any other JSON type instead of failing the whole
/// record, so one unusual field never drops a row's tree links or a session header's identity.
struct LenientString(Option<String>);

impl<'de> Deserialize<'de> for LenientString {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct LenientVisitor;
        impl<'de> Visitor<'de> for LenientVisitor {
            type Value = LenientString;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("any JSON value")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(LenientString(Some(value.to_owned())))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(LenientString(Some(value)))
            }

            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(LenientString(None))
            }

            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(LenientString(None))
            }

            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(LenientString(None))
            }

            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(LenientString(None))
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(LenientString(None))
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(LenientString(None))
            }

            fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
                d.deserialize_any(self)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(LenientString(None))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(LenientString(None))
            }
        }
        deserializer.deserialize_any(LenientVisitor)
    }
}

/// Deserializes an optional string field, ignoring non-string JSON values.
fn lenient_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    LenientString::deserialize(deserializer).map(|value| value.0)
}

/// Ultra-light metadata struct for rows whose payload never affects summary columns.
/// `serde_json` skips unknown fields without allocating them, so even megabyte `toolResult` rows
/// parse accurately regardless of key ordering.
#[derive(Deserialize)]
struct EntryLink {
    #[serde(default, deserialize_with = "lenient_string")]
    id: Option<String>,
    #[serde(rename = "parentId", default, deserialize_with = "lenient_string")]
    parent_id: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    timestamp: Option<String>,
}

/// Minimal session header fields shared by list summarization and id lookup.
#[derive(Deserialize)]
struct SessionHeaderRecord {
    #[serde(rename = "type", default, deserialize_with = "lenient_string")]
    record_type: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    id: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    cwd: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    timestamp: Option<String>,
}

/// The minimal session header both entry points parse: a `type: "session"` record's `id`,
/// `cwd`, and `timestamp`, ignoring every other field and wrong-typed values.
struct SessionHeader {
    id: Option<String>,
    cwd: Option<String>,
    timestamp: Option<String>,
}

/// Parses a Pi session header without requiring the whole record to deserialize as a full
/// summary record, so unrelated anomaly types never hide the authoritative id or cwd.
fn parse_session_header(line: &str) -> Option<SessionHeader> {
    let record: SessionHeaderRecord = serde_json::from_str(line.trim_end()).ok()?;
    (record.record_type.as_deref() == Some("session")).then(|| SessionHeader {
        id: record.id.filter(|id| !id.is_empty()),
        cwd: record.cwd.filter(|cwd| !cwd.is_empty()),
        timestamp: record.timestamp.filter(|timestamp| !timestamp.is_empty()),
    })
}

/// Extracts a row's tree link with tolerant field types; returns `None` for non-JSON lines.
fn parse_entry_link(line: &str) -> Option<EntryLink> {
    serde_json::from_str::<EntryLink>(line.trim_end()).ok()
}

/// Applies the shared minimal session header to the summary: the first non-empty header id
/// and cwd win, so later headers or records can never overwrite the session identity.
fn apply_session_header(
    summary: &mut NativeSessionSummary,
    header: &SessionHeader,
    identity: bool,
    header_id_seen: &mut bool,
) {
    if let Some(timestamp) = header.timestamp.as_deref() {
        apply_record_timestamp(summary, timestamp);
    }
    if !identity {
        return;
    }
    if !*header_id_seen && let Some(id) = header.id.as_deref() {
        summary.native_session_id = id.to_owned();
        *header_id_seen = true;
    }
    if summary.cwd.is_empty()
        && let Some(cwd) = header.cwd.as_deref()
    {
        summary.cwd = cwd.to_owned();
    }
}

/// Folds one record timestamp into the summary's creation and last-activity columns.
fn apply_record_timestamp(summary: &mut NativeSessionSummary, timestamp: &str) {
    let normalized = normalize_utc_rfc3339(timestamp);
    if summary.created_at.is_none() {
        summary.created_at = Some(normalized.clone());
    }
    summary.updated_at = Some(normalized);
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
    let (consumed, reached_eof) = if windowed {
        let head_budget = MAX_LIST_SCAN_WINDOW_BYTES.min(scan_budget);
        let mut head = JsonlFile::open(path)?;
        // Head nodes may have children in the unread middle, so do not record them as candidate
        // leaves; keep their `parentId` references in case they link earlier nodes.
        let (head_bytes, _) = scan_window(
            &mut head,
            path,
            &mut summary,
            /*entry_ids*/ None,
            &mut parent_ids,
            head_budget,
            /*identity*/ true,
        )?;
        let tail_window = MAX_LIST_SCAN_WINDOW_BYTES.min(scan_budget.saturating_sub(head_bytes));
        let (mut tail, _, tail_skipped) = JsonlFile::open_tail(path, tail_window)?;
        after_open();
        // Tail runs to EOF: any tail entry with no child in the tail is provably a leaf of the
        // full append-only tree, making the count a true lower bound (`<= actual_branch_count`).
        let (tail_bytes, _) = scan_window(
            &mut tail,
            path,
            &mut summary,
            Some(&mut candidate_leaf_ids),
            &mut parent_ids,
            tail_window.saturating_sub(tail_skipped),
            /*identity*/ false,
        )?;
        (
            head_bytes
                .saturating_add(tail_skipped)
                .saturating_add(tail_bytes),
            false,
        )
    } else {
        let full_budget = MAX_LIST_SCAN_FILE_BYTES.min(scan_budget);
        let mut file = JsonlFile::open(path)?;
        after_open();
        scan_window(
            &mut file,
            path,
            &mut summary,
            Some(&mut candidate_leaf_ids),
            &mut parent_ids,
            full_budget,
            /*identity*/ true,
        )?
    };
    summary.stats_truncated = windowed || !reached_eof;
    if summary.native_session_id.is_empty() && summary.created_at.is_none() {
        return Ok((None, consumed));
    }
    if windowed || reached_eof {
        let leaf_count = candidate_leaf_ids
            .iter()
            .filter(|id| !parent_ids.contains(*id))
            .count();
        summary.branch_count = leaf_count.max(1);
    } else {
        // A full scan stopped by the budget cannot prove which scanned nodes have unseen
        // children, so report the valid lower bound instead of a possibly overcounted branch
        // count.
        summary.branch_count = 1;
    }
    Ok((Some(summary), consumed))
}

/// Scans complete lines into the summary until `byte_budget` is consumed, skipped malformed
/// lines included; identity columns are only read while `identity` is set. Pass `entry_ids`
/// as `None` for head windows whose nodes may have children in the unread middle.
///
/// Returns `(charged, reached_eof)` where `charged` is a conservative upper bound of the bytes
/// the scan could have consumed (skipped or budget-exhausted bytes included, capped by the
/// budget and the file size at exit).
fn scan_window(
    file: &mut JsonlFile,
    path: &Path,
    summary: &mut NativeSessionSummary,
    mut entry_ids: Option<&mut HashSet<String>>,
    parent_ids: &mut HashSet<String>,
    byte_budget: u64,
    identity: bool,
) -> Result<(u64, bool), SessionStoreError> {
    let mut buffer = Vec::new();
    let mut bytes = 0u64;
    let mut header_id_seen = false;
    let reached_eof = loop {
        let line = match file.read_complete_line_bounded(
            path,
            &mut buffer,
            byte_budget.saturating_sub(bytes),
        )? {
            CompleteLine::Line { read, text } => {
                bytes += read as u64;
                text
            }
            CompleteLine::End => break true,
            CompleteLine::Budget => break false,
        };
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
            if let Some(link) = parse_entry_link(line) {
                if let Some(id) = link.id
                    && let Some(ids) = entry_ids.as_deref_mut()
                {
                    ids.insert(id);
                }
                if let Some(parent) = link.parent_id {
                    parent_ids.insert(parent);
                }
                if let Some(ts) = link.timestamp {
                    apply_record_timestamp(summary, &ts);
                }
            }
            continue;
        }
        // Only the very first user message needs `content` parsed to extract `first_prompt`.
        if identity && summary.first_prompt.is_none() && line.contains("\"role\":\"user\"") {
            if let Some(Value::Object(record)) = parse_line(line) {
                if let Some(ts) = record.get("timestamp").and_then(Value::as_str) {
                    apply_record_timestamp(summary, ts);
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
            continue;
        }

        let record = match serde_json::from_str::<SummaryRecord>(line.trim_end()) {
            Ok(record) => record,
            Err(_) => {
                // A row whose summary columns have unexpected types must still keep its tree
                // link (and a session header its identity): fall back to the minimal parsers
                // instead of dropping id/parentId and overcounting branches.
                if let Some(header) = parse_session_header(line) {
                    apply_session_header(summary, &header, identity, &mut header_id_seen);
                    if let Some(link) = parse_entry_link(line) {
                        if let Some(parent) = link.parent_id {
                            parent_ids.insert(parent);
                        }
                        if header.timestamp.is_none()
                            && let Some(ts) = link.timestamp
                        {
                            apply_record_timestamp(summary, &ts);
                        }
                    }
                } else if let Some(link) = parse_entry_link(line) {
                    if let Some(id) = link.id
                        && let Some(ids) = entry_ids.as_deref_mut()
                    {
                        ids.insert(id);
                    }
                    if let Some(parent) = link.parent_id {
                        parent_ids.insert(parent);
                    }
                    if let Some(ts) = link.timestamp {
                        apply_record_timestamp(summary, &ts);
                    }
                }
                continue;
            }
        };
        if let Some(ts) = record.timestamp.as_deref() {
            apply_record_timestamp(summary, ts);
        }
        let rec_type = record.record_type.as_deref();
        if rec_type == Some("session")
            && identity
            && let Some(header) = parse_session_header(line)
        {
            apply_session_header(summary, &header, identity, &mut header_id_seen);
        }
        if let Some(id) = record.id.as_deref()
            && rec_type != Some("session")
            && let Some(ids) = entry_ids.as_deref_mut()
        {
            ids.insert(id.to_owned());
        }
        if let Some(parent) = record.parent_id {
            parent_ids.insert(parent);
        }
        if rec_type == Some("session") {
            // Identity was applied through the shared minimal session header parser.
            continue;
        }
        match rec_type {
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
    };
    // Charge a conservative upper bound of the bytes the scan could have consumed, re-read from
    // the open handle at exit so concurrent growth is never undercharged, an external agent
    // deleting or renaming the file mid-scan cannot fail the scan with a path lookup error, and
    // the budget caps the charge (circus#2309).
    let len_exit = file.metadata_len(path)?;
    Ok((bytes.max(byte_budget.min(len_exit)), reached_eof))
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
    summaries.sort_by(|left, right| {
        cmp_optional_timestamp(right.updated_at.as_deref(), left.updated_at.as_deref())
    });
    Ok(SessionListRead {
        sessions: summaries,
        truncated,
        truncation_reason: truncated.then_some(ListTruncationReason::ScanBudget),
    })
}

/// Reads the authoritative `id` from a Pi file's leading `session` header within the same byte
/// cap `summarize` scans that file under, returning `None` when no usable header appears within
/// that cap. Records before the header do not end the search: the header stays authoritative
/// wherever it sits inside the scanned region, matching `summarize`.
fn header_session_id(
    path: &Path,
    buffer: &mut Vec<u8>,
) -> Result<Option<String>, SessionStoreError> {
    let len = fs::symlink_metadata(path)
        .map_err(|source| SessionStoreError::Io {
            path: path.to_path_buf(),
            source,
        })?
        .len();
    // A file within the whole-file cap is scanned whole by `summarize`, so the id check must see
    // the same region: stopping at the head window would miss a header that follows more than
    // one window of leading malformed lines and hide the session from every id lookup, while
    // windowed files must stay inside the head window `summarize` reads.
    let budget = if len > MAX_LIST_SCAN_FILE_BYTES {
        MAX_LIST_SCAN_WINDOW_BYTES
    } else {
        MAX_LIST_SCAN_FILE_BYTES
    };
    let mut file = JsonlFile::open(path)?;
    let mut remaining = budget;
    while let Some((read, line)) = file.read_complete_line(path, buffer, remaining)? {
        remaining = remaining.saturating_sub(read as u64);
        let Some(header) = parse_session_header(line) else {
            continue;
        };
        if let Some(id) = header.id {
            return Ok(Some(id));
        }
        // A `session` record without a usable id is not authoritative: keep searching within
        // the same budget for a later valid header.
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
    Err(SessionStoreError::SessionNotFound {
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
        Err(SessionStoreError::SessionNotFound { .. }) => return Ok(None),
        Err(error) => return Err(error),
    };
    Ok(summarize(&path, MAX_LIST_SCAN_FILE_BYTES)?
        .0
        .filter(|summary| summary.native_session_id == native_session_id))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::ffi::OsString;
    use std::path::Path;

    use super::{
        JsonlFile, list_sessions, read_transcript, read_transcript_with_hook, scan_window,
        sessions_dir, summarize_with_hook,
    };
    use crate::{
        HARNESS_PI, MAX_LIST_SCAN_FILE_BYTES, MAX_LIST_SCAN_TOTAL_BYTES, NativePart,
        NativeSessionSummary, NativeUsage,
    };
    use pretty_assertions::assert_eq;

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
        // Generation pins the pre-read symlink_metadata stamp plus the active leaf id.
        let meta = std::fs::symlink_metadata(&file).unwrap();
        let mtime = meta
            .modified()
            .ok()
            .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        assert_eq!(read.generation, format!("pi:{}:{mtime}:tr_1", meta.len()));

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

    /// A write landing between the generation stamp and the parse shows up in the entries and
    /// the active leaf id, but the stamp inside the token stays the pre-read one, so the next
    /// page detects the drift. Taking the stamp after the parse fails this test deterministically.
    #[test]
    fn generation_stamp_is_taken_before_parsing() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("--C--repo--");
        std::fs::create_dir_all(&project).unwrap();
        let id = "race-session";
        let file = project.join(format!("2026-01-01T00-00-00-000Z_{id}.jsonl"));
        let lines = [
            r#"{"type":"session","version":3,"id":"race-session","timestamp":"2026-01-01T00:00:00Z","cwd":"C:\\repo"}"#,
            r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-01-01T00:00:01Z","message":{"role":"user","content":"first"}}"#,
            r#"{"type":"message","id":"a1","parentId":"u1","timestamp":"2026-01-01T00:00:02Z","message":{"role":"assistant","content":"second"}}"#,
        ];
        std::fs::write(&file, format!("{}\n", lines.join("\n"))).unwrap();
        let meta = std::fs::symlink_metadata(&file).unwrap();
        let mtime = meta
            .modified()
            .ok()
            .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let pre_read_stamp = format!("{}:{mtime}", meta.len());
        let read = read_transcript_with_hook(dir.path(), id, 0, 50, || {
            // A new active leaf lands after the stamp was taken but before the parse.
            let mut extended = lines.to_vec();
            extended.push(
                r#"{"type":"message","id":"a_late","parentId":"a1","timestamp":"2026-01-01T00:00:03Z","message":{"role":"assistant","content":"late"}}"#,
            );
            std::fs::write(&file, format!("{}\n", extended.join("\n"))).unwrap();
        })
        .unwrap();
        // The parse observed the mid-read write (new leaf and entry), while the stamp inside
        // the token is still the pre-read one: the next page compares against it and drifts.
        assert_eq!(read.generation, format!("pi:{pre_read_stamp}:a_late"));
        assert_eq!(read.transcript.entries.len(), 3);
        assert_eq!(
            read.transcript.entries[2].parts[0],
            NativePart::Text {
                text: "late".to_owned()
            }
        );
    }

    /// A `session` header behind leading non-session records is still authoritative: a file
    /// named with id `a` whose header says `b` must never serve `b`'s transcript under `a`,
    /// while a matching header behind the same kind of leading records still resolves.
    #[test]
    fn header_behind_leading_records_still_governs_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("--C--repo--");
        std::fs::create_dir_all(&project).unwrap();
        // Filename id `a`, but the header (after a leading non-session record) says `b`.
        let conflicting = project.join("2026-01-01T00-00-00-000Z_a.jsonl");
        std::fs::write(
            &conflicting,
            concat!(
                r#"{"type":"model_change","id":"m1","parentId":null,"timestamp":"2026-01-01T00:00:00Z","provider":"magpie","modelId":"glm-5.4"}"#,
                "\n",
                r#"{"type":"session","version":3,"id":"b","timestamp":"2026-01-01T00:00:01Z","cwd":"C:\\repo"}"#,
                "\n",
                r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-01-01T00:00:02Z","message":{"role":"user","content":"b content"}}"#,
                "\n",
            ),
        )
        .unwrap();
        // Filename id `c` with a matching header behind the same kind of leading record.
        let matching = project.join("2026-01-01T00-00-01-000Z_c.jsonl");
        std::fs::write(
            &matching,
            concat!(
                r#"{"type":"model_change","id":"m2","parentId":null,"timestamp":"2026-01-01T00:00:03Z","provider":"magpie","modelId":"glm-5.4"}"#,
                "\n",
                r#"{"type":"session","version":3,"id":"c","timestamp":"2026-01-01T00:00:04Z","cwd":"C:\\repo"}"#,
                "\n",
                r#"{"type":"message","id":"u2","parentId":null,"timestamp":"2026-01-01T00:00:05Z","message":{"role":"user","content":"c content"}}"#,
                "\n",
            ),
        )
        .unwrap();

        // Looking up `a` must not return `b`'s file, summary, or transcript.
        assert!(read_transcript(dir.path(), "a", 0, 50).is_err());
        assert!(super::session_summary(dir.path(), "a").unwrap().is_none());
        // `b` resolves to the same file through its authoritative header id.
        let read_b = read_transcript(dir.path(), "b", 0, 50).unwrap();
        assert_eq!(read_b.transcript.entries.len(), 1);
        assert_eq!(
            read_b.transcript.entries[0].parts[0],
            NativePart::Text {
                text: "b content".to_owned()
            }
        );
        // A matching header behind leading records still resolves under its own id.
        let read_c = read_transcript(dir.path(), "c", 0, 50).unwrap();
        assert_eq!(read_c.transcript.entries.len(), 1);
        assert_eq!(
            read_c.transcript.entries[0].parts[0],
            NativePart::Text {
                text: "c content".to_owned()
            }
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
        assert_eq!(
            listed[0].created_at.as_deref(),
            Some("2026-01-01T01:00:00Z")
        );
        assert_eq!(
            listed[0].updated_at.as_deref(),
            Some("2026-01-01T01:05:00Z")
        );
        assert_eq!(listed[1].native_session_id, "plus8");
        assert_eq!(
            listed[1].created_at.as_deref(),
            Some("2025-12-31T18:00:00Z")
        );
        assert_eq!(
            listed[1].updated_at.as_deref(),
            Some("2025-12-31T18:01:00Z")
        );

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
        assert_eq!(
            super::session_summary(dir.path(), "filename-id").unwrap(),
            None
        );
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

    /// A file within the whole-file scan cap is scanned whole by `summarize`, so the header id
    /// check must read as far as `summarize` does: a `session` header that follows more than one
    /// head window of leading malformed lines must still be found, or the session disappears from
    /// every id lookup while the list still shows it.
    #[test]
    fn header_id_check_scans_the_whole_file_within_the_scan_cap() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("--C--repo--");
        std::fs::create_dir_all(&project).unwrap();
        // Leading malformed lines consume more than one head window before the header appears,
        // while the whole file stays inside `MAX_LIST_SCAN_FILE_BYTES`.
        let filler = format!("{}\n", "x".repeat(1024));
        let leading = filler.repeat((crate::MAX_LIST_SCAN_WINDOW_BYTES / 1024 + 512) as usize);
        assert!(leading.len() as u64 > crate::MAX_LIST_SCAN_WINDOW_BYTES);
        let body = format!(
            "{leading}{}\n{}\n",
            r#"{"type":"session","version":3,"id":"late-header","timestamp":"2026-11-29T11:26:53Z","cwd":"C:\\repo"}"#,
            r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-11-29T11:26:54Z","message":{"role":"user","content":"hi"}}"#,
        );
        assert!(body.len() as u64 <= crate::MAX_LIST_SCAN_FILE_BYTES);
        // The filename id differs from the header id, so only a header read that reaches past the
        // head window can resolve the authoritative id.
        std::fs::write(
            project.join("2026-11-29T11-26-53-957Z_filename-id.jsonl"),
            body,
        )
        .unwrap();

        // The list reads the whole file and already sees the header id.
        let listed = list_sessions(dir.path()).unwrap().sessions;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].native_session_id, "late-header");

        // Id lookup must agree with the list instead of treating the file as header-less.
        let summary = super::session_summary(dir.path(), "late-header")
            .unwrap()
            .expect("late-header summary");
        assert_eq!(summary.native_session_id, "late-header");
        assert_eq!(summary.cwd, "C:\\repo");
        // The filename id stays unusable: the header id is authoritative.
        assert_eq!(
            super::session_summary(dir.path(), "filename-id").unwrap(),
            None
        );
    }

    /// The first session header's `cwd` wins; a later header cannot overwrite it.
    #[test]
    fn first_cwd_in_scan_wins_over_later_headers() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("--C--repo--");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("2026-01-01T00-00-00-000Z_first.jsonl"),
            concat!(
                r#"{"type":"session","version":3,"id":"first","timestamp":"2026-01-01T00:00:00Z","cwd":"C:\\first"}"#,
                "\n",
                r#"{"type":"session","version":3,"id":"second","timestamp":"2026-01-01T00:00:01Z","cwd":"C:\\second"}"#,
                "\n",
                r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-01-01T00:00:02Z","message":{"role":"user","content":"hi"}}"#,
                "\n",
            ),
        )
        .unwrap();
        let listed = list_sessions(dir.path()).unwrap().sessions;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].native_session_id, "first");
        assert_eq!(listed[0].cwd, "C:\\first");
    }

    /// A session header whose unrelated field types do not fit the full summary record (for
    /// example a numeric `timestamp`) still supplies the authoritative id and cwd across list,
    /// summary, and transcript entry points through the shared minimal header parser.
    #[test]
    fn session_header_with_unexpected_field_types_keeps_authoritative_identity() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("--C--repo--");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("2026-01-01T00-00-00-000Z_filename-id.jsonl"),
            concat!(
                r#"{"type":"session","version":3,"id":"header-id","timestamp":123,"cwd":"C:\\repo-a"}"#,
                "\n",
                r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-01-01T00:00:02Z","message":{"role":"user","content":"from header"}}"#,
                "\n",
            ),
        )
        .unwrap();

        let listed = list_sessions(dir.path()).unwrap().sessions;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].native_session_id, "header-id");
        assert_eq!(listed[0].cwd, "C:\\repo-a");

        let summary = super::session_summary(dir.path(), "header-id")
            .unwrap()
            .expect("header-id summary");
        assert_eq!(summary.native_session_id, "header-id");
        assert_eq!(summary.cwd, "C:\\repo-a");
        assert_eq!(
            super::session_summary(dir.path(), "filename-id").unwrap(),
            None
        );
        assert!(read_transcript(dir.path(), "filename-id", 0, 10).is_err());
        assert_eq!(
            read_transcript(dir.path(), "header-id", 0, 10)
                .unwrap()
                .transcript
                .entries
                .len(),
            1
        );
    }

    /// A `type: "session"` record without a usable id is not authoritative: list, summary, and
    /// transcript keep searching within the header budget and agree on the later valid header.
    #[test]
    fn session_header_without_id_is_skipped_for_later_valid_header() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("--C--repo--");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("2026-01-01T00-00-00-000Z_filename-id.jsonl"),
            concat!(
                r#"{"type":"session"}"#,
                "\n",
                r#"{"type":"session","version":3,"id":"real-id","timestamp":"2026-01-01T00:00:01Z","cwd":"C:\\repo"}"#,
                "\n",
                r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-01-01T00:00:02Z","message":{"role":"user","content":"hello"}}"#,
                "\n",
            ),
        )
        .unwrap();

        let listed = list_sessions(dir.path()).unwrap().sessions;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].native_session_id, "real-id");
        assert_eq!(listed[0].cwd, "C:\\repo");
        assert!(
            super::session_summary(dir.path(), "real-id")
                .unwrap()
                .is_some()
        );
        assert_eq!(
            super::session_summary(dir.path(), "filename-id").unwrap(),
            None
        );
        assert_eq!(
            read_transcript(dir.path(), "real-id", 0, 10)
                .unwrap()
                .transcript
                .entries
                .len(),
            1
        );
        assert!(read_transcript(dir.path(), "filename-id", 0, 10).is_err());
    }

    /// A row whose summary fields fail to deserialize (for example `usage.input` is a string)
    /// still keeps its `id`/`parentId` tree link, so a linear chain is not overcounted as two
    /// branches and whole-file stats do not claim a false exact value.
    #[test]
    fn malformed_summary_usage_preserves_tree_links() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("--C--repo--");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("2026-01-01T00-00-00-000Z_linear.jsonl"),
            concat!(
                r#"{"type":"session","version":3,"id":"linear","timestamp":"2026-01-01T00:00:00Z","cwd":"C:\\repo"}"#,
                "\n",
                r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-01-01T00:00:01Z","message":{"role":"user","content":"start"}}"#,
                "\n",
                r#"{"type":"message","id":"a1","parentId":"u1","timestamp":"2026-01-01T00:00:02Z","message":{"role":"assistant","model":"m","content":[{"type":"text","text":"middle"}],"usage":{"input":"not-a-number","output":2}}}"#,
                "\n",
                r#"{"type":"message","id":"a2","parentId":"a1","timestamp":"2026-01-01T00:00:03Z","message":{"role":"assistant","model":"m","content":[{"type":"text","text":"end"}],"usage":{"input":5,"output":2}}}"#,
                "\n",
            ),
        )
        .unwrap();
        let listed = list_sessions(dir.path()).unwrap().sessions;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].native_session_id, "linear");
        assert_eq!(listed[0].branch_count, 1);
        assert!(!listed[0].stats_truncated);
    }

    /// The list tail window opened before a concurrent append stops at the remaining per-file
    /// budget (the discarded fragment included) and charges the full 8 MiB cap.
    #[test]
    fn list_tail_window_growth_after_open_stays_within_the_file_budget() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("--C--repo--");
        std::fs::create_dir_all(&project).unwrap();
        let header = serde_json::json!({
            "type": "session", "version": 3, "id": "grow",
            "timestamp": "2026-01-01T00:00:00Z", "cwd": "C:\\repo"
        });
        let huge = serde_json::json!({
            "type": "message", "id": "m_huge", "parentId": "m_head",
            "timestamp": "2026-01-01T00:00:01Z",
            "message": {"role": "assistant", "model": "m",
                "content": [{"type": "text", "text": "x".repeat(10 * 1024 * 1024)}]}
        });
        let tail_user = serde_json::json!({
            "type": "message", "id": "u_tail", "parentId": "m_huge",
            "timestamp": "2026-01-01T00:00:02Z",
            "message": {"role": "user", "content": [{"type": "text", "text": "tail q"}]}
        });
        let tail_assistant = serde_json::json!({
            "type": "message", "id": "a_tail", "parentId": "u_tail",
            "timestamp": "2026-01-01T00:00:03Z",
            "message": {"role": "assistant", "model": "m",
                "content": [{"type": "text", "text": "tail a"}],
                "usage": {"input": 7, "output": 2}}
        });
        let mut body = String::new();
        for line in [header, huge, tail_user, tail_assistant] {
            body.push_str(&line.to_string());
            body.push('\n');
        }
        assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
        let path = project.join("2026-01-01T00-00-00-000Z_grow.jsonl");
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
                    "type": "message", "id": "a_late", "parentId": "a_tail",
                    "timestamp": "2099-01-01T00:00:00Z",
                    "message": {"role": "assistant", "model": "m",
                        "content": [{"type": "text", "text": "late"}],
                        "usage": {"input": 999, "output": 999}}
                })
            )
            .unwrap();
        })
        .unwrap();
        assert_eq!(consumed, MAX_LIST_SCAN_FILE_BYTES);
        let summary = summary.unwrap();
        assert!(summary.stats_truncated);
        assert_eq!(summary.cwd, "C:\\repo");
        assert_eq!(summary.updated_at.as_deref(), Some("2026-01-01T00:00:03Z"));
        assert_eq!(summary.usage.input_tokens, 7);
        assert_eq!(summary.message_count, 2);
        assert_eq!(summary.branch_count, 1);
    }

    /// Removing or renaming a Pi session file while its scan is running must not fail the
    /// list: the exit size check reads the open handle, and the rest of the sessions still show.
    #[test]
    fn list_survives_session_files_deleted_or_renamed_mid_scan() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("--C--repo--");
        std::fs::create_dir_all(&project).unwrap();
        let deleted = project.join("2026-01-01T00-00-00-000Z_deleted.jsonl");
        let renamed = project.join("2026-01-01T00-00-00-001Z_renamed.jsonl");
        let survivor = project.join("2026-01-01T00-00-00-002Z_survivor.jsonl");
        let paths = [
            (&deleted, "deleted"),
            (&renamed, "renamed"),
            (&survivor, "survivor"),
        ];
        for (path, id) in paths {
            let body = format!(
                concat!(
                    "{{\"type\":\"session\",\"version\":3,\"id\":\"{id}\",\"timestamp\":\"2026-01-01T00:00:00Z\",\"cwd\":\"C:\\\\repo\"}}\n",
                    "{{\"type\":\"message\",\"id\":\"u1\",\"parentId\":null,\"timestamp\":\"2026-01-01T00:00:01Z\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"text\",\"text\":\"{id} question\"}}]}}}}\n",
                ),
                id = id
            );
            std::fs::write(path, body).unwrap();
        }
        let moved = project.join("renamed.moved");
        let deleted_hook = deleted.clone();
        let renamed_hook = renamed.clone();
        let moved_hook = moved.clone();
        let read = super::list_sessions_with_budget_and_hook(
            dir.path(),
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
            assert_eq!(summary.cwd, "C:\\repo");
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
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("--C--repo--");
        std::fs::create_dir_all(&project).unwrap();
        let pending = project.join("2026-01-01T00-00-00-002Z_pending.jsonl");
        let survivor = project.join("2026-01-01T00-00-00-001Z_survivor.jsonl");
        let trigger = project.join("2026-01-01T00-00-00-000Z_trigger.jsonl");
        for (path, id) in [
            (&pending, "pending"),
            (&survivor, "survivor"),
            (&trigger, "trigger"),
        ] {
            let body = format!(
                concat!(
                    "{{\"type\":\"session\",\"version\":3,\"id\":\"{id}\",\"timestamp\":\"2026-01-01T00:00:00Z\",\"cwd\":\"C:\\\\repo\"}}\n",
                    "{{\"type\":\"message\",\"id\":\"u1\",\"parentId\":null,\"timestamp\":\"2026-01-01T00:00:01Z\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"text\",\"text\":\"{id} question\"}}]}}}}\n",
                ),
                id = id
            );
            std::fs::write(path, body).unwrap();
        }
        let pending_hook = pending.clone();
        let trigger_hook = trigger.clone();
        let read = super::list_sessions_with_budget_and_hook(
            dir.path(),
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
        assert_eq!(ids, vec!["survivor", "trigger"]);
        assert!(!pending.exists());
        assert!(survivor.exists());
        assert!(trigger.exists());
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
        let outside_file = outside
            .path()
            .join("2026-11-29T11-26-53-957Z_escaped.jsonl");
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

        assert_eq!(list_sessions(dir.path()).unwrap().sessions, Vec::new());
    }

    /// A symlinked `*.jsonl` file directly under the sessions root is skipped rather than
    /// followed outside the store.
    #[test]
    fn skips_symlinked_top_level_session_file() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside
            .path()
            .join("2026-11-29T11-26-53-957Z_escaped.jsonl");
        std::fs::write(
            &outside_file,
            r#"{"type":"session","version":3,"id":"escaped","timestamp":"2026-11-29T11:26:53Z","cwd":"C:\\outside"}"#,
        )
        .unwrap();
        let link = dir.path().join("2026-11-29T11-26-53-957Z_escaped.jsonl");
        #[cfg(windows)]
        let result = std::os::windows::fs::symlink_file(&outside_file, &link);
        #[cfg(unix)]
        let result = std::os::unix::fs::symlink(&outside_file, &link);
        if let Err(err) = result {
            if err.kind() == std::io::ErrorKind::PermissionDenied
                || err.raw_os_error() == Some(1314)
            {
                return;
            }
            panic!("unexpected symlink error: {err}");
        }

        assert_eq!(list_sessions(dir.path()).unwrap().sessions, Vec::new());
    }

    /// The window budget charges the bytes already scanned: a line that fits the whole window
    /// but not what is left of it must stay unread, so a scan can never run past its budget.
    #[test]
    fn scan_window_charges_already_scanned_bytes_against_the_budget() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("budget.jsonl");
        let header = r#"{"type":"session","version":3,"id":"budget","timestamp":"2026-01-01T00:00:00Z","cwd":"C:\\repo"}"#;
        let header_len = header.len() as u64 + 1;
        let budget = header_len + 400;
        let remaining = budget - header_len;
        let second = assistant_line_of_len(remaining + 10);
        let second_len = second.len() as u64 + 1;
        assert!(second_len > remaining, "second line must overflow the rest");
        assert!(
            second_len <= budget,
            "second line must fit the whole window"
        );
        std::fs::write(&path, format!("{header}\n{second}\n")).unwrap();

        let mut file = JsonlFile::open(&path).unwrap();
        let mut summary = summary_for(&path);
        let mut entry_ids = HashSet::new();
        let mut parent_ids = HashSet::new();
        scan_window(
            &mut file,
            &path,
            &mut summary,
            Some(&mut entry_ids),
            &mut parent_ids,
            budget,
            /*identity*/ true,
        )
        .unwrap();
        assert_eq!(summary.cwd, "C:\\repo");
        assert_eq!(summary.message_count, 0);
        assert_eq!(summary.usage, NativeUsage::default());
    }

    /// A line that exactly fills the remaining budget is still scanned: the boundary is
    /// inclusive, so an off-by-one budget check cannot drop the last in-window line.
    #[test]
    fn scan_window_reads_a_line_that_exactly_fills_the_remaining_budget() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("exact.jsonl");
        let header = r#"{"type":"session","version":3,"id":"exact","timestamp":"2026-01-01T00:00:00Z","cwd":"C:\\repo"}"#;
        let header_len = header.len() as u64 + 1;
        let budget = header_len + 400;
        let second = assistant_line_of_len(budget - header_len);
        std::fs::write(&path, format!("{header}\n{second}\n")).unwrap();

        let mut file = JsonlFile::open(&path).unwrap();
        let mut summary = summary_for(&path);
        let mut entry_ids = HashSet::new();
        let mut parent_ids = HashSet::new();
        scan_window(
            &mut file,
            &path,
            &mut summary,
            Some(&mut entry_ids),
            &mut parent_ids,
            budget,
            /*identity*/ true,
        )
        .unwrap();
        assert_eq!(summary.message_count, 1);
        assert_eq!(summary.usage.input_tokens, 11);
    }

    /// Builds a Pi assistant message line whose serialized length is exactly `len` bytes
    /// including its trailing newline, carrying usage so a read can be observed.
    fn assistant_line_of_len(len: u64) -> String {
        let build = |filler: usize| {
            serde_json::json!({
                "type": "message", "id": "a1", "parentId": null,
                "timestamp": "2026-01-01T00:00:01Z",
                "message": {"role": "assistant", "model": "m",
                    "content": [{"type": "text", "text": "x".repeat(filler)}],
                    "usage": {"input": 11, "output": 0}}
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
            harness: HARNESS_PI.to_owned(),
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
}
