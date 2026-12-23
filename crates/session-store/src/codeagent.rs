//! Read-only access to CodeAgentCLI's append-only JSONL session store.
//!
//! Layout: `<CODEAGENT3_CONFIG_DIR | ~/.cac>/projects/<encoded-cwd>/<session-uuid>.jsonl`, with
//! subagent transcripts in a sibling `<session-uuid>/subagents/agent-<agentId>.jsonl` directory
//! (each beside a `.meta.json` sidecar whose `description` is read as the subagent's display
//! label while the file stem stays the grouping id). The encoded directory name is
//! a lossy projection of the cwd (`[^a-zA-Z0-9]` -> `-`) and is never decoded: the authoritative
//! `cwd` is read from the records themselves.
//!
//! Record shapes verified on a real machine (CodeAgentCLI `1.2615.02.05`, Windows; circus#1726):
//! - Timestamps mix local offsets (`+08:00` on system/user rows) and UTC (`Z` on assistant rows);
//!   both normalize to UTC RFC 3339 before ordering.
//! - One assistant `message.id` streams across several JSONL lines (distinct `uuid`s); chunks of
//!   one message merge into a single transcript entry. The FIRST chunk carries zero usage and
//!   the real counters land on the LAST chunk, so usage is counted once per message id taking
//!   the last observed chunk (unlike Claude Code, which repeats the full usage on every chunk).
//! - `type:"user"` is overloaded: genuine prompts carry `isUserPrompt:true`, tool results carry a
//!   top-level `toolUseResult` (main session) or only `tool_result` content blocks (subagent
//!   transcripts), injected prompts carry neither flag.
//! - `file-history-snapshot` rows embed file backups and `system/stop_hook_summary` rows are
//!   bookkeeping; neither is a conversation turn. Large tool outputs spill to
//!   `<session-uuid>/tool-results/<name>.txt` while the record keeps a pointer plus a 2KB
//!   preview; the preview is rendered as-is and the spill file is never read.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::fs_util::{is_real_dir, is_real_file, project_jsonl_files as session_files};
use crate::json::{CompleteLine, JsonlFile, parse_line};
use crate::timestamp::{cmp_optional_timestamp, normalize_utc_rfc3339};
use crate::{
    HARNESS_CODEAGENTCLI, ListTruncationReason, MAX_LIST_SCAN_FILE_BYTES,
    MAX_LIST_SCAN_TOTAL_BYTES, MAX_LIST_SCAN_WINDOW_BYTES, NativeSessionSummary, NativeUsage,
    SessionListRead, SessionStoreError, user_prompt_line,
};

mod transcript;

use self::transcript::UsageByMessage;
pub(super) use self::transcript::read_transcript;
pub(crate) use self::transcript::{
    collect_transcript_session, parse_collected_transcript, subagent_description,
};

/// Resolves the CodeAgentCLI data root the same way the CLI does: `$CODEAGENT3_CONFIG_DIR`,
/// else `~/.cac`. Variables are read through `lookup` so tests can inject an environment.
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

/// Prompt fallbacks collected while scanning: CodeAgentCLI marks genuine prompts with
/// `isUserPrompt`, but injected or older records may lack the flag, and `last-prompt` records
/// cache the newest prompt text.
#[derive(Default)]
struct PromptFallbacks {
    plain_user: Option<String>,
    last_prompt: Option<String>,
}

/// Derives the list columns of one session file within the list-scan budget (root ADR D6).
///
/// Files up to [`MAX_LIST_SCAN_FILE_BYTES`] are scanned whole and their stats are exact only
/// when the reader reaches end of file in the same pass; a budget stop discards the
/// provisional counters and marks the row lower-bound. Larger files are read as a head
/// window plus a tail window (last activity); counts and usage accumulated across the two
/// windows are lower bounds and the summary is marked `stats_truncated`. Identity columns
/// (title, first prompt and its fallbacks, created time) come only from the head window (or
/// from every line of a full in-budget scan), never from the tail pass; `cwd` may fall back
/// to the tail so a windowed row stays identifiable. `scan_budget` caps the total bytes this
/// call may consume (the harness list's remaining budget), so concurrent appends can never
/// push actual scanning past it; the returned byte count is what the caller charges.
fn summarize(
    path: &Path,
    scan_budget: u64,
) -> Result<(Option<NativeSessionSummary>, u64), SessionStoreError> {
    summarize_inner(path, scan_budget, || {})
}

/// Summarize with a test hook between opening the file and reading it, so byte charging can
/// be exercised against a file that grows after the open (circus#1960 review).
#[cfg(test)]
fn summarize_with_hook(
    path: &Path,
    scan_budget: u64,
    after_open: impl FnOnce(),
) -> Result<(Option<NativeSessionSummary>, u64), SessionStoreError> {
    summarize_inner(path, scan_budget, after_open)
}

fn summarize_inner(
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
        harness: HARNESS_CODEAGENTCLI.to_owned(),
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
    let mut usage_by_message = UsageByMessage::default();
    let mut fallbacks = PromptFallbacks::default();
    let windowed = len > MAX_LIST_SCAN_FILE_BYTES;
    let (consumed, exact) = if windowed {
        let mut head = JsonlFile::open(path)?;
        after_open();
        let (head_bytes, _) = scan_window(
            &mut head,
            path,
            &mut summary,
            &mut usage_by_message,
            &mut fallbacks,
            ScanPolicy {
                byte_budget: MAX_LIST_SCAN_WINDOW_BYTES.min(scan_budget),
                identity_lines: usize::MAX,
                collect_usage: false,
            },
        )?;
        // The tail window itself is capped by the remaining harness budget, so the open's
        // fragment skip can never consume bytes the budget cannot cover.
        let tail_window = MAX_LIST_SCAN_WINDOW_BYTES.min(scan_budget.saturating_sub(head_bytes));
        let (mut tail, _, tail_skipped) = JsonlFile::open_tail(path, tail_window)?;
        let (tail_bytes, _) = scan_window(
            &mut tail,
            path,
            &mut summary,
            &mut usage_by_message,
            &mut fallbacks,
            ScanPolicy {
                byte_budget: tail_window.saturating_sub(tail_skipped),
                identity_lines: 0,
                collect_usage: true,
            },
        )?;
        (
            head_bytes
                .saturating_add(tail_skipped)
                .saturating_add(tail_bytes),
            false,
        )
    } else {
        let mut file = JsonlFile::open(path)?;
        after_open();
        scan_window(
            &mut file,
            path,
            &mut summary,
            &mut usage_by_message,
            &mut fallbacks,
            ScanPolicy {
                byte_budget: MAX_LIST_SCAN_FILE_BYTES.min(scan_budget),
                identity_lines: usize::MAX,
                collect_usage: true,
            },
        )?
    };
    // A full scan's stats are exact only when the reader reached end of file in the same
    // pass: a budget stop leaves complete records unread, so the provisional counters are
    // discarded and the row is marked lower-bound. An in-flight trailing fragment (no
    // newline) still proves end of file. A budget exhausted exactly at the file's end is
    // conservatively treated as a budget stop: exactness is decided without any read past
    // the budget (root ADR D6).
    if !windowed && !exact {
        usage_by_message = UsageByMessage::default();
        summary.usage.cost_usd = None;
    }
    summary.stats_truncated = !exact;
    let cost_usd = summary.usage.cost_usd;
    summary.usage = usage_by_message.total();
    summary.usage.cost_usd = cost_usd;
    if summary.first_prompt.is_none() {
        summary.first_prompt = fallbacks.plain_user.or(fallbacks.last_prompt);
    }
    // A file with no cwd and no timestamp is not a session transcript (for example a stray
    // index file); skip it rather than show an empty row. A windowed file is never dropped for
    // missing identity (root ADR D6): the row stays with its file-name id and `stats_truncated`.
    if !windowed && summary.cwd.is_empty() && summary.created_at.is_none() {
        return Ok((None, consumed));
    }
    summary.subagent_count = count_subagents(path)?;
    Ok((Some(summary), consumed))
}

/// Per-pass scan policy: the byte budget, how many leading lines contribute identity columns
/// (0 = none), and whether usage counters are collected (false for a windowed head pass).
struct ScanPolicy {
    byte_budget: u64,
    identity_lines: usize,
    collect_usage: bool,
}

/// Scans complete lines into the summary until the policy's byte budget is consumed, skipped malformed
/// lines included, so a file of bad lines cannot extend the scan past the budget.
///
/// Identity columns (title, first prompt and its fallbacks, created time) are read only on
/// the identity pass: every line of the head window (and of a full in-budget scan), never the
/// tail pass (`identity_lines` 0), per root ADR D6. `cwd` is the one identity column that may
/// fall back to the tail so a windowed row stays identifiable. Last activity, message counts
/// and last-chunk usage accumulate on every pass, so a tail window can follow a head window
/// without double-counting shared message ids.
///
/// Returns `(charged, reached_eof)`: `charged` is the conservative budget upper bound (bytes
/// consumed plus everything skipped or budget-exhausted, bounded by the file's size at exit);
/// `reached_eof` is the reader's own stop reason, which is what decides a full scan's
/// exactness without any probe read past the budget.
fn scan_window(
    file: &mut JsonlFile,
    path: &Path,
    summary: &mut NativeSessionSummary,
    usage_by_message: &mut UsageByMessage,
    fallbacks: &mut PromptFallbacks,
    policy: ScanPolicy,
) -> Result<(u64, bool), SessionStoreError> {
    let mut buffer = Vec::new();
    let mut scanned = 0usize;
    let mut bytes = 0u64;
    let reached_eof = loop {
        let line = match file.read_complete_line_bounded(
            path,
            &mut buffer,
            policy.byte_budget.saturating_sub(bytes),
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
        let text = |key: &str| record.get(key).and_then(Value::as_str);
        let identity_pass = policy.identity_lines > 0 && scanned <= policy.identity_lines;
        // `cwd` is identity data, but a windowed file's head window may never reach the record
        // carrying it; filling it on every pass keeps the row identifiable (root ADR D6).
        if summary.cwd.is_empty()
            && let Some(cwd) = text("cwd")
        {
            summary.cwd = cwd.to_owned();
        }
        // Title and first prompt are head-window identity (root ADR D6): a windowed file's
        // tail pass never names the row, even when it carries an ai-title or a genuine prompt.
        if identity_pass
            && text("type") == Some("ai-title")
            && summary.title.is_none()
            && let Some(title) = text("aiTitle").filter(|t| !t.trim().is_empty())
        {
            summary.title = Some(title.to_owned());
        }
        if identity_pass
            && text("type") == Some("user")
            && summary.first_prompt.is_none()
            && !is_tool_result_record(&record)
            && record
                .get("isUserPrompt")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            summary.first_prompt = first_text(record.get("message"));
        }
        if identity_pass
            && summary.created_at.is_none()
            && let Some(timestamp) = text("timestamp")
        {
            summary.created_at = Some(normalize_utc_rfc3339(timestamp));
        }
        // Unmarked user text is a first-prompt fallback and follows the same head-window
        // rule; the user-row model seed is not identity and is collected on every pass.
        if text("type") == Some("user") && !is_tool_result_record(&record) {
            let explicit = record
                .get("isUserPrompt")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if identity_pass && !explicit && fallbacks.plain_user.is_none() {
                fallbacks.plain_user = first_text(record.get("message"));
            }
            if summary.model.is_none() {
                summary.model = record
                    .get("message")
                    .and_then(|message| message.get("model"))
                    .and_then(|model| model.get("modelID"))
                    .and_then(Value::as_str)
                    .filter(|model| !model.trim().is_empty())
                    .map(str::to_owned);
            }
        }
        // Last activity is the newest instant across the scanned windows, not the physically
        // last record: a late-written older timestamp (clock skew) never moves the row back.
        if let Some(timestamp) = text("timestamp") {
            let utc = normalize_utc_rfc3339(timestamp);
            if cmp_optional_timestamp(Some(utc.as_str()), summary.updated_at.as_deref())
                == std::cmp::Ordering::Greater
            {
                summary.updated_at = Some(utc);
            }
        }
        // `last-prompt` caches the newest prompt text; the last one written on the identity
        // pass wins (head-window only for a windowed file, root ADR D6).
        if identity_pass
            && text("type") == Some("last-prompt")
            && let Some(prompt) = text("lastPrompt")
                .or_else(|| text("prompt"))
                .and_then(user_prompt_line)
        {
            fallbacks.last_prompt = Some(prompt);
        }
        // `cost-state` is a running snapshot of the whole session's cost; the last one wins.
        // No real-machine sample exists yet (circus#1726 boundary); parsing stays defensive.
        if text("type") == Some("cost-state")
            && let Some(cost) = record.get("totalCostUSD").and_then(Value::as_f64)
        {
            summary.usage.cost_usd = Some(cost);
        }
        match text("type") {
            Some("user")
                if !is_tool_result_record(&record)
                    && record
                        .get("isUserPrompt")
                        .and_then(Value::as_bool)
                        .unwrap_or(false) =>
            {
                summary.message_count += 1;
            }
            Some("assistant") => {
                if let Some(message) = record.get("message") {
                    let message_id = message.get("id").and_then(Value::as_str);
                    if usage_by_message.observe(
                        message_id,
                        message.get("usage"),
                        policy.collect_usage,
                    ) {
                        summary.message_count += 1;
                    }
                    // The full alias in `_cac_modelId` is authoritative and always wins; the
                    // short `message.model` only seeds the column when nothing better exists,
                    // so a later short-only chunk never downgrades a known full alias.
                    if let Some(full) = record
                        .get("_cac_modelId")
                        .and_then(Value::as_str)
                        .filter(|model| !model.trim().is_empty())
                    {
                        summary.model = Some(full.to_owned());
                    } else if summary.model.is_none()
                        && let Some(short) = message
                            .get("model")
                            .and_then(Value::as_str)
                            .filter(|model| !model.trim().is_empty())
                    {
                        summary.model = Some(short.to_owned());
                    }
                }
            }
            _ => {}
        }
    };
    // Charge a conservative upper bound of what the scan could have consumed: bytes returned
    // plus everything skipped or budget-exhausted without a return. The length is re-read from
    // the open handle at exit so growth during the scan (concurrent appends) is covered, an
    // external agent deleting or renaming the file mid-scan cannot fail the scan with a path
    // lookup error, and the budget caps the charge (circus#2309).
    let len_exit = file.metadata_len(path)?;
    Ok((bytes.max(policy.byte_budget.min(len_exit)), reached_eof))
}

/// Returns true when a `user` record is a tool-result callback rather than human input: either
/// the main session's top-level `toolUseResult` marker, or content made entirely of
/// `tool_result` blocks (the shape subagent transcripts write without the top-level marker).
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

/// Counts subagent transcripts beside a session, excluding internal runs and symlinks.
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
        // Charge the bytes actually consumed, not the admission estimate: a file that grows
        // between the estimate and the scan can never push the total past the budget.
        let (summary, consumed) =
            match summarize_inner(&path, total_budget.saturating_sub(spent), || {
                after_open(&path)
            }) {
                Ok(result) => result,
                // A session the external agent removed after enumeration (or between a
                // windowed file's head open and its tail reopen) is simply gone: skip it but
                // still charge its admission estimate so budget accounting stays conservative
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

/// Locates the session file for `native_session_id` by probing each project directory for
/// `<id>.jsonl` directly. A single lookup never enumerates sibling projects' contents, so an
/// unreadable unrelated project cannot fail a valid lookup; only the projects root itself
/// failing is a store-level error.
fn locate_session_file(
    root: &Path,
    native_session_id: &str,
) -> Result<Option<PathBuf>, SessionStoreError> {
    let file_name = format!("{native_session_id}.jsonl");
    // The id must be a single filename component: a crafted id carrying separators or a drive
    // prefix could otherwise escape the project directory through `join`.
    if native_session_id.is_empty()
        || Path::new(&file_name)
            .file_name()
            .is_none_or(|name| name != file_name.as_str())
    {
        return Ok(None);
    }
    let projects = match fs::read_dir(root) {
        Ok(projects) => projects,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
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
        let candidate = project_path.join(&file_name);
        if is_real_file(&candidate) {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

/// Finds the session file for `native_session_id`, or reports `SessionNotFound` when no
/// project directory carries it.
fn find_session_file(root: &Path, native_session_id: &str) -> Result<PathBuf, SessionStoreError> {
    locate_session_file(root, native_session_id)?.ok_or(SessionStoreError::SessionNotFound {
        path: root.join(native_session_id),
    })
}

/// Summarizes the one session file `native_session_id` names, or `None` when no file carries
/// that id. Only that file is scanned, within the same list-scan windows as the list.
pub(super) fn session_summary(
    root: &Path,
    native_session_id: &str,
) -> Result<Option<NativeSessionSummary>, SessionStoreError> {
    let Some(path) = locate_session_file(root, native_session_id)? else {
        return Ok(None);
    };
    Ok(summarize(&path, MAX_LIST_SCAN_FILE_BYTES)?.0)
}

/// Lists subagent transcript files beside a session. Real-machine names are
/// `agent-<agentId>.jsonl`; the internal-run exclusions below are defensive (no real-machine
/// sample yet, circus#1726 boundary). Symlinks and non-file entries are skipped.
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
                && path.file_stem().is_some_and(|stem| {
                    let stem = stem.to_string_lossy();
                    stem.strip_prefix("agent-").is_some_and(|id| !id.is_empty())
                })
                && path.extension().is_some_and(|ext| ext == "jsonl")
                && !path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("agent-acompact-"))
                && !path.file_name().is_some_and(|name| {
                    name.to_string_lossy().starts_with("agent-asession_memory-")
                })
        })
        .collect::<Vec<_>>();
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::{
        config_dir, list_sessions, read_transcript, session_summary, summarize, summarize_with_hook,
    };
    use crate::{
        MAX_LIST_SCAN_FILE_BYTES, MAX_LIST_SCAN_TOTAL_BYTES, NativePart, SessionStoreError,
    };
    use pretty_assertions::assert_eq;
    use std::ffi::OsString;
    use std::path::Path;

    /// Writes a session file. Like the agent's own files, every line ends with a newline.
    fn write(path: &Path, lines: &[&str]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut contents = lines.join("\n");
        contents.push('\n');
        std::fs::write(path, contents).unwrap();
    }

    /// Precedence honours `CODEAGENT3_CONFIG_DIR`, falling back to `~/.cac`; an empty variable
    /// does not shadow the home directory, and a non-empty one outranks a home that also exists.
    #[test]
    fn resolves_config_dir_with_cli_precedence() {
        let custom = config_dir(&|name| {
            (name == "CODEAGENT3_CONFIG_DIR").then(|| OsString::from("D:/custom/.cac"))
        });
        assert_eq!(custom, Some("D:/custom/.cac".into()));
        // Both present: the environment variable wins over the home directory.
        let both = config_dir(&|name| match name {
            "CODEAGENT3_CONFIG_DIR" => Some(OsString::from("D:/custom/.cac")),
            "USERPROFILE" => Some(OsString::from("C:/Users/me")),
            "HOME" => Some(OsString::from("/home/me")),
            _ => None,
        });
        assert_eq!(both, Some("D:/custom/.cac".into()));
        let home = config_dir(&|name| match name {
            "CODEAGENT3_CONFIG_DIR" => Some(OsString::new()),
            "USERPROFILE" => Some(OsString::from("C:/Users/me")),
            _ => None,
        });
        assert_eq!(home, Some("C:/Users/me/.cac".into()));
        let unix = config_dir(&|name| (name == "HOME").then(|| OsString::from("/home/me")));
        assert_eq!(unix, Some("/home/me/.cac".into()));
    }

    /// Without `isUserPrompt` flags the first plain user text is the fallback prompt; when only
    /// tool results exist, the `last-prompt` cache is the last resort. Tool results never count
    /// as conversation messages.
    #[test]
    fn first_prompt_falls_back_to_plain_user_then_last_prompt() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("plain.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","message":{"role":"user","content":"injected or legacy prompt"}}"#,
            ],
        );
        write(
            &project.join("cached.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","toolUseResult":{"stdout":"ok"},"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#,
                r#"{"type":"last-prompt","lastPrompt":"cached newest prompt","sessionId":"cached"}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        let plain = sessions
            .iter()
            .find(|s| s.native_session_id == "plain")
            .unwrap();
        assert_eq!(
            plain.first_prompt.as_deref(),
            Some("injected or legacy prompt")
        );
        let cached = sessions
            .iter()
            .find(|s| s.native_session_id == "cached")
            .unwrap();
        assert_eq!(cached.first_prompt.as_deref(), Some("cached newest prompt"));
        assert_eq!(cached.message_count, 0);
    }

    /// Orphan sibling directories without a main `.jsonl` and top-level cache files are
    /// tolerated silently (real-machine layout, circus#1726).
    #[test]
    fn orphan_sibling_dirs_and_top_level_cache_files_are_tolerated() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        std::fs::create_dir_all(project.join("orphan").join("subagents")).unwrap();
        std::fs::write(
            root.path().join(".dashboard-recent-sessions-cache.json"),
            "{}",
        )
        .unwrap();
        write(
            &project.join("real.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].native_session_id, "real");
    }

    /// Internal compaction/memory runs and `.meta.json` sidecars never count as subagents and
    /// never merge into the transcript; the visible `agent-<agentId>.jsonl` does.
    #[test]
    fn internal_subagent_runs_and_meta_sidecars_are_excluded() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        let subagents = project.join("s1").join("subagents");
        std::fs::create_dir_all(&subagents).unwrap();
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"delegate"}}"#,
            ],
        );
        let sub_line = r#"{"type":"assistant","uuid":"a1","isSidechain":true,"agentId":"x","timestamp":"2026-12-14T07:00:01Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"sub work"}],"usage":{"input_tokens":5,"output_tokens":2}}}"#;
        write(&subagents.join("agent-x.jsonl"), &[sub_line]);
        write(&subagents.join("agent-acompact-x.jsonl"), &[sub_line]);
        write(
            &subagents.join("agent-asession_memory-x.jsonl"),
            &[sub_line],
        );
        write(&subagents.join("agent-.jsonl"), &[sub_line]);
        std::fs::write(subagents.join("agent-x.meta.json"), "{}").unwrap();
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert_eq!(sessions[0].subagent_count, 1);
        let read = read_transcript(root.path(), "s1", 0, 50).unwrap();
        assert_eq!(read.transcript.entries.len(), 2);
        assert_eq!(
            read.transcript.entries[1].subagent_of.as_deref(),
            Some("agent-x")
        );
        // A sidecar without a description falls back to the stable file stem as the label.
        assert_eq!(
            read.transcript.entries[1].subagent_label.as_deref(),
            Some("agent-x")
        );
        assert_eq!(read.transcript.usage.input_tokens, 5);
    }

    /// Subagent labels prefer the `.meta.json` description but keep the file stem as the stable
    /// grouping id; duplicate descriptions stay separate subagents, and missing, corrupt, or
    /// blank sidecars fall back to the stem.
    #[test]
    fn subagent_labels_prefer_description_and_fall_back_to_the_stem() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        let subagents = project.join("s1").join("subagents");
        std::fs::create_dir_all(&subagents).unwrap();
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T07:00:00Z","isUserPrompt":true,"message":{"role":"user","content":"delegate"}}"#,
            ],
        );
        let sub_line = |agent: &str, second: u32| {
            format!(
                r#"{{"type":"assistant","uuid":"a-{agent}","isSidechain":true,"agentId":"{agent}","timestamp":"2026-12-14T07:00:{second:02}Z","message":{{"id":"m-{agent}","role":"assistant","content":[{{"type":"text","text":"work {agent}"}}]}}}}"#
            )
        };
        for (agent, second) in [("a", 1), ("b", 2), ("c", 3), ("d", 4), ("e", 5)] {
            let line = sub_line(agent, second);
            write(&subagents.join(format!("agent-{agent}.jsonl")), &[&line]);
        }
        // Two subagents share the same description; grouping must still use their distinct stems.
        std::fs::write(
            subagents.join("agent-a.meta.json"),
            r#"{"description":"Recount files","status":"completed"}"#,
        )
        .unwrap();
        std::fs::write(
            subagents.join("agent-b.meta.json"),
            r#"{"description":"Recount files","status":"completed"}"#,
        )
        .unwrap();
        std::fs::write(subagents.join("agent-c.meta.json"), "{not json").unwrap();
        // agent-d has no sidecar at all; agent-e carries only a blank description.
        std::fs::write(
            subagents.join("agent-e.meta.json"),
            r#"{"description":"   "}"#,
        )
        .unwrap();

        let read = read_transcript(root.path(), "s1", 0, 50).unwrap();
        let labels = read
            .transcript
            .entries
            .iter()
            .filter(|entry| entry.subagent_of.is_some())
            .map(|entry| (entry.subagent_of.clone(), entry.subagent_label.clone()))
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            vec![
                (Some("agent-a".to_owned()), Some("Recount files".to_owned())),
                (Some("agent-b".to_owned()), Some("Recount files".to_owned())),
                (Some("agent-c".to_owned()), Some("agent-c".to_owned())),
                (Some("agent-d".to_owned()), Some("agent-d".to_owned())),
                (Some("agent-e".to_owned()), Some("agent-e".to_owned())),
            ]
        );
        // Labels are attached to whichever page an entry lands on, not only the first page.
        let first_page = read_transcript(root.path(), "s1", 0, 2).unwrap();
        assert_eq!(
            first_page.transcript.entries[1].subagent_label.as_deref(),
            Some("Recount files")
        );
        let later_page = read_transcript(root.path(), "s1", 2, 50).unwrap();
        assert!(
            later_page
                .transcript
                .entries
                .iter()
                .all(|entry| entry.subagent_label.is_some())
        );
    }

    /// Sidecars that exceed the 64 KiB read limit or are symbolic links fall back to the file
    /// stem; the bounded no-follow read never consumes the oversized file or the link target.
    #[test]
    fn oversized_and_symlinked_meta_sidecars_fall_back_to_the_stem() {
        fn make_file_symlink(target: &Path, link: &Path) -> bool {
            #[cfg(windows)]
            let result = std::os::windows::fs::symlink_file(target, link);
            #[cfg(not(windows))]
            let result = std::os::unix::fs::symlink(target, link);
            result.is_ok()
        }
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        let subagents = project.join("s1").join("subagents");
        std::fs::create_dir_all(&subagents).unwrap();
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T07:00:00Z","isUserPrompt":true,"message":{"role":"user","content":"delegate"}}"#,
            ],
        );
        let sub_line = |agent: &str, second: u32| {
            format!(
                r#"{{"type":"assistant","uuid":"a-{agent}","isSidechain":true,"agentId":"{agent}","timestamp":"2026-12-14T07:00:{second:02}Z","message":{{"id":"m-{agent}","role":"assistant","content":[{{"type":"text","text":"work {agent}"}}]}}}}"#
            )
        };
        for (agent, second) in [("big", 1), ("link", 2)] {
            let line = sub_line(agent, second);
            write(&subagents.join(format!("agent-{agent}.jsonl")), &[&line]);
        }
        let oversized = format!(
            r#"{{"description":"Too large","padding":"{}"}}"#,
            "x".repeat(64 * 1024)
        );
        std::fs::write(subagents.join("agent-big.meta.json"), oversized).unwrap();
        let target = outside.path().join("target.meta.json");
        std::fs::write(&target, r#"{"description":"Outside link"}"#).unwrap();
        let linked = make_file_symlink(&target, &subagents.join("agent-link.meta.json"));
        if !linked {
            eprintln!("symlink creation not permitted on this host; link target stays unread");
        }

        let read = read_transcript(root.path(), "s1", 0, 50).unwrap();
        let labels = read
            .transcript
            .entries
            .iter()
            .filter(|entry| entry.subagent_of.is_some())
            .map(|entry| (entry.subagent_of.clone(), entry.subagent_label.clone()))
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            vec![
                (Some("agent-big".to_owned()), Some("agent-big".to_owned())),
                (Some("agent-link".to_owned()), Some("agent-link".to_owned())),
            ]
        );
    }

    /// Local-offset (`+08:00`) and UTC (`Z`) timestamps order by instant, not wall-clock digits.
    #[test]
    fn mixed_offset_timestamps_order_sessions_newest_first() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        // 15:30+08:00 == 07:30Z, older than 08:00Z despite the larger wall-clock digits.
        write(
            &project.join("local.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:30:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"older"}}"#,
            ],
        );
        write(
            &project.join("utc.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T08:00:00Z","isUserPrompt":true,"message":{"role":"user","content":"newer"}}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert_eq!(sessions[0].native_session_id, "utc");
        assert_eq!(sessions[1].native_session_id, "local");
    }

    /// An unknown id lists nothing and reads as `SessionNotFound`, never a panic.
    #[test]
    fn unknown_session_id_is_not_found() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#,
            ],
        );
        assert!(session_summary(root.path(), "missing").unwrap().is_none());
        let error = read_transcript(root.path(), "missing", 0, 50).unwrap_err();
        assert!(matches!(error, SessionStoreError::SessionNotFound { .. }));
    }

    /// The full alias in `_cac_modelId` outranks the short `message.model`; without it the
    /// short name is the fallback, and a user row's `message.model.modelID` seeds the column.
    #[test]
    fn model_prefers_full_alias_over_short_name() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello","model":{"modelID":"full-alias","providerID":"openai"}}}"#,
                r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","_cac_modelId":"full-alias","message":{"id":"m1","role":"assistant","model":"short","content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":1,"output_tokens":1}}}"#,
            ],
        );
        write(
            &project.join("s2.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#,
                r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","message":{"id":"m1","role":"assistant","model":"short-only","content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":1,"output_tokens":1}}}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        let s1 = sessions
            .iter()
            .find(|s| s.native_session_id == "s1")
            .unwrap();
        assert_eq!(s1.model.as_deref(), Some("full-alias"));
        let s2 = sessions
            .iter()
            .find(|s| s.native_session_id == "s2")
            .unwrap();
        assert_eq!(s2.model.as_deref(), Some("short-only"));
    }

    /// A later streamed chunk without a usage object never erases the counters an earlier
    /// chunk already carried (defensive; real-machine last chunks always carry usage).
    #[test]
    fn later_chunk_without_usage_keeps_the_earlier_counters() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#,
                r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","message":{"id":"m1","role":"assistant","content":[{"type":"thinking","thinking":"start"}],"usage":{"input_tokens":10,"output_tokens":2}}}"#,
                r#"{"type":"assistant","uuid":"a2","timestamp":"2026-12-14T07:00:02Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"done"}]}}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert_eq!(sessions[0].usage.input_tokens, 10);
        assert_eq!(sessions[0].usage.output_tokens, 2);
        assert_eq!(sessions[0].message_count, 2);
        let read = read_transcript(root.path(), "s1", 0, 50).unwrap();
        assert_eq!(read.transcript.entries.len(), 2);
        assert_eq!(read.transcript.entries[1].parts.len(), 2);
        assert_eq!(read.transcript.usage.input_tokens, 10);
    }

    /// A full in-budget scan derives identity from every scanned line: the leading-line window
    /// only bounds the head pass of a windowed file, so a genuine prompt and title after 400
    /// bookkeeping rows are still extracted and the summary stays exact (not truncated).
    #[test]
    fn identity_beyond_the_leading_window_in_a_full_scan() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        let mut lines = vec![
            r#"{"type":"system","subtype":"init","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","sessionId":"late"}"#.to_owned(),
        ];
        for _ in 0..400 {
            lines.push(
                r#"{"type":"file-history-snapshot","messageId":"m","snapshot":{"trackedFileBackups":{}},"isSnapshotUpdate":false}"#.to_owned(),
            );
        }
        lines.push(
            r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:01:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"late genuine prompt"}}"#.to_owned(),
        );
        lines.push(r#"{"type":"ai-title","aiTitle":"Late title","sessionId":"late"}"#.to_owned());
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        write(&project.join("late.jsonl"), &refs);
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert_eq!(sessions.len(), 1);
        assert_eq!(
            sessions[0].first_prompt.as_deref(),
            Some("late genuine prompt")
        );
        assert_eq!(sessions[0].title.as_deref(), Some("Late title"));
        assert_eq!(sessions[0].message_count, 1);
        assert!(!sessions[0].stats_truncated);
    }

    /// An explicit `usage:null` (or any non-object value) on a later streamed chunk is treated
    /// as absent and never erases the counters an earlier chunk carried.
    #[test]
    fn null_usage_chunk_never_erases_counters() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#,
                r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","message":{"id":"m1","role":"assistant","content":[{"type":"thinking","thinking":"start"}],"usage":{"input_tokens":10,"output_tokens":2}}}"#,
                r#"{"type":"assistant","uuid":"a2","timestamp":"2026-12-14T07:00:02Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"done"}],"usage":null}}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert_eq!(sessions[0].usage.input_tokens, 10);
        assert_eq!(sessions[0].usage.output_tokens, 2);
        let read = read_transcript(root.path(), "s1", 0, 50).unwrap();
        assert_eq!(read.transcript.usage.input_tokens, 10);
        assert_eq!(read.transcript.usage.output_tokens, 2);
        assert_eq!(read.transcript.entries[1].parts.len(), 2);
    }

    /// Usage ids are scoped per file: a parent turn and a subagent turn sharing one
    /// `message.id` (parallel dispatch can reuse a `msg_<epoch-ms>` id) both count.
    #[test]
    fn usage_ids_are_scoped_per_file() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        let subagents = project.join("s1").join("subagents");
        std::fs::create_dir_all(&subagents).unwrap();
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#,
                r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"parent"}],"usage":{"input_tokens":100,"output_tokens":5}}}"#,
            ],
        );
        write(
            &subagents.join("agent-x.jsonl"),
            &[
                r#"{"type":"assistant","uuid":"sa1","isSidechain":true,"agentId":"x","timestamp":"2026-12-14T07:00:02Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"sub"}],"usage":{"input_tokens":30,"output_tokens":2}}}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert_eq!(sessions[0].usage.input_tokens, 100);
        let read = read_transcript(root.path(), "s1", 0, 50).unwrap();
        assert_eq!(read.transcript.entries.len(), 3);
        assert_eq!(read.transcript.usage.input_tokens, 130);
        assert_eq!(read.transcript.usage.output_tokens, 7);
    }

    /// A later chunk carrying the full alias upgrades the merged entry and the summary; a
    /// later short-only chunk never downgrades either, in both chunk orders.
    #[test]
    fn full_alias_upgrades_and_short_never_downgrades() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        let prompt = r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#;
        let short_chunk = r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","message":{"id":"m1","role":"assistant","model":"short","content":[{"type":"thinking","thinking":"start"}],"usage":{"input_tokens":0,"output_tokens":0}}}"#;
        let full_chunk = r#"{"type":"assistant","uuid":"a2","timestamp":"2026-12-14T07:00:02Z","_cac_modelId":"full-alias","message":{"id":"m1","role":"assistant","model":"short","content":[{"type":"text","text":"done"}],"usage":{"input_tokens":10,"output_tokens":2}}}"#;
        write(
            &project.join("upgrade.jsonl"),
            &[prompt, short_chunk, full_chunk],
        );
        write(
            &project.join("downgrade.jsonl"),
            &[prompt, full_chunk, short_chunk],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        for session in &sessions {
            assert_eq!(session.model.as_deref(), Some("full-alias"));
        }
        for id in ["upgrade", "downgrade"] {
            let read = read_transcript(root.path(), id, 0, 50).unwrap();
            assert_eq!(
                read.transcript.entries[1].model.as_deref(),
                Some("full-alias")
            );
        }
    }

    /// Symlinked project directories, session files, and subagents directories pointing
    /// outside the store are never followed by discovery, lookup, or transcript reads.
    /// Symlink creation needs privileges on Windows; where the OS refuses, the pure
    /// classification regression in `fs_util` still covers the predicate (CI runs elevated).
    #[test]
    fn symlinked_session_and_subagents_dirs_are_not_followed() {
        fn make_dir_symlink(target: &Path, link: &Path) -> bool {
            #[cfg(windows)]
            let result = std::os::windows::fs::symlink_dir(target, link);
            #[cfg(not(windows))]
            let result = std::os::unix::fs::symlink(target, link);
            result.is_ok()
        }
        fn make_file_symlink(target: &Path, link: &Path) -> bool {
            #[cfg(windows)]
            let result = std::os::windows::fs::symlink_file(target, link);
            #[cfg(not(windows))]
            let result = std::os::unix::fs::symlink(target, link);
            result.is_ok()
        }
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let ext_sub = outside.path().join("sub");
        std::fs::create_dir_all(&ext_sub).unwrap();
        write(
            &outside.path().join("x.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"external"}}"#,
                r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"external answer"}],"usage":{"input_tokens":999,"output_tokens":9}}}"#,
            ],
        );
        write(
            &ext_sub.join("agent-ext.jsonl"),
            &[
                r#"{"type":"assistant","uuid":"sa1","timestamp":"2026-12-14T07:00:02Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"external sub"}],"usage":{"input_tokens":777,"output_tokens":7}}}"#,
            ],
        );
        let project = root.path().join("C--Users-dev");
        std::fs::create_dir_all(project.join("s1")).unwrap();
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#,
            ],
        );
        let linked_project = make_dir_symlink(outside.path(), &project.join("linked"));
        let linked_subagents = make_dir_symlink(&ext_sub, &project.join("s1").join("subagents"));
        // A symlinked session directory (the `<session-id>` sibling itself) is also rejected.
        write(
            &project.join("s2.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#,
            ],
        );
        let ext_session = outside.path().join("s2dir");
        let ext_session_sub = ext_session.join("subagents");
        std::fs::create_dir_all(&ext_session_sub).unwrap();
        write(
            &ext_session_sub.join("agent-ext2.jsonl"),
            &[
                r#"{"type":"assistant","uuid":"sa2","timestamp":"2026-12-14T07:00:03Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"external sub 2"}],"usage":{"input_tokens":555,"output_tokens":5}}}"#,
            ],
        );
        let linked_session = make_dir_symlink(&ext_session, &project.join("s2"));
        // A symlinked PROJECT directory (one level under the projects root) and a symlinked
        // `<id>.jsonl` session file are the levels discovery and lookup actually traverse.
        let linked_project_dir =
            make_dir_symlink(outside.path(), &root.path().join("linked-project"));
        let linked_session_file = make_file_symlink(
            &outside.path().join("x.jsonl"),
            &project.join("linked.jsonl"),
        );
        // Assertions that need no symlink privilege run unconditionally, so a privilege-less
        // host still proves the real sessions list and read correctly (the receipt is not a
        // silent no-op). The symlink-specific traversal below runs where the OS permits links
        // (CI runs elevated); the classification predicate itself is pinned unconditionally in
        // `fs_util`'s pure regression.
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert!(sessions.iter().any(|s| s.native_session_id == "s1"));
        assert!(sessions.iter().any(|s| s.native_session_id == "s2"));
        for id in ["s1", "s2"] {
            let read = read_transcript(root.path(), id, 0, 50).unwrap();
            assert_eq!(read.transcript.entries.len(), 1);
            assert_eq!(read.transcript.usage.input_tokens, 0);
        }
        if !linked_project
            || !linked_subagents
            || !linked_session
            || !linked_project_dir
            || !linked_session_file
        {
            eprintln!("symlink creation not permitted on this host; skipping traversal assertions");
            return;
        }
        // Where links exist, pin the classification predicate directly before traversal.
        assert!(!crate::fs_util::is_real_dir(
            &root.path().join("linked-project")
        ));
        assert!(!crate::fs_util::is_real_file(&project.join("linked.jsonl")));
        let sessions = list_sessions(root.path()).unwrap().sessions;
        let mut ids: Vec<&str> = sessions
            .iter()
            .map(|s| s.native_session_id.as_str())
            .collect();
        ids.sort();
        assert_eq!(ids, vec!["s1", "s2"]);
        assert!(sessions.iter().all(|s| s.subagent_count == 0));
        assert!(session_summary(root.path(), "x").unwrap().is_none());
        // The symlinked session file never resolves through lookup either.
        assert!(session_summary(root.path(), "linked").unwrap().is_none());
        let error = read_transcript(root.path(), "linked", 0, 50).unwrap_err();
        assert!(matches!(error, SessionStoreError::SessionNotFound { .. }));
    }

    /// A metadata-only FIRST chunk carrying the full alias still names the entry a later
    /// displayable chunk creates; the later short-only chunk never downgrades it.
    #[test]
    fn metadata_only_first_chunk_keeps_the_full_alias() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#,
                r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","_cac_modelId":"full-alias","message":{"id":"m1","role":"assistant","model":"short","content":[],"usage":{"input_tokens":0,"output_tokens":0}}}"#,
                r#"{"type":"assistant","uuid":"a2","timestamp":"2026-12-14T07:00:02Z","message":{"id":"m1","role":"assistant","model":"short","content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":10,"output_tokens":2}}}"#,
            ],
        );
        let read = read_transcript(root.path(), "s1", 0, 50).unwrap();
        assert_eq!(read.transcript.entries.len(), 2);
        assert_eq!(
            read.transcript.entries[1].model.as_deref(),
            Some("full-alias")
        );
        assert_eq!(read.transcript.usage.input_tokens, 10);
    }

    /// Last activity is the newest instant, not the physically last record: a late-written
    /// older timestamp (clock skew, mixed offsets) never moves the session backwards.
    #[test]
    fn updated_at_is_the_newest_instant_not_the_last_record() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:30:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#,
                r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T08:00:00Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":1,"output_tokens":1}}}"#,
                r#"{"type":"assistant","uuid":"a2","timestamp":"2026-12-14T07:00:00Z","message":{"id":"m2","role":"assistant","content":[{"type":"text","text":"late-written older"}],"usage":{"input_tokens":1,"output_tokens":1}}}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        // 15:30+08:00 == 07:30Z; the newest instant is 08:00Z, not the last row's 07:00Z.
        assert_eq!(
            sessions[0].updated_at.as_deref(),
            Some("2026-12-14T08:00:00Z")
        );
        assert_eq!(
            sessions[0].created_at.as_deref(),
            Some("2026-12-14T07:30:00Z")
        );
    }

    /// A metadata-only streamed chunk (no displayable content) still upgrades the merged
    /// entry's model when it carries the authoritative full alias.
    #[test]
    fn metadata_only_chunk_upgrades_the_merged_model() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#,
                r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","message":{"id":"m1","role":"assistant","model":"short","content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":0,"output_tokens":0}}}"#,
                r#"{"type":"assistant","uuid":"a2","timestamp":"2026-12-14T07:00:02Z","_cac_modelId":"full-alias","message":{"id":"m1","role":"assistant","model":"short","content":[],"usage":{"input_tokens":10,"output_tokens":2}}}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert_eq!(sessions[0].model.as_deref(), Some("full-alias"));
        let read = read_transcript(root.path(), "s1", 0, 50).unwrap();
        assert_eq!(read.transcript.entries.len(), 2);
        assert_eq!(
            read.transcript.entries[1].model.as_deref(),
            Some("full-alias")
        );
        assert_eq!(read.transcript.entries[1].parts.len(), 1);
        assert_eq!(read.transcript.usage.input_tokens, 10);
    }

    /// The last chunk wins even when its counters are lower than an earlier chunk's: usage is
    /// the message's final reported state, never a per-counter maximum.
    #[test]
    fn usage_last_chunk_wins_even_when_counters_shrink() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#,
                r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","message":{"id":"m1","role":"assistant","content":[{"type":"thinking","thinking":"start"}],"usage":{"input_tokens":120,"output_tokens":5}}}"#,
                r#"{"type":"assistant","uuid":"a2","timestamp":"2026-12-14T07:00:02Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"done"}],"usage":{"input_tokens":100,"output_tokens":20,"cache_read_input_tokens":50,"cache_creation_input_tokens":10}}}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert_eq!(sessions[0].usage.input_tokens, 100);
        assert_eq!(sessions[0].usage.output_tokens, 20);
        assert_eq!(sessions[0].usage.cache_read_tokens, 50);
        assert_eq!(sessions[0].usage.cache_write_tokens, 10);
        let read = read_transcript(root.path(), "s1", 0, 50).unwrap();
        assert_eq!(read.transcript.usage.input_tokens, 100);
        assert_eq!(read.transcript.usage.output_tokens, 20);
    }

    /// A single lookup probes only the requested id: an unreadable sibling project cannot fail
    /// it. The POSIX permission regression runs where the OS enforces directory permissions;
    /// on Windows (and root) the targeted probe never enumerates sibling contents by design.
    #[test]
    fn lookup_is_isolated_from_unreadable_sibling_projects() {
        let root = tempfile::tempdir().unwrap();
        let good = root.path().join("C--good");
        let prompt = r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#;
        write(&good.join("s1.jsonl"), &[prompt]);
        let bad = root.path().join("C--bad");
        write(&bad.join("other.jsonl"), &[prompt]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o000)).unwrap();
            if std::fs::read_dir(&bad).is_ok() {
                eprintln!(
                    "permissions bypassed on this host (root?); skipping isolation assertions"
                );
            } else {
                assert!(session_summary(root.path(), "s1").unwrap().is_some());
                let read = read_transcript(root.path(), "s1", 0, 50).unwrap();
                assert_eq!(read.transcript.entries.len(), 1);
                // The full list still surfaces the unreadable directory as a store failure.
                assert!(list_sessions(root.path()).is_err());
            }
            std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(not(unix))]
        {
            assert!(session_summary(root.path(), "s1").unwrap().is_some());
            assert!(session_summary(root.path(), "missing").unwrap().is_none());
        }
    }

    /// Crafted ids carrying path separators or drive prefixes never escape the project
    /// directory: lookup and transcript reads refuse them even when a matching real file
    /// exists outside the store.
    #[test]
    fn lookup_rejects_ids_that_escape_the_project_directory() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        let prompt = r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#;
        write(&project.join("s1.jsonl"), &[prompt]);
        // A real, readable session file OUTSIDE any project directory.
        write(&root.path().join("outside.jsonl"), &[prompt]);
        for id in ["../outside", "..\\outside", "sub/child", "", "C:\\outside"] {
            assert!(
                session_summary(root.path(), id).unwrap().is_none(),
                "id {id:?}"
            );
            let error = read_transcript(root.path(), id, 0, 50).unwrap_err();
            assert!(
                matches!(error, SessionStoreError::SessionNotFound { .. }),
                "id {id:?}"
            );
        }
        assert!(session_summary(root.path(), "s1").unwrap().is_some());
    }

    /// summarize never consumes more than the remaining harness budget handed to it, even
    /// though the file continues (the concurrent-append admission shape).
    #[test]
    fn summarize_respects_the_remaining_scan_budget() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        let prompt = r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#;
        let lines: Vec<&str> = (0..10).map(|_| prompt).collect();
        write(&project.join("s1.jsonl"), &lines);
        let line_bytes = (prompt.len() + 1) as u64;
        let budget = line_bytes * 3;
        let (summary, consumed) = summarize(&project.join("s1.jsonl"), budget).unwrap();
        assert!(consumed <= budget);
        let summary = summary.unwrap();
        assert_eq!(summary.message_count, 3);
        // Stopping before the file's end is declared lower-bound stats, never exact stats.
        assert!(summary.stats_truncated);
    }

    /// A file of undecodable lines still charges the budget it consumed: skipped bytes are
    /// not reported per line, so the conservative upper bound applies instead of zero.
    #[test]
    fn undecodable_lines_charge_the_scan_budget() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        std::fs::create_dir_all(&project).unwrap();
        let mut body = Vec::new();
        for _ in 0..100 {
            body.extend_from_slice(&[0xff, 0xfe, 0x00, b'\n']);
        }
        let path = project.join("bad.jsonl");
        std::fs::write(&path, &body).unwrap();
        let budget = 40;
        let (summary, consumed) = summarize(&path, budget).unwrap();
        assert!(summary.is_none());
        assert_eq!(consumed, budget);
    }

    /// An in-flight trailing fragment is charged in the conservative upper bound (the scan
    /// could have consumed it), while the summary stays exact: every complete line was read.
    #[test]
    fn trailing_fragment_charges_the_upper_bound_without_truncating_stats() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        std::fs::create_dir_all(&project).unwrap();
        let prompt = r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#;
        let mut body = prompt.to_owned();
        body.push('\n');
        body.push_str("{\"type\":\"assist");
        let path = project.join("s1.jsonl");
        std::fs::write(&path, &body).unwrap();
        let (summary, consumed) = summarize(&path, MAX_LIST_SCAN_FILE_BYTES).unwrap();
        assert_eq!(consumed, body.len() as u64);
        let summary = summary.unwrap();
        assert_eq!(summary.message_count, 1);
        assert!(!summary.stats_truncated);
    }

    /// The list orders by last activity, not creation: an older session that received later
    /// prompts sorts above a newer-created session that has been idle.
    #[test]
    fn list_orders_by_last_activity_not_creation() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("old-but-active.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T09:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"first"}}"#,
                r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T10:00:00Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"later activity"}],"usage":{"input_tokens":1,"output_tokens":1}}}"#,
            ],
        );
        write(
            &project.join("new-but-idle.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T09:30:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"only prompt"}}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert_eq!(
            sessions
                .iter()
                .map(|s| s.native_session_id.as_str())
                .collect::<Vec<_>>(),
            vec!["old-but-active", "new-but-idle"]
        );
    }

    /// A full scan stopped by the remaining budget discards provisional usage: the unread
    /// remainder may hold lower final counters, so truncated usage stays a true lower bound.
    /// The budget covers exactly the first two complete records, so the 120 input tokens
    /// observed on m1 are provably accumulated and then discarded (review P2-3).
    #[test]
    fn budget_stopped_full_scan_discards_provisional_usage() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        let prompt = r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#;
        let m1 = r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"provisional"}],"usage":{"input_tokens":120,"output_tokens":5}}}"#;
        let m2 = r#"{"type":"assistant","uuid":"a2","timestamp":"2026-12-14T07:00:02Z","message":{"id":"m2","role":"assistant","content":[{"type":"text","text":"unread"}],"usage":{"input_tokens":500,"output_tokens":50}}}"#;
        write(&project.join("s1.jsonl"), &[prompt, m1, m2]);
        let path = project.join("s1.jsonl");
        let budget = (prompt.len() + m1.len() + 2) as u64;
        let (summary, _) = summarize(&path, budget).unwrap();
        let summary = summary.unwrap();
        assert!(summary.stats_truncated);
        assert_eq!(summary.usage.input_tokens, 0);
        // The full read reports the true total.
        let read = read_transcript(root.path(), "s1", 0, 50).unwrap();
        assert_eq!(read.transcript.usage.input_tokens, 620);
    }

    /// A fully scanned file ending in an undecodable complete line stays exact: the reader
    /// skipped it by design, so usage is kept and stats are not marked truncated.
    #[test]
    fn trailing_undecodable_line_keeps_stats_exact() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        std::fs::create_dir_all(&project).unwrap();
        let prompt = r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#;
        let answer = r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":10,"output_tokens":2}}}"#;
        let mut body = format!("{prompt}\n{answer}\n").into_bytes();
        body.extend_from_slice(&[0xff, 0xfe, b'\n']);
        std::fs::write(project.join("s1.jsonl"), &body).unwrap();
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert!(!sessions[0].stats_truncated);
        assert_eq!(sessions[0].usage.input_tokens, 10);
    }

    /// Mid-file corruption composition: an undecodable line between two good messages is
    /// skipped and its bytes counted, so the whole file stays exact with full usage.
    #[test]
    fn mid_file_undecodable_line_keeps_the_scan_exact() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        std::fs::create_dir_all(&project).unwrap();
        let prompt = r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#;
        let m1 = r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"one"}],"usage":{"input_tokens":10,"output_tokens":2}}}"#;
        let m2 = r#"{"type":"assistant","uuid":"a2","timestamp":"2026-12-14T07:00:02Z","message":{"id":"m2","role":"assistant","content":[{"type":"text","text":"two"}],"usage":{"input_tokens":5,"output_tokens":1}}}"#;
        let mut body = format!("{prompt}\n{m1}\n").into_bytes();
        body.extend_from_slice(&[0xff, 0xfe, b'\n']);
        body.extend_from_slice(format!("{m2}\n").as_bytes());
        std::fs::write(project.join("s1.jsonl"), &body).unwrap();
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert!(!sessions[0].stats_truncated);
        assert_eq!(sessions[0].usage.input_tokens, 15);
        assert_eq!(sessions[0].message_count, 3);
        let read = read_transcript(root.path(), "s1", 0, 50).unwrap();
        assert_eq!(read.transcript.usage.input_tokens, 15);
        assert_eq!(read.transcript.entries.len(), 3);
    }

    /// Empty model aliases and titles are not authoritative: the short name seeds the column
    /// and an empty ai-title leaves the title unset.
    #[test]
    fn empty_model_and_title_values_are_ignored() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello","model":{"modelID":"","providerID":"openai"}}}"#,
                r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","_cac_modelId":"","message":{"id":"m1","role":"assistant","model":"short","content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":1,"output_tokens":1}}}"#,
                r#"{"type":"ai-title","aiTitle":"","sessionId":"s1"}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert_eq!(sessions[0].model.as_deref(), Some("short"));
        assert_eq!(sessions[0].title, None);
        let read = read_transcript(root.path(), "s1", 0, 50).unwrap();
        assert_eq!(read.transcript.entries[1].model.as_deref(), Some("short"));
    }

    /// Defensive cost-state parsing (no real-machine sample yet): the last snapshot wins in
    /// both the list summary and the transcript usage.
    #[test]
    fn cost_state_last_snapshot_wins() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#,
                r#"{"type":"cost-state","sessionId":"s1","totalCostUSD":0.01}"#,
                r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":1,"output_tokens":1}}}"#,
                r#"{"type":"cost-state","sessionId":"s1","totalCostUSD":0.05}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert_eq!(sessions[0].usage.cost_usd, Some(0.05));
        let read = read_transcript(root.path(), "s1", 0, 50).unwrap();
        assert_eq!(read.transcript.usage.cost_usd, Some(0.05));
        // cost-state records are bookkeeping, never turns.
        assert_eq!(read.transcript.skipped_entries, 2);
    }

    /// Defensive image parsing (no real-machine sample yet): an inline base64 image block
    /// renders as an Image part; a non-base64 source is dropped.
    #[test]
    fn inline_base64_image_renders_and_other_sources_drop() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"aGVsbG8="}},{"type":"image","source":{"type":"url","url":"https://example.test/x.png"}}]}}"#,
            ],
        );
        let read = read_transcript(root.path(), "s1", 0, 50).unwrap();
        assert_eq!(read.transcript.entries.len(), 1);
        assert_eq!(
            read.transcript.entries[0].parts,
            vec![NativePart::Image {
                mime_type: "image/png".to_owned(),
                data: "aGVsbG8=".to_owned(),
            }]
        );
    }

    /// Paging bounds: an offset past the end yields an empty last page; a zero limit yields an
    /// empty page at the store layer (the backend substitutes its default page size for zero).
    #[test]
    fn paging_bounds_past_end_and_zero_limit() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("s1.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#,
            ],
        );
        let past = read_transcript(root.path(), "s1", 99, 50).unwrap();
        assert!(past.transcript.entries.is_empty());
        assert!(!past.has_more);
        assert_eq!(past.next_offset, None);
        let zero = read_transcript(root.path(), "s1", 0, 0).unwrap();
        assert!(zero.transcript.entries.is_empty());
    }

    /// Fallback order: a genuine prompt outranks an earlier unmarked user text and the
    /// `last-prompt` cache; with only tool results and cache records, the LAST `last-prompt`
    /// wins.
    #[test]
    fn fallback_order_and_last_prompt_last_wins() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("order.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","message":{"role":"user","content":"injected context"}}"#,
                r#"{"type":"last-prompt","lastPrompt":"cached prompt","sessionId":"order"}"#,
                r#"{"type":"user","uuid":"u2","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:01:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"real question"}}"#,
            ],
        );
        write(
            &project.join("cache.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","toolUseResult":{"stdout":"ok"},"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#,
                r#"{"type":"last-prompt","lastPrompt":"older cache","sessionId":"cache"}"#,
                r#"{"type":"last-prompt","lastPrompt":"newest cache","sessionId":"cache"}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        let order = sessions
            .iter()
            .find(|s| s.native_session_id == "order")
            .unwrap();
        assert_eq!(order.first_prompt.as_deref(), Some("real question"));
        let cache = sessions
            .iter()
            .find(|s| s.native_session_id == "cache")
            .unwrap();
        assert_eq!(cache.first_prompt.as_deref(), Some("newest cache"));
    }

    /// Without a genuine prompt the unmarked plain user text outranks the `last-prompt`
    /// cache: a file carrying BOTH fallbacks must take the plain text. Pins the `.or` order
    /// of the fallback assignment (circus#1960 review: swapping it must fail this test).
    #[test]
    fn plain_user_fallback_outranks_last_prompt_without_genuine_prompt() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("both.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","message":{"role":"user","content":"injected context"}}"#,
                r#"{"type":"last-prompt","lastPrompt":"cached prompt","sessionId":"both"}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        let both = sessions
            .iter()
            .find(|s| s.native_session_id == "both")
            .unwrap();
        assert_eq!(both.first_prompt.as_deref(), Some("injected context"));
        assert_eq!(both.message_count, 0);
    }

    /// Session cost lives in the main file: a subagent's defensive cost-state never
    /// overwrites the parent's, and is used only when the main file carries none.
    #[test]
    fn subagent_cost_never_overwrites_the_main_cost() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        let prompt = r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#;
        let sub_line = r#"{"type":"assistant","uuid":"sa1","timestamp":"2026-12-14T07:00:01Z","message":{"id":"sm1","role":"assistant","content":[{"type":"text","text":"sub"}],"usage":{"input_tokens":2,"output_tokens":1}}}"#;
        let sub_cost = r#"{"type":"cost-state","sessionId":"agent-x","totalCostUSD":0.99}"#;
        for (id, main_cost) in [("with", true), ("without", false)] {
            let subagents = project.join(id).join("subagents");
            std::fs::create_dir_all(&subagents).unwrap();
            let mut lines = vec![prompt];
            if main_cost {
                lines.push(r#"{"type":"cost-state","sessionId":"with","totalCostUSD":0.05}"#);
            }
            write(&project.join(format!("{id}.jsonl")), &lines);
            write(&subagents.join("agent-x.jsonl"), &[sub_line, sub_cost]);
        }
        let with = read_transcript(root.path(), "with", 0, 50).unwrap();
        assert_eq!(with.transcript.usage.cost_usd, Some(0.05));
        let without = read_transcript(root.path(), "without", 0, 50).unwrap();
        assert_eq!(without.transcript.usage.cost_usd, Some(0.99));
    }

    /// Growth landing after the open and before the read is charged: a trailing fragment
    /// appended mid-summarize is covered by the exit re-stat, and the stats stay exact
    /// because every complete line was still read.
    #[test]
    fn growth_after_open_is_charged_without_truncating_stats() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        let prompt = r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#;
        let path = project.join("s1.jsonl");
        write(&path, &[prompt]);
        let grown = path.clone();
        let (summary, consumed) = summarize_with_hook(&path, MAX_LIST_SCAN_FILE_BYTES, move || {
            let mut body = std::fs::read(&grown).unwrap();
            body.extend_from_slice(b"{\"type\":\"assist");
            std::fs::write(&grown, body).unwrap();
        })
        .unwrap();
        let len_exit = std::fs::metadata(&path).unwrap().len();
        assert_eq!(consumed, len_exit);
        let summary = summary.unwrap();
        assert!(!summary.stats_truncated);
        assert_eq!(summary.message_count, 1);
    }

    /// Growth past the remaining budget can never extend the scan: the budget stops the
    /// read and the charge equals the budget, not the grown file's size.
    #[test]
    fn growth_after_open_never_extends_the_scan_past_the_budget() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        let prompt = r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#;
        let path = project.join("s1.jsonl");
        write(&path, &[prompt, prompt]);
        let line_bytes = (prompt.len() + 1) as u64;
        let budget = line_bytes * 3;
        let grown = path.clone();
        let (summary, consumed) = summarize_with_hook(&path, budget, move || {
            let mut body = std::fs::read(&grown).unwrap();
            for _ in 0..20 {
                body.extend_from_slice(prompt.as_bytes());
                body.push(b'\n');
            }
            std::fs::write(&grown, body).unwrap();
        })
        .unwrap();
        assert_eq!(consumed, budget);
        let summary = summary.unwrap();
        assert!(summary.stats_truncated);
        assert_eq!(summary.message_count, 3);
    }

    /// Removing or renaming a session file while its scan is running must not fail the list:
    /// the exit size check reads the open handle, and the rest of the sessions still show.
    #[test]
    fn list_survives_session_files_deleted_or_renamed_mid_scan() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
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
                r#"{{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{{"role":"user","content":"{id} question"}}}}"#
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
            assert_eq!(summary.cwd, "C:\\Users\\dev");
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
        let project = root.path().join("C--Users-dev");
        let pending = project.join("z_pending.jsonl");
        let survivor = project.join("m_survivor.jsonl");
        let trigger = project.join("a_trigger.jsonl");
        for (path, id) in [
            (&pending, "pending"),
            (&survivor, "survivor"),
            (&trigger, "trigger"),
        ] {
            let line = format!(
                r#"{{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{{"role":"user","content":"{id} question"}}}}"#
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

    /// A windowed session deleted after its head window opens is skipped instead of failing
    /// the list: the tail reopen sees NotFound and the remaining sessions still show
    /// (circus#2309).
    #[test]
    fn list_skips_windowed_session_deleted_after_head_open() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        let survivor = project.join("survivor.jsonl");
        let large = project.join("large.jsonl");
        let prompt = |id: &str| {
            format!(
                r#"{{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{{"role":"user","content":"{id} question"}}}}"#
            )
        };
        write(&survivor, &[&prompt("survivor")]);
        let mut body = prompt("large");
        body.push('\n');
        body.push_str(r#"{"type":"progress","text":""#);
        body.push_str(&"x".repeat((MAX_LIST_SCAN_FILE_BYTES as usize) + 1024));
        body.push_str("\"}\n");
        assert!(body.len() as u64 > MAX_LIST_SCAN_FILE_BYTES);
        std::fs::write(&large, body).unwrap();
        let large_hook = large.clone();
        let read = super::list_sessions_with_budget_and_hook(
            root.path(),
            MAX_LIST_SCAN_TOTAL_BYTES,
            move |path| {
                if path == large_hook.as_path() {
                    std::fs::remove_file(path).unwrap();
                }
            },
        )
        .unwrap();
        assert!(!read.truncated);
        assert_eq!(read.sessions.len(), 1);
        assert_eq!(read.sessions[0].native_session_id, "survivor");
        assert_eq!(
            read.sessions[0].first_prompt.as_deref(),
            Some("survivor question")
        );
        assert!(!large.exists());
        assert!(survivor.exists());
    }

    /// A budget exhausted exactly at the file's end is conservatively a budget stop: the
    /// reader cannot prove end of file without reading past the budget, so the row is
    /// marked lower-bound rather than probing (root ADR D6).
    #[test]
    fn budget_ending_exactly_at_the_file_end_is_conservatively_truncated() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        let prompt = r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#;
        let answer = r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-14T07:00:01Z","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":10,"output_tokens":2}}}"#;
        let path = project.join("s1.jsonl");
        write(&path, &[prompt, answer]);
        let budget = std::fs::metadata(&path).unwrap().len();
        let (summary, consumed) = summarize(&path, budget).unwrap();
        assert_eq!(consumed, budget);
        let summary = summary.unwrap();
        assert!(summary.stats_truncated);
        assert_eq!(summary.usage.input_tokens, 0);
        // One byte more lets the reader reach end of file and keep the stats exact.
        let (summary, _) = summarize(&path, budget + 1).unwrap();
        let summary = summary.unwrap();
        assert!(!summary.stats_truncated);
        assert_eq!(summary.usage.input_tokens, 10);
    }

    /// The first `cwd` observed in a list scan is authoritative: a later record carrying a
    /// different `cwd` must not overwrite it.
    #[test]
    fn first_cwd_in_scan_wins_over_later_records() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        write(
            &project.join("first-cwd.jsonl"),
            &[
                r#"{"type":"user","uuid":"u1","cwd":"C:\\first","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"first"}}"#,
                r#"{"type":"user","uuid":"u2","cwd":"C:\\second","timestamp":"2026-12-14T15:00:01+08:00","isUserPrompt":true,"message":{"role":"user","content":"second"}}"#,
            ],
        );
        let sessions = list_sessions(root.path()).unwrap().sessions;
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].cwd, "C:\\first");
    }

    /// A spilled oversized tool output keeps only the pointer and first 2KB preview embedded in
    /// the JSONL record: the transcript returns that text verbatim, and neither corrupting the
    /// spill file nor making it unreadable changes the result, because the spill file is never
    /// opened or parsed.
    #[test]
    fn spilled_tool_output_preview_renders_verbatim_without_reading_the_spill_file() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("C--Users-dev");
        let spill_dir = project.join("s1").join("tool-results");
        std::fs::create_dir_all(&spill_dir).unwrap();
        let spill_file = spill_dir.join("toolu_01.txt");
        std::fs::write(&spill_file, "FULL OUTPUT THAT MUST NEVER BE PARSED").unwrap();

        let pointer = "[Output too large (1.5 MB). Full output saved to: C:\\Users\\dev\\.cac\\projects\\C--Users-dev\\s1\\tool-results\\toolu_01.txt]";
        let preview_header = "preview line one\n```not markdown\n";
        let preview = format!(
            "{preview_header}{}",
            "p".repeat(2 * 1024 - preview_header.len())
        );
        assert_eq!(preview.len(), 2 * 1024);
        let record_text = format!("{pointer}\n\n{preview}");
        let tool_record = serde_json::json!({
            "type": "user",
            "uuid": "t1",
            "cwd": "C:\\Users\\dev",
            "timestamp": "2026-12-14T15:00:00+08:00",
            "toolUseResult": {"stdout": record_text},
            "message": {
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "toolu_01",
                    "content": record_text,
                    "is_error": false
                }]
            }
        })
        .to_string();
        write(&project.join("s1.jsonl"), &[&tool_record]);

        let expected = vec![NativePart::ToolResult {
            tool_use_id: "toolu_01".to_owned(),
            text: record_text.clone(),
            is_error: false,
        }];
        let first = read_transcript(root.path(), "s1", 0, 50).unwrap();
        assert_eq!(first.transcript.entries.len(), 1);
        assert_eq!(first.transcript.entries[0].role, "tool");
        assert_eq!(first.transcript.entries[0].parts, expected);
        assert!(
            !first
                .transcript
                .entries
                .iter()
                .flat_map(|entry| &entry.parts)
                .any(
                    |part| matches!(part, NativePart::Text { text } if text.contains("FULL OUTPUT"))
                )
        );

        // Corrupting the spill file has no effect: its bytes are never read or parsed.
        std::fs::write(&spill_file, b"not json { [ broken").unwrap();
        let corrupted = read_transcript(root.path(), "s1", 0, 50).unwrap();
        assert_eq!(corrupted.transcript, first.transcript);
        assert_eq!(corrupted.transcript.entries[0].parts, expected);

        // An unreadable spill file still leaves the read unaffected (deny-share handle on
        // Windows, mode 000 on Unix).
        #[cfg(windows)]
        let spill_lock = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(0)
                .open(&spill_file)
                .unwrap()
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&spill_file, std::fs::Permissions::from_mode(0o000)).unwrap();
        }
        let unreadable = read_transcript(root.path(), "s1", 0, 50).unwrap();
        assert_eq!(unreadable.transcript.entries[0].parts, expected);
        #[cfg(windows)]
        {
            assert!(
                std::fs::read(&spill_file).is_err(),
                "the spill file must be unreadable during the probe"
            );
            drop(spill_lock);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let is_root = unsafe { libc::geteuid() == 0 };
            if is_root {
                // A privileged host (root) bypasses mode 000; skip the unreadable positive control.
                eprintln!(
                    "privileged host bypasses mode 000; skipping the unreadable spill-file probe"
                );
            } else {
                assert!(
                    std::fs::read(&spill_file).is_err(),
                    "the spill file must be unreadable during the probe"
                );
            }
            std::fs::set_permissions(&spill_file, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
    }
}
