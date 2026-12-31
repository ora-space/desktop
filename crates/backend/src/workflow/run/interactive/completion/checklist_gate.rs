//! Runtime checklist glue kept out of the main completion gate for module size bounds.
//!
//! Live evaluation, park observation repair and the narrowed opening-turn force rule live here so
//! the completion gate reads as the ordered blocker pipeline without checklist helper noise.

use super::super::super::completion_snapshot::{
    CompletionBlocker, CompletionBlockerKind, CompletionMeta, CompletionPolicy,
    parse_completion_snapshot,
};
use super::super::checklist::parse_checklist;
use super::super::checklist_eval::{
    ChecklistEvaluation, evaluate_checklist, observation_completion_patch,
};
use super::completion_rejected;
use super::repairs::persist_checklist_observation;
use crate::error::BackendError;
use ora_application::AgentCompletion;
use ora_contracts::{EmptyErrorParams, PublicError};
use ora_db::SqliteWorkflowRunEngineRepository;
use ora_domain::{WorkflowNodeRun, WorkflowNodeRunId};
use serde_json::Value;
use std::path::Path;

/// Evaluates the live checklist gate and prepares its completion-time observation replacement.
pub(super) struct LiveChecklistGate {
    pub eval: ChecklistEvaluation,
    pub observation_patch: Option<Value>,
}

/// Evaluates checklist blockers/warnings and persists the guarded observation repair.
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_live_checklist(
    repository: &SqliteWorkflowRunEngineRepository,
    node_run_id: &WorkflowNodeRunId,
    payload: Option<&str>,
    completion: Option<&AgentCompletion>,
    enabled: bool,
    baselines_root: &Path,
    worktree_root: &Path,
    requires_verdict: bool,
    turn_key: Option<ora_application::TurnKey>,
) -> LiveChecklistGate {
    let view = parse_checklist(payload);
    let eval = if enabled {
        evaluate_checklist(
            completion,
            &view,
            node_run_id,
            baselines_root,
            worktree_root,
            requires_verdict,
        )
    } else {
        ChecklistEvaluation::default()
    };
    let observation_patch = if enabled {
        observation_completion_patch(&view, turn_key, &eval.undecidable_paths)
    } else {
        None
    };
    if let Some(patch) = observation_patch.as_ref() {
        persist_checklist_observation(repository, node_run_id, patch);
    }
    LiveChecklistGate {
        eval,
        observation_patch,
    }
}

/// Joins the completion-time checklist observation replacement into the commit patch.
pub(super) fn merge_observation_patch(
    patch: Option<Value>,
    checklist: Option<Value>,
) -> Option<Value> {
    let Some(checklist) = checklist else {
        return patch;
    };
    let mut object = match patch {
        Some(Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    if let Value::Object(checklist) = checklist {
        object.extend(checklist);
    }
    Some(Value::Object(object))
}

/// Rejects a combined first-turn confirmation and force before the node is claimed.
///
/// The combination is only meaningful for an `agent` policy node whose opening turn is still
/// unconfirmed. Without a signal, force covers the signal gate. Checklist-enabled nodes defer the
/// remaining-blocker check to prepare, where live checklist blockers exist; every other node keeps
/// the original verdict-only exception unchanged.
pub(super) fn validate_first_turn_force_confirmation(
    node_run: &WorkflowNodeRun,
    requires_verdict: bool,
    checklist_enabled: bool,
) -> Result<(), BackendError> {
    let meta = CompletionMeta::from_payload(node_run.payload.as_deref());
    let snapshot = parse_completion_snapshot(node_run.payload.as_deref());
    let has_unconfirmed = snapshot.as_ref().is_some_and(|snapshot| {
        snapshot
            .blockers
            .iter()
            .any(|blocker| blocker.kind == CompletionBlockerKind::TurnUnconfirmed)
    });
    if meta.policy != CompletionPolicy::Agent || !has_unconfirmed {
        return Err(completion_rejected(PublicError::InvalidRequest(
            EmptyErrorParams {},
        )));
    }
    if !checklist_enabled && meta.agent_signal.is_some() && !requires_verdict {
        return Err(completion_rejected(PublicError::InvalidRequest(
            EmptyErrorParams {},
        )));
    }
    Ok(())
}

/// Reports whether a combined `confirmInitialTurn + force` request must be rejected.
pub(super) fn force_initial_combination_invalid(
    checklist_enabled: bool,
    had_unconfirmed: bool,
    unfulfilled: &[CompletionBlocker],
    signal_matches: bool,
) -> bool {
    if checklist_enabled {
        // Only checklist-enabled nodes use the narrowed rule: after excluding the lifted
        // `turn_unconfirmed` and confirmation-class `agent_confirmation_pending`, at least one
        // coverable blocker (including `checklist_confirmation_pending`) must remain.
        let has_coverable = unfulfilled.iter().any(|blocker| {
            !matches!(
                blocker.kind,
                CompletionBlockerKind::TurnUnconfirmed
                    | CompletionBlockerKind::AgentConfirmationPending
            )
        });
        return !had_unconfirmed || !has_coverable;
    }
    let signaled_without_verdict_blocker = signal_matches
        && !unfulfilled
            .iter()
            .any(|blocker| blocker.kind.is_task_verdict());
    !had_unconfirmed || unfulfilled.is_empty() || signaled_without_verdict_blocker
}
