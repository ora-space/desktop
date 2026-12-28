//! Orchestrates human completion of an interactive workflow node.
//!
//! The core (validating, assembling the conversation, diffing the worktree) lives here so the
//! future agent/CLI path can reuse the same commit through the engine. The session stop and the
//! engine commit are done by the caller around [`prepare_completion`].

use super::super::completion_snapshot::{
    CompletionBlocker, CompletionBlockerKind, CompletionConfirmation, CompletionMeta,
    CompletionPolicy, CompletionSnapshot, CompletionSnapshotExt, ConfirmationBy,
    FILE_CHECK_UNAVAILABLE, TurnOrigin, completion_final_text, completion_payload,
    derive_completion_snapshot, forced_completion_audit, has_precise_stop_blocker,
    parse_completion_snapshot, trailing_assistant_text, unknown_completion_snapshot,
    with_file_check_warning,
};
mod repairs;
use super::super::executor::apply_output_contract;
use super::super::worktree::worktree_baseline_available;
use super::CompletingNodeRuns;
use super::blocked_completion::{ensure_debug_inactive, prepare_blocked_completion};
use super::checklist_eval::{
    ChecklistEvaluation, evaluate_checklist, observation_completion_patch,
};
use super::checklist::{checklist_enabled, parse_checklist};
use super::completion_files::declared_file_blockers;
use super::task_verdict::{interactive_verdict_blocker, is_interactive_verdict_turn};
use crate::error::{BackendError, ErrorClassification};
use crate::git_cleanup::KeyedResourceLocks;
use ora_application::{
    ApplicationError, BlockedTaskVerdict, FileChange, WorkflowGraph, WorkflowRunEngineRepository,
};
use ora_contracts::{
    EmptyErrorParams, NodeCompletionRequester, PublicError, WorkflowNodeCompletionBlocker,
    WorkflowNodeCompletionBlockerKind, WorkflowNodeCompletionBlockerParams,
    WorkflowNodeIncompleteParams, WorkflowNodeOutputChangedParams, WorkflowNodeSignalChangedParams,
    WorkflowNodeTurnChangedParams, WorkflowNodeTurnKey,
};
use ora_db::{RepositoryPool, SqliteWorkflowRunEngineRepository};
use ora_domain::{
    SessionId, WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunId, WorkflowRunStatus,
};
use ora_history::read_session_history;
use repairs::{
    payload_has_completion_policy, persist_checklist_observation, persist_completion_policy,
    persist_file_warnings, settle_snapshot,
};
use std::path::Path;
use std::sync::Arc;

/// The assembled result of validating and preparing one interactive node completion.
#[derive(Debug)]
pub(crate) struct PreparedCompletion {
    pub parked_file_changes: Option<Vec<FileChange>>,
    pub node_run_id: WorkflowNodeRunId,
    pub output: Option<String>,
    pub structured_output: Option<serde_json::Value>,
    pub stop_reason: Option<String>,
    pub session_id: Option<SessionId>,
    /// Payload keys committed atomically with the completion (forced audit, file warnings).
    pub payload_patch: Option<serde_json::Value>,
    /// Frozen declaration reused to capture declared ignored files in the display diff.
    pub completion: Option<ora_application::AgentCompletion>,
    /// The human approval of an accepted agent signal, committed with the completion.
    pub confirmation: Option<CompletionConfirmation>,
    /// Who the server attributes this completion to, derived from the signal path.
    pub requester: NodeCompletionRequester,
}

/// Joins the completion-time checklist observation replacement into the commit patch.
fn merge_checklist_observation_patch(
    patch: Option<serde_json::Value>,
    checklist: Option<serde_json::Value>,
) -> Option<serde_json::Value> {
    let Some(checklist) = checklist else {
        return patch;
    };
    let mut object = match patch {
        Some(serde_json::Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    if let serde_json::Value::Object(checklist) = checklist {
        object.extend(checklist);
    }
    Some(serde_json::Value::Object(object))
}

/// Merges the commit-time payload patch with the confirmation and server-derived requester.
pub(crate) fn merge_completion_patch(
    payload_patch: Option<serde_json::Value>,
    confirmation: Option<CompletionConfirmation>,
    requester: NodeCompletionRequester,
) -> Option<serde_json::Value> {
    let mut patch = payload_patch.unwrap_or_else(|| serde_json::json!({}));
    if let Some(confirmation) = confirmation {
        patch["confirmation"] = serde_json::to_value(confirmation).ok()?;
    }
    patch["requester"] = serde_json::to_value(requester).ok()?;
    Some(patch)
}

/// What the user explicitly approved on this completion request.
///
/// Both flags are user decisions, not derived state: `confirm_initial_turn` adopts the workflow's
/// opening turn, `force` overrides a non-confirmation blocker. They are mutually exclusive at the
/// request boundary — one says the gate is satisfied, the other says it is overridden — so the
/// approval models them as named constants instead of two positional booleans (ADR D2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct CompletionApproval {
    pub(crate) confirm_initial_turn: bool,
    pub(crate) force: bool,
    /// Fingerprint of the confirmed agent signal id; `None` when the request did not confirm one.
    pub(crate) confirm_agent_completion: Option<u64>,
    /// The host is accepting a settled signal without a user request (headless auto-accept).
    pub(crate) auto_confirm: bool,
}

/// FNV-1a fingerprint used to keep the approval `Copy` while still binding the confirmation to
/// the exact signal id the client saw.
pub(crate) fn signal_fingerprint(signal_id: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in signal_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    hash
}

impl CompletionApproval {
    /// A plain completion with no override.
    pub(crate) const PLAIN: Self = Self {
        confirm_initial_turn: false,
        force: false,
        confirm_agent_completion: None,
        auto_confirm: false,
    };
    /// Adopts the workflow's opening turn as a normal completion.
    #[cfg(test)]
    pub(crate) const CONFIRM: Self = Self {
        confirm_initial_turn: true,
        force: false,
        confirm_agent_completion: None,
        auto_confirm: false,
    };
    /// Completes despite a non-confirmation blocker, recording the forced audit.
    #[cfg(test)]
    pub(crate) const FORCE: Self = Self {
        confirm_initial_turn: false,
        force: true,
        confirm_agent_completion: None,
        auto_confirm: false,
    };
}

/// Atomically claims an awaiting interactive node for manual completion under the per-run gate.
///
/// The gate is held while the run and node are validated and the node is inserted into the
/// completing set, so any prompt that arrives after this point is rejected until the completion
/// commits (or fails and releases the claim). Returns the claimed node-run id.
pub(crate) fn claim_node_for_completion(
    pool: &RepositoryPool,
    run_locks: &Arc<KeyedResourceLocks>,
    completing_node_runs: &Arc<CompletingNodeRuns>,
    run_id: &WorkflowRunId,
    node_id: &str,
    observed: Option<&str>,
    approval: &CompletionApproval,
) -> Result<WorkflowNodeRunId, BackendError> {
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let _gate = run_locks.acquire_exclusive(run_id.as_ref());
    let context = repository
        .find_execution_context(run_id)
        .map_err(repository_error)?
        .ok_or_else(|| ApplicationError::WorkflowRunNotFound {
            run_id: run_id.to_string(),
        })?;
    let rejected = || ApplicationError::WorkflowNodeNotAwaitingInput {
        node_id: node_id.to_string(),
    };
    if context.run.status != WorkflowRunStatus::Running {
        return Err(rejected().into());
    }
    let attempt = match observed {
        Some(id) => Some(WorkflowNodeRunId::new(id)),
        None => repository
            .unique_completion_attempt(run_id, node_id)
            .map_err(repository_error)?,
    }
    .ok_or_else(rejected)?;
    let node_run = repository
        .find_node_run_by_id(&attempt)
        .map_err(repository_error)?
        .filter(|row| {
            &row.run_id == run_id
                && row.node_id == node_id
                && row.status == WorkflowNodeStatus::Pending
        })
        .ok_or_else(rejected)?;
    if completion_is_fenced(&repository, run_id, &attempt)? {
        return Err(rejected().into());
    }
    if BlockedTaskVerdict::from_payload(node_run.payload.as_deref()).is_some() {
        ensure_debug_inactive(pool, run_id)?;
        if !repository
            .active_task_block_position(&attempt)
            .map_err(repository_error)?
        {
            return Err(rejected().into());
        }
        if observed.is_none()
            || approval.confirm_initial_turn
            || approval.confirm_agent_completion.is_some()
            || approval.auto_confirm
        {
            return Err(completion_rejected(PublicError::InvalidRequest(
                EmptyErrorParams {},
            )));
        }
    } else if !repository
        .active_interactive_position(&attempt)
        .map_err(repository_error)?
    {
        return Err(rejected().into());
    }
    if approval.force && approval.confirm_initial_turn {
        let graph =
            effective_graph_for_attempt(&repository, run_id, &node_run.id, &context.graph_json)?;
        let config = graph
            .execution_node(&node_run.node_id)
            .and_then(|node| node.agent_config.as_ref());
        let requires_verdict =
            config.is_some_and(|config| config.interactive && config.failure_block_criteria.is_some());
        let checklist_enabled = checklist_enabled(
            config.and_then(|config| config.completion.as_ref()),
        );
        validate_first_turn_force_confirmation(&node_run, requires_verdict, checklist_enabled)?;
    }
    // `insert` returns false when the node is already being completed, so a second concurrent
    // complete cannot both claim the same awaiting node and prepare against it.
    let inserted = completing_node_runs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(node_run.id.clone());
    if !inserted {
        return Err(rejected().into());
    }
    Ok(node_run.id)
}

/// Loads the effective graph for an attempt, preferring an applied debug revision over the
/// frozen run snapshot graph.
fn effective_graph_for_attempt(
    repository: &SqliteWorkflowRunEngineRepository,
    run_id: &WorkflowRunId,
    attempt: &WorkflowNodeRunId,
    frozen_graph_json: &str,
) -> Result<WorkflowGraph, BackendError> {
    match repository
        .revised_graph(run_id, attempt)
        .map_err(repository_error)?
    {
        Some(revised) => Ok(revised),
        None => WorkflowGraph::parse(frozen_graph_json)
            .map_err(|error| ApplicationError::WorkflowRunGraphParse(error).into()),
    }
}

/// A parked attempt is unavailable at every completion stage while its debug fence holds.
fn completion_is_fenced(
    repository: &SqliteWorkflowRunEngineRepository,
    run_id: &WorkflowRunId,
    attempt: &WorkflowNodeRunId,
) -> Result<bool, BackendError> {
    Ok(repository
        .debug_dispatch_fence(run_id)
        .map_err(repository_error)?
        .is_some_and(|fence| fence.affected_attempts.contains(attempt)))
}

/// Rejects a combined first-turn confirmation and force before the node is claimed.
///
/// The combination is only meaningful for an `agent` policy node whose opening turn is still
/// unconfirmed. Without a signal, force covers the signal gate. An interactive verdict-enabled
/// node with a signal is admitted to prepare, where live verdict expiry can be decided.
fn validate_first_turn_force_confirmation(
    node_run: &ora_domain::WorkflowNodeRun,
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
    // Checklist-enabled nodes defer the remaining-blocker check to prepare_completion, where the
    // live checklist blockers are known (D6.6). Every other node keeps the original rule exactly.
    if !checklist_enabled && meta.agent_signal.is_some() && !requires_verdict {
        return Err(completion_rejected(PublicError::InvalidRequest(
            EmptyErrorParams {},
        )));
    }
    Ok(())
}

/// Re-validates under the per-run gate that the run is still `Running` and the node still
/// `Pending` before the completion commits, so a completion that raced a cancel (or a concurrent
/// complete) aborts instead of reporting false success.
pub(crate) fn revalidate_completion(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
    (node_id, node_run_id): (&str, &WorkflowNodeRunId),
) -> Result<(), BackendError> {
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let node_run = repository
        .find_node_run_by_id(node_run_id)
        .map_err(repository_error)?
        .ok_or_else(|| ApplicationError::WorkflowNodeNotAwaitingInput {
            node_id: node_id.to_string(),
        })?;
    let context = repository
        .find_execution_context(run_id)
        .map_err(repository_error)?
        .ok_or_else(|| ApplicationError::WorkflowRunNotFound {
            run_id: run_id.to_string(),
        })?;
    if BlockedTaskVerdict::from_payload(node_run.payload.as_deref()).is_some() {
        ensure_debug_inactive(pool, run_id)?;
        if !repository
            .active_task_block_position(node_run_id)
            .map_err(repository_error)?
        {
            return Err(ApplicationError::WorkflowNodeNotAwaitingInput {
                node_id: node_id.to_string(),
            }
            .into());
        }
    } else if !repository
        .active_interactive_position(node_run_id)
        .map_err(repository_error)?
    {
        return Err(ApplicationError::WorkflowNodeNotAwaitingInput {
            node_id: node_id.to_string(),
        }
        .into());
    }
    if context.run.status != WorkflowRunStatus::Running
        || &node_run.run_id != run_id
        || node_run.node_id != node_id
        || node_run.status != WorkflowNodeStatus::Pending
        || completion_is_fenced(&repository, run_id, node_run_id)?
    {
        return Err(ApplicationError::WorkflowNodeNotAwaitingInput {
            node_id: node_id.to_string(),
        }
        .into());
    }
    Ok(())
}

/// Validates an interactive node and assembles its completion output from persisted state.
///
/// The run must be `Running`, the node must be awaiting input (`Pending`) and interactive. The
/// final assistant output and the turn identity are read from the session's durable history, and
/// the node's completion snapshot is the authority for the blockers gate: a node that parked
/// before snapshots existed is materialized once from the same derivation, so it passes through
/// exactly the same gate as a new node instead of bypassing it. Intended to run in a blocking
/// closure so the async runtime is not held.
pub(crate) fn prepare_completion(
    pool: &RepositoryPool,
    sessions_root: &Path,
    baselines_root: &Path,
    worktree_root: &Path,
    run_id: &WorkflowRunId,
    (node_id, attempt): (&str, &WorkflowNodeRunId),
    approval: CompletionApproval,
) -> Result<PreparedCompletion, BackendError> {
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let context = repository
        .find_execution_context(run_id)
        .map_err(repository_error)?
        .ok_or_else(|| ApplicationError::WorkflowRunNotFound {
            run_id: run_id.to_string(),
        })?;
    if context.run.status != WorkflowRunStatus::Running {
        return Err(ApplicationError::WorkflowNodeNotAwaitingInput {
            node_id: node_id.to_string(),
        }
        .into());
    }
    let node_run = repository
        .find_node_run_by_id(attempt)
        .map_err(repository_error)?
        .filter(|row| &row.run_id == run_id && row.node_id == node_id)
        .ok_or_else(|| ApplicationError::WorkflowNodeNotAwaitingInput {
            node_id: node_id.to_string(),
        })?;
    if node_run.status != WorkflowNodeStatus::Pending
        || completion_is_fenced(&repository, run_id, attempt)?
    {
        return Err(ApplicationError::WorkflowNodeNotAwaitingInput {
            node_id: node_run.node_id,
        }
        .into());
    }
    if let Some(verdict) = BlockedTaskVerdict::from_payload(node_run.payload.as_deref()) {
        if !repository
            .active_task_block_position(attempt)
            .map_err(repository_error)?
        {
            return Err(ApplicationError::WorkflowNodeNotAwaitingInput {
                node_id: node_run.node_id,
            }
            .into());
        }
        return prepare_blocked_completion(node_run, approval, verdict);
    }
    if !repository
        .active_interactive_position(attempt)
        .map_err(repository_error)?
    {
        return Err(ApplicationError::WorkflowNodeNotAwaitingInput {
            node_id: node_run.node_id,
        }
        .into());
    }
    // Ordinary interactive completion resolves the effective graph for this attempt (debug
    // revision when present, otherwise the frozen snapshot graph).
    let graph =
        effective_graph_for_attempt(&repository, run_id, &node_run.id, &context.graph_json)?;
    let agent_config = graph
        .execution_node(&node_run.node_id)
        .and_then(|node| node.agent_config.as_ref());
    let interactive = agent_config.is_some_and(|config| config.interactive);
    if !interactive {
        return Err(ApplicationError::WorkflowNodeNotAwaitingInput {
            node_id: node_run.node_id,
        }
        .into());
    }
    let output_contract = agent_config.and_then(|config| config.output_contract.as_ref());
    let stored = parse_completion_snapshot(node_run.payload.as_deref());
    // The frozen node owns the policy; a legacy payload has no `completionPolicy` and must not be
    // read as the default when the graph says `agent` (ADR D7).
    let frozen_policy = match agent_config.map(|config| config.completion_signal) {
        Some(ora_application::AgentCompletionSignal::Agent) => CompletionPolicy::Agent,
        Some(ora_application::AgentCompletionSignal::EndTurn) | None => CompletionPolicy::EndTurn,
    };
    let stored_meta = CompletionMeta::from_payload(node_run.payload.as_deref());
    // A parked snapshot already carries the frozen policy; a legacy payload that predates the
    // field falls back to the node's current frozen graph (ADR D7).
    let policy = if payload_has_completion_policy(node_run.payload.as_deref()) {
        stored_meta.policy
    } else {
        frozen_policy
    };
    let meta = CompletionMeta {
        policy,
        ..stored_meta
    };
    // A repair keeps the park's own origin and stop cause: only the turn facts are re-derived, so a
    // provisional opening turn must not become a human one and an unexplained timeout must not lose
    // its reason. A node that parked before these fields existed materializes as a human turn (ADR
    // D7), which is the conservative choice for history alone.
    let origin = stored
        .as_ref()
        .and_then(|stored| stored.turn_origin)
        .unwrap_or(TurnOrigin::Human);
    let stop_cause = stored.as_ref().and_then(|stored| stored.stop_cause);
    // Parse availability once: both the derived snapshot and the repair below must agree on
    // whether the baseline can actually attribute changes.
    let baseline_available = worktree_baseline_available(baselines_root, &node_run.id);
    let completion = agent_config.and_then(|config| config.completion.as_ref());
    let checklist_enabled = checklist_enabled(completion);
    let (history, derived) = match node_run.session_id.as_ref() {
        Some(session_id) => {
            let history = read_session_history(sessions_root, session_id.as_ref())
                .map_err(|error| BackendError::internal("failed to read session history", error))?;
            let derived = with_file_check_warning(
                derive_completion_snapshot(&history, output_contract, false, origin, stop_cause),
                completion,
                baseline_available,
            );
            (Some(history), derived)
        }
        None => (
            None,
            with_file_check_warning(
                unknown_completion_snapshot(false, origin, stop_cause),
                completion,
                baseline_available,
            ),
        ),
    };
    // The conflicts are decided against the freshly derived turn, before any repair write: a stale
    // completion must be told what changed even when the stored snapshot itself is still coherent.
    if let Some(expected) = stored.as_ref().and_then(|stored| stored.turn_key)
        && derived.turn_key != Some(expected)
    {
        return Err(completion_rejected(PublicError::WorkflowNodeTurnChanged(
            WorkflowNodeTurnChangedParams {
                node_id: node_run.node_id.clone(),
                expected: Some(to_contract_turn_key(expected)),
                actual: derived.turn_key.map(to_contract_turn_key),
            },
        )));
    }
    if let Some(expected) = stored
        .as_ref()
        .and_then(|stored| stored.output_digest.as_deref())
        && Some(expected) != derived.output_digest.as_deref()
    {
        return Err(completion_rejected(PublicError::WorkflowNodeOutputChanged(
            WorkflowNodeOutputChangedParams {
                node_id: node_run.node_id.clone(),
                expected: Some(expected.to_string()),
                actual: derived.output_digest,
            },
        )));
    }
    let derived = derived.with_agent_signal_gate(&meta);
    // A stale page can submit a stored ready snapshot. Keep the live retry guard through settlement.
    let retry_blocker = derived.empty_retry_blocker();
    // Upgraded snapshots materialize the frozen policy on the first completion attempt even when
    // their turn identity is already complete, so later reads no longer default them to legacy.
    if !payload_has_completion_policy(node_run.payload.as_deref()) {
        persist_completion_policy(&repository, &node_run.id, meta.policy);
    }
    // The live file check is independent of the turn snapshot: it may add blockers (which are
    // never persisted) and warnings (which repair the projection when a later baseline became
    // unusable). Compute it before finalizing the snapshot so both writes can be coalesced.
    let requires_verdict =
        agent_config.is_some_and(|config| config.failure_block_criteria.is_some());
    let file_check = declared_file_blockers(
        agent_config.and_then(|config| config.completion.as_ref()),
        &node_run.id,
        baselines_root,
        worktree_root,
        requires_verdict && !checklist_enabled,
    );
    // Checklist evaluation is a live completion gate like static files: its blockers and
    // undecidable-path warnings are computed here and never written into the completion snapshot.
    let checklist_view = parse_checklist(node_run.payload.as_deref());
    let checklist_eval = if checklist_enabled {
        evaluate_checklist(
            completion,
            &checklist_view,
            &node_run.id,
            baselines_root,
            worktree_root,
            requires_verdict,
        )
    } else {
        ChecklistEvaluation::default()
    };
    let mut extra_warnings = file_check.warnings.clone();
    for warning in &checklist_eval.warnings {
        if !extra_warnings.iter().any(|existing| existing == warning) {
            extra_warnings.push(warning.clone());
        }
    }
    let snapshot = persist_file_warnings(
        &repository,
        &node_run.id,
        settle_snapshot(&repository, &node_run.id, stored.as_ref(), derived),
        completion,
        baseline_available,
        &extra_warnings,
    );
    let checklist_observation_patch = if checklist_enabled {
        observation_completion_patch(
            &checklist_view,
            snapshot.turn_key,
            &checklist_eval.undecidable_paths,
        )
    } else {
        None
    };
    if let Some(patch) = checklist_observation_patch.as_ref() {
        persist_checklist_observation(&repository, &node_run.id, patch);
    }
    let stop_reason = snapshot.stop_reason.clone();
    // A forced completion without a settled turn takes the last assistant reply as its output and
    // never claims a structured output; a settled turn always uses its own contract window.
    let raw_output = match (&history, snapshot.turn_key) {
        (Some(history), Some(_)) => completion_final_text(history),
        (Some(history), None) if approval.force => trailing_assistant_text(history),
        _ => None,
    };
    // The effective blocker set joins the persisted snapshot with what this preparation recomputes
    // from the live history: a stored snapshot that looks ready must still not let the completion
    // cross an output-contract blocker the park would have recorded (ADR D2, invariant 4).
    let mut effective_blockers =
        snapshot.live_output_blockers(retry_blocker, output_contract, raw_output.as_deref());

    // File blockers join the same list as the turn and output-contract checks; runtime checklist
    // blockers follow static files so their source stays distinguishable in audit and UI.
    effective_blockers.extend(file_check.blockers);
    effective_blockers.extend(checklist_eval.blockers.iter().cloned());
    let declared_file_digests = if checklist_enabled {
        checklist_eval.declared_digests.clone()
    } else {
        file_check.declared_file_digests.clone()
    };
    // The agent signal gate only applies to an otherwise normally settled turn. Precise stop or
    // output blockers describe the turn itself; a signal cannot change their outcome.
    let mut agent_confirmed = false;
    let mut signal_matches = false;
    if meta.policy == CompletionPolicy::Agent {
        let has_precise_blocker = has_precise_stop_blocker(&effective_blockers);
        signal_matches = snapshot.turn_key.is_some()
            && meta
                .agent_signal
                .as_ref()
                .is_some_and(|signal| Some(signal.turn_key) == snapshot.turn_key);
        if let Some(requested) = approval.confirm_agent_completion {
            match (&meta.agent_signal, signal_matches) {
                (Some(signal), true) if signal_fingerprint(&signal.signal_id) == requested => {
                    agent_confirmed = true;
                }
                _ => {
                    return Err(completion_rejected(PublicError::WorkflowNodeSignalChanged(
                        Box::new(WorkflowNodeSignalChangedParams {
                            node_id: node_run.node_id.clone(),
                            expected: meta
                                .agent_signal
                                .as_ref()
                                .map(|signal| signal.signal_id.clone()),
                            actual: Some(
                                "confirmation does not match the parked agent signal".to_string(),
                            ),
                        }),
                    )));
                }
            }
        }
        if !has_precise_blocker {
            // The park already materialized the gate; recompute it here for snapshots written
            // before that change, replacing rather than appending so a stale value never survives.
            effective_blockers.retain(|blocker| {
                !matches!(
                    blocker.kind,
                    CompletionBlockerKind::AgentSignalPending
                        | CompletionBlockerKind::AgentConfirmationPending
                )
            });
            if !signal_matches {
                effective_blockers.push(CompletionBlocker::new(
                    CompletionBlockerKind::AgentSignalPending,
                ));
            } else if meta.confirmation.is_none() && !agent_confirmed {
                effective_blockers.push(CompletionBlocker::new(
                    CompletionBlockerKind::AgentConfirmationPending,
                ));
            }
        }
    }

    if requires_verdict {
        effective_blockers.retain(|blocker| !blocker.kind.is_task_verdict());
        if is_interactive_verdict_turn(&snapshot, signal_matches)
            && let Some(kind) = interactive_verdict_blocker(
                node_run.payload.as_deref(),
                &snapshot,
                declared_file_digests.as_ref(),
            )
        {
            effective_blockers.push(CompletionBlocker::new(kind));
        }
    }

    // `confirm_initial_turn` only lifts `turn_unconfirmed`; every other blocker still applies and
    // `force` cannot stand in for confirmation. What remains is exactly what the user has not
    // resolved, so a rejection lists only those blockers (ADR D2 rows 5–10).
    let unfulfilled: Vec<CompletionBlocker> = effective_blockers
        .iter()
        .filter(|blocker| {
            let lifted_by_initial_confirmation = approval.confirm_initial_turn
                && blocker.kind == CompletionBlockerKind::TurnUnconfirmed;
            // Confirming the agent's signal resolves the signal's own gate. The opening turn still
            // needs its explicit `confirmInitialTurn`; one confirmation cannot stand in for both.
            let lifted_by_agent_confirmation =
                agent_confirmed && blocker.kind == CompletionBlockerKind::AgentConfirmationPending;
            !lifted_by_initial_confirmation && !lifted_by_agent_confirmation
        })
        .cloned()
        .collect();
    // The combined first-turn exception is only valid when a `turn_unconfirmed` is actually
    // lifted and at least one other blocker remains for `force` to cover.
    if approval.force && approval.confirm_initial_turn {
        let had_unconfirmed = effective_blockers
            .iter()
            .any(|blocker| blocker.kind == CompletionBlockerKind::TurnUnconfirmed);
        let invalid = if checklist_enabled {
            // Only checklist-enabled nodes use the narrowed rule: after excluding the lifted
            // `turn_unconfirmed` and the confirmation-class `agent_confirmation_pending`, at least
            // one coverable blocker (including `checklist_confirmation_pending`) must remain.
            let has_coverable = unfulfilled.iter().any(|blocker| {
                !matches!(
                    blocker.kind,
                    CompletionBlockerKind::TurnUnconfirmed
                        | CompletionBlockerKind::AgentConfirmationPending
                )
            });
            !had_unconfirmed || !has_coverable
        } else {
            let signaled_without_verdict_blocker = signal_matches
                && !unfulfilled
                    .iter()
                    .any(|blocker| blocker.kind.is_task_verdict());
            !had_unconfirmed || unfulfilled.is_empty() || signaled_without_verdict_blocker
        };
        if invalid {
            return Err(completion_rejected(PublicError::InvalidRequest(
                EmptyErrorParams {},
            )));
        }
    }
    let forced = !unfulfilled.is_empty()
        && approval.force
        && !unfulfilled
            .iter()
            .any(|blocker| blocker.kind == CompletionBlockerKind::TurnUnconfirmed);
    if !unfulfilled.is_empty() && !forced {
        return Err(incomplete(&node_run.node_id, &unfulfilled));
    }
    let (output, structured_output) =
        match apply_output_contract(output_contract, raw_output.clone(), &node_run.node_id) {
            Ok(applied) => applied,
            Err(_) if forced => (raw_output, None),
            Err(_) => return Err(incomplete(&node_run.node_id, &unfulfilled)),
        };

    // Confirmation is a normal completion fact, so it is committed beside the snapshot; only a
    // forced completion uses the audit instead (ADR D5). `by: auto` means the host accepted without
    // a user request (`approval.auto_confirm`), never merely that the node allows auto-accept: a
    // human clicking confirm on such a node is still a human confirmation (ADR D6).
    let auto_confirmed = agent_confirmed
        && approval.auto_confirm
        && snapshot.turn_origin != Some(TurnOrigin::Workflow)
        && !snapshot.blockers.iter().any(|blocker| {
            matches!(
                blocker.kind,
                CompletionBlockerKind::TurnStopped
                    | CompletionBlockerKind::TurnTruncated
                    | CompletionBlockerKind::TurnRefused
                    | CompletionBlockerKind::TurnUnknown
                    | CompletionBlockerKind::StructuredInvalid
                    | CompletionBlockerKind::OutputMissing
            )
        });
    let confirmation = agent_confirmed.then(|| CompletionConfirmation {
        by: if auto_confirmed {
            ConfirmationBy::Auto
        } else {
            ConfirmationBy::Human
        },
        // Wall-clock millis: the acceptance time is a durable fact and must not depend on the
        // logging clock's initialization.
        at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or_default(),
    });
    // The requester is a server fact: only a signal bound to this settled turn attributes the
    // completion to the agent; a stale or absent signal leaves it a human completion.
    let requester = if signal_matches {
        NodeCompletionRequester::Agent
    } else {
        NodeCompletionRequester::Human
    };

    Ok(PreparedCompletion {
        parked_file_changes: None,
        node_run_id: node_run.id,
        output,
        structured_output,
        stop_reason,
        session_id: node_run.session_id,
        payload_patch: merge_checklist_observation_patch(
            with_parked_handoff(
                completion_payload_patch(
                    &snapshot,
                    forced.then(|| forced_completion_audit(&snapshot, &unfulfilled)),
                ),
                node_run.payload.as_deref(),
            ),
            checklist_observation_patch,
        ),
        completion: completion.cloned(),
        confirmation,
        requester,
    })
}

/// Carries the parked attempt's sealed handoff into the completion patch so the variable write
/// and the status transition share one transaction. The final parked typed attempt owns it.
fn with_parked_handoff(
    patch: Option<serde_json::Value>,
    parked_payload: Option<&str>,
) -> Option<serde_json::Value> {
    let handoff = parked_payload
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .and_then(|payload| payload.get("handoff").cloned());
    let Some(handoff) = handoff else {
        return patch;
    };
    let mut object = match patch {
        Some(serde_json::Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    object.insert("handoff".to_string(), handoff);
    Some(serde_json::Value::Object(object))
}

/// Builds the payload patch that must commit with a successful completion.
///
/// A prepare-time warning write is a best-effort early projection; the final completion transaction
/// is the authority. When the snapshot carries a file warning, include that snapshot in the patch
/// so a lost early write cannot leave a completed node without the warning. The forced audit, when
/// present, is merged into the same patch and committed in one transaction. File blockers are not
/// part of the snapshot, so this patch never persists them.
fn completion_payload_patch(
    snapshot: &CompletionSnapshot,
    forced_audit: Option<serde_json::Value>,
) -> Option<serde_json::Value> {
    let mut patch = serde_json::Map::new();
    if snapshot
        .warnings
        .iter()
        .any(|warning| warning == FILE_CHECK_UNAVAILABLE)
        && let serde_json::Value::Object(completion) = completion_payload(snapshot)
    {
        patch.extend(completion);
    }
    if let Some(serde_json::Value::Object(audit)) = forced_audit {
        patch.extend(audit);
    }
    (!patch.is_empty()).then_some(serde_json::Value::Object(patch))
}

/// Maps one persisted blocker onto the contract shape carried by the rejection.
fn to_contract_blocker(blocker: &CompletionBlocker) -> WorkflowNodeCompletionBlocker {
    let kind = match blocker.kind {
        CompletionBlockerKind::TurnStopped => WorkflowNodeCompletionBlockerKind::TurnStopped,
        CompletionBlockerKind::TurnTruncated => WorkflowNodeCompletionBlockerKind::TurnTruncated,
        CompletionBlockerKind::TurnRefused => WorkflowNodeCompletionBlockerKind::TurnRefused,
        CompletionBlockerKind::TurnUnknown => WorkflowNodeCompletionBlockerKind::TurnUnknown,
        CompletionBlockerKind::TurnUnconfirmed => {
            WorkflowNodeCompletionBlockerKind::TurnUnconfirmed
        }
        CompletionBlockerKind::AgentSignalPending => {
            WorkflowNodeCompletionBlockerKind::AgentSignalPending
        }
        CompletionBlockerKind::AgentConfirmationPending => {
            WorkflowNodeCompletionBlockerKind::AgentConfirmationPending
        }
        CompletionBlockerKind::StructuredInvalid => {
            WorkflowNodeCompletionBlockerKind::StructuredInvalid
        }
        CompletionBlockerKind::OutputMissing => WorkflowNodeCompletionBlockerKind::OutputMissing,
        CompletionBlockerKind::FileMissing => WorkflowNodeCompletionBlockerKind::FileMissing,
        CompletionBlockerKind::FileUnchanged => WorkflowNodeCompletionBlockerKind::FileUnchanged,
        CompletionBlockerKind::ChecklistMissing => {
            WorkflowNodeCompletionBlockerKind::ChecklistMissing
        }
        CompletionBlockerKind::ChecklistConfirmationPending => {
            WorkflowNodeCompletionBlockerKind::ChecklistConfirmationPending
        }
        CompletionBlockerKind::ChecklistItemMissing => {
            WorkflowNodeCompletionBlockerKind::ChecklistItemMissing
        }
        CompletionBlockerKind::ChecklistItemUnchanged => {
            WorkflowNodeCompletionBlockerKind::ChecklistItemUnchanged
        }
        CompletionBlockerKind::TaskVerdictFailed => {
            WorkflowNodeCompletionBlockerKind::TaskVerdictFailed
        }
        CompletionBlockerKind::TaskVerdictMissing => {
            WorkflowNodeCompletionBlockerKind::TaskVerdictMissing
        }
        CompletionBlockerKind::TaskVerdictExpired => {
            WorkflowNodeCompletionBlockerKind::TaskVerdictExpired
        }
    };
    WorkflowNodeCompletionBlocker {
        kind,
        message: blocker
            .params
            .get("message")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        params: blocker
            .params
            .get("path")
            .and_then(serde_json::Value::as_str)
            .map(|path| WorkflowNodeCompletionBlockerParams {
                path: Some(path.to_string()),
            }),
    }
}

/// Maps one persisted turn key onto the contract shape carried by a conflict.
fn to_contract_turn_key(key: super::super::completion_snapshot::TurnKey) -> WorkflowNodeTurnKey {
    WorkflowNodeTurnKey {
        user_seq: key.user_seq,
        ended_seq: key.ended_seq,
    }
}

/// Maps a workflow engine repository failure onto the public backend error.
fn repository_error(source: ora_application::RepositoryError) -> BackendError {
    BackendError::from(ApplicationError::WorkflowRunRepository { source })
}

/// Rejects a completion whose effective blockers the approval does not satisfy.
///
/// Only the blockers the request has not resolved are listed: a confirmed opening turn no longer
/// appears, while every other stored or recomputed blocker still does (ADR D2 row 9).
fn incomplete(node_id: &str, blockers: &[CompletionBlocker]) -> BackendError {
    completion_rejected(PublicError::WorkflowNodeIncomplete(
        WorkflowNodeIncompleteParams {
            node_id: node_id.to_string(),
            blockers: blockers.iter().map(to_contract_blocker).collect(),
        },
    ))
}

/// Rejects a completion whose snapshot no longer supports it, without exposing history details.
pub(crate) fn completion_rejected(public: PublicError) -> BackendError {
    BackendError::new(
        ErrorClassification::Conflict,
        public,
        "interactive completion rejected by its completion snapshot",
    )
}
