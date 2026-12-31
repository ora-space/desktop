//! Workflow-owned admission and cleanup around a session's human prompt stream.

use super::super::attention::ParkAttention;
use super::super::auto_accept::DeferredPark;
use super::super::completion_snapshot::CompletionPolicy;
use super::super::handoff::HandoffAttempt;
use super::super::operations::WorkflowRuns;
use super::CompletingNodeRuns;
use super::agent_signal::AgentSignalStore;
use super::auto_accept_attention::{announce_after_auto_accept, auto_accept_park};
use super::checklist_store::{ChecklistAttempt, PendingDeclaration};
use super::session::{HumanTurnAdmission, restore_human_turn};
use super::task_verdict::InteractiveVerdictPark;
use crate::agent_runtime::{AgentRuntimeManager, SessionEventStream};
use crate::error::BackendError;
use crate::git_cleanup::KeyedResourceLocks;
use crate::workflow::run::transitions::WorkflowRunTransitions;
use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use ora_agent_runtime::PromptEndReport;
use ora_application::{ApplicationError, HandoffRecord, WorkflowRunEngineRepository};
use ora_contracts::{PromptSessionEvent, PromptSessionRequest};
use ora_db::{RepositoryPool, SqliteWorkflowRunEngineRepository};
use ora_domain::{PromptInactivityPolicy, WorkflowNodeRunId, WorkflowNodeStatus};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Grants only human-turn coordination to Sessions, not workflow scheduling or completion control.
pub(crate) struct WorkflowSessionTurns {
    pool: RepositoryPool,
    run_locks: Arc<KeyedResourceLocks>,
    completing_node_runs: Arc<CompletingNodeRuns>,
    transitions: Arc<WorkflowRunTransitions>,
    sessions_root: PathBuf,
    /// Per-attempt tokens shared with the host completion MCP server.
    agent_signals: Arc<AgentSignalStore>,
    /// Weak owner used to run the headless auto-accept after a settled human turn parks.
    auto_completer: Option<std::sync::Weak<WorkflowRuns>>,
    baselines_root: PathBuf,
}

impl WorkflowSessionTurns {
    /// Shares the completion and callback gates owned by the run module.
    ///
    /// `sessions_root` lets the drop cleanup derive the settled turn's snapshot from the same
    /// durable history the completion path reads; `baselines_root` lets that snapshot record a
    /// missing `mustChange` baseline while the turn parks.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::workflow::run) fn new(
        pool: RepositoryPool,
        run_locks: Arc<KeyedResourceLocks>,
        completing_node_runs: Arc<CompletingNodeRuns>,
        transitions: Arc<WorkflowRunTransitions>,
        sessions_root: PathBuf,
        baselines_root: PathBuf,
        agent_signals: Arc<AgentSignalStore>,
        auto_completer: Option<std::sync::Weak<WorkflowRuns>>,
    ) -> Self {
        Self {
            pool,
            run_locks,
            completing_node_runs,
            transitions,
            sessions_root,
            baselines_root,
            agent_signals,
            auto_completer,
        }
    }

    /// Enforces workflow execution-position admission before cancelling an active prompt turn.
    pub(crate) fn admit_stop(
        &self,
        session_id: &str,
        target_node_run_id: Option<&str>,
    ) -> Result<(), BackendError> {
        super::session::admit_human_stop(
            &self.pool,
            &self.run_locks,
            session_id,
            target_node_run_id,
        )
    }

    /// Streams one structured ACP prompt turn for a running session.
    ///
    /// When the session belongs to an awaiting interactive workflow node, the node flips to
    /// `Running` for the duration of the turn and back to `Pending` when the turn ends or the
    /// stream is dropped, so the node's awaiting status tracks the agent's generating state. Each
    /// such turn is prefixed with the boundary of the step it belongs to, which the agent receives
    /// but the transcript does not record: the recorded user turn stays exactly what the user
    /// typed (ADR D6).
    pub(crate) async fn prompt(
        &self,
        agent_runtime: &AgentRuntimeManager,
        request: PromptSessionRequest,
    ) -> Result<SessionEventStream<PromptSessionEvent>, BackendError> {
        let session_id = request.session_id.clone();
        let admission = crate::workflow::run::interactive::begin_human_turn(
            &self.pool,
            &self.run_locks,
            &self.completing_node_runs,
            &self.transitions,
            &session_id,
        )
        .await?;
        let (prompt_inactivity, step_boundary, completion_policy, auto_accept) = match &admission {
            HumanTurnAdmission::Ordinary => (
                PromptInactivityPolicy::Timeout,
                None,
                CompletionPolicy::EndTurn,
                false,
            ),
            HumanTurnAdmission::Workflow {
                prompt_inactivity,
                step_boundary,
                completion_policy,
                auto_accept,
                ..
            } => (
                *prompt_inactivity,
                Some(step_boundary.clone()),
                *completion_policy,
                *auto_accept,
            ),
        };
        let mut instructions: Vec<ora_agent_runtime::AttemptInstruction> = Vec::new();
        let mut handoff_handle: Option<HandoffAttempt> = None;
        let mut checklist_attempt: Option<ChecklistAttempt> = None;
        let worktree_root = match &admission {
            HumanTurnAdmission::Workflow { workspace_id, .. } => {
                agent_runtime.workspace_cwd(workspace_id).ok()
            }
            HumanTurnAdmission::Ordinary => None,
        };
        let mut handoff_meta: Option<(String, String, u32, bool)> = None;
        let mut attempt_id = None;
        let mut setup_error: Option<BackendError> = None;
        if let HumanTurnAdmission::Workflow {
            node_run_id,
            handoff,
            handoff_attempt,
            run_id,
            agent_cli,
            locale,
            checklist,
            node_payload,
            ..
        } = &admission
        {
            let turn = (completion_policy == CompletionPolicy::Agent || *handoff)
                .then(|| uuid::Uuid::new_v4().to_string());
            if completion_policy == CompletionPolicy::Agent
                && let Some(turn) = turn.as_ref()
            {
                instructions.push(
                    self.agent_signals
                        .prompt_instruction(node_run_id.to_string(), turn.clone()),
                );
            }
            if *checklist && let Some(turn) = turn.as_ref() {
                let handle = ChecklistAttempt::begin(
                    self.agent_signals.checklists.clone(),
                    node_run_id.as_ref(),
                    turn,
                    *locale,
                    node_payload.as_deref(),
                );
                instructions.push(handle.instruction());
                checklist_attempt = Some(handle);
            }
            if *handoff && let Some(turn) = turn.as_ref() {
                // The attempt number comes from the attempt this node row already opened; writing a
                // guessed one would mislabel both the provenance shell and the U1 observation.
                match *handoff_attempt {
                    Some(attempt) => match agent_runtime.connection_http_mcp_supported(agent_cli) {
                        Ok(supported) => {
                            if supported {
                                let handle = self.agent_signals.handoffs.begin(
                                    run_id,
                                    node_run_id.as_ref(),
                                    turn,
                                    *locale,
                                );
                                instructions.push(handle.instruction());
                                handoff_handle = Some(handle);
                            }
                            handoff_meta =
                                Some((turn.clone(), agent_cli.clone(), attempt, supported));
                        }
                        Err(error) => {
                            setup_error = Some(error.into());
                        }
                    },
                    None => {
                        setup_error = Some(BackendError::internal(
                            "handoff turn admitted without an attempt number",
                            std::io::Error::other(
                                "admission resolved no attempt number for a handoff turn",
                            ),
                        ));
                    }
                }
            }
            attempt_id = turn;
        }
        if let Some(error) = setup_error {
            // Admission already flipped the node to Running; capability lookup failure must put
            // it back at Pending and release any attempt token before returning.
            restore_admitted_turn(
                &self.pool,
                &self.transitions,
                &admission,
                attempt_id.as_deref(),
                &self.agent_signals,
                handoff_handle.as_ref(),
                self.auto_completer.as_ref(),
            )
            .await?;
            return Err(error);
        }
        let verdict_attempt = match &admission {
            HumanTurnAdmission::Workflow {
                node_run_id,
                node_id,
                verdict_config: Some((criteria, workspace_id)),
                ..
            } => {
                let pool = self.pool.clone();
                let store = self.agent_signals.task_verdicts.clone();
                let id = node_run_id.clone();
                let Some(verdict_attempt_id) = attempt_id.clone() else {
                    restore_admitted_turn(
                        &self.pool,
                        &self.transitions,
                        &admission,
                        attempt_id.as_deref(),
                        &self.agent_signals,
                        handoff_handle.as_ref(),
                        self.auto_completer.as_ref(),
                    )
                    .await?;
                    return Err(BackendError::internal(
                        "could not register task verdict attempt",
                        std::io::Error::other("interactive verdict requires agent completion"),
                    ));
                };
                let registered = tokio::task::spawn_blocking(move || {
                    let repository = SqliteWorkflowRunEngineRepository::new(pool);
                    store.begin(id.as_ref(), &verdict_attempt_id, || {
                        Ok(repository
                            .find_node_run_by_id(&id)?
                            .is_some_and(|row| row.status == WorkflowNodeStatus::Running))
                    })
                })
                .await;
                let attempt = match registered {
                    Ok(Ok(Some(attempt))) => attempt,
                    Ok(Ok(None)) => {
                        restore_admitted_turn(
                            &self.pool,
                            &self.transitions,
                            &admission,
                            attempt_id.as_deref(),
                            &self.agent_signals,
                            handoff_handle.as_ref(),
                            self.auto_completer.as_ref(),
                        )
                        .await?;
                        return Err(ApplicationError::WorkflowNodeNotAwaitingInput {
                            node_id: node_id.clone(),
                        }
                        .into());
                    }
                    Ok(Err(error)) => {
                        restore_admitted_turn(
                            &self.pool,
                            &self.transitions,
                            &admission,
                            attempt_id.as_deref(),
                            &self.agent_signals,
                            handoff_handle.as_ref(),
                            self.auto_completer.as_ref(),
                        )
                        .await?;
                        return Err(BackendError::internal(
                            "could not register task verdict attempt",
                            error,
                        ));
                    }
                    Err(error) => {
                        restore_admitted_turn(
                            &self.pool,
                            &self.transitions,
                            &admission,
                            attempt_id.as_deref(),
                            &self.agent_signals,
                            handoff_handle.as_ref(),
                            self.auto_completer.as_ref(),
                        )
                        .await?;
                        return Err(BackendError::internal(
                            "could not register task verdict attempt",
                            error,
                        ));
                    }
                };
                instructions.push(attempt.instruction(criteria.clone()));
                let workspace_root = agent_runtime.workspace_cwd(workspace_id).ok();
                Some((attempt, criteria.clone(), workspace_root))
            }
            _ => None,
        };
        let instruction = crate::workflow::run::executor::compose_attempt_instructions(
            instructions,
        )
        .map(|instruction| {
            if let Some((attempt, _, _)) = verdict_attempt.as_ref() {
                attempt.guard_instruction(instruction)
            } else {
                instruction
            }
        });
        let request = with_step_boundary(request, step_boundary);
        let admitted = if let HumanTurnAdmission::Workflow { allow_rebuild, .. } = &admission {
            agent_runtime
                .prompt_workflow_follow_up(request, prompt_inactivity, instruction, *allow_rebuild)
                .await
        } else {
            agent_runtime
                .prompt_session_with_attempt_instruction(request, prompt_inactivity, instruction)
                .await
        };
        let stream = match admitted {
            Ok(stream) => SessionEventStream::from(stream),
            Err(error) => {
                // The turn never started; put the awaiting node back where it was without
                // overwriting the snapshot of the turn that previously settled.
                restore_admitted_turn(
                    &self.pool,
                    &self.transitions,
                    &admission,
                    attempt_id.as_deref(),
                    &self.agent_signals,
                    handoff_handle.as_ref(),
                    self.auto_completer.as_ref(),
                )
                .await?;
                return Err(error.into());
            }
        };
        let HumanTurnAdmission::Workflow { node_run_id, .. } = admission else {
            return Ok(stream);
        };
        let end_report = stream.end_report();
        let pool = self.pool.clone();
        let sessions_root = self.sessions_root.clone();
        let baselines_root = self.baselines_root.clone();
        let transitions = self.transitions.clone();
        let agent_signals = self.agent_signals.clone();
        let auto_completer = self.auto_completer.clone();
        Ok(stream.attach_cleanup(move || async move {
            let (verdict, handoff_submission, checklist_declaration) =
                agent_signals.task_verdicts.serialize_host_attempt(|| {
                    if let Some(attempt) = attempt_id.as_deref() {
                        agent_signals.retire_attempt_token(node_run_id.as_ref(), attempt);
                    }
                    let verdict = verdict_attempt.map(|(attempt, criteria, workspace_root)| {
                        InteractiveVerdictPark {
                            criteria,
                            verdict: attempt.seal(),
                            workspace_root,
                            evaluated_at: ora_logging::clock::now_millis(),
                        }
                    });
                    (
                        verdict,
                        handoff_handle.as_ref().and_then(HandoffAttempt::seal),
                        checklist_attempt.as_ref().and_then(ChecklistAttempt::seal),
                    )
                });
            let handoff_record =
                handoff_meta
                    .as_ref()
                    .map(|(attempt_id, agent_cli, attempt, supported)| {
                        if *supported {
                            handoff_submission
                                .as_ref()
                                .map(|submission| {
                                    submission.to_record(agent_cli, *attempt, attempt_id)
                                })
                                .unwrap_or_else(|| {
                                    HandoffRecord::missing(agent_cli, *attempt, attempt_id)
                                })
                        } else {
                            HandoffRecord::unsupported(agent_cli, *attempt, attempt_id)
                        }
                    });
            settle_ended_workflow_turn(
                &pool,
                &sessions_root,
                &baselines_root,
                &transitions,
                &node_run_id,
                end_report,
                completion_policy,
                auto_accept,
                Some(agent_signals),
                attempt_id,
                handoff_record,
                verdict,
                auto_completer,
                checklist_declaration,
                worktree_root,
            )
            .await
        }))
    }
}

/// Parks an ended workflow human turn, triggers compensated scheduling advancement independently of
/// `autoAcceptAgentCompletion`, and runs auto-accept completion only when `auto_accept` is enabled.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn settle_ended_workflow_turn(
    pool: &RepositoryPool,
    sessions_root: &std::path::Path,
    baselines_root: &std::path::Path,
    transitions: &Arc<WorkflowRunTransitions>,
    node_run_id: &WorkflowNodeRunId,
    end_report: Option<PromptEndReport>,
    completion_policy: CompletionPolicy,
    auto_accept: bool,
    agent_signals: Option<Arc<AgentSignalStore>>,
    attempt_id: Option<String>,
    handoff_record: Option<HandoffRecord>,
    verdict: Option<InteractiveVerdictPark>,
    auto_completer: Option<std::sync::Weak<WorkflowRuns>>,
    checklist: Option<PendingDeclaration>,
    worktree_root: Option<PathBuf>,
) -> Result<(), BackendError> {
    // Keep the unfiltered `WorkflowRuns` handle so compensated-park advancement runs even when
    // `auto_accept` is false (the default for interactive Agent nodes).
    let compensated_runs = auto_completer.as_ref().and_then(std::sync::Weak::upgrade);
    // Auto-accept may complete the node as soon as it parks; its fact then waits for the
    // attempt's outcome, so a node that completes on its own is never announced.
    let (auto_completer, attention) = auto_accept_park(auto_accept, auto_completer.as_ref());
    // The runtime attributes this turn's end while it settles: an explicit stop, the
    // inactivity policy, a dropped stream and a crashed session all end it as `Cancelled`
    // in history, so the park must be told which one it was (ADR D4).
    let deferred = park_ended_turn_with_handoff(
        pool,
        sessions_root,
        baselines_root,
        transitions,
        node_run_id,
        end_report,
        completion_policy,
        auto_accept,
        agent_signals,
        attempt_id,
        handoff_record,
        verdict,
        attention,
        checklist,
        worktree_root,
    )
    .await?;
    // If `park_node_run` compensated a doomed scoped interactive turn to Cancelled
    // (e.g., last in-flight member of a failed foreach item), trigger ordinary scheduling
    // outside the per-run gate so `continue` can settle the item once and start the next.
    if let Some(runs) = compensated_runs {
        let check_pool = pool.clone();
        let check_node_run_id = node_run_id.clone();
        let compensated_run = tokio::task::spawn_blocking(move || {
            SqliteWorkflowRunEngineRepository::new(check_pool)
                .find_node_run_by_id(&check_node_run_id)
                .ok()
                .flatten()
                .filter(|row| row.status != WorkflowNodeStatus::Pending)
                .map(|row| row.run_id)
        })
        .await
        .ok()
        .flatten();
        if let Some(run_id) = compensated_run {
            runs.advance_after_compensated_park(run_id).await;
        }
    }
    if let Some(runs) = auto_completer {
        // Run outside the cleanup future: completing the node stops its session, and
        // waiting for that stop from inside the stream's own cleanup could deadlock.
        let node_run_id = node_run_id.clone();
        let transitions = Arc::clone(transitions);
        tokio::spawn(async move {
            let outcome = runs.auto_complete_node(&node_run_id).await;
            let Some(park) = deferred else {
                return;
            };
            let attention = park.settle(&outcome);
            // The re-check takes the per-run gate, which blocks.
            let checked = tokio::task::spawn_blocking(move || {
                announce_after_auto_accept(&transitions, Some(&attention), &outcome)
            })
            .await;
            match checked {
                Ok(Ok(_announced)) => {}
                Ok(Err(error)) => ora_logging::ora_warn!(
                    message = "deferred node attention was not re-checked",
                    error = %error
                ),
                Err(error) => ora_logging::ora_warn!(
                    message = "deferred node attention re-check did not complete",
                    error = %error
                ),
            }
        });
    }
    Ok(())
}

/// Rolls an admitted human turn back to Pending (or compensates to Cancelled if its execution
/// position closed while starting) and revokes every attempt capability.
pub(crate) async fn restore_admitted_turn(
    pool: &RepositoryPool,
    transitions: &Arc<WorkflowRunTransitions>,
    admission: &HumanTurnAdmission,
    attempt_id: Option<&str>,
    agent_signals: &AgentSignalStore,
    handoff_handle: Option<&HandoffAttempt>,
    runs: Option<&std::sync::Weak<WorkflowRuns>>,
) -> Result<(), BackendError> {
    if let HumanTurnAdmission::Workflow { node_run_id, .. } = admission {
        if let Some(attempt) = attempt_id {
            agent_signals.revoke_attempt(&format!("{node_run_id}"), attempt);
            agent_signals
                .checklists
                .revoke_attempt(node_run_id.as_ref(), attempt);
        }
        if let Some(handle) = handoff_handle {
            handle.seal();
        }
        if let Some(run_id) = restore_human_turn(pool, transitions, node_run_id).await?
            && let Some(runs) = runs.and_then(std::sync::Weak::upgrade)
        {
            runs.advance_after_compensated_park(run_id).await;
        }
    }
    Ok(())
}

/// Parks one workflow-owned turn with the cause the runtime reported for it.
///
/// Cleanup runs after the stream's owner settled, which is when the actor's report is final. The
/// report is the only place the end is attributable: history records a user stop, an inactivity
/// timeout, a dropped stream and a crash all as the same `Cancelled` stop reason.
#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
pub(super) async fn park_ended_turn(
    pool: &RepositoryPool,
    sessions_root: &Path,
    baselines_root: &Path,
    transitions: &Arc<WorkflowRunTransitions>,
    node_run_id: &WorkflowNodeRunId,
    end_report: Option<PromptEndReport>,
    completion_policy: CompletionPolicy,
    auto_accept: bool,
    agent_signals: Option<Arc<AgentSignalStore>>,
    attempt_id: Option<String>,
    verdict: Option<InteractiveVerdictPark>,
    attention: ParkAttention,
) -> Result<Option<DeferredPark>, BackendError> {
    park_ended_turn_with_handoff(
        pool,
        sessions_root,
        baselines_root,
        transitions,
        node_run_id,
        end_report,
        completion_policy,
        auto_accept,
        agent_signals,
        attempt_id,
        None,
        verdict,
        attention,
        None,
        None,
    )
    .await
}

/// Parks one workflow-owned turn with an optional sealed handoff observation.
#[allow(clippy::too_many_arguments)]
pub(super) async fn park_ended_turn_with_handoff(
    pool: &RepositoryPool,
    sessions_root: &Path,
    baselines_root: &Path,
    transitions: &Arc<WorkflowRunTransitions>,
    node_run_id: &WorkflowNodeRunId,
    end_report: Option<PromptEndReport>,
    completion_policy: CompletionPolicy,
    auto_accept: bool,
    agent_signals: Option<Arc<AgentSignalStore>>,
    attempt_id: Option<String>,
    handoff: Option<HandoffRecord>,
    verdict: Option<InteractiveVerdictPark>,
    attention: ParkAttention,
    checklist: Option<PendingDeclaration>,
    worktree_root: Option<PathBuf>,
) -> Result<Option<DeferredPark>, BackendError> {
    let stop_cause = crate::workflow::run::completion_snapshot::stop_cause_of_prompt_end(
        end_report.and_then(|report| report.recorded()),
    );
    crate::workflow::run::interactive::end_human_turn_with_signal(
        pool,
        sessions_root,
        baselines_root,
        transitions,
        node_run_id,
        stop_cause,
        completion_policy,
        auto_accept,
        agent_signals,
        attempt_id,
        handoff,
        verdict,
        attention,
        checklist,
        worktree_root,
    )
    .await
}

/// Prepends the step boundary to the prompt the agent receives while recording the user's text.
///
/// The boundary is a separate leading content block so a provider that concatenates blocks still
/// sees it before the user's words, and `record_prompt` keeps whatever the caller already marked
/// as the recorded turn (a role expansion), falling back to the user's own prompt.
fn with_step_boundary(
    mut request: PromptSessionRequest,
    step_boundary: Option<String>,
) -> PromptSessionRequest {
    let Some(step_boundary) = step_boundary else {
        return request;
    };
    // An empty turn has nothing to scope: leave it empty so the runtime's own prompt validation
    // still rejects it instead of letting the boundary alone pass as a user message.
    if request.prompt.is_empty() {
        return request;
    }
    let recorded = request
        .record_prompt
        .clone()
        .unwrap_or_else(|| request.prompt.clone());
    request
        .prompt
        .insert(0, ContentBlock::Text(TextContent::new(step_boundary)));
    request.record_prompt = Some(recorded);
    request
}

#[cfg(test)]
mod tests {
    use super::with_step_boundary;
    use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
    use ora_contracts::PromptSessionRequest;
    use pretty_assertions::assert_eq;

    /// Builds a text content block for the boundary assertions.
    fn text(value: &str) -> ContentBlock {
        ContentBlock::Text(TextContent::new(value.to_string()))
    }

    /// Builds a prompt request with an optional recorded turn.
    fn request(
        prompt: Vec<ContentBlock>,
        record_prompt: Option<Vec<ContentBlock>>,
    ) -> PromptSessionRequest {
        PromptSessionRequest {
            message_id: None,
            queued: false,
            managed_intent_id: None,
            session_id: "session-1".to_string(),
            prompt,
            model: None,
            record_prompt,
            selected_skills: Vec::new(),
        }
    }

    /// The boundary is a leading block and `record_prompt` keeps the user's original text.
    #[test]
    fn boundary_precedes_the_prompt_and_records_the_original_turn() {
        let boundary = "<workflow_step_boundary>scope</workflow_step_boundary>";
        let output = with_step_boundary(
            request(vec![text("hello")], None),
            Some(boundary.to_string()),
        );
        assert_eq!(output.prompt, vec![text(boundary), text("hello")]);
        assert_eq!(output.record_prompt, Some(vec![text("hello")]));
    }

    /// An existing recorded turn (a role expansion) wins over the prompt being sent.
    #[test]
    fn boundary_preserves_an_existing_recorded_turn() {
        let output = with_step_boundary(
            request(vec![text("expanded")], Some(vec![text("original")])),
            Some("boundary".to_string()),
        );
        assert_eq!(output.prompt.first(), Some(&text("boundary")));
        assert_eq!(output.record_prompt, Some(vec![text("original")]));
    }

    /// An empty turn stays empty rather than letting the boundary alone pass as a user message.
    #[test]
    fn boundary_does_not_scope_an_empty_prompt() {
        let output = with_step_boundary(request(Vec::new(), None), Some("boundary".to_string()));
        assert!(output.prompt.is_empty());
        assert_eq!(output.record_prompt, None);
    }
}
