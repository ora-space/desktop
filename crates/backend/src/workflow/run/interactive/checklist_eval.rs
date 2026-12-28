//! Deterministic evaluation of runtime checklist items against the workspace and node baseline.
//!
//! Only a valid `current` revision participates. Item blockers and undecidable `mustChange`
//! warnings are computed live and never written into the completion snapshot; the park site uses
//! the same evaluator to persist the per-park `observation` before a human confirms.

use super::checklist::{
    ChecklistCurrent, ChecklistItem, ChecklistObservation, ChecklistState, ChecklistView,
    MAX_CHECKLIST_MATCHED_FILES, checklist_digest, checklist_enabled,
    checklist_payload_replacement, parse_checklist,
};
use super::checklist_store::PendingDeclaration;
use super::super::completion_snapshot::{
    CompletionBlocker, CompletionBlockerKind, CompletionSnapshot, FILE_CHECK_UNAVAILABLE,
};
use super::super::worktree::{
    BaselineScope, WorktreeBaseline, WorktreeFile, git_ignored_paths, load_worktree_baseline,
    observe_declared_worktree_files,
};
use ora_application::{AgentCompletion, CompletionFile};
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
                blockers: vec![CompletionBlocker::new(CompletionBlockerKind::ChecklistMissing)],
                warnings: Vec::new(),
                undecidable_paths: Vec::new(),
                declared_digests: None,
            };
        }
        ChecklistState::Unconfirmed | ChecklistState::Confirmed => {}
    }
    let Some(current) = view.valid_current() else {
        return ChecklistEvaluation {
            blockers: vec![CompletionBlocker::new(CompletionBlockerKind::ChecklistMissing)],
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
    let checklist_completion = combined_completion(completion, Some(&current.items))
        .unwrap_or_else(|| AgentCompletion {
            files: Vec::new(),
            checklist: false,
        });
    let observation = observe_declared_worktree_files(worktree_root, &checklist_completion);
    let baseline = load_worktree_baseline(baselines_root, node_run_id);
    let current_ignored = git_ignored_paths(worktree_root);
    let mut matched_total: usize = 0;
    let mut counted: BTreeSet<String> = BTreeSet::new();
    for item in &current.items {
        let Ok(glob) = RelativeGlob::parse(&item.path) else {
            result
                .blockers
                .push(CompletionBlocker::new(CompletionBlockerKind::ChecklistMissing));
            continue;
        };
        let matching: BTreeSet<String> = observation
            .files
            .keys()
            .filter(|path| glob.matches(path))
            .cloned()
            .collect();
        let mut newly_counted = 0_usize;
        for path in &matching {
            if counted.insert(path.clone()) {
                newly_counted += 1;
            }
        }
        matched_total += newly_counted;
        let exceeded = matched_total > MAX_CHECKLIST_MATCHED_FILES;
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
        let mut undecidable = !observation.complete;
        for path in &matching {
            let after = observation.files.get(path).and_then(Option::as_ref);
            let Some(after) = after else {
                continue;
            };
            let static_covers = completion.is_some_and(|completion| {
                completion.files.iter().any(|file| file.matches(path))
            });
            let ignored_now = current_ignored
                .as_ref()
                .is_none_or(|ignored| ignored.contains(path));
            match decide_path(
                baseline.as_ref(),
                path,
                after,
                static_covers,
                ignored_now,
            ) {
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
        let combined = combined_completion(completion, Some(&current.items));
        let digests = combined.and_then(|combined| {
            observe_declared_worktree_files(worktree_root, &combined).content_digests()
        });
        result.declared_digests = if exceeded_any(&current.items, &observation.files) {
            None
        } else {
            digests
        };
    }
    result
}

/// Reports whether the entire checklist exceeds the deduplicated matched-file cap.
fn exceeded_any(
    items: &[ChecklistItem],
    files: &BTreeMap<String, Option<WorktreeFile>>,
) -> bool {
    let mut counted = BTreeSet::new();
    for item in items {
        let Ok(glob) = RelativeGlob::parse(&item.path) else {
            return true;
        };
        for path in files.keys().filter(|path| glob.matches(path)) {
            counted.insert(path.clone());
            if counted.len() > MAX_CHECKLIST_MATCHED_FILES {
                return true;
            }
        }
    }
    false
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
    pub observation: Option<ChecklistObservation>,
    /// True when the checklist side cannot prove a complete task-verdict binding (fail-closed).
    pub binding_incomplete: bool,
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
    if settled
        && let Some(pending) = pending
    {
        let digest = checklist_digest(&pending.items);
        let same = current
            .as_ref()
            .is_some_and(|current| current.digest == digest);
        if !same {
            let revision = current
                .as_ref()
                .map(|current| current.revision.saturating_add(1))
                .unwrap_or(1);
            if current.is_none() || view.state == ChecklistState::Missing || view.state == ChecklistState::Invalid {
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
            observation: view.observation,
            binding_incomplete: !settled,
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
    let binding_incomplete = evaluation
        .as_ref()
        .is_none_or(|evaluation| evaluation.declared_digests.is_none());
    let observation = evaluation.map(|evaluation| ChecklistObservation {
        revision: current.revision,
        turn_key: snapshot.turn_key.unwrap_or(ora_application::TurnKey {
            user_seq: 0,
            ended_seq: 0,
        }),
        undecidable_paths: evaluation.undecidable_paths,
    });
    let payload_patch = checklist_payload_replacement(&current, confirmation.as_ref(), observation.as_ref());
    ChecklistParkOutcome {
        payload_patch: Some(payload_patch),
        current: Some(current),
        observation,
        binding_incomplete,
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
    let Some(current) = view.valid_current() else {
        return None;
    };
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
