//! Completion snapshot repair and payload-only persistence helpers.
//!
//! These writes happen only while the row remains Pending; keeping them apart from the gate keeps
//! prepare_completion's blocker/approval ordering reviewable and enforces the 800-line module cap.
use super::super::super::completion_snapshot::{
    CompletionPolicy, CompletionSnapshot, completion_payload, with_file_check_warning,
};
use ora_application::Clock;
use ora_db::SqliteWorkflowRunEngineRepository;
use ora_domain::WorkflowNodeRunId;
use ora_logging::ora_warn;

/// Returns the snapshot the gate must apply, repairing or materializing it first when needed.
///
/// Two upgrade paths write the derived snapshot back as a payload-only guarded `Pending` update:
/// a provisional snapshot written before the actor settled, and a node that parked before
/// snapshots existed (no `payload.completion` at all). Both are re-derived only while the stored
/// snapshot still lacks a turn identity, and a repair is only accepted when it describes the same
/// user message, so a later turn can never be substituted for the one the user acted on.
pub(super) fn settle_snapshot(
    repository: &SqliteWorkflowRunEngineRepository,
    node_run_id: &WorkflowNodeRunId,
    stored: Option<&CompletionSnapshot>,
    derived: CompletionSnapshot,
) -> CompletionSnapshot {
    let Some(stored) = stored else {
        // Upgrade path: the node parked before snapshots existed. Materialize once so the
        // blockers gate below applies to it exactly as it does to a new node.
        return persist_derived_snapshot(repository, node_run_id, derived);
    };
    if derived.turn_key.is_none() {
        // Nothing settled yet, so there is nothing to repair with; keep the stored snapshot.
        return stored.clone();
    }
    let same_user_message = match (stored.user_seq, derived.user_seq) {
        // A snapshot with no `userSeq` could not read history at park time, so there is no
        // identity to contradict and the repaired turn is the best available description.
        (None, _) | (_, None) => true,
        (Some(stored_seq), Some(derived_seq)) => stored_seq == derived_seq,
    };
    // A snapshot that already has a turn identity is not provisional in practice: it settled.
    if !same_user_message || (stored.turn_key.is_some() && !stored.provisional) {
        return stored.clone();
    }
    persist_derived_snapshot(repository, node_run_id, derived)
}

/// Adds baseline/file-check warnings to an already stored snapshot and persists any new ones.
///
/// The write is payload-only and guarded by `Pending`, like the other completion repairs; a failed
/// write keeps the in-memory warning for this completion and only logs the stale projection.
pub(super) fn persist_file_warnings(
    repository: &SqliteWorkflowRunEngineRepository,
    node_run_id: &WorkflowNodeRunId,
    snapshot: CompletionSnapshot,
    completion: Option<&ora_application::AgentCompletion>,
    baseline_available: bool,
    extra_warnings: &[String],
) -> CompletionSnapshot {
    let original_warnings = snapshot.warnings.len();
    let mut warned = with_file_check_warning(snapshot, completion, baseline_available);
    for warning in extra_warnings {
        if !warned.warnings.iter().any(|existing| existing == warning) {
            warned.warnings.push(warning.clone());
        }
    }
    if warned.warnings.len() != original_warnings {
        persist_derived_snapshot(repository, node_run_id, warned.clone());
    }
    warned
}

/// Writes the derived snapshot back and returns it, logging instead of failing on a lost guard.
///
/// The `Pending` guard is what keeps this safe outside the per-run gate: a completion or cancel
/// that already committed leaves the row outside `Pending`, so the stale snapshot is dropped.
fn persist_derived_snapshot(
    repository: &SqliteWorkflowRunEngineRepository,
    node_run_id: &WorkflowNodeRunId,
    derived: CompletionSnapshot,
) -> CompletionSnapshot {
    let patch = completion_payload(&derived);
    persist_patch(repository, node_run_id, &patch);
    derived
}

/// Persists a completion-time checklist observation replacement while the row stays Pending.
pub(super) fn persist_checklist_observation(
    repository: &SqliteWorkflowRunEngineRepository,
    node_run_id: &WorkflowNodeRunId,
    patch: &serde_json::Value,
) {
    persist_patch(repository, node_run_id, patch);
}

/// Writes the frozen completion policy onto a payload that predates the field.
pub(super) fn persist_completion_policy(
    repository: &SqliteWorkflowRunEngineRepository,
    node_run_id: &WorkflowNodeRunId,
    policy: CompletionPolicy,
) {
    let patch = serde_json::json!({ "completionPolicy": policy });
    persist_patch(repository, node_run_id, &patch);
}

/// Applies one payload-only guarded repair, logging instead of failing on a lost guard.
fn persist_patch(
    repository: &SqliteWorkflowRunEngineRepository,
    node_run_id: &WorkflowNodeRunId,
    patch: &serde_json::Value,
) {
    if let Err(error) = repository.repair_node_payload(
        node_run_id,
        patch,
        crate::clock::SystemClock.now_timestamp_millis(),
    ) {
        ora_warn!(
            node_run_id = %node_run_id,
            error = %error,
            "failed to persist a completion snapshot while preparing a completion"
        );
    }
}

/// Returns whether a payload already names its completion policy.
pub(super) fn payload_has_completion_policy(payload: Option<&str>) -> bool {
    payload
        .and_then(|payload| serde_json::from_str::<serde_json::Value>(payload).ok())
        .is_some_and(|payload| payload.get("completionPolicy").is_some())
}
