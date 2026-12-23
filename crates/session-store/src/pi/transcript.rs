//! Active-branch transcript projection for Pi Agent v3 tree-structured JSONL files.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::Value;

use super::find_session_file;
use crate::json::{CompleteLine, JsonlFile, parse_line};
use crate::timestamp::normalize_utc_rfc3339;
use crate::transcript_budget::{SourceCandidate, TranscriptLimits};
use crate::transcript_page::build_transcript_page;
use crate::{
    HARNESS_PI, NativePart, NativeTranscriptEntry, NativeUsage, ParsedTranscript,
    SessionStoreError, TranscriptRead,
};

/// One parsed tree node kept while reconstructing the active branch of a Pi session.
struct TreeNode {
    id: String,
    parent_id: Option<String>,
    record: serde_json::Map<String, Value>,
}

/// Reads one page of the active branch of a Pi session transcript.
pub(crate) fn read_transcript(
    root: &Path,
    native_session_id: &str,
    offset_entries: usize,
    max_entries: usize,
) -> Result<TranscriptRead, SessionStoreError> {
    read_transcript_inner(root, native_session_id, offset_entries, max_entries, || {})
}

/// Transcript read with a test hook between taking the generation stamp and parsing, so the
/// pre-read stamp ordering can be exercised deterministically against a file that changes
/// mid-read (circus#1925).
#[cfg(test)]
pub(crate) fn read_transcript_with_hook(
    root: &Path,
    native_session_id: &str,
    offset_entries: usize,
    max_entries: usize,
    between_stamp_and_parse: impl FnOnce(),
) -> Result<TranscriptRead, SessionStoreError> {
    read_transcript_inner(
        root,
        native_session_id,
        offset_entries,
        max_entries,
        between_stamp_and_parse,
    )
}

/// Pre-read identity of one Pi session file (Pi sessions are always single-file).
pub(crate) struct CollectedTranscript {
    pub(crate) candidate: SourceCandidate,
}

/// Parsed result of one Pi session read plus the generation and source-byte charge.
pub(crate) struct ParsedSession {
    pub(crate) parsed: ParsedTranscript,
    pub(crate) generation: String,
    pub(crate) charge_bytes: u64,
}

/// Collects the Pi session file path and its `(path, len, mtime)` stamp before parsing.
pub(crate) fn collect_transcript_session(
    root: &Path,
    native_session_id: &str,
) -> Result<CollectedTranscript, SessionStoreError> {
    let path = find_session_file(root, native_session_id)?;
    Ok(CollectedTranscript {
        candidate: SourceCandidate::from_path(&path)?,
    })
}

/// Parses a pre-collected Pi session under the per-file tail-window limit and builds the
/// generation token from the pre-read file stamp plus the active leaf id from this parse.
pub(crate) fn parse_collected_transcript(
    collected: &CollectedTranscript,
    limits: TranscriptLimits,
) -> Result<ParsedSession, SessionStoreError> {
    let (parsed, leaf_id) =
        parse_transcript_with_budget(&collected.candidate.path, limits.max_file_bytes, || {})?;
    let generation = format!("pi:{}:{leaf_id}", collected.candidate.stamp());
    let charge_bytes = collected.candidate.len.min(limits.max_file_bytes);
    Ok(ParsedSession {
        parsed,
        generation,
        charge_bytes,
    })
}

/// Reads one transcript page with a hook between the generation stamp and parsing.
fn read_transcript_inner(
    root: &Path,
    native_session_id: &str,
    offset_entries: usize,
    max_entries: usize,
    between_stamp_and_parse: impl FnOnce(),
) -> Result<TranscriptRead, SessionStoreError> {
    let collected = collect_transcript_session(root, native_session_id)?;
    between_stamp_and_parse();
    let parsed = parse_collected_transcript(&collected, TranscriptLimits::PRODUCTION)?;
    let generation = parsed.generation;
    Ok(build_transcript_page(
        HARNESS_PI,
        native_session_id,
        &parsed.parsed,
        &HashMap::new(),
        generation,
        offset_entries,
        max_entries,
    ))
}

/// Parses one Pi transcript within `byte_budget`, with a hook between opening the tail window
/// and reading it so concurrent appends can be exercised against the strict byte budget. The
/// open's discarded fragment is charged, so a concurrently growing file can never extend the
/// read past the declared limit.
fn parse_transcript_with_budget(
    path: &Path,
    byte_budget: u64,
    after_open: impl FnOnce(),
) -> Result<(ParsedTranscript, String), SessionStoreError> {
    // Over the byte cap the tree is rebuilt from the tail window only; nodes whose parents
    // fall outside the window become roots of their own branch (root ADR D6).
    let (mut file, open_truncated, open_skipped) = JsonlFile::open_tail(path, byte_budget)?;
    after_open();
    let mut buffer = Vec::new();
    let mut remaining = byte_budget.saturating_sub(open_skipped);
    // A read that stops on the budget cannot prove the file ended, so the transcript is a
    // truncated tail even when the file was under the cap at open time (concurrent append).
    let mut budget_stopped = false;
    let mut nodes: Vec<TreeNode> = Vec::new();
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    let mut has_children: HashSet<String> = HashSet::new();

    loop {
        if remaining == 0 {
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

    Ok((
        ParsedTranscript {
            entries,
            usage,
            skipped_entries,
            truncated: open_truncated || budget_stopped,
        },
        leaf_id.to_owned(),
    ))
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
                subagent_label: None,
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
                subagent_label: None,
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
                subagent_label: None,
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
    use super::parse_transcript_with_budget;
    use crate::NativePart;
    use pretty_assertions::assert_eq;

    /// A transcript opened under the byte cap whose file grows past the cap before the read
    /// finishes stops on the budget, reports truncation, and keeps the original active leaf
    /// (the leaf id used in the generation token) even though the appended record is dropped.
    #[test]
    fn growth_after_open_past_the_byte_budget_sets_truncated_and_keeps_leaf_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tx.jsonl");
        let header = format!(
            "{{\"type\":\"session\",\"id\":\"pid\",\"padding\":\"{}\"}}\n",
            "p".repeat(64)
        );
        let first = concat!(
            r#"{"type":"message","id":"u_first","parentId":"pid","timestamp":"2026-01-01T00:00:01Z","message":{"role":"user","content":[{"type":"text","text":"first"}]}}"#,
            "\n"
        );
        let tail = concat!(
            r#"{"type":"message","id":"a_leaf","parentId":"u_first","timestamp":"2026-01-01T00:00:02Z","message":{"role":"assistant","model":"m","content":[{"type":"text","text":"answer"}]}}"#,
            "\n"
        );
        let body = format!("{header}{first}{tail}");
        let budget = 1024u64;
        assert!((body.len() as u64) < budget);
        std::fs::write(&path, body).unwrap();

        let grown = path.clone();
        let (parsed, leaf_id) = parse_transcript_with_budget(&path, budget, move || {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&grown)
                .unwrap();
            use std::io::Write;
            writeln!(
                file,
                "{}",
                serde_json::json!({
                    "type": "message", "id": "a_late", "parentId": "a_leaf",
                    "timestamp": "2099-01-01T00:00:00Z",
                    "message": {"role": "assistant", "model": "m",
                        "content": [{"type": "text", "text": "y".repeat(budget as usize)}],
                        "usage": {"input": 999, "output": 999}}
                })
            )
            .unwrap();
        })
        .unwrap();
        assert!(parsed.truncated);
        // The appended leaf never enters the parsed tree, so the active leaf (and therefore the
        // `pi:<stamp>:<leaf>` generation token) still names the pre-append leaf.
        assert_eq!(leaf_id, "a_leaf");
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(
            parsed.entries[1].parts,
            vec![NativePart::Text {
                text: "answer".to_owned()
            }]
        );
        assert_eq!(parsed.usage.input_tokens, 0);
    }

    /// A transcript tail window opened before a concurrent append charges the discarded
    /// fragment and stops at the remaining byte budget, so the appended message is not read.
    #[test]
    fn tail_window_growth_after_open_stays_within_the_byte_budget() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tx.jsonl");
        let header = format!(
            "{{\"type\":\"session\",\"id\":\"pid\",\"padding\":\"{}\"}}\n",
            "p".repeat(1600)
        );
        let tail = concat!(
            r#"{"type":"message","id":"u_tail","parentId":"pid","timestamp":"2026-01-01T00:00:02Z","message":{"role":"user","content":[{"type":"text","text":"tail"}]}}"#,
            "\n"
        );
        let body = format!("{header}{tail}");
        let budget = 1024u64;
        assert!(body.len() as u64 > budget);
        assert!(
            header.len() > (body.len() as u64 - budget) as usize,
            "the tail window must start inside the header line"
        );
        std::fs::write(&path, body).unwrap();

        let grown = path.clone();
        let (parsed, leaf_id) = parse_transcript_with_budget(&path, budget, move || {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&grown)
                .unwrap();
            use std::io::Write;
            writeln!(
                file,
                "{}",
                serde_json::json!({
                    "type": "message", "id": "a_late", "parentId": "u_tail",
                    "timestamp": "2099-01-01T00:00:00Z",
                    "message": {"role": "assistant", "model": "m",
                        "content": [{"type": "text", "text": "late"}],
                        "usage": {"input": 999, "output": 999}}
                })
            )
            .unwrap();
        })
        .unwrap();
        assert!(parsed.truncated);
        assert_eq!(leaf_id, "u_tail");
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(
            parsed.entries[0].parts,
            vec![NativePart::Text {
                text: "tail".to_owned()
            }]
        );
        assert_eq!(parsed.usage.input_tokens, 0);
    }
}
