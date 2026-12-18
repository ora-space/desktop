//! Transcript reading for CodeAgentCLI: streamed-chunk merging by `message.id`, last-chunk
//! usage accounting, subagent interleaving by timestamp, and content-block projection.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{find_session_file, is_tool_result_record, subagent_files};
use crate::json::{JsonlFile, parse_line};
use crate::timestamp::{cmp_optional_timestamp, normalize_utc_rfc3339};
use crate::{
    HARNESS_CODEAGENTCLI, MAX_TRANSCRIPT_FILE_BYTES, NativePart, NativeTranscript,
    NativeTranscriptEntry, NativeUsage, ParsedTranscript, SessionStoreError, TranscriptRead,
};

/// Reads one page of a session's transcript, merging subagent transcripts alongside the parent.
///
/// Every file carries its own [`crate::MAX_TRANSCRIPT_FILE_BYTES`] tail window (root ADR D6), so
/// an oversized subagent file loses only its own older entries and no sibling file is dropped.
/// Generation stamps are captured before parsing so callers can detect concurrent writes
/// across pages. Appends may be visible during a read within the per-file byte cap.
pub(crate) fn read_transcript(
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

fn read_transcript_inner(
    root: &Path,
    native_session_id: &str,
    offset_entries: usize,
    max_entries: usize,
    between_stamps_and_parse: impl FnOnce(),
) -> Result<TranscriptRead, SessionStoreError> {
    let path = find_session_file(root, native_session_id)?;
    let subagents = subagent_files(&path)?;
    // Generation tokens come from stamps taken before any file is parsed, so a write landing
    // during the read still changes the token the next page compares against (circus#1925).
    let mut generation = format!("codeagentcli:{}", crate::file_stamp(&path)?);
    for subagent in &subagents {
        let agent_id = subagent
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        generation.push(';');
        generation.push_str(&agent_id);
        generation.push('=');
        generation.push_str(&crate::file_stamp(subagent)?);
    }
    between_stamps_and_parse();
    let (parsed, subagent_descriptions) = parse_transcript(&path, &subagents)?;
    let total = parsed.entries.len();
    let start = offset_entries.min(total);
    let end = start.saturating_add(max_entries).min(total);
    let has_more = end < total;
    Ok(TranscriptRead {
        transcript: NativeTranscript {
            harness: HARNESS_CODEAGENTCLI.to_owned(),
            native_session_id: native_session_id.to_owned(),
            entries: parsed
                .entries
                .into_iter()
                .skip(start)
                .take(end - start)
                .map(|mut entry| {
                    // Labels are attached only to the page entries: keeping one description per
                    // stem avoids cloning a long description onto every parsed entry before paging.
                    let label = entry.subagent_of.as_deref().map(|stem| {
                        subagent_descriptions
                            .get(stem)
                            .cloned()
                            .unwrap_or_else(|| stem.to_owned())
                    });
                    entry.subagent_label = label;
                    entry
                })
                .collect(),
            usage: parsed.usage,
            skipped_entries: parsed.skipped_entries,
            truncated: parsed.truncated,
        },
        has_more,
        next_offset: has_more.then_some(end),
        generation,
    })
}

/// Upper bound on a `.meta.json` sidecar the reader will load (plus one probe byte read by the
/// helper). The sidecar is agent-owned and only contributes a short display label, so an
/// oversized file falls back to the file stem instead of being read without bound.
const MAX_SUBAGENT_META_BYTES: usize = 64 * 1024;

/// Reads the display description from a subagent's `.meta.json` sidecar, or `None` when the
/// sidecar is missing, symlinked, oversized, unreadable, malformed, or carries no non-blank
/// description. The bounded no-follow read validates the opened handle itself so a link swapped
/// in before the open is rejected, and a growing file can never be read past `64 KiB + 1` bytes.
fn subagent_description(subagent: &Path) -> Option<String> {
    let meta_path = subagent.with_extension("meta.json");
    let bytes =
        ora_utils::fs::read_regular_file_bounded_no_follow(&meta_path, MAX_SUBAGENT_META_BYTES)
            .ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let meta: Value = serde_json::from_str(&text).ok()?;
    meta.get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|description| !description.is_empty())
        .map(str::to_owned)
}

/// Parses the main session file and every subagent file, each under its own transcript byte cap.
/// Usage is scoped per file: parallel dispatch can give a parent turn and a subagent turn the
/// same `msg_<epoch-ms>` id, and each file's messages must count independently. Returns the
/// parsed transcript together with one display description per subagent stem; entries only get
/// their label when a page is sliced.
fn parse_transcript(
    path: &Path,
    subagents: &[PathBuf],
) -> Result<(ParsedTranscript, HashMap<String, String>), SessionStoreError> {
    let mut usage = NativeUsage::default();
    let mut cost_usd = None;
    let mut skipped = 0usize;
    let mut entries = Vec::new();
    let mut subagent_descriptions = HashMap::new();
    let mut truncated =
        read_file_into(path, &mut entries, &mut usage, &mut cost_usd, &mut skipped)?;
    for subagent in subagents {
        let before = entries.len();
        truncated |= read_file_into(
            subagent,
            &mut entries,
            &mut usage,
            &mut cost_usd,
            &mut skipped,
        )?;
        // The file stem (`agent-<agentId>`) stays the stable grouping id; the `.meta.json`
        // description is only the display label and may repeat across subagents.
        let agent_id = subagent
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Some(description) = subagent_description(subagent) {
            subagent_descriptions.insert(agent_id.clone(), description);
        }
        for entry in entries.iter_mut().skip(before) {
            entry.subagent_of = Some(agent_id.clone());
        }
    }
    // Subagent entries carry their own timestamps; a stable sort interleaves them with the
    // parent by time while keeping each file's internal order for equal timestamps.
    entries.sort_by(|left, right| {
        cmp_optional_timestamp(left.timestamp.as_deref(), right.timestamp.as_deref())
    });
    usage.cost_usd = cost_usd;
    Ok((
        ParsedTranscript {
            entries,
            usage,
            skipped_entries: skipped,
            truncated,
        },
        subagent_descriptions,
    ))
}

/// Reads one file into entries and folds its own per-message usage into the session total.
fn read_file_into(
    path: &Path,
    entries: &mut Vec<NativeTranscriptEntry>,
    usage: &mut NativeUsage,
    cost_usd: &mut Option<f64>,
    skipped: &mut usize,
) -> Result<bool, SessionStoreError> {
    let mut file_usage = UsageByMessage::default();
    let mut file_cost = None;
    let truncated = read_file(
        path,
        entries,
        &mut file_usage,
        &mut file_cost,
        skipped,
        MAX_TRANSCRIPT_FILE_BYTES,
    )?;
    let part = file_usage.total();
    usage.input_tokens = usage.input_tokens.saturating_add(part.input_tokens);
    usage.output_tokens = usage.output_tokens.saturating_add(part.output_tokens);
    usage.cache_read_tokens = usage
        .cache_read_tokens
        .saturating_add(part.cache_read_tokens);
    usage.cache_write_tokens = usage
        .cache_write_tokens
        .saturating_add(part.cache_write_tokens);
    // Session cost lives in the main file: the first file carrying a cost-state wins, so a
    // subagent's defensive cost record never overwrites the parent's.
    if cost_usd.is_none() && file_cost.is_some() {
        *cost_usd = file_cost;
    }
    Ok(truncated)
}

/// Reads one JSONL file into ordered transcript entries, merging streamed assistant chunks
/// that share a `message.id` and pairing tool uses with their results. Returns whether the
/// file exceeded its own transcript byte cap and only its tail was read. The cumulative byte
/// budget enforces the cap's upper endpoint even when the agent appends records during the
/// read: a concurrently growing file can never extend the read past the declared limit.
fn read_file(
    path: &Path,
    entries: &mut Vec<NativeTranscriptEntry>,
    usage_by_message: &mut UsageByMessage,
    cost_usd: &mut Option<f64>,
    skipped: &mut usize,
    byte_budget: u64,
) -> Result<bool, SessionStoreError> {
    let (mut file, truncated, open_skipped) = JsonlFile::open_capped(path)?;
    let mut buffer = Vec::new();
    let mut assistant_slot: HashMap<String, usize> = HashMap::new();
    let mut message_model: HashMap<String, String> = HashMap::new();
    // The open itself discarded an initial fragment inside the window; charge it so the
    // cumulative budget bounds total consumption, appends included.
    let mut remaining = byte_budget.saturating_sub(open_skipped);
    loop {
        if remaining == 0 {
            break;
        }
        let Some((read, line)) = file.read_complete_line(path, &mut buffer, remaining)? else {
            break;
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
            // Defensive: no real-machine cost-state sample yet (circus#1726 boundary).
            "cost-state" => {
                if let Some(cost) = record.get("totalCostUSD").and_then(Value::as_f64) {
                    *cost_usd = Some(cost);
                }
                *skipped += 1;
            }
            "assistant" => {
                let Some(message) = record.get("message") else {
                    *skipped += 1;
                    continue;
                };
                let message_id = message.get("id").and_then(Value::as_str);
                usage_by_message.observe(message_id, message.get("usage"), true);
                let full_alias = record
                    .get("_cac_modelId")
                    .and_then(Value::as_str)
                    .filter(|model| !model.trim().is_empty());
                let model = full_alias
                    .or_else(|| {
                        message
                            .get("model")
                            .and_then(Value::as_str)
                            .filter(|model| !model.trim().is_empty())
                    })
                    .map(str::to_owned);
                // The best model seen per message.id survives metadata-only chunks: a first
                // chunk with the full alias but no displayable content still names the entry
                // a later chunk creates, and a short-only chunk never downgrades it.
                if let Some(id) = message_id
                    && let Some(model) = &model
                    && (full_alias.is_some() || !message_model.contains_key(id))
                {
                    message_model.insert(id.to_owned(), model.clone());
                }
                let best_model = message_id
                    .and_then(|id| message_model.get(id).cloned())
                    .or(model);
                let slot = message_id.and_then(|id| assistant_slot.get(id).copied());
                if let Some(slot) = slot {
                    entries[slot].model = best_model.clone();
                }
                let Some(parts) = content_parts(message.get("content")) else {
                    *skipped += 1;
                    continue;
                };
                if parts.is_empty() {
                    *skipped += 1;
                    continue;
                }
                if let Some(id) = message_id {
                    if let Some(slot) = slot {
                        entries[slot].parts.extend(parts);
                    } else {
                        assistant_slot.insert(id.to_owned(), entries.len());
                        entries.push(NativeTranscriptEntry {
                            role: "assistant".to_owned(),
                            timestamp: timestamp(),
                            model: best_model,
                            parts,
                            subagent_of: None,
                            subagent_label: None,
                        });
                    }
                } else {
                    entries.push(NativeTranscriptEntry {
                        role: "assistant".to_owned(),
                        timestamp: timestamp(),
                        model: best_model,
                        parts,
                        subagent_of: None,
                        subagent_label: None,
                    });
                }
            }
            "user" => {
                let Some(message) = record.get("message") else {
                    *skipped += 1;
                    continue;
                };
                let Some(parts) = content_parts(message.get("content")) else {
                    *skipped += 1;
                    continue;
                };
                if parts.is_empty() {
                    *skipped += 1;
                    continue;
                }
                let role = if is_tool_result_record(&record) {
                    "tool"
                } else {
                    "user"
                };
                entries.push(NativeTranscriptEntry {
                    role: role.to_owned(),
                    timestamp: timestamp(),
                    model: None,
                    parts,
                    subagent_of: None,
                    subagent_label: None,
                });
            }
            // Init, file-history-snapshot (embeds file backups), stop_hook_summary, ai-title,
            // last-prompt and other bookkeeping records are not conversation turns.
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
        // Defensive: no real-machine image sample yet (circus#1726 boundary).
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

/// Per-message usage accounting for CodeAgentCLI's streamed assistant chunks.
///
/// Real-machine records (circus#1726): the first chunk of a `message.id` carries zero usage and
/// the real counters land on the LAST chunk, so the last observed chunk per message id wins.
/// Chunks without a usage object never erase an earlier contribution; rows without a message
/// id count per row (defensive; every real-machine assistant row carries an id).
#[derive(Default)]
pub(super) struct UsageByMessage {
    per_message: HashMap<String, [u64; 4]>,
    anonymous: [u64; 4],
}

impl UsageByMessage {
    /// Records one assistant chunk. Returns true when this is the first chunk of a message
    /// (or an id-less row), which is what the conversation message count advances on.
    /// `collect_usage` is false for a windowed file's head pass: counters observed there are
    /// provisional (the message's true final chunk may sit in the unread middle with lower
    /// values), so only the tail pass — which reaches EOF and therefore holds the final chunk
    /// of every message it sees — contributes usage, keeping truncated stats a lower bound.
    pub(super) fn observe(
        &mut self,
        message_id: Option<&str>,
        message_usage: Option<&Value>,
        collect_usage: bool,
    ) -> bool {
        // Only a real usage object carries counters; an explicit null or malformed value is
        // treated as absent and never erases an earlier chunk's contribution.
        let message_usage = message_usage.filter(|value| value.is_object());
        let Some(id) = message_id else {
            if collect_usage && let Some(usage) = message_usage {
                add_counters(&mut self.anonymous, usage_counters(usage));
            }
            return true;
        };
        let is_new = !self.per_message.contains_key(id);
        if collect_usage {
            if let Some(usage) = message_usage {
                self.per_message
                    .insert(id.to_owned(), usage_counters(usage));
            } else if is_new {
                self.per_message.insert(id.to_owned(), [0; 4]);
            }
        } else if is_new {
            self.per_message.insert(id.to_owned(), [0; 4]);
        }
        is_new
    }

    /// Sums the last observed counters of every message into a usage total.
    pub(super) fn total(&self) -> NativeUsage {
        let mut sum = self.anonymous;
        for counters in self.per_message.values() {
            add_counters(&mut sum, *counters);
        }
        NativeUsage {
            input_tokens: sum[0],
            output_tokens: sum[1],
            cache_read_tokens: sum[2],
            cache_write_tokens: sum[3],
            reasoning_tokens: 0,
            cost_usd: None,
        }
    }
}

/// The four token counters CodeAgentCLI persists, in [`UsageByMessage`] slot order.
fn usage_counters(message_usage: &Value) -> [u64; 4] {
    let field = |name: &str| message_usage.get(name).and_then(Value::as_u64).unwrap_or(0);
    [
        field("input_tokens"),
        field("output_tokens"),
        field("cache_read_input_tokens"),
        field("cache_creation_input_tokens"),
    ]
}

/// Adds one chunk's counters to a running total without overflowing on malformed input.
fn add_counters(total: &mut [u64; 4], counters: [u64; 4]) {
    for (slot, value) in total.iter_mut().zip(counters) {
        *slot = slot.saturating_add(value);
    }
}

#[cfg(test)]
mod tests {
    use super::{UsageByMessage, read_file};
    use pretty_assertions::assert_eq;

    /// The cumulative byte budget enforces the read's upper endpoint: lines past the budget
    /// are never consumed even though the file continues (the concurrent-append shape).
    #[test]
    fn read_file_stops_at_its_byte_budget() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let line = r#"{"type":"user","uuid":"u","timestamp":"2026-12-14T15:00:00+08:00","message":{"role":"user","content":"hello"}}"#;
        let mut body = String::new();
        for _ in 0..10 {
            body.push_str(line);
            body.push('\n');
        }
        std::fs::write(&path, body).unwrap();
        let line_bytes = (line.len() + 1) as u64;
        let mut entries = Vec::new();
        let mut usage = UsageByMessage::default();
        let mut cost = None;
        let mut skipped = 0;
        let truncated = read_file(
            &path,
            &mut entries,
            &mut usage,
            &mut cost,
            &mut skipped,
            line_bytes * 3,
        )
        .unwrap();
        assert!(!truncated);
        assert_eq!(entries.len(), 3);
    }
}

#[cfg(test)]
mod generation_tests {
    use super::{read_transcript, read_transcript_with_hook};
    use pretty_assertions::{assert_eq, assert_ne};

    const PROMPT: &str = r#"{"type":"user","uuid":"u1","cwd":"C:\\Users\\dev","timestamp":"2026-12-14T15:00:00+08:00","isUserPrompt":true,"message":{"role":"user","content":"hello"}}"#;

    /// Generation stamps are taken before parsing: a write landing between the stamps and the
    /// parse does not change this read's token, but the next read's token differs.
    #[test]
    fn generation_stamps_precede_parsing() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("C--Users-dev");
        std::fs::create_dir_all(&project).unwrap();
        let path = project.join("s1.jsonl");
        std::fs::write(&path, format!("{PROMPT}\n")).unwrap();
        let first = read_transcript(dir.path(), "s1", 0, 50).unwrap();
        let during = read_transcript_with_hook(dir.path(), "s1", 0, 50, || {
            std::fs::write(&path, format!("{PROMPT}\n{PROMPT}\n")).unwrap();
        })
        .unwrap();
        // The hook's write landed after the stamps: this read keeps the pre-write token,
        // and the read itself already contains the hook-written second message — proving the
        // stamps precede parsing, not just that the token string matches (review nit-2).
        assert_eq!(during.generation, first.generation);
        assert_eq!(during.transcript.entries.len(), 2);
        let after = read_transcript(dir.path(), "s1", 0, 50).unwrap();
        assert_ne!(after.generation, first.generation);
    }

    /// Growing a subagent file changes the generation token across reads.
    #[test]
    fn subagent_growth_changes_the_generation() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("C--Users-dev");
        let subagents = project.join("s1").join("subagents");
        std::fs::create_dir_all(&subagents).unwrap();
        std::fs::write(project.join("s1.jsonl"), format!("{PROMPT}\n")).unwrap();
        let sub_line = r#"{"type":"assistant","uuid":"sa1","isSidechain":true,"agentId":"x","timestamp":"2026-12-14T07:00:01Z","message":{"id":"sm1","role":"assistant","content":[{"type":"text","text":"sub"}],"usage":{"input_tokens":2,"output_tokens":1}}}"#;
        let sub_path = subagents.join("agent-x.jsonl");
        std::fs::write(&sub_path, format!("{sub_line}\n")).unwrap();
        let first = read_transcript(dir.path(), "s1", 0, 50).unwrap();
        assert!(first.generation.contains("agent-x="));
        std::fs::write(&sub_path, format!("{sub_line}\n{sub_line}\n")).unwrap();
        let second = read_transcript(dir.path(), "s1", 0, 50).unwrap();
        assert_ne!(second.generation, first.generation);
    }
}
