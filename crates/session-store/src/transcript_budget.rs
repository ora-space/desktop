//! Shared session-budget planning for multi-file JSONL transcripts.
//!
//! Claude Code and CodeAgentCLI sessions consist of a main transcript plus any number of
//! subagent transcripts. Each file keeps its own 64 MiB tail window, and a single transcript
//! read is additionally capped by a 128 MiB session budget: the main file is always read first
//! (at most 64 MiB), then subagent files are admitted in descending source-mtime order (path
//! ascending on ties) until the remaining budget is exhausted. Older subagents dropped by the
//! budget still contribute to the generation fingerprint and cache validation candidates.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::{MAX_TRANSCRIPT_FILE_BYTES, MAX_TRANSCRIPT_SESSION_BYTES, SessionStoreError};

/// Byte limits that determine how one JSONL transcript read is windowed and budgeted.
///
/// Production reads use [`TranscriptLimits::PRODUCTION`]; tests may inject smaller values. The
/// limits are part of the transcript-cache key so entries parsed under test budgets can never
/// be reused by production reads.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TranscriptLimits {
    /// Per-file tail window cap (root ADR D6; production 64 MiB).
    pub max_file_bytes: u64,
    /// Combined session budget (this ADR D1; production 128 MiB).
    pub max_session_bytes: u64,
}

impl TranscriptLimits {
    /// Limits used by every production read: 64 MiB per file and 128 MiB per session.
    pub const PRODUCTION: Self = Self {
        max_file_bytes: MAX_TRANSCRIPT_FILE_BYTES,
        max_session_bytes: MAX_TRANSCRIPT_SESSION_BYTES,
    };
}

impl Default for TranscriptLimits {
    fn default() -> Self {
        Self::PRODUCTION
    }
}

/// One source file candidate with the exact `(path, len, mtime)` fingerprint shared by
/// generation tokens and transcript-cache validation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SourceCandidate {
    pub(crate) path: PathBuf,
    pub(crate) len: u64,
    pub(crate) mtime_nanos: u128,
}

impl SourceCandidate {
    /// Reads a file's identity from `symlink_metadata` without following links.
    pub(crate) fn from_path(path: &Path) -> Result<Self, SessionStoreError> {
        // symlink_metadata: fingerprint the entry itself, never a link target outside the store.
        let meta = std::fs::symlink_metadata(path).map_err(|source| SessionStoreError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let mtime_nanos = meta
            .modified()
            .ok()
            .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        Ok(Self {
            path: path.to_path_buf(),
            len: meta.len(),
            mtime_nanos,
        })
    }

    /// Formats the `len:mtime_nanos` stamp used in transcript generation tokens.
    pub(crate) fn stamp(&self) -> String {
        format!("{}:{}", self.len, self.mtime_nanos)
    }
}

/// Ordered candidate list of one multi-file session: main file first, then eligible subagent
/// files in path-ascending order (matching the generator's stable token order).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SessionCandidates {
    pub(crate) main: SourceCandidate,
    pub(crate) subagents: Vec<SourceCandidate>,
}

impl SessionCandidates {
    /// Flattens the list in the canonical order used for cache validation and generation.
    pub(crate) fn all(&self) -> Vec<SourceCandidate> {
        let mut all = Vec::with_capacity(1 + self.subagents.len());
        all.push(self.main.clone());
        all.extend(self.subagents.iter().cloned());
        all
    }

    /// Maps every eligible subagent's stable file-stem grouping id to its source path.
    pub(crate) fn subagent_paths(&self) -> HashMap<String, PathBuf> {
        self.subagents
            .iter()
            .map(|candidate| (subagent_stem(&candidate.path), candidate.path.clone()))
            .collect()
    }
}

/// Returns the stable grouping id of a subagent file: its file stem (`agent-<id>`).
pub(crate) fn subagent_stem(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// One file admitted to a session read with its allocated tail window.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PlannedFile {
    pub(crate) path: PathBuf,
    pub(crate) len: u64,
    pub(crate) window_bytes: u64,
    pub(crate) charge_bytes: u64,
}

/// How one transcript read allocates the session budget across the main file and subagents.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SessionPlan {
    pub(crate) main: PlannedFile,
    pub(crate) subagents: Vec<PlannedFile>,
    pub(crate) dropped_subagents: usize,
    pub(crate) charged_bytes: u64,
    pub(crate) truncated: bool,
}

impl SessionPlan {
    /// Returns every admitted file's path (main first, then admitted subagents).
    pub(crate) fn included_paths(&self) -> Vec<PathBuf> {
        let mut paths = Vec::with_capacity(1 + self.subagents.len());
        paths.push(self.main.path.clone());
        paths.extend(self.subagents.iter().map(|file| file.path.clone()));
        paths
    }
}

/// Orders subagent candidates newest-mtime first, path ascending on equal mtimes; a missing
/// `modified()` timestamp is represented as zero nanos (Unix epoch) and sorts oldest.
pub(crate) fn sorted_subagents_newest_first(subagents: &[SourceCandidate]) -> Vec<SourceCandidate> {
    let mut sorted = subagents.to_vec();
    sorted.sort_by(|left, right| {
        right
            .mtime_nanos
            .cmp(&left.mtime_nanos)
            .then_with(|| left.path.cmp(&right.path))
    });
    sorted
}

/// Plans one session read: the main file takes its own window first (at most 64 MiB), then each
/// subagent receives `min(remaining budget, 64 MiB)` in newest-mtime order; once the remaining
/// budget is zero every older subagent is dropped whole.
pub(crate) fn plan_session(
    candidates: &SessionCandidates,
    limits: TranscriptLimits,
) -> SessionPlan {
    let main_window = limits.max_file_bytes.min(limits.max_session_bytes);
    let main_charge = candidates.main.len.min(main_window);
    let mut remaining = limits.max_session_bytes.saturating_sub(main_charge);
    let mut truncated = candidates.main.len > main_window;
    let mut charged_bytes = main_charge;
    let main = PlannedFile {
        path: candidates.main.path.clone(),
        len: candidates.main.len,
        window_bytes: main_window,
        charge_bytes: main_charge,
    };
    let mut subagents = Vec::new();
    let mut dropped_subagents = 0usize;
    for candidate in sorted_subagents_newest_first(&candidates.subagents) {
        if remaining == 0 {
            dropped_subagents += 1;
            truncated = true;
            continue;
        }
        let window_bytes = limits.max_file_bytes.min(remaining);
        let charge_bytes = candidate.len.min(window_bytes);
        if candidate.len > window_bytes {
            truncated = true;
        }
        remaining = remaining.saturating_sub(charge_bytes);
        charged_bytes = charged_bytes.saturating_add(charge_bytes);
        subagents.push(PlannedFile {
            path: candidate.path,
            len: candidate.len,
            window_bytes,
            charge_bytes,
        });
    }
    SessionPlan {
        main,
        subagents,
        dropped_subagents,
        charged_bytes,
        truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        SessionCandidates, SourceCandidate, TranscriptLimits, plan_session,
        sorted_subagents_newest_first,
    };
    use pretty_assertions::assert_eq;
    use std::path::PathBuf;

    const MIB: u64 = 1024 * 1024;

    /// Creates a candidate with a small explicit mtime for ordering tests.
    fn candidate(path: &str, len: u64, mtime_nanos: u128) -> SourceCandidate {
        SourceCandidate {
            path: PathBuf::from(path),
            len,
            mtime_nanos,
        }
    }

    /// The production limits are the contract values from the ADR: 64 MiB per file, 128 MiB per
    /// session.
    #[test]
    fn production_limits_match_the_contract() {
        assert_eq!(
            TranscriptLimits::PRODUCTION,
            TranscriptLimits {
                max_file_bytes: 64 * MIB,
                max_session_bytes: 128 * MIB,
            }
        );
        assert_eq!(TranscriptLimits::default(), TranscriptLimits::PRODUCTION);
    }

    /// Subagents sort by mtime descending and fall back to path ascending on equal or missing
    /// mtimes; a filename-based order would fail this deterministic fixture.
    #[test]
    fn subagents_sort_by_mtime_then_path() {
        let candidates = vec![
            candidate("/s/agent-z.jsonl", 1, 100),
            candidate("/s/agent-a.jsonl", 1, 200),
            candidate("/s/agent-c.jsonl", 1, 100),
            candidate("/s/agent-b.jsonl", 1, 100),
            candidate("/s/agent-old.jsonl", 1, 0),
        ];
        let ordered = sorted_subagents_newest_first(&candidates)
            .into_iter()
            .map(|candidate| candidate.path.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            ordered,
            vec![
                "/s/agent-a.jsonl",
                "/s/agent-b.jsonl",
                "/s/agent-c.jsonl",
                "/s/agent-z.jsonl",
                "/s/agent-old.jsonl",
            ]
        );
    }

    /// The ADR boundary table: exact limits do not truncate, one byte over truncates, the main
    /// file is always charged first, and the newest oversized subagent is windowed rather than
    /// dropped.
    #[test]
    fn session_budget_boundary_table_matches_the_adr() {
        let limits = TranscriptLimits::PRODUCTION;

        // 60 MiB main + 8 MiB subagent: both complete, no truncation.
        let plan = plan_session(
            &SessionCandidates {
                main: candidate("/m.jsonl", 60 * MIB, 1),
                subagents: vec![candidate("/s/agent-a.jsonl", 8 * MIB, 2)],
            },
            limits,
        );
        assert_eq!(plan.charged_bytes, 68 * MIB);
        assert_eq!(plan.subagents.len(), 1);
        assert_eq!(plan.subagents[0].window_bytes, 64 * MIB);
        assert!(!plan.truncated);

        // 64 MiB main + three 32 MiB subagents: newest two fit, oldest is dropped whole.
        let plan = plan_session(
            &SessionCandidates {
                main: candidate("/m.jsonl", 64 * MIB, 1),
                subagents: vec![
                    candidate("/s/agent-c.jsonl", 32 * MIB, 300),
                    candidate("/s/agent-a.jsonl", 32 * MIB, 100),
                    candidate("/s/agent-b.jsonl", 32 * MIB, 200),
                ],
            },
            limits,
        );
        assert_eq!(
            plan.subagents
                .iter()
                .map(|file| file.path.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            vec!["/s/agent-c.jsonl", "/s/agent-b.jsonl"]
        );
        assert_eq!(plan.dropped_subagents, 1);
        assert_eq!(plan.charged_bytes, 128 * MIB);
        assert!(plan.truncated);

        // 64 MiB main + single 100 MiB subagent: the newest subagent is windowed, not dropped.
        let plan = plan_session(
            &SessionCandidates {
                main: candidate("/m.jsonl", 64 * MIB, 1),
                subagents: vec![candidate("/s/agent-big.jsonl", 100 * MIB, 2)],
            },
            limits,
        );
        assert_eq!(plan.subagents.len(), 1);
        assert_eq!(plan.subagents[0].window_bytes, 64 * MIB);
        assert_eq!(plan.subagents[0].charge_bytes, 64 * MIB);
        assert_eq!(plan.dropped_subagents, 0);
        assert_eq!(plan.charged_bytes, 128 * MIB);
        assert!(plan.truncated);

        // 64 MiB main + 64 MiB subagent: exactly 128 MiB, no truncation.
        let plan = plan_session(
            &SessionCandidates {
                main: candidate("/m.jsonl", 64 * MIB, 1),
                subagents: vec![candidate("/s/agent-a.jsonl", 64 * MIB, 2)],
            },
            limits,
        );
        assert_eq!(plan.charged_bytes, 128 * MIB);
        assert!(!plan.truncated);

        // One byte over 128 MiB truncates.
        let plan = plan_session(
            &SessionCandidates {
                main: candidate("/m.jsonl", 64 * MIB, 1),
                subagents: vec![candidate("/s/agent-a.jsonl", 64 * MIB + 1, 2)],
            },
            limits,
        );
        assert_eq!(plan.charged_bytes, 128 * MIB);
        assert_eq!(plan.subagents[0].window_bytes, 64 * MIB);
        assert!(plan.truncated);

        // 100 MiB main is windowed to 64 MiB, leaving 64 MiB for the 8 MiB subagent.
        let plan = plan_session(
            &SessionCandidates {
                main: candidate("/m.jsonl", 100 * MIB, 1),
                subagents: vec![candidate("/s/agent-a.jsonl", 8 * MIB, 2)],
            },
            limits,
        );
        assert_eq!(plan.main.window_bytes, 64 * MIB);
        assert_eq!(plan.main.charge_bytes, 64 * MIB);
        assert_eq!(plan.subagents[0].window_bytes, 64 * MIB);
        assert_eq!(plan.subagents[0].charge_bytes, 8 * MIB);
        assert!(plan.truncated);

        // 16 MiB main + six 8 MiB subagents: all complete, 64 MiB total.
        let plan = plan_session(
            &SessionCandidates {
                main: candidate("/m.jsonl", 16 * MIB, 1),
                subagents: (0..6)
                    .map(|index| candidate(&format!("/s/agent-{index}.jsonl"), 8 * MIB, index))
                    .collect(),
            },
            limits,
        );
        assert_eq!(plan.subagents.len(), 6);
        assert_eq!(plan.charged_bytes, 64 * MIB);
        assert!(!plan.truncated);
    }

    /// The main file's charge is subtracted before subagents are admitted: dropping that charge
    /// would let an older subagent in after the budget is already exhausted.
    #[test]
    fn main_file_charge_is_deducted_before_subagents() {
        let limits = TranscriptLimits {
            max_file_bytes: 64,
            max_session_bytes: 128,
        };
        let plan = plan_session(
            &SessionCandidates {
                main: candidate("/m.jsonl", 64, 1),
                subagents: vec![
                    candidate("/s/agent-new.jsonl", 32, 30),
                    candidate("/s/agent-mid.jsonl", 32, 20),
                    candidate("/s/agent-old.jsonl", 1, 10),
                ],
            },
            limits,
        );
        assert_eq!(plan.charged_bytes, 128);
        assert_eq!(plan.dropped_subagents, 1);
        assert_eq!(
            plan.subagents
                .iter()
                .map(|file| file.path.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            vec!["/s/agent-new.jsonl", "/s/agent-mid.jsonl"]
        );
        assert!(plan.truncated);
    }

    /// Subagent ordering is by source mtime, not by filename; renaming the same files flips
    /// which one is kept under a tight budget.
    #[test]
    fn subagent_order_follows_mtime_not_file_name() {
        let limits = TranscriptLimits {
            max_file_bytes: 16,
            max_session_bytes: 20,
        };
        let plan = plan_session(
            &SessionCandidates {
                main: candidate("/m.jsonl", 8, 1),
                subagents: vec![
                    candidate("/s/agent-a.jsonl", 8, 10),
                    candidate("/s/agent-z.jsonl", 12, 20),
                ],
            },
            limits,
        );
        assert_eq!(
            plan.subagents
                .iter()
                .map(|file| file.path.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            vec!["/s/agent-z.jsonl"]
        );
        assert_eq!(plan.dropped_subagents, 1);
    }
}
