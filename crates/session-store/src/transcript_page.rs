//! Shared page assembly for JSONL transcripts: slices the parsed entries and attaches
//! CodeAgentCLI `.meta.json` display labels from the current sidecar on every response.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::{HARNESS_CODEAGENTCLI, NativeTranscript, ParsedTranscript, TranscriptRead};

/// Slices one transcript page from `parsed` and attaches current subagent display labels.
///
/// CodeAgentCLI labels are deliberately not stored in the parsed result or transcript cache:
/// every response re-reads the bounded `.meta.json` sidecar for each subagent present on the
/// page (falling back to the file stem), so sidecar changes take effect without cache
/// invalidation and cached/uncached reads return identical labels.
pub(crate) fn build_transcript_page(
    harness: &'static str,
    native_session_id: &str,
    parsed: &ParsedTranscript,
    subagent_paths: &HashMap<String, PathBuf>,
    generation: String,
    offset_entries: usize,
    max_entries: usize,
) -> TranscriptRead {
    let total = parsed.entries.len();
    let start = offset_entries.min(total);
    let end = start.saturating_add(max_entries).min(total);
    let has_more = end < total;
    let mut labels: HashMap<String, String> = HashMap::new();
    let entries = parsed.entries[start..end]
        .iter()
        .cloned()
        .map(|mut entry| {
            let label = entry.subagent_of.as_ref().map(|stem| {
                if harness == HARNESS_CODEAGENTCLI {
                    labels
                        .entry(stem.clone())
                        .or_insert_with(|| {
                            subagent_paths
                                .get(stem)
                                .and_then(|path| crate::codeagent::subagent_description(path))
                                .unwrap_or_else(|| stem.clone())
                        })
                        .clone()
                } else {
                    stem.clone()
                }
            });
            entry.subagent_label = label;
            entry
        })
        .collect();
    TranscriptRead {
        transcript: NativeTranscript {
            harness: harness.to_owned(),
            native_session_id: native_session_id.to_owned(),
            entries,
            usage: parsed.usage.clone(),
            skipped_entries: parsed.skipped_entries,
            truncated: parsed.truncated,
        },
        has_more,
        next_offset: has_more.then_some(end),
        generation,
    }
}
