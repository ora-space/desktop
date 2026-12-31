//! Coordinates human follow-up turns against interactive workflow node sessions.
//!
//! An interactive node parks at `Pending` (awaiting input) after its first turn. When the user
//! sends a follow-up message through the ordinary `prompt_session` path, this module validates the
//! node against the per-run gate, flips it to `Running` while the agent answers, and flips it back
//! to `Pending` when the turn ends or the stream is dropped. Terminal nodes are read-only: a
//! session bound to a `Succeeded`/`Failed`/`Cancelled` node no longer accepts prompts through this
//! path, which keeps completed workflow nodes from mutating the worktree with no node-run
//! provenance.

use crate::error::BackendError;
use crate::git_cleanup::KeyedResourceLocks;
use ora_application::{
    AdvanceWorkflowRunResult, AgentCompletion, AgentOutputContract, ApplicationError,
    HandoffRecord, RepositoryError, WorkflowGraph, WorkflowRunEngineRepository, WorkflowRunPayload,
};
use ora_contracts::WorkflowRunLocale;
use ora_db::{RepositoryPool, SqliteWorkflowRunEngineRepository};
use ora_domain::{
    PromptInactivityPolicy, SessionId, WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunId,
    WorkflowRunStatus, WorkspaceId,
};
use ora_history::{SessionHistory, read_session_history};
use ora_logging::ora_warn;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use super::super::attention::ParkAttention;
use super::super::auto_accept::DeferredPark;
use super::super::completion_snapshot::{
    CompletionMeta, CompletionPolicy, CompletionSnapshot, StopCause, TurnOrigin,
    derive_completion_snapshot, exclude_non_sample_handoff, unknown_completion_snapshot,
    with_file_check_warning,
};
use super::super::worktree::worktree_baseline_available;
use super::CompletingNodeRuns;
use super::agent_signal::AgentSignalStore;
use super::checklist::{checklist_enabled, now_epoch_millis};
use super::checklist_eval::seal_checklist_at_park;
use super::checklist_store::PendingDeclaration;
use super::task_verdict::{
    InteractiveVerdictPark, completion_payload_with_task_verdict_and_declared,
};
use crate::workflow::run::transitions::WorkflowRunTransitions;

/// How long cleanup waits for the dropped turn's durable `TurnEnded` before parking provisionally.
///
/// The runtime writes the boundary as part of settling the cancelled operation, so this window
/// only covers the hand-off between the actor's confirmation and the history file.
const TURN_END_WAIT: Duration = Duration::from_secs(2);

/// First interval between persisted-history reads while waiting for `TurnEnded`.
///
/// The wait doubles this up to [`TURN_END_POLL_MAX_INTERVAL`]: an interactive turn already costs
/// one whole-history read per park (ADR invariant 7), and a fixed 50ms poll spent forty of them on
/// a slow flush for one boundary. Backing off keeps the early reads that usually succeed and cuts
/// the tail to a handful.
const TURN_END_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Ceiling for the cleanup poll interval, so a slow flush is still noticed well inside the window.
const TURN_END_POLL_MAX_INTERVAL: Duration = Duration::from_millis(400);

/// A granted turn carries workflow policy only when it has a workflow owner.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HumanTurnAdmission {
    Ordinary,
    Workflow {
        node_run_id: WorkflowNodeRunId,
        prompt_inactivity: PromptInactivityPolicy,
        allow_rebuild: bool,
        /// The localized step boundary this turn's prompt must carry, rendered from the frozen
        /// graph so the recorded user message stays the user's own text.
        step_boundary: String,
        /// How this node decides the turn is complete; carried so the human prompt can issue the
        /// agent completion token and the park can persist the same policy.
        completion_policy: CompletionPolicy,
        /// Whether a settled human turn accepts an agent signal without waiting for the user.
        auto_accept: bool,
        /// Whether the frozen node opts into host-submitted node handoff.
        handoff: bool,
        /// The attempt number this node attempt already recorded, so a later human turn keeps the
        /// same number instead of restating `1`.
        handoff_attempt: Option<u32>,
        /// Owning run id and frozen agent identity for the handoff attempt.
        run_id: String,
        agent_cli: String,
        locale: WorkflowRunLocale,
        node_id: String,
        verdict_config: Option<(String, WorkspaceId)>,
        /// Whether the frozen node opts into the runtime deliverable checklist.
        checklist: bool,
        /// Workspace owning this run, used to resolve the worktree for park observation.
        workspace_id: WorkspaceId,
        /// Node-run payload captured at admission, so the checklist instruction shows sealed state.
        node_payload: Option<String>,
    },
}

/// Validates and flips an awaiting interactive node to `Running` before a human turn.
///
/// Workflow turns retain the frozen node's policy; an unbound session keeps ordinary defaults.
/// Rejects with `WorkflowNodeNotAwaitingInput` when the node is terminal, already running, being
/// completed, or its run is no longer executing, so a finished workflow node can never accept
/// another prompt through this path.
pub(crate) async fn begin_human_turn(
    pool: &RepositoryPool,
    run_locks: &Arc<KeyedResourceLocks>,
    completing_node_runs: &Arc<CompletingNodeRuns>,
    transitions: &Arc<WorkflowRunTransitions>,
    session_id: &str,
) -> Result<HumanTurnAdmission, BackendError> {
    let pool = pool.clone();
    let run_locks = run_locks.clone();
    let completing_node_runs = completing_node_runs.clone();
    let transitions = transitions.clone();
    let session_id = SessionId::new(session_id);
    tokio::task::spawn_blocking(move || {
        let repository = SqliteWorkflowRunEngineRepository::new(pool);
        let observed = repository
            .find_node_run_by_session_id(&session_id)
            .map_err(repository_error)?;
        let Some(observed) = observed else {
            // No workflow node is bound to this session: an ordinary session prompt.
            return Ok(HumanTurnAdmission::Ordinary);
        };
        // Serialize against completion/cancel/scheduling for this run before deciding whether the
        // prompt may start, so a concurrent completion cannot be raced past.
        let _gate = run_locks.acquire_exclusive(observed.run_id.as_ref());
        // Re-read the node under the gate: its status may have changed since the first read.
        let node_run = repository
            .find_node_run_by_session_id(&session_id)
            .map_err(repository_error)?;
        let node_run = node_run
            .filter(|row| row.id == observed.id && !row.audit_fields.is_deleted)
            .ok_or_else(|| node_not_awaiting(&observed.node_id))?;
        // The owning run must still be executing; a terminal run rejects a follow-up turn.
        let context = repository
            .find_execution_context(&node_run.run_id)
            .map_err(repository_error)?;
        let Some(context) = context else {
            return Err(node_not_awaiting(&node_run.node_id));
        };
        if context.run.status != WorkflowRunStatus::Running {
            return Err(node_not_awaiting(&node_run.node_id));
        }
        // A terminal node is read-only; a non-Pending node is not awaiting input.
        if node_run.status != WorkflowNodeStatus::Pending
            || repository
                .debug_dispatch_fence(&node_run.run_id)
                .map_err(repository_error)?
                .is_some_and(|fence| fence.affected_attempts.contains(&node_run.id))
        {
            return Err(node_not_awaiting(&node_run.node_id));
        }
        if completing_node_runs
            .lock()
            .map_err(|_poisoned| node_not_awaiting(&node_run.node_id))?
            .contains(&node_run.id)
        {
            return Err(node_not_awaiting(&node_run.node_id));
        }
        // Resolve policy before the state transition, so a malformed frozen graph reports the
        // graph parse error rather than a generic position rejection and cannot strand an awaiting
        // node at Running.
        let graph = match repository
            .revised_graph(&node_run.run_id, &node_run.id)
            .map_err(repository_error)?
        {
            Some(revised) => revised,
            None => WorkflowGraph::parse(&context.graph_json)
                .map_err(ApplicationError::WorkflowRunGraphParse)?,
        };
        if !repository
            .active_interactive_position(&node_run.id)
            .map_err(repository_error)?
        {
            return Err(node_not_awaiting(&node_run.node_id));
        }
        let node = graph
            .execution_node(&node_run.node_id)
            .ok_or_else(|| node_not_awaiting(&node_run.node_id))?;
        let config = node
            .agent_config
            .as_ref()
            .ok_or_else(|| node_not_awaiting(&node_run.node_id))?;
        if !config.interactive {
            return Err(node_not_awaiting(&node_run.node_id));
        }
        let prompt_inactivity = config.prompt_inactivity;
        let allow_rebuild = config.retry.enabled && config.retry.max_retries > 0;
        let completion_policy = match config.completion_signal {
            ora_application::AgentCompletionSignal::Agent => CompletionPolicy::Agent,
            ora_application::AgentCompletionSignal::EndTurn => CompletionPolicy::EndTurn,
        };
        let auto_accept = config.auto_accept_agent_completion;
        let handoff = config.handoff;
        // A human turn belongs to the attempt its node row already opened: reuse the number an
        // earlier settled turn persisted, and otherwise derive it from the last failed attempt the
        // same way dispatch does. Never restate `1` for an attempt that already ran.
        let handoff_attempt = if handoff {
            let recorded =
                super::super::handoff::recorded_attempt_number(node_run.payload.as_deref());
            match recorded {
                Some(attempt) => Some(attempt),
                None => {
                    let previous = repository
                        .find_last_failed_attempt(
                            &context.run.id,
                            &node_run.node_id,
                            node_run.iteration,
                            &node_run.scope_id,
                        )
                        .map_err(repository_error)?;
                    Some(super::super::handoff::attempt_number_after(
                        previous.as_ref(),
                    ))
                }
            }
        } else {
            None
        };
        let agent_cli = ora_application::AgentExecutor::from_attempt(node_run.payload.as_deref())
            .unwrap_or_else(|| config.executor.clone())
            .agent_cli;
        let locale = run_locale(context.run.payload.as_deref());
        let node_payload = node_run.payload.clone();
        let checklist = config
            .completion
            .as_ref()
            .is_some_and(|completion| completion.checklist);
        // Render the boundary while the frozen graph is at hand: the prompt path must not re-read
        // scheduling state, and the turn must always carry the step it was admitted for.
        let step_boundary = super::super::prompt::render_step_boundary(
            &graph,
            node,
            run_locale(context.run.payload.as_deref()),
        );
        // The guarded transition both grants the turn and races against any concurrent mutation;
        // a rejected transition means the node is no longer awaiting and the prompt must not
        // start. It commits through the shared transition sink, so a granted turn publishes the
        // run invalidation observers re-query (ADR D7) while a rejection publishes nothing.
        match transitions
            .transition_node_run_status(
                &node_run.id,
                WorkflowNodeStatus::Pending,
                WorkflowNodeStatus::Running,
            )
            .map_err(repository_error)?
        {
            AdvanceWorkflowRunResult::Advanced => Ok(HumanTurnAdmission::Workflow {
                allow_rebuild,
                node_run_id: node_run.id,
                prompt_inactivity,
                step_boundary,
                completion_policy,
                auto_accept,
                handoff,
                handoff_attempt,
                run_id: context.run.id.to_string(),
                agent_cli,
                locale,
                node_id: node_run.node_id,
                verdict_config: config
                    .failure_block_criteria
                    .clone()
                    .map(|criteria| (criteria, context.workspace.id.clone())),
                checklist,
                workspace_id: context.workspace.id,
                node_payload,
            }),
            AdvanceWorkflowRunResult::NotRunning | AdvanceWorkflowRunResult::NotFound => {
                Err(node_not_awaiting(&node_run.node_id))
            }
        }
    })
    .await
    .map_err(|source| BackendError::internal("repository operation did not complete", source))?
}

/// Validates whether a user stop request is allowed for a session bound to a workflow node.
///
/// Ordinary (non-workflow) sessions are always admitted. Workflow sessions are checked under the
/// per-run gate: the run must still be `Running`, the attempt must be `Running` and not debug-
/// fenced, and its execution position must still be valid (allowing stops inside a failed
/// `foreach` item so doomed in-flight turns do not keep writing to the shared worktree).
pub(crate) fn admit_human_stop(
    pool: &RepositoryPool,
    run_locks: &Arc<KeyedResourceLocks>,
    session_id: &str,
    target_node_run_id: Option<&str>,
) -> Result<(), BackendError> {
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let session_id = SessionId::new(session_id);
    let Some(observed) = repository
        .find_node_run_by_session_id(&session_id)
        .map_err(repository_error)?
    else {
        return match target_node_run_id {
            Some(node_run_id) => Err(node_not_awaiting(node_run_id)),
            None => Ok(()),
        };
    };
    let _gate = run_locks.acquire_exclusive(observed.run_id.as_ref());
    let Some(node_run) = repository
        .find_node_run_by_session_id(&session_id)
        .map_err(repository_error)?
        .filter(|row| row.id == observed.id && !row.audit_fields.is_deleted)
    else {
        return Err(node_not_awaiting(&observed.node_id));
    };
    if target_node_run_id.is_some_and(|expected| node_run.id.as_ref() != expected) {
        return Err(node_not_awaiting(&node_run.node_id));
    }
    if repository
        .debug_dispatch_fence(&node_run.run_id)
        .map_err(repository_error)?
        .is_some_and(|fence| fence.affected_attempts.contains(&node_run.id))
        || !repository
            .active_stop_position(&node_run.id)
            .map_err(repository_error)?
    {
        return Err(node_not_awaiting(&node_run.node_id));
    }
    Ok(())
}

/// Parks an interactive node once its human turn ends or its stream is dropped.
///
/// Cleanup may run before the runtime has durably written this turn's `TurnEnded`, so it polls the
/// persisted history for a bounded time before deriving the snapshot the read projection and a
/// later completion both use. A turn that never settles parks with the provisional snapshot of the
/// last readable history, which a later `prepare` repairs once the turn boundary appears.
///
/// The park itself takes the per-run gate (ADR D3 step 4) and both the history read and that lock
/// are blocking work, so it runs on the blocking pool. Everything before it — resolving the node's
/// session and output contract — is one short read that holds no lock.
#[allow(dead_code)] // Test-facing wrapper; production uses the signal variant below.
pub(crate) async fn end_human_turn(
    pool: &RepositoryPool,
    sessions_root: &Path,
    baselines_root: &Path,
    transitions: &Arc<WorkflowRunTransitions>,
    node_run_id: &WorkflowNodeRunId,
    stop_cause: Option<StopCause>,
) -> Result<(), BackendError> {
    end_human_turn_with_signal(
        pool,
        sessions_root,
        baselines_root,
        transitions,
        node_run_id,
        stop_cause,
        CompletionPolicy::EndTurn,
        false,
        None,
        None,
        None,
        None,
        ParkAttention::Publish,
        None,
        None,
    )
    .await
    .map(|_deferred| ())
}

/// Parks a human turn with the completion policy and optional agent attempt it was admitted for.
///
/// Returns the park's attention fact when `attention` deferred it, so the caller can announce it
/// only if auto-accept leaves the node waiting.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn end_human_turn_with_signal(
    pool: &RepositoryPool,
    sessions_root: &Path,
    baselines_root: &Path,
    transitions: &Arc<WorkflowRunTransitions>,
    node_run_id: &WorkflowNodeRunId,
    stop_cause: Option<StopCause>,
    completion_policy: CompletionPolicy,
    auto_accept: bool,
    agent_signals: Option<Arc<AgentSignalStore>>,
    attempt_id: Option<String>,
    handoff: Option<HandoffRecord>,
    verdict: Option<InteractiveVerdictPark>,
    attention: ParkAttention,
    checklist: Option<PendingDeclaration>,
    worktree_root: Option<std::path::PathBuf>,
) -> Result<Option<DeferredPark>, BackendError> {
    let context = {
        let pool = pool.clone();
        let baselines_root = baselines_root.to_path_buf();
        let node_run_id = node_run_id.clone();
        tokio::task::spawn_blocking(move || {
            TurnEndContext::load(&pool, &baselines_root, &node_run_id)
        })
        .await
        .map_err(|source| {
            BackendError::internal("repository operation did not complete", source)
        })??
    };
    let Some(context) = context else {
        return Ok(None);
    };
    let snapshot = match context.session_id.as_ref() {
        Some(session_id) => {
            settled_snapshot(
                sessions_root,
                session_id,
                context.output_contract.as_ref(),
                context.completion.as_ref(),
                context.baseline_available,
                stop_cause,
            )
            .await
        }
        // A node without a bound session has no history to read; the conservative provisional
        // snapshot keeps it parkable and lets a later completion force the decision.
        None => with_file_check_warning(
            unknown_completion_snapshot(
                true,
                TurnOrigin::Human,
                stop_cause.or(Some(StopCause::Unknown)),
            ),
            context.completion.as_ref(),
            context.baseline_available,
        ),
    };
    let agent_signal = agent_signals.as_deref().and_then(|store| {
        let attempt = attempt_id.as_deref()?;
        let turn_key = snapshot.turn_key?;
        store.bind(&format!("{node_run_id}"), attempt, turn_key)
    });
    if let (Some(store), Some(attempt)) = (agent_signals.as_deref(), attempt_id.as_deref()) {
        store.revoke_attempt(&format!("{node_run_id}"), attempt);
        store
            .checklists
            .revoke_attempt(node_run_id.as_ref(), attempt);
    }
    let completion_meta = CompletionMeta {
        policy: completion_policy,
        agent_signal,
        confirmation: None,
        auto_accept,
    };
    let transitions = transitions.clone();
    let node_run_id = node_run_id.clone();
    let run_id = context.run_id.clone();
    let baselines_root = baselines_root.to_path_buf();
    let attempt_for_seal = attempt_id.clone();
    let existing_payload = context.payload.clone();
    tokio::task::spawn_blocking(move || {
        let checklist_outcome = seal_checklist_at_park(
            existing_payload.as_deref(),
            checklist,
            attempt_for_seal.as_deref(),
            &snapshot,
            now_epoch_millis(),
            context.completion.as_ref(),
            &node_run_id,
            &baselines_root,
            worktree_root.as_deref(),
        );
        let declared_files_override = checklist_enabled(context.completion.as_ref()).then(|| {
            if checklist_outcome.current.is_some() {
                checklist_outcome.declared_digests.clone()
            } else {
                None
            }
        });
        let mut payload_snapshot = snapshot.clone();
        for warning in &checklist_outcome.warnings {
            if !payload_snapshot
                .warnings
                .iter()
                .any(|existing| existing == warning)
            {
                payload_snapshot.warnings.push(warning.clone());
            }
        }
        let mut completion = completion_payload_with_task_verdict_and_declared(
            payload_snapshot,
            &completion_meta,
            verdict.as_ref(),
            context.completion.as_ref(),
            declared_files_override,
        );
        if let Some(patch) = checklist_outcome.payload_patch
            && let (Some(payload), serde_json::Value::Object(patch)) =
                (completion.as_object_mut(), patch)
        {
            payload.extend(patch);
        }
        if snapshot.turn_key.is_some() {
            let mut observations = context.handoff_observations;
            let handoff = handoff.map(|record| exclude_non_sample_handoff(record, &snapshot));
            merge_handoff_observation(&mut completion, &mut observations, handoff.as_ref());
        }
        // Register before the commit can wake a concurrent list or detail reader.
        let attempt = transitions.auto_accepts.begin(
            &run_id,
            &node_run_id,
            attention,
            &completion_meta,
            &completion,
        );
        let parked = transitions
            .park_node_run(&run_id, &node_run_id, &completion, attention)
            .map_err(repository_error)?;
        Ok(parked
            .deferred
            .map(|attention| DeferredPark::new(attention, attempt)))
    })
    .await
    .map_err(|source| BackendError::internal("repository operation did not complete", source))?
}

/// Restores an awaiting node after a turn that never started and settled no turn.
///
/// The prompt failed before the runtime accepted it, so there is no new user message and no
/// `TurnEnded` to snapshot. Routing through `park_node_run` with an empty JSON patch preserves
/// the previously settled snapshot untouched while still enforcing `active_interactive_position`
/// and compensating a doomed attempt to `Cancelled` (never leaving an orphan `Pending`, ADR D3.1).
/// Returns `Ok(Some(run_id))` when the row was compensated to non-`Pending` so callers can
/// advance ordinary scheduling after releasing the per-run gate.
pub(crate) async fn restore_human_turn(
    pool: &RepositoryPool,
    transitions: &Arc<WorkflowRunTransitions>,
    node_run_id: &WorkflowNodeRunId,
) -> Result<Option<WorkflowRunId>, BackendError> {
    let pool = pool.clone();
    let transitions = transitions.clone();
    let node_run_id = node_run_id.clone();
    tokio::task::spawn_blocking(move || {
        let repository = SqliteWorkflowRunEngineRepository::new(pool);
        let Some(row) = repository
            .find_node_run_by_id(&node_run_id)
            .map_err(repository_error)?
        else {
            return Ok(None);
        };
        let run_id = row.run_id;
        let _ = transitions
            .park_node_run(
                &run_id,
                &node_run_id,
                &serde_json::json!({}),
                ParkAttention::Defer,
            )
            .map_err(repository_error)?;
        let compensated = repository
            .find_node_run_by_id(&node_run_id)
            .map_err(repository_error)?
            .is_some_and(|after| after.status != WorkflowNodeStatus::Pending);
        Ok(compensated.then_some(run_id))
    })
    .await
    .map_err(|source| BackendError::internal("repository operation did not complete", source))?
}

/// The persisted inputs cleanup needs before it can snapshot a dropped turn.
struct TurnEndContext {
    /// The run that owns the node, which is the key its park must serialize on.
    run_id: WorkflowRunId,
    /// The session bound to the node; absent when the node row no longer exists.
    session_id: Option<SessionId>,
    /// The frozen node's output contract, which decides whether the reply satisfies the node.
    output_contract: Option<AgentOutputContract>,
    /// The frozen completion declaration, so a missing baseline can warn at park.
    completion: Option<AgentCompletion>,
    /// Whether the node's start-of-node worktree baseline exists for `mustChange` checks.
    baseline_available: bool,
    /// Earlier settled turns' per-attempt handoff observations kept on the parked payload.
    handoff_observations: Vec<serde_json::Value>,
    /// Existing node-run payload before this park, used to seal the runtime checklist.
    payload: Option<String>,
}

impl TurnEndContext {
    /// Reads the node's bound session and frozen output contract before cleanup parks it.
    ///
    /// A missing node or a node that already left `Running` returns `None`: the park guard would
    /// reject the write anyway, so waiting for history and deriving a snapshot would be wasted.
    fn load(
        pool: &RepositoryPool,
        baselines_root: &Path,
        node_run_id: &WorkflowNodeRunId,
    ) -> Result<Option<Self>, BackendError> {
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let Some(node_run) = repository
            .find_node_run_by_id(node_run_id)
            .map_err(repository_error)?
        else {
            return Ok(None);
        };
        if node_run.status != WorkflowNodeStatus::Running {
            return Ok(None);
        }
        let (output_contract, completion) = match repository
            .find_execution_context(&node_run.run_id)
            .map_err(repository_error)?
        {
            Some(context) => frozen_agent_contract(&context.graph_json, &node_run.node_id),
            None => (None, None),
        };
        let handoff_observations = node_run
            .payload
            .as_deref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .and_then(|payload| {
                payload
                    .get("handoffObservations")
                    .and_then(|value| value.as_array().cloned())
            })
            .unwrap_or_default();
        let payload = node_run.payload.clone();
        Ok(Some(Self {
            run_id: node_run.run_id,
            session_id: node_run.session_id,
            output_contract,
            completion,
            baseline_available: worktree_baseline_available(baselines_root, node_run_id),
            handoff_observations,
            payload,
        }))
    }
}

/// Returns the frozen node's declared output contract and completion declaration.
///
/// `begin_human_turn` already parsed the same frozen graph before granting the turn, so a parse
/// failure here can only come from corrupt persisted state; parking without them still restores
/// the node instead of stranding it at `Running`.
fn frozen_agent_contract(
    graph_json: &str,
    node_id: &str,
) -> (Option<AgentOutputContract>, Option<AgentCompletion>) {
    let graph = match WorkflowGraph::parse(graph_json) {
        Ok(graph) => graph,
        Err(error) => {
            ora_warn!(
                node_id,
                error = %error,
                "parking an interactive node without its frozen output contract"
            );
            return (None, None);
        }
    };
    let config = graph
        .execution_node(node_id)
        .and_then(|node| node.agent_config.as_ref());
    (
        config.and_then(|config| config.output_contract.clone()),
        config.and_then(|config| config.completion.clone()),
    )
}

/// Derives the dropped turn's snapshot, waiting a bounded time for its durable `TurnEnded`.
///
/// Polling persisted history keeps cleanup independent of the runtime actor: the actor already
/// wrote the boundary by the time the stream cleanup runs, but a slow filesystem flush must not
/// park a node whose response the snapshot could still capture.
///
/// A turn that never settles still parks from the last readable history, so the provisional
/// snapshot keeps the `userSeq` the later repair matches on (ADR invariant 19); only a history
/// that cannot be read at all falls back to the identity-free unknown snapshot.
async fn settled_snapshot(
    sessions_root: &Path,
    session_id: &SessionId,
    output_contract: Option<&AgentOutputContract>,
    completion: Option<&AgentCompletion>,
    baseline_available: bool,
    stop_cause: Option<StopCause>,
) -> CompletionSnapshot {
    let deadline = tokio::time::Instant::now() + TURN_END_WAIT;
    let mut interval = TURN_END_POLL_INTERVAL;
    loop {
        match read_history_blocking(sessions_root, session_id).await {
            Ok(history) => {
                let snapshot = with_file_check_warning(
                    derive_completion_snapshot(
                        &history,
                        output_contract,
                        false,
                        TurnOrigin::Human,
                        stop_cause,
                    ),
                    completion,
                    baseline_available,
                );
                if snapshot.turn_key.is_some() {
                    return snapshot;
                }
                if tokio::time::Instant::now() >= deadline {
                    // The history was readable; what is missing is the turn boundary, so the
                    // reason names the unsettled turn rather than claiming the history is
                    // unavailable, and the provisional snapshot keeps the `userSeq` the later
                    // repair matches on (ADR invariant 19).
                    let mut unsettled = with_file_check_warning(
                        derive_completion_snapshot(
                            &history,
                            output_contract,
                            true,
                            TurnOrigin::Human,
                            stop_cause,
                        ),
                        completion,
                        baseline_available,
                    );
                    unsettled.warnings.push("turn_not_settled".to_string());
                    return unsettled;
                }
            }
            Err(error) => {
                // A history that cannot be read can never yield a turn boundary, so waiting
                // would only delay the park; the provisional snapshot records why it is unknown.
                ora_warn!(
                    session_id = %session_id,
                    error = %error,
                    "failed to read session history when parking an interactive node"
                );
                return with_file_check_warning(
                    unknown_completion_snapshot(
                        true,
                        TurnOrigin::Human,
                        stop_cause.or(Some(StopCause::Unknown)),
                    ),
                    completion,
                    baseline_available,
                );
            }
        }
        tokio::time::sleep(interval).await;
        interval = (interval * 2).min(TURN_END_POLL_MAX_INTERVAL);
    }
}

/// Reads one session's history off the async runtime, since the read is blocking file I/O.
async fn read_history_blocking(
    sessions_root: &Path,
    session_id: &SessionId,
) -> Result<SessionHistory, BackendError> {
    let root = sessions_root.to_path_buf();
    let id = session_id.to_string();
    tokio::task::spawn_blocking(move || read_session_history(&root, &id))
        .await
        .map_err(|source| BackendError::internal("history read did not complete", source))?
        .map_err(|error| BackendError::internal("failed to read session history", error))
}

/// Reads the display language frozen on the run, defaulting to Chinese like the rest of the backend.
fn run_locale(payload: Option<&str>) -> WorkflowRunLocale {
    payload
        .and_then(|payload| serde_json::from_str::<WorkflowRunPayload>(payload).ok())
        .map(|payload| payload.locale)
        .unwrap_or(WorkflowRunLocale::ZhCn)
}

/// Renders the public rejection for a workflow node that cannot accept a prompt turn.
fn node_not_awaiting(node_id: &str) -> BackendError {
    BackendError::from(ApplicationError::WorkflowNodeNotAwaitingInput {
        node_id: node_id.to_string(),
    })
}

/// Maps a workflow engine repository failure onto the public backend error.
fn repository_error(source: RepositoryError) -> BackendError {
    BackendError::from(ApplicationError::WorkflowRunRepository { source })
}

/// Writes the typed attempt's handoff view and idempotently records its U1 observation.
fn merge_handoff_observation(
    payload: &mut serde_json::Value,
    observations: &mut Vec<serde_json::Value>,
    record: Option<&HandoffRecord>,
) {
    let Some(record) = record else {
        return;
    };
    let Ok(value) = serde_json::to_value(record) else {
        return;
    };
    let Some(map) = payload.as_object_mut() else {
        return;
    };
    map.insert("handoff".to_string(), value.clone());
    match observations.iter_mut().find(|entry| {
        entry.get("attemptId").and_then(serde_json::Value::as_str) == Some(&record.attempt_id)
    }) {
        Some(existing) => *existing = value,
        None => observations.push(value),
    }
    map.insert(
        "handoffObservations".to_string(),
        serde_json::Value::Array(observations.clone()),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::run::test_fixture::*;
    use ora_application::{NodeFailure, NodeFailureKind, WorkflowRunEngine, WorkflowRunRepository};
    use ora_db::SqliteWorkflowRunRepository;
    use pretty_assertions::assert_eq;

    /// An interactive Agent that opts into host-submitted node handoff.
    const HANDOFF_INTERACTIVE_GRAPH: &str = r#"{"nodes":[
        {"id":"start","data":{"kind":"start"}},
        {"id":"agent","data":{"kind":"agent","agentConfig":{"schemaVersion":6,"handoff":true,"retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0},"executor":{"agentCli":"open_code","modelId":"m"},"prompt":"do","interactive":true}}}
    ],"edges":[{"source":"start","target":"agent"}]}"#;

    /// A session not bound to any workflow node is an ordinary session prompt.
    #[test]
    fn session_without_bound_node_is_an_ordinary_prompt() {
        run_test(async {
            let (_temp, pool) = bootstrap();
            let (run_locks, completing) = locks();
            let (transitions, _recording) = recording_transitions(&pool);
            let result = begin_human_turn(
                &pool,
                &run_locks,
                &completing,
                &transitions,
                "unbound-session",
            )
            .await
            .unwrap();
            assert_eq!(result, HumanTurnAdmission::Ordinary);
        });
    }

    /// A session bound to a terminal node rejects the prompt instead of proceeding as ordinary.
    #[test]
    fn terminal_node_rejects_prompt() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (_run_id, node_runs) = started_run(&temp, &pool, AGENT_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
            let session_id = SessionId::new("session-1");
            repository
                .bind_node_run_session(&agent.id, &session_id, 50)
                .unwrap();
            repository
                .transition_node_run_status(
                    &agent.id,
                    WorkflowNodeStatus::Running,
                    WorkflowNodeStatus::Succeeded,
                    50,
                )
                .unwrap();

            let (run_locks, completing) = locks();
            let (transitions, recording) = recording_transitions(&pool);
            assert!(
                begin_human_turn(&pool, &run_locks, &completing, &transitions, "session-1")
                    .await
                    .is_err(),
                "a terminal node must reject the prompt"
            );
            assert!(
                recording.published.lock().unwrap().is_empty(),
                "a rejected turn transition must not publish"
            );
        });
    }

    /// A node being manually completed rejects a concurrent prompt.
    #[test]
    fn completing_node_rejects_prompt() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (_run_id, node_runs) = started_run(&temp, &pool, INTERACTIVE_AGENT_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            let (session_id, node_run_id) = bind_and_park(&pool, agent);

            let (run_locks, completing) = locks();
            let (transitions, _recording) = recording_transitions(&pool);
            completing.lock().unwrap().insert(node_run_id);

            assert!(
                begin_human_turn(
                    &pool,
                    &run_locks,
                    &completing,
                    &transitions,
                    session_id.as_ref()
                )
                .await
                .is_err(),
                "a completing node must reject the prompt"
            );
        });
    }

    /// An awaiting node flips to `Running` and admits the prompt.
    #[test]
    fn awaiting_node_flips_to_running() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (_run_id, node_runs) = started_run(&temp, &pool, INTERACTIVE_AGENT_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            let (session_id, _node_run_id) = bind_and_park(&pool, agent);

            let (run_locks, completing) = locks();
            let (transitions, _recording) = recording_transitions(&pool);
            let result = begin_human_turn(
                &pool,
                &run_locks,
                &completing,
                &transitions,
                session_id.as_ref(),
            )
            .await
            .unwrap();
            let HumanTurnAdmission::Workflow {
                node_run_id,
                prompt_inactivity,
                step_boundary,
                completion_policy: _,
                auto_accept: _,
                ..
            } = result
            else {
                panic!("a bound interactive session must be admitted as a workflow turn");
            };
            assert_eq!(node_run_id, _node_run_id);
            assert_eq!(prompt_inactivity, PromptInactivityPolicy::Timeout);
            assert!(step_boundary.starts_with("<workflow_step_boundary>"));

            let node_runs = SqliteWorkflowRunRepository::new(pool)
                .list_node_runs(&_run_id)
                .unwrap();
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            assert_eq!(agent.status, WorkflowNodeStatus::Running);
        });
    }

    /// A `Pending` node in a failed run rejects the prompt (the run is no longer executing).
    #[test]
    fn non_running_run_rejects_prompt() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, TWO_AGENT_GRAPH);
            let left = node_runs.iter().find(|n| n.node_id == "l").unwrap();
            let right = node_runs.iter().find(|n| n.node_id == "r").unwrap();
            let (session_id, _node_run_id) = bind_and_park(&pool, left);

            // Failing the sibling node fails the run but leaves the parked node `Pending`.
            let engine = WorkflowRunEngine::new(
                SqliteWorkflowRunEngineRepository::new(pool.clone()),
                NoopExecutor,
                SeqGen::default(),
                ClockAt(40),
            );
            engine
                .fail_node(
                    &run_id,
                    &right.id,
                    NodeFailure::new(NodeFailureKind::Session, "boom"),
                )
                .unwrap();

            let (run_locks, completing) = locks();
            let (transitions, _recording) = recording_transitions(&pool);
            assert!(
                begin_human_turn(
                    &pool,
                    &run_locks,
                    &completing,
                    &transitions,
                    session_id.as_ref()
                )
                .await
                .is_err(),
                "a node in a non-running run must reject the prompt"
            );
            assert_ne!(run_id.as_ref(), "");
        });
    }

    /// A granted human turn publishes exactly one run invalidation (ADR D7): the awaiting
    /// dock is user-visible state, and observers re-query instead of waiting for the polling
    /// fallback.
    #[test]
    fn beginning_a_human_turn_publishes_one_run_invalidation() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, INTERACTIVE_AGENT_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            let (session_id, _node_run_id) = bind_and_park(&pool, agent);

            let (run_locks, completing) = locks();
            let (transitions, recording) = recording_transitions(&pool);
            let result = begin_human_turn(
                &pool,
                &run_locks,
                &completing,
                &transitions,
                session_id.as_ref(),
            )
            .await
            .unwrap();
            let HumanTurnAdmission::Workflow {
                node_run_id,
                prompt_inactivity,
                step_boundary,
                completion_policy: _,
                auto_accept: _,
                ..
            } = result
            else {
                panic!("a bound interactive session must be admitted as a workflow turn");
            };
            assert_eq!(node_run_id, _node_run_id);
            assert_eq!(prompt_inactivity, PromptInactivityPolicy::Timeout);
            assert!(step_boundary.starts_with("<workflow_step_boundary>"));
            assert_eq!(
                *recording.published.lock().unwrap(),
                vec![run_id.to_string()],
                "the granted Pending -> Running transition publishes exactly one invalidation"
            );
        });
    }

    /// Ending a turn commits the Running -> Pending flip and publishes the same invalidation,
    /// so the awaiting dock is observable the moment the agent stops generating.
    #[test]
    fn ending_a_human_turn_publishes_one_run_invalidation() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, INTERACTIVE_AGENT_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            let (session_id, _node_run_id) = bind_and_park(&pool, agent);
            let sessions_root = temp.path().join("sessions");
            write_settled_turn(&sessions_root, session_id.as_ref(), "go", "done");

            let (run_locks, completing) = locks();
            let (transitions, recording) = recording_transitions(&pool);
            begin_human_turn(
                &pool,
                &run_locks,
                &completing,
                &transitions,
                session_id.as_ref(),
            )
            .await
            .unwrap();
            end_human_turn(
                &pool,
                &sessions_root,
                &temp.path().join("baselines"),
                &transitions,
                &_node_run_id,
                None,
            )
            .await
            .unwrap();

            assert_eq!(
                *recording.published.lock().unwrap(),
                vec![run_id.to_string(), run_id.to_string()],
                "the begun turn and the ended turn each publish one invalidation"
            );
            let parked = SqliteWorkflowRunRepository::new(pool)
                .list_node_runs(&run_id)
                .unwrap()
                .into_iter()
                .find(|n| n.node_id == "agent")
                .unwrap();
            assert_eq!(parked.status, WorkflowNodeStatus::Pending);
        });
    }

    /// An idempotently rejected turn-end (the node already left Running) commits nothing and
    /// publishes nothing, matching the engine's discipline for duplicate reports.
    #[test]
    fn a_rejected_turn_end_publishes_nothing() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (_run_id, node_runs) = started_run(&temp, &pool, AGENT_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();

            // Park the node directly, then end a turn that never began: cleanup finds the node
            // already outside `Running`, so its park guard has nothing to commit.
            let (_session_id, node_run_id) = bind_and_park(&pool, agent);
            let (transitions, recording) = recording_transitions(&pool);
            end_human_turn(
                &pool,
                &temp.path().join("sessions"),
                &temp.path().join("baselines"),
                &transitions,
                &node_run_id,
                None,
            )
            .await
            .unwrap();

            assert!(
                recording.published.lock().unwrap().is_empty(),
                "a rejected turn-end transition must not publish"
            );
        });
    }

    /// A second completion claim against the same awaiting node is rejected, so two concurrent
    /// completes cannot both prepare against one node.
    #[test]
    fn second_completion_claim_is_rejected() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, INTERACTIVE_AGENT_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            let (_session_id, _node_run_id) = bind_and_park(&pool, agent);

            let (run_locks, completing) = locks();

            assert!(
                super::super::completion::claim_node_for_completion(
                    &pool,
                    &run_locks,
                    &completing,
                    &run_id,
                    "agent",
                    None,
                    &super::super::completion::CompletionApproval::PLAIN,
                )
                .is_ok()
            );

            assert!(
                super::super::completion::claim_node_for_completion(
                    &pool,
                    &run_locks,
                    &completing,
                    &run_id,
                    "agent",
                    None,
                    &super::super::completion::CompletionApproval::PLAIN,
                )
                .is_err(),
                "a second claim against the same awaiting node must be rejected"
            );
        });
    }

    /// Interactive observations are idempotent per attempt and keep earlier turns' samples.
    #[test]
    fn handoff_observations_preserve_each_turn_and_update_idempotently() {
        let mut payload = serde_json::json!({});
        let mut observations = Vec::new();
        let first = HandoffRecord::missing("claude_code", 1, "turn-1");
        merge_handoff_observation(&mut payload, &mut observations, Some(&first));
        let sections = ora_application::HandoffSections {
            decisions: "d".into(),
            verified: "v".into(),
            dead_ends: "无".into(),
            assumptions: "无".into(),
        };
        let mut second = HandoffRecord::missing("claude_code", 2, "turn-2");
        second.status = ora_application::HandoffStatus::Submitted;
        second.sections = Some(sections);
        second.storage = Some(ora_application::HandoffStorage::Inline);
        second.chars = Some(10);
        second.variable_value = Some("canonical".into());
        merge_handoff_observation(&mut payload, &mut observations, Some(&second));
        merge_handoff_observation(&mut payload, &mut observations, Some(&second));
        assert_eq!(observations.len(), 2);
        assert_eq!(payload["handoff"]["attemptId"], serde_json::json!("turn-2"));
        assert_eq!(payload["handoffObservations"].as_array().unwrap().len(), 2);
        assert_eq!(
            payload["handoffObservations"][0]["status"],
            serde_json::json!("missing")
        );
        assert_eq!(
            payload["handoffObservations"][1]["status"],
            serde_json::json!("submitted")
        );
    }

    /// A later parked turn replaces the persisted handoff view instead of inheriting stale keys.
    ///
    /// Parking merges with `json_patch`, which keeps omitted keys, so a turn that submits nothing
    /// must clear the previous turn's sections, storage, spill path and exclusion reason.
    #[test]
    fn a_later_parked_turn_clears_the_previous_turns_handoff_fields() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, INTERACTIVE_AGENT_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            let (session_id, node_run_id) = bind_and_park(&pool, agent);
            let sessions_root = temp.path().join("sessions");
            let baselines_root = temp.path().join("baselines");
            let (run_locks, completing) = locks();
            let (transitions, _recording) = recording_transitions(&pool);

            // Turn 1 spills a submission and carries an exclusion reason.
            write_settled_turn(&sessions_root, session_id.as_ref(), "go", "done");
            begin_human_turn(
                &pool,
                &run_locks,
                &completing,
                &transitions,
                session_id.as_ref(),
            )
            .await
            .unwrap();
            let mut first = HandoffRecord::missing("claude_code", 1, "turn-1");
            first.status = ora_application::HandoffStatus::Submitted;
            first.storage = Some(ora_application::HandoffStorage::Spilled);
            first.chars = Some(2400);
            first.sections = Some(ora_application::HandoffSections {
                decisions: "d".into(),
                verified: "v".into(),
                dead_ends: "无".into(),
                assumptions: "无".into(),
            });
            first.spill_path = Some("/data/node-handoffs/run-1/node-1/turn-1.md".into());
            first.variable_value = Some("pointer".into());
            first.excluded_reason = Some("user_stopped".into());
            end_human_turn_with_signal(
                &pool,
                &sessions_root,
                &baselines_root,
                &transitions,
                &node_run_id,
                None,
                CompletionPolicy::EndTurn,
                false,
                None,
                Some("turn-1".to_string()),
                Some(first),
                None,
                ParkAttention::Publish,
                None,
                None,
            )
            .await
            .unwrap();

            // Turn 2 submits nothing.
            write_settled_turn(&sessions_root, session_id.as_ref(), "again", "ok");
            begin_human_turn(
                &pool,
                &run_locks,
                &completing,
                &transitions,
                session_id.as_ref(),
            )
            .await
            .unwrap();
            end_human_turn_with_signal(
                &pool,
                &sessions_root,
                &baselines_root,
                &transitions,
                &node_run_id,
                None,
                CompletionPolicy::EndTurn,
                false,
                None,
                Some("turn-2".to_string()),
                Some(HandoffRecord::missing("claude_code", 1, "turn-2")),
                None,
                ParkAttention::Publish,
                None,
                None,
            )
            .await
            .unwrap();

            let parked = SqliteWorkflowRunRepository::new(pool.clone())
                .list_node_runs(&run_id)
                .unwrap()
                .into_iter()
                .find(|row| row.node_id == "agent")
                .unwrap();
            let payload: serde_json::Value =
                serde_json::from_str(parked.payload.as_deref().unwrap()).unwrap();
            let handoff = &payload["handoff"];
            assert_eq!(handoff["status"], serde_json::json!("missing"));
            assert_eq!(handoff["attemptId"], serde_json::json!("turn-2"));
            for key in [
                "storage",
                "chars",
                "sections",
                "spillPath",
                "variableValue",
                "excludedReason",
            ] {
                let value = handoff.get(key);
                assert!(
                    value.is_none() || value.is_some_and(serde_json::Value::is_null),
                    "{key} must not keep the previous turn's value: {handoff}"
                );
            }
            assert!(
                !handoff.to_string().contains("turn-1.md"),
                "the new view must not cite the previous turn's spill file: {handoff}"
            );
            // Earlier turns keep their own sample, including the path the new view no longer cites.
            let observations = payload["handoffObservations"].as_array().unwrap();
            assert_eq!(observations.len(), 2);
            assert_eq!(
                observations[0]["spillPath"],
                serde_json::json!("/data/node-handoffs/run-1/node-1/turn-1.md")
            );

            // The samples stay queryable from the local database for the U1 compliance rate; the
            // turn that carried an exclusion reason stays out of the denominator.
            let summary = crate::workflow::run::handoff::u1_summary(&pool);
            let bucket = summary
                .get("claude_code")
                .expect("one bucket per agent CLI");
            assert_eq!(
                (bucket.submitted, bucket.missing, bucket.excluded),
                (0, 1, 1)
            );
        });
    }

    /// A human turn keeps the attempt number its attempt already recorded.
    #[test]
    fn a_human_turn_reuses_the_recorded_attempt_number() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, HANDOFF_INTERACTIVE_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            let (session_id, node_run_id) = bind_and_park(&pool, agent);
            let sessions_root = temp.path().join("sessions");
            let baselines_root = temp.path().join("baselines");
            let (run_locks, completing) = locks();
            let (transitions, _recording) = recording_transitions(&pool);

            write_settled_turn(&sessions_root, session_id.as_ref(), "go", "done");
            let admitted = begin_human_turn(
                &pool,
                &run_locks,
                &completing,
                &transitions,
                session_id.as_ref(),
            )
            .await
            .unwrap();
            let HumanTurnAdmission::Workflow {
                handoff,
                handoff_attempt,
                ..
            } = admitted
            else {
                panic!("a bound interactive session must be admitted as a workflow turn");
            };
            assert!(handoff, "the frozen node opts into handoff");
            assert_eq!(
                handoff_attempt,
                Some(1),
                "a first attempt with no failed predecessor is attempt 1"
            );
            end_human_turn_with_signal(
                &pool,
                &sessions_root,
                &baselines_root,
                &transitions,
                &node_run_id,
                None,
                CompletionPolicy::EndTurn,
                false,
                None,
                Some("turn-1".to_string()),
                Some(HandoffRecord::missing("claude_code", 2, "turn-1")),
                None,
                ParkAttention::Publish,
                None,
                None,
            )
            .await
            .unwrap();

            // The next turn must keep the number this attempt recorded instead of restating 1.
            write_settled_turn(&sessions_root, session_id.as_ref(), "again", "ok");
            let admitted = begin_human_turn(
                &pool,
                &run_locks,
                &completing,
                &transitions,
                session_id.as_ref(),
            )
            .await
            .unwrap();
            let HumanTurnAdmission::Workflow {
                handoff_attempt, ..
            } = admitted
            else {
                panic!("a bound interactive session must be admitted as a workflow turn");
            };
            assert_eq!(handoff_attempt, Some(2));
            assert_ne!(run_id.as_ref(), "");
        });
    }

    /// Cancelled and provisional turns are excluded from the U1 denominator.
    #[test]
    fn cancelled_and_provisional_handoffs_carry_exclusion_reasons() {
        use super::super::super::completion_snapshot::{
            StopCause, TurnOrigin, exclude_non_sample_handoff, unknown_completion_snapshot,
        };
        let record = HandoffRecord::missing("claude_code", 1, "turn-1");
        let mut cancelled =
            unknown_completion_snapshot(false, TurnOrigin::Human, Some(StopCause::UserStopped));
        cancelled.turn_key = Some(super::super::super::completion_snapshot::TurnKey {
            user_seq: 1,
            ended_seq: 2,
        });
        assert_eq!(
            exclude_non_sample_handoff(record.clone(), &cancelled)
                .excluded_reason
                .as_deref(),
            Some("user_stopped")
        );
        let mut provisional = unknown_completion_snapshot(true, TurnOrigin::Human, None);
        provisional.provisional = true;
        assert_eq!(
            exclude_non_sample_handoff(record, &provisional)
                .excluded_reason
                .as_deref(),
            Some("turn_unknown")
        );
    }
}
