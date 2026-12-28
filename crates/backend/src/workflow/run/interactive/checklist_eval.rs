//! Deterministic evaluation of runtime checklist items against the workspace and node baseline.
//!
//! Only a valid `current` revision participates. Item blockers and undecidable `mustChange`
//! warnings are computed live and never written into the completion snapshot; the park site uses
//! the same evaluator to persist the per-park `observation` before a human confirms.

use super::super::completion_snapshot::{
    CompletionBlocker, CompletionBlockerKind, CompletionSnapshot, FILE_CHECK_UNAVAILABLE,
};
use super::super::worktree::{
    BaselineScope, WorktreeBaseline, WorktreeFile, capture_worktree_paths,
    declared_candidate_files, git_ignored_paths, inspect_candidate_paths, load_worktree_baseline,
};
#[cfg(test)]
use super::checklist::ChecklistItem;
use super::checklist::{
    ChecklistCurrent, ChecklistObservation, ChecklistState, ChecklistView,
    MAX_CHECKLIST_MATCHED_FILES, checklist_digest, checklist_enabled,
    checklist_payload_replacement, parse_checklist,
};
use super::checklist_store::PendingDeclaration;
use ora_application::AgentCompletion;
#[cfg(test)]
use ora_application::CompletionFile;
use ora_domain::WorkflowNodeRunId;
use ora_utils::path::RelativeGlob;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The live checklist result joined into the completion gate and task verdict binding.
#[derive(Debug, Default)]
pub(crate) struct ChecklistEvaluation {
    pub blockers: Vec<CompletionBlocker>,
    pub warnings: Vec<String>,
    pub undecidable_paths: Vec<String>,
    /// Combined static + checklist observation digests for failureBlock; `None` fails closed.
    pub declared_digests: Option<BTreeMap<String, String>>,
}

/// Converts canonical checklist items into an agent completion for shared worktree observation.
#[cfg(test)]
pub(crate) fn combined_completion(
    static_completion: Option<&AgentCompletion>,
    checklist_items: Option<&[ChecklistItem]>,
) -> Option<AgentCompletion> {
    let mut files = static_completion
        .map(|completion| completion.files.clone())
        .unwrap_or_default();
    if let Some(items) = checklist_items {
        for item in items {
            let glob = RelativeGlob::parse(&item.path).ok()?;
            files.push(CompletionFile {
                glob,
                must_change: item.must_change,
            });
        }
    }
    Some(AgentCompletion {
        files,
        checklist: false,
    })
}

/// Evaluates a checklist-enabled node's live blockers and task-verdict observation.
pub(crate) fn evaluate_checklist(
    completion: Option<&AgentCompletion>,
    view: &ChecklistView,
    node_run_id: &WorkflowNodeRunId,
    baselines_root: &Path,
    worktree_root: &Path,
    bind_task_verdict: bool,
) -> ChecklistEvaluation {
    if !checklist_enabled(completion) {
        return ChecklistEvaluation::default();
    }
    match view.state {
        ChecklistState::Missing | ChecklistState::Invalid => {
            return ChecklistEvaluation {
                blockers: vec![CompletionBlocker::new(
                    CompletionBlockerKind::ChecklistMissing,
                )],
                warnings: Vec::new(),
                undecidable_paths: Vec::new(),
                declared_digests: None,
            };
        }
        ChecklistState::Unconfirmed | ChecklistState::Confirmed => {}
    }
    let Some(current) = view.valid_current() else {
        return ChecklistEvaluation {
            blockers: vec![CompletionBlocker::new(
                CompletionBlockerKind::ChecklistMissing,
            )],
            warnings: Vec::new(),
            undecidable_paths: Vec::new(),
            declared_digests: None,
        };
    };
    let mut result = ChecklistEvaluation::default();
    if view.state == ChecklistState::Unconfirmed {
        result.blockers.push(CompletionBlocker::new(
            CompletionBlockerKind::ChecklistConfirmationPending,
        ));
    }
    // Match every item against the raw Git listing first and only then check the matched paths for
    // portability, containment and type: an unrelated nested repository or reserved file name in
    // the workspace must never degrade any item (D2.6). Observation completeness is recorded per
    // item, so one unreadable matched path only affects the items that matched it.
    //
    // Count the deduplicated matched paths across the whole checklist before reading any file
    // content. Only items whose matched paths fit inside the whole-list quota are fully observed:
    // an over-quota item never adds its new paths to the cumulative set, so later items that only
    // re-observe paths already counted and digested are still judged instead of inheriting the
    // earlier item's over-quota warning. Items that need new paths beyond the quota degrade only
    // their own `mustChange` judgment while their existence check still runs.
    let (candidates, listing_complete) = declared_candidate_files(worktree_root, true);
    let globs: Vec<Option<RelativeGlob>> = current
        .items
        .iter()
        .map(|item| RelativeGlob::parse(&item.path).ok())
        .collect();
    let raw_matches: Vec<BTreeSet<String>> = current
        .items
        .iter()
        .zip(&globs)
        .map(|(_, glob)| {
            glob.as_ref()
                .map(|glob| {
                    candidates
                        .iter()
                        .filter(|path| glob.matches(path))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect();
    let matched_candidates: BTreeSet<String> = raw_matches.iter().flatten().cloned().collect();
    let (regular_files, unobservable_paths) =
        inspect_candidate_paths(worktree_root, &matched_candidates);

    let mut counted: BTreeSet<String> = BTreeSet::new();
    let mut read_paths: BTreeSet<String> = BTreeSet::new();
    let mut plans = Vec::with_capacity(current.items.len());
    let mut exceeded_any = false;
    let mut unobservable_matched_any = false;
    for ((item, glob), raw) in current.items.iter().zip(globs).zip(raw_matches) {
        let matching: BTreeSet<String> = raw.intersection(&regular_files).cloned().collect();
        let unobservable_matched = raw.iter().any(|path| unobservable_paths.contains(path));
        unobservable_matched_any |= unobservable_matched;
        let new_paths = matching
            .iter()
            .filter(|path| !counted.contains(*path))
            .count();
        let exceeded = counted.len().saturating_add(new_paths) > MAX_CHECKLIST_MATCHED_FILES;
        exceeded_any |= exceeded;
        if !exceeded {
            counted.extend(matching.iter().cloned());
            let should_read = bind_task_verdict || item.must_change;
            if should_read {
                read_paths.extend(matching.iter().cloned());
            }
        }
        plans.push((glob, matching, exceeded, unobservable_matched));
    }
    let observed = capture_worktree_paths(worktree_root, &read_paths);
    let baseline = load_worktree_baseline(baselines_root, node_run_id);
    let current_ignored = git_ignored_paths(worktree_root);

    for (item, (glob, matching, exceeded, unobservable_matched)) in current.items.iter().zip(plans)
    {
        let Some(glob) = glob else {
            result.blockers.push(CompletionBlocker::new(
                CompletionBlockerKind::ChecklistMissing,
            ));
            continue;
        };
        let _ = glob;
        if matching.is_empty() {
            result.blockers.push(CompletionBlocker {
                kind: CompletionBlockerKind::ChecklistItemMissing,
                params: json!({ "path": item.path }),
            });
            continue;
        }
        if !item.must_change {
            continue;
        }
        if exceeded {
            result.undecidable_paths.push(item.path.clone());
            continue;
        }
        let mut changed = false;
        let mut undecidable = !listing_complete
            || unobservable_matched
            || matching.iter().any(|path| observed.failed.contains(path));
        for path in &matching {
            let after = observed.files.get(path).and_then(Option::as_ref);
            let Some(after) = after else {
                undecidable = true;
                continue;
            };
            let static_covers = completion
                .is_some_and(|completion| completion.files.iter().any(|file| file.matches(path)));
            let ignored_now = current_ignored
                .as_ref()
                .is_none_or(|ignored| ignored.contains(path));
            match decide_path(baseline.as_ref(), path, after, static_covers, ignored_now) {
                PathDecision::Changed => {
                    changed = true;
                    break;
                }
                PathDecision::Undecidable => undecidable = true,
                PathDecision::Unchanged => {}
            }
        }
        if changed {
            continue;
        }
        if undecidable {
            result.undecidable_paths.push(item.path.clone());
        } else {
            result.blockers.push(CompletionBlocker {
                kind: CompletionBlockerKind::ChecklistItemUnchanged,
                params: json!({ "path": item.path }),
            });
        }
    }
    if !result.undecidable_paths.is_empty() {
        result.warnings.push(FILE_CHECK_UNAVAILABLE.to_string());
    }
    if bind_task_verdict {
        let static_digests = match completion {
            None => Some(BTreeMap::new()),
            Some(completion) => {
                super::super::worktree::observe_declared_worktree_files(worktree_root, completion)
                    .content_digests()
            }
        };
        let checklist_complete = listing_complete
            && !unobservable_matched_any
            && !exceeded_any
            && observed.failed.is_empty();
        let checklist_digests = checklist_complete
            .then(|| observed.content_digests())
            .flatten();
        result.declared_digests = match (static_digests, checklist_digests) {
            (Some(mut static_digests), Some(checklist_digests)) => {
                static_digests.extend(checklist_digests);
                Some(static_digests)
            }
            _ => None,
        };
    }
    result
}

/// How one existing matched path is judged against the node baseline.
enum PathDecision {
    Changed,
    Unchanged,
    Undecidable,
}

/// Decides whether one path proves a change under the runtime checklist observability rules.
///
/// Baseline absence proves a new file only when the start snapshot covered the path's whole
/// observation domain: a `Full` baseline with a recorded ignore range that excluded the path, or
/// a targeted static declaration. Ignored starts, declared-only baselines and legacy baselines
/// without an ignore range degrade to undecidable instead of treating `None` as changed.
fn decide_path(
    baseline: Option<&WorktreeBaseline>,
    path: &str,
    after: &WorktreeFile,
    static_covers: bool,
    ignored_now: bool,
) -> PathDecision {
    let Some(baseline) = baseline else {
        return PathDecision::Undecidable;
    };
    if !static_covers && ignored_now {
        return PathDecision::Undecidable;
    }
    let before = baseline.files.get(path);
    let started_ignored = baseline
        .ignored
        .as_ref()
        .is_some_and(|ignored| ignored.contains(path));
    if !static_covers && started_ignored {
        return PathDecision::Undecidable;
    }
    match before {
        Some(Some(before)) => {
            if before.same_content(after) {
                PathDecision::Unchanged
            } else {
                PathDecision::Changed
            }
        }
        Some(None) if baseline.legacy && matches!(after, WorktreeFile::Binary { .. }) => {
            PathDecision::Undecidable
        }
        Some(None) => PathDecision::Changed,
        None if static_covers => PathDecision::Changed,
        None => match baseline.scope {
            BaselineScope::Declared => PathDecision::Undecidable,
            BaselineScope::Full => {
                if baseline.ignored.is_some() {
                    PathDecision::Changed
                } else {
                    PathDecision::Undecidable
                }
            }
        },
    }
}

/// Returns whether a turn is settled enough to seal its declaration and rewrite observation.
pub(crate) fn checklist_turn_settled(snapshot: &CompletionSnapshot) -> bool {
    snapshot.turn_key.is_some()
        && !snapshot.provisional
        && snapshot.stop_reason.as_deref() == Some("end_turn")
        && !snapshot
            .blockers
            .iter()
            .any(|blocker| blocker.kind == CompletionBlockerKind::TurnUnknown)
}

/// The payload replacement and post-seal state produced by one park.
#[derive(Debug, Default)]
pub(crate) struct ChecklistParkOutcome {
    /// Complete top-level `deliverableChecklist` replacement to merge in the park transaction.
    pub payload_patch: Option<serde_json::Value>,
    /// Valid current revision after sealing, used for task-verdict binding and instruction state.
    pub current: Option<ChecklistCurrent>,
    /// Combined static + checklist file digests computed under the whole-list cap; `None` fails closed.
    pub declared_digests: Option<BTreeMap<String, String>>,
    /// Generic file-check warnings produced while observing the sealed checklist.
    pub warnings: Vec<String>,
}

/// Seals a pending declaration, applies idempotent digest rules and rewrites park observation.
#[allow(clippy::too_many_arguments)]
pub(crate) fn seal_checklist_at_park(
    existing_payload: Option<&str>,
    pending: Option<PendingDeclaration>,
    attempt_id: Option<&str>,
    snapshot: &CompletionSnapshot,
    declared_at: i64,
    completion: Option<&AgentCompletion>,
    node_run_id: &WorkflowNodeRunId,
    baselines_root: &Path,
    worktree_root: Option<&Path>,
) -> ChecklistParkOutcome {
    if !checklist_enabled(completion) {
        return ChecklistParkOutcome::default();
    }
    let view = parse_checklist(existing_payload);
    let settled = checklist_turn_settled(snapshot);
    let mut current = view.valid_current().cloned();
    let mut confirmation = view.confirmation.clone();
    if settled && let Some(pending) = pending {
        let digest = checklist_digest(&pending.items);
        let same = current
            .as_ref()
            .is_some_and(|current| current.digest == digest);
        if !same {
            let revision = current
                .as_ref()
                .map(|current| current.revision.saturating_add(1))
                .unwrap_or(1);
            if current.is_none()
                || view.state == ChecklistState::Missing
                || view.state == ChecklistState::Invalid
            {
                confirmation = None;
            }
            current = Some(ChecklistCurrent {
                revision,
                declaration_id: pending.declaration_id,
                attempt_id: attempt_id.unwrap_or_default().to_string(),
                turn_key: snapshot.turn_key.unwrap_or(ora_application::TurnKey {
                    user_seq: 0,
                    ended_seq: 0,
                }),
                declared_at,
                digest,
                items: pending.items,
            });
        }
    }
    let Some(current) = current else {
        return ChecklistParkOutcome::default();
    };
    if !settled {
        return ChecklistParkOutcome {
            payload_patch: None,
            current: Some(current),
            declared_digests: None,
            warnings: Vec::new(),
        };
    }
    let evaluation = worktree_root.map(|worktree_root| {
        evaluate_checklist(
            Some(&AgentCompletion {
                files: completion.map(|c| c.files.clone()).unwrap_or_default(),
                checklist: true,
            }),
            &ChecklistView {
                state: ChecklistState::Unconfirmed,
                current: Some(current.clone()),
                confirmation: None,
                observation: None,
            },
            node_run_id,
            baselines_root,
            worktree_root,
            true,
        )
    });
    let turn_key = snapshot.turn_key.unwrap_or(ora_application::TurnKey {
        user_seq: 0,
        ended_seq: 0,
    });
    let (undecidable_paths, warnings, declared_digests) = match evaluation {
        Some(evaluation) => (
            evaluation.undecidable_paths,
            evaluation.warnings,
            evaluation.declared_digests,
        ),
        None => {
            // An unresolvable worktree cannot verify changes: keep every mustChange item visible
            // as undecidable instead of silently clearing the observation.
            let undecidable_paths = current
                .items
                .iter()
                .filter(|item| item.must_change)
                .map(|item| item.path.clone())
                .collect::<Vec<_>>();
            let warnings = if undecidable_paths.is_empty() {
                Vec::new()
            } else {
                vec![FILE_CHECK_UNAVAILABLE.to_string()]
            };
            (undecidable_paths, warnings, None)
        }
    };
    let observation = Some(ChecklistObservation {
        revision: current.revision,
        turn_key,
        undecidable_paths,
    });
    let payload_patch =
        checklist_payload_replacement(&current, confirmation.as_ref(), observation.as_ref());
    ChecklistParkOutcome {
        payload_patch: Some(payload_patch),
        current: Some(current),
        declared_digests,
        warnings,
    }
}

/// Builds the guarded completion-time observation replacement for a valid current revision.
///
/// Completion rechecks live workspace undecidable paths; the final completion transaction carries
/// the same replacement so an early projection repair and the terminal row cannot disagree.
pub(crate) fn observation_completion_patch(
    view: &ChecklistView,
    turn_key: Option<ora_application::TurnKey>,
    undecidable_paths: &[String],
) -> Option<serde_json::Value> {
    let current = view.valid_current()?;
    let turn_key = turn_key?;
    let observation = ChecklistObservation {
        revision: current.revision,
        turn_key,
        undecidable_paths: undecidable_paths.to_vec(),
    };
    Some(checklist_payload_replacement(
        current,
        view.confirmation.as_ref(),
        Some(&observation),
    ))
}
