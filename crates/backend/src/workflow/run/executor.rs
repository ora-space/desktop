use super::checkpoint::{fail_dispatched_node, record_pre_node_checkpoint};
use super::completion_snapshot::StopCause;
use super::handoff::HandoffAttempt;
use super::interactive::{AgentSignalStore, TaskVerdictAttempt};
use super::last_failure::{previous_failure_for_injection, previous_handoff_for_injection};
#[cfg(feature = "test-support")]
use super::owner_stream_drop::{OwnerStreamDropControl, OwnerStreamDropWaiter};
use super::prompt::{
    RequiredWorkflowSkill, WorkflowPromptRequest, assemble_workflow_prompt,
    render_handoff_retry_injection, render_previous_failure,
};
use crate::agent_runtime::AgentRuntimeManager;
use crate::clock::SystemClock;
use agent_client_protocol_schema::v1::SessionConfigKind;
use agent_client_protocol_schema::v1::StopReason;
use first_turn_park::{FirstTurnPark, park_first_interactive_turn};
use ora_agent_runtime::RuntimeError;
use ora_application::{
    AgentConfig, AgentDefinitionRepository, AgentSkill, BindWorkflowNodeSessionResult, Clock,
    ExecutionContext, FileChange, HandoffRecord, NodeExecutor, RepositoryError,
    StartPrerequisitesError, WorkflowGraphNode, WorkflowRunCallback, WorkflowRunEngineRepository,
    WorkflowRunPayload,
};
use ora_contracts::{
    AgentRef as ContractAgentRef, PromptSessionEvent, PromptSessionRequest, StartSessionRequest,
    StopSessionRequest,
};
use ora_db::{
    RepositoryPool, SqliteAgentDefinitionRepository, SqliteSkillRepository,
    SqliteWorkflowRunEngineRepository,
};
use ora_domain::SessionHostCapabilities;
use ora_domain::{AgentDefinitionId, Namespace, SessionId, WorkflowNodeRunId};
use ora_logging::ora_warn;

use super::transitions::WorkflowRunTransitions;
use super::worktree::{
    WorktreeBaseline, capture_completion_baseline, capture_worktree_snapshot,
    compute_file_changes_with_status, persist_worktree_baseline,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use std::sync::Arc;

#[cfg(test)]
mod completion_baseline_tests;
#[cfg(test)]
thread_local! {
    static TEST_DISPATCH_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Reads and resets dispatch observations on the current-thread Backend test runtime.
#[cfg(test)]
pub(super) fn take_test_dispatch_count() -> usize {
    TEST_DISPATCH_COUNT.with(|count| count.replace(0))
}
mod error;
mod first_turn_park;
pub use error::NodeExecutionError;
#[cfg(test)]
mod inactivity_tests;
mod loop_exit;
mod output;
mod payload;
mod session;
pub(super) use output::AssistantOutputAccumulator;
pub(crate) use output::apply_output_contract;
use payload::{parse_workflow_run_payload, report_outcome};
use session::match_model_value;
pub(crate) use session::stop_reason_label;

/// Executes one agent node through a real Ora session, reporting completion to the run engine.
///
/// `dispatch` spawns a background task that starts, prompts, and stops one
/// dedicated session per node, then reports the result through the `WorkflowRunCallback`.
#[derive(Clone)]
pub struct WorkflowRunNodeExecutor {
    agent_runtime: Arc<AgentRuntimeManager>,
    pool: RepositoryPool,
    agent_repository: SqliteAgentDefinitionRepository,
    callback: Arc<dyn WorkflowRunCallback>,
    clock: SystemClock,
    /// Formal skill catalog root used to resolve live `SKILL.md` storage paths at dispatch time.
    skills_root: PathBuf,
    /// Root of durable session history, read once when an interactive turn parks.
    sessions_root: PathBuf,
    /// Root for the per-node worktree baseline snapshots an interactive node diffs at completion.
    baselines_root: PathBuf,
    /// Commits the interactive park transition with the shared publish-after-commit discipline.
    transitions: Arc<WorkflowRunTransitions>,
    /// Per-attempt tokens and accepted completion signals shared with the MCP server.
    agent_signals: Arc<AgentSignalStore>,
    /// Active script attempts shared with run cancel, loop-exit drain, and debug quiescence.
    script_attempts: Arc<super::script::ScriptAttemptRegistry>,
    admissions: Arc<super::admission::RunAdmissions>,
    /// Execution backend for Script nodes; defaults to `LocalProcessBackend`, injectable in tests.
    script_backend: Arc<dyn super::script::ScriptExecutionBackend>,
    loop_exit_tasks: Arc<loop_exit::LoopExitTasks>,
    /// One-shot E2E control for abandoning a node's real owning prompt stream.
    #[cfg(feature = "test-support")]
    owner_stream_drop: Arc<OwnerStreamDropControl>,
}

impl WorkflowRunNodeExecutor {
    /// Builds an executor from the session runtime, persistence, role catalog, engine callback,
    /// and the shared transition sink.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        agent_runtime: Arc<AgentRuntimeManager>,
        pool: RepositoryPool,
        agent_repository: SqliteAgentDefinitionRepository,
        callback: Arc<dyn WorkflowRunCallback>,
        clock: SystemClock,
        skills_root: PathBuf,
        sessions_root: PathBuf,
        baselines_root: PathBuf,
        transitions: Arc<WorkflowRunTransitions>,
        agent_signals: Arc<AgentSignalStore>,
        script_attempts: Arc<super::script::ScriptAttemptRegistry>,
        admissions: Arc<super::admission::RunAdmissions>,
    ) -> Self {
        Self {
            agent_runtime,
            pool,
            agent_repository,
            callback,
            clock,
            skills_root,
            sessions_root,
            baselines_root,
            transitions,
            agent_signals,
            script_attempts,
            admissions,
            script_backend: Arc::new(super::script::LocalProcessBackend),
            loop_exit_tasks: Arc::default(),
            #[cfg(feature = "test-support")]
            owner_stream_drop: Arc::default(),
        }
    }

    /// Injects the Backend instance's owner-stream drop control for E2E tests.
    #[cfg(feature = "test-support")]
    pub(crate) fn with_test_owner_stream_drop(
        mut self,
        control: Arc<OwnerStreamDropControl>,
    ) -> Self {
        self.owner_stream_drop = control;
        self
    }
}

impl NodeExecutor for WorkflowRunNodeExecutor {
    fn dispatch(
        &self,
        node_run_id: &WorkflowNodeRunId,
        node: &WorkflowGraphNode,
        graph: &ora_application::WorkflowGraph,
        context: &ExecutionContext,
        scope_id: &ora_domain::WorkflowScopeId,
        variable_pool: &ora_application::WorkflowVariablePool,
    ) {
        #[cfg(test)]
        TEST_DISPATCH_COUNT.with(|count| count.set(count.get() + 1));
        let ticket = match self
            .admissions
            .reserve_context(&self.agent_runtime, context)
        {
            Ok(ticket) => ticket,
            Err(error) => {
                let callback = self.callback.clone();
                let run_id = context.run.id.clone();
                let node_run_id = node_run_id.clone();
                tokio::task::spawn_blocking(move || {
                    callback.fail_node(
                        &run_id,
                        &node_run_id,
                        NodeExecutionError::Session(error).into_failure_report(),
                    )
                });
                return;
            }
        };
        let agent_runtime = self.agent_runtime.clone();
        let pool = self.pool.clone();
        let agent_repository = self.agent_repository.clone();
        let callback = self.callback.clone();
        let clock = self.clock;
        let skills_root = self.skills_root.clone();
        let sessions_root = self.sessions_root.clone();
        let baselines_root = self.baselines_root.clone();
        let transitions = self.transitions.clone();
        #[cfg(feature = "test-support")]
        let owner_stream_drop = self.owner_stream_drop.clone();
        let agent_signals = self.agent_signals.clone();
        let node_run_id = node_run_id.clone();
        let node = node.clone();
        let graph = graph.clone();
        let context = context.clone();
        let scope_id = scope_id.clone();
        let variable_pool = variable_pool.clone();
        let driver = self.loop_exit_tasks.register(node_run_id.clone());
        if node.node_type == ora_application::NodeType::Script {
            let attempt_guard = self
                .script_attempts
                .register(node_run_id.clone())
                .with_admission(self.admissions.clone(), ticket);
            #[cfg(test)]
            let script_backend = self
                .script_attempts
                .backend_override()
                .unwrap_or_else(|| self.script_backend.clone());
            #[cfg(not(test))]
            let script_backend = self.script_backend.clone();
            tokio::spawn(async move {
                let _driver = driver;
                super::script::drive_script_node(
                    &agent_runtime,
                    &pool,
                    &callback,
                    &node_run_id,
                    &node,
                    &context,
                    &variable_pool,
                    script_backend.as_ref(),
                    attempt_guard,
                )
                .await;
            });
            return;
        }
        tokio::spawn(async move {
            let _driver = driver;
            // The run reservation covers session setup, file provenance and settlement. The
            // runtime separately pins the actual prompt through its correlated response/exit.
            let _ticket = ticket;
            let mut handoff_record = None;
            let mut file_observation = None;
            let outcome = drive_agent_node(
                &agent_runtime,
                &pool,
                &agent_repository,
                &clock,
                &skills_root,
                &sessions_root,
                &baselines_root,
                &transitions,
                &agent_signals,
                &node_run_id,
                &node,
                &graph,
                &context,
                &scope_id,
                &variable_pool,
                &mut handoff_record,
                &mut file_observation,
                #[cfg(feature = "test-support")]
                &owner_stream_drop,
            )
            .await;
            match outcome {
                Ok(outcome) => {
                    // The callback enters the per-run blocking lock and rusqlite, so it must run
                    // on the blocking pool rather than this tokio worker.
                    let callback = callback.clone();
                    let run_id = context.run.id.clone();
                    let node_run_id = node_run_id.clone();
                    let join = tokio::task::spawn_blocking(move || {
                        report_outcome(&callback, &run_id, &node_run_id, outcome);
                    });
                    if let Err(source) = join.await {
                        ora_warn!("workflow node completion callback panicked: {source}");
                    }
                }
                Err(error) => {
                    let report = error.into_failure_report();
                    let handoff_record = if matches!(
                        report.kind,
                        ora_application::NodeFailureKind::Session
                            | ora_application::NodeFailureKind::SessionEndedWithoutStopReason
                            | ora_application::NodeFailureKind::InterruptedByRestart
                    ) {
                        handoff_record.map(|record| {
                            record.with_excluded_reason("session_crashed_or_cancelled")
                        })
                    } else {
                        handoff_record
                    };
                    let mut failure = report.with_handoff(handoff_record);
                    if let Some((file_changes, status)) = file_observation {
                        failure = failure
                            .with_file_changes(file_changes)
                            .with_file_changes_status(status);
                    }
                    fail_dispatched_node(
                        callback.clone(),
                        pool.clone(),
                        &agent_runtime,
                        &context.workspace.id,
                        context.run.id.clone(),
                        node_run_id.clone(),
                        failure,
                    )
                    .await;
                }
            }
        });
    }

    /// Cancels this scope's sessions asynchronously and acknowledges only after drivers stop.
    fn cleanup_loop_exit(
        &self,
        context: &ExecutionContext,
        parent_id: &WorkflowNodeRunId,
        scope_id: &ora_domain::WorkflowScopeId,
    ) -> ora_application::LoopExitCleanup {
        loop_exit::dispatch(self, context, parent_id, scope_id)
    }

    fn on_composite_node_started(
        &self,
        node_run_id: &WorkflowNodeRunId,
        node: &WorkflowGraphNode,
        context: &ExecutionContext,
    ) {
        let workspace_root = match self.agent_runtime.workspace_cwd(&context.workspace.id) {
            Ok(root) => root,
            Err(error) => {
                ora_warn!(
                    error = %error,
                    workspace_id = %context.workspace.id,
                    node_id = %node.id,
                    "failed to resolve workspace cwd for composite checkpoint"
                );
                return;
            }
        };
        let repository = SqliteWorkflowRunEngineRepository::new(self.pool.clone());
        if let Err(error) = record_pre_node_checkpoint(
            &repository,
            &workspace_root,
            &context.run.id,
            &node.id,
            node_run_id,
            context.run.snapshot_id.as_ref(),
            self.clock.now_timestamp_millis(),
        ) {
            ora_warn!(
                error = %error,
                run_id = %context.run.id,
                node_id = %node.id,
                node_run_id = %node_run_id,
                "failed to record composite pre-node checkpoint"
            );
        }
    }
}

/// The result of one driven agent node turn.
#[allow(clippy::large_enum_variant)]
pub(super) enum AgentNodeOutcome {
    /// The node finished and reports completion or failure through the callback.
    Completed {
        output: Option<String>,
        structured_output: Option<serde_json::Value>,
        stop_reason: StopReason,
        file_changes: Vec<FileChange>,
        payload_patch: Option<serde_json::Value>,
        handoff: Option<HandoffRecord>,
    },
    /// A node parked while awaiting user action.
    AwaitingInput,
}

/// Captures the baseline for one Agent node.
///
/// Completion declarations are a gate only for interactive nodes. An automatic node that keeps a
/// stale `completion.files` declaration after `interactive` is turned off must keep the ordinary
/// Git-visible baseline, or declared ignored/large files would appear in its automatic diff even
/// though no completion file check runs.
fn capture_agent_baseline(worktree_root: &Path, config: &AgentConfig) -> Option<WorktreeBaseline> {
    let completion = config
        .interactive
        .then_some(config.completion.as_ref())
        .flatten();
    capture_completion_baseline(worktree_root, completion)
}

/// Metadata needed to turn one sealed attempt into a durable handoff observation.
struct HandoffAttemptMeta {
    attempt_id: String,
    attempt: u32,
    agent_cli: String,
    supported: bool,
}

/// Joins command, verdict and handoff host instructions into the one block a send carries.
pub(crate) fn compose_attempt_instructions(
    instructions: Vec<ora_agent_runtime::AttemptInstruction>,
) -> Option<ora_agent_runtime::AttemptInstruction> {
    match instructions.len() {
        0 => None,
        1 => instructions.into_iter().next(),
        _ => Some(Box::new(move || {
            use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
            let mut texts = Vec::new();
            for instruction in &instructions {
                if let ContentBlock::Text(text) = instruction() {
                    texts.push(text.text);
                }
            }
            ContentBlock::Text(TextContent::new(texts.join("\n\n")))
        })),
    }
}

/// Runs the start → prompt → stop session chain for one agent node.
#[allow(clippy::too_many_arguments)]
async fn drive_agent_node(
    agent_runtime: &AgentRuntimeManager,
    pool: &RepositoryPool,
    agent_repository: &SqliteAgentDefinitionRepository,
    clock: &SystemClock,
    skills_root: &Path,
    sessions_root: &Path,
    baselines_root: &Path,
    transitions: &Arc<WorkflowRunTransitions>,
    agent_signals: &Arc<AgentSignalStore>,
    node_run_id: &WorkflowNodeRunId,
    node: &WorkflowGraphNode,
    graph: &ora_application::WorkflowGraph,
    context: &ExecutionContext,
    scope_id: &ora_domain::WorkflowScopeId,
    variable_pool: &ora_application::WorkflowVariablePool,
    handoff_out: &mut Option<HandoffRecord>,
    file_observation_out: &mut Option<(Vec<FileChange>, &'static str)>,
    #[cfg(feature = "test-support")] owner_stream_drop: &OwnerStreamDropControl,
) -> Result<AgentNodeOutcome, NodeExecutionError> {
    let debug_store = ora_db::workflow_debug::WorkflowDebugStore::new(pool.clone());
    let revised = debug_store
        .revised_graph(context.run.id.as_ref(), node_run_id.as_ref())
        .map_err(RepositoryError::new)?;
    let node = revised
        .as_ref()
        .and_then(|g| g.execution_node(&node.id))
        .unwrap_or(node);
    let config =
        node.agent_config
            .as_ref()
            .ok_or_else(|| NodeExecutionError::MissingAgentConfig {
                node_id: node.id.clone(),
            })?;
    let agent_ref = resolve_agent_ref(&config.executor.agent_cli)?;
    let run_payload = parse_workflow_run_payload(context.run.payload.as_deref())?;

    // Start the session without publishing it to the node yet. The owning prompt must win
    // admission before workflow UI loads can discover the session; failures in the preparation
    // block below stop this session so cancellation cannot leave an unbound actor behind.
    // Only an interactive agent-policy attempt may report completion; an automatic or legacy
    // `end_turn` node must not even see the host tool (ADR D1).
    let mut host_capabilities = SessionHostCapabilities::None;
    if config.interactive
        && config.completion_signal == ora_application::AgentCompletionSignal::Agent
    {
        host_capabilities = host_capabilities.union(SessionHostCapabilities::WorkflowCompletion);
    }
    if config.failure_block_criteria.is_some() {
        host_capabilities = host_capabilities.union(SessionHostCapabilities::WorkflowTaskVerdict);
    }
    if config.handoff {
        host_capabilities = host_capabilities.union(SessionHostCapabilities::WorkflowHandoff);
    }
    if !config.interactive {
        // Automatic sessions never persist their one-shot host tools; a restored row keeps none.
        host_capabilities = host_capabilities.union(SessionHostCapabilities::RuntimeOnly);
    }
    let started = agent_runtime
        .start_workflow_node_session(
            StartSessionRequest {
                workspace_id: context.run.workspace_id.to_string(),
                agent_ref: agent_ref.clone(),
                model: Some(config.executor.model_id.clone()),
            },
            crate::session_setup::SessionMcpSelection::Explicit(
                config
                    .mcps
                    .iter()
                    .filter(|mcp| mcp.enabled)
                    .map(|mcp| mcp.mcp_id.clone())
                    .collect(),
            ),
            host_capabilities,
        )
        .await?;
    let session_id = SessionId::new(started.session.id);
    // The agent connection's HTTP MCP support decides whether the handoff tool was delivered.
    let http_mcp_supported = if config.handoff {
        Some(agent_runtime.connection_http_mcp_supported(agent_ref.as_str())?)
    } else {
        None
    };
    let handoff_enabled = config.handoff;

    // Kept outside the attempt block so a failed or abandoned attempt still revokes its token.
    let mut attempt_to_revoke: Option<String> = None;
    let mut handoff_attempt: Option<HandoffAttempt> = None;
    let mut handoff_meta: Option<HandoffAttemptMeta> = None;
    let mut handoff_started = false;
    let outcome: Result<AgentNodeOutcome, NodeExecutionError> = async {
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());

        // Confirm the graph-declared model is both offered and active; no silent fallback.
        let (config_id, model_value) = match_model_value(
            &started.config_options,
            &config.executor.agent_cli,
            &config.executor.model_id,
        )?;
        let selected = started.config_options.iter().any(|option| {
            option.id.0.as_ref() == config_id
                && matches!(
                    &option.kind,
                    SessionConfigKind::Select(select) if select.current_value.0.as_ref() == model_value
                )
        });
        if !selected {
            return Err(NodeExecutionError::WorkflowModelNotFound {
                agent_ref: config.executor.agent_cli.clone(),
                model_id: config.executor.model_id.clone(),
            });
        }

        // Resolve the role's system instructions from the agents catalog; an empty role means no
        // system-instructions block is sent. Name is preferred; the id is a legacy fallback.
        let role_content = match &config.role_id {
            Some(role_id) if !role_id.trim().is_empty() => {
                let by_name = agent_repository
                    .find_agent_definition_by_name(&Namespace::local(), role_id)?;
                let definition = if by_name.is_some() {
                    by_name
                } else {
                    agent_repository.find_agent_definition(&AgentDefinitionId::new(role_id))?
                };
                definition.map(|definition| definition.content)
            }
            _ => None,
        };

        // Assemble one explicit workflow handoff while preserving leading slash-command parsing.
        let attempt = repository.find_node_run_by_id(node_run_id)?;
        let iteration = attempt.as_ref().and_then(|row| row.iteration);
        let previous =
            repository.find_last_failed_attempt(&context.run.id, &node.id, iteration)?;
        let previous_failure =
            previous_failure_for_injection(run_payload.inject_last_failure, previous.as_ref());
        let previous_handoff =
            previous_handoff_for_injection(run_payload.inject_last_failure, previous.as_ref());
        let retry_handoff = previous_handoff
            .as_ref()
            .map(|handoff| render_handoff_retry_injection(handoff, node, run_payload.locale));
        let node_runs = repository.list_node_runs_in_scope(scope_id)?;
        let node_run_history = repository.list_node_run_history_in_scope(scope_id)?;

        // Render {{#node.variable.path#}} placeholders with provenance shells around cross-node
        // node output, against the committed variable pool, so unresolvable references fail before
        // the node starts.
        let mut rendered_node = node.clone();
        if let Some(agent_config) = rendered_node.agent_config.as_mut() {
            agent_config.prompt = super::prompt_provenance::render_prompt_with_provenance(
                &config.prompt,
                variable_pool,
                graph,
                &node.id,
                &node_runs,
                run_payload.locale,
            )
            .map_err(|source| NodeExecutionError::PromptTemplate {
                node_id: node.id.clone(),
                source,
            })?;
        }
        let workspace_root = agent_runtime.workspace_cwd(&context.workspace.id)?;
        let required_skills =
            resolve_required_skills(pool, skills_root, &run_payload, &node.id, &config.skills)?;
        let mut prompt = assemble_workflow_prompt(WorkflowPromptRequest {
            node: &rendered_node,
            graph: Some(graph),
            worktree_root: &workspace_root,
            role_content: role_content.as_deref(),
            graph_json: &context.graph_json,
            run_input: context.run.input.as_deref(),
            node_runs: &node_runs,
            node_run_history: &node_run_history,
            required_skills: &required_skills,
            locale: run_payload.locale,
            previous_failure: previous_failure.as_ref(),
            retry_handoff: retry_handoff.as_deref(),
        });
        if let Some(additional) = attempt.as_ref()
            .and_then(|row| row.payload.as_deref())
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .and_then(|payload| payload["taskRetryAdditionalPrompt"].as_str().map(str::to_owned))
        {
            use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
            prompt.push(ContentBlock::Text(TextContent::new(format!(
                "Additional instructions from the user for this retry:\n{additional}"
            ))));
        }
        // Bind historical input to what this driver actually observed. Scope and root pools can
        // advance independently between row admission and this asynchronous prompt handoff.
        let dispatch_input = serde_json::json!({
            "variablePool": variable_pool,
            "prompt": &prompt,
            "visibleAttempts": node_runs.iter().map(|row| (&row.id, row.status)).collect::<Vec<_>>(),
        });
        debug_store
            .record_agent_dispatch(context.run.id.as_ref(), node_run_id.as_ref(), &dispatch_input)
            .map_err(RepositoryError::new)?;
        let completion_attempt = (config.interactive
            && config.completion_signal == ora_application::AgentCompletionSignal::Agent)
            .then(|| uuid::Uuid::new_v4().to_string());
        let handoff_attempt_id = match (&completion_attempt, handoff_enabled) {
            (Some(id), true) => id.clone(),
            // Automatic attempts are identified by their node-run row, which stays stable across
            // U1 queries and retry history.
            (None, true) if !config.interactive => node_run_id.to_string(),
            (None, true) => uuid::Uuid::new_v4().to_string(),
            (_, false) => String::new(),
        };
        let attempt_number = previous
            .as_ref()
            .and_then(|row| row.payload.as_deref())
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .and_then(|payload| payload["error_detail"]["attempt"].as_u64())
            .map(|attempt| u32::try_from(attempt).unwrap_or(u32::MAX).saturating_add(1))
            .unwrap_or(1);
        let mut instructions: Vec<ora_agent_runtime::AttemptInstruction> = Vec::new();
        if let Some(turn) = completion_attempt.as_ref() {
            instructions.push(
                agent_signals.prompt_instruction(node_run_id.to_string(), turn.clone()),
            );
        }
        if let Some(supported) = http_mcp_supported {
            if supported {
                let handle = agent_signals.handoffs.begin(
                    context.run.id.as_ref(),
                    node_run_id.as_ref(),
                    &handoff_attempt_id,
                    run_payload.locale,
                );
                instructions.push(handle.instruction());
                handoff_attempt = Some(handle);
            }
            handoff_meta = Some(HandoffAttemptMeta {
                attempt_id: handoff_attempt_id,
                attempt: attempt_number,
                agent_cli: config.executor.agent_cli.clone(),
                supported,
            });
        }
        let verdict_attempt = if let Some(criteria) = config.failure_block_criteria.as_ref() {
            let attempt = agent_signals.task_verdicts.begin(node_run_id.as_ref(), || {
                Ok(repository.find_node_run_by_id(node_run_id)?.is_some_and(|row| {
                    row.status == ora_domain::WorkflowNodeStatus::Running
                }))
            })?.ok_or(NodeExecutionError::SessionBindingRejected)?;
            let instruction = attempt.instruction(criteria.clone());
            Some((attempt, instruction))
        } else {
            None
        };
        let (verdict_attempt, instruction_block) = match verdict_attempt {
            Some((attempt, instruction)) => {
                instructions.push(instruction);
                (Some(attempt), None)
            }
            None => (None, None),
        };
        let instruction = compose_attempt_instructions(instructions).or(instruction_block);
        attempt_to_revoke = completion_attempt.clone();
        let failure_context = previous_failure
            .as_ref()
            .map(|previous| render_previous_failure(previous, run_payload.locale));
        let injected_parts: Vec<&str> = [failure_context.as_deref(), retry_handoff.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        if !injected_parts.is_empty() {
            repository.record_node_injected_failure(node_run_id, &injected_parts.join("\n\n"))?;
        }

        // Snapshot the worktree before this node runs so its completion diff is the node's own
        // incremental change (previous nodes' changes are already in the baseline).
        record_pre_node_checkpoint(
            &repository,
            &workspace_root,
            &context.run.id,
            &node.id,
            node_run_id,
            context.run.snapshot_id.as_ref(),
            clock.now_timestamp_millis(),
        )?;
        let baseline = capture_agent_baseline(&workspace_root, config);

        let mut stream = agent_runtime
            .prompt_session_with_attempt_instruction(PromptSessionRequest {
                session_id: session_id.to_string(),
                prompt,
                record_prompt: None,
                selected_skills: Vec::new(),
                // The node's executor model was applied by the `startSession` above, which is
                // still holding this session's provider; there is no attach left to carry one.
                model: None,
            }, config.prompt_inactivity, instruction)
            .await?;
        // Only an attempt that actually entered a model send contributes a handoff observation.
        handoff_started = handoff_meta.is_some();

        // Publish the binding only after the actor accepts the owning prompt. A workflow chat
        // load can now only arrive while that prompt is active, where it joins as a follower
        // instead of unloading the new provider session and racing the prompt with session_busy.
        let now = clock.now_timestamp_millis();
        match repository.bind_node_run_session(node_run_id, &session_id, now)? {
            BindWorkflowNodeSessionResult::Bound => {
                agent_runtime.publish_workflow_node_session(&session_id)?;
            }
            BindWorkflowNodeSessionResult::NotRunning
            | BindWorkflowNodeSessionResult::NotFound => {
                return Err(NodeExecutionError::SessionBindingRejected);
            }
        }

        // Consume the owning prompt stream while `load_session` followers receive the same live
        // turn. In E2E, an armed node may ask the executor to abandon this real stream; that path
        // runs `cancel_and_wait` and then lets the ordinary `recv` return `None`.
        #[cfg(feature = "test-support")]
        let owner_drop = owner_stream_drop.claim(&node.id, session_id.as_ref());
        let mut accumulator = AssistantOutputAccumulator::default();
        let mut stop_reason = None;
        let mut stream_error: Option<NodeExecutionError> = None;
        loop {
            match next_prompt_event(
                &mut stream,
                #[cfg(feature = "test-support")]
                owner_drop.as_ref(),
            )
            .await
            {
                Ok(Some(Ok(PromptSessionEvent::SessionUpdate { update, .. }))) => {
                    accumulator.consume(&update);
                }
                Ok(Some(Ok(PromptSessionEvent::PermissionRequest(_)))) => {}
                // The re-sent prompt answers the node afresh; text the stalled attempt got out
                // before Ora gave up on it is not part of the deliverable.
                Ok(Some(Ok(PromptSessionEvent::Retrying { .. }))) => {
                    accumulator = AssistantOutputAccumulator::default();
                }
                Ok(Some(Ok(PromptSessionEvent::Completed {
                    stop_reason: reason,
                    ..
                }))) => {
                    stop_reason = Some(reason);
                    break;
                }
                Ok(Some(Err(error))) => {
                    stream_error = Some(error.into());
                    break;
                }
                Ok(None) => break,
                Err(error) => {
                    stream_error = Some(error);
                    break;
                }
            }
        }
        // Seal immediately after the terminal event, before stopping the provider or diffing files.
        let verdict = verdict_attempt.and_then(TaskVerdictAttempt::seal);
        let handoff_submission = handoff_attempt.as_ref().and_then(HandoffAttempt::seal);
        let handoff_record = if handoff_started {
            handoff_meta.as_ref().map(|meta| {
                if meta.supported {
                    handoff_submission
                        .as_ref()
                        .map(|submission| {
                            submission.to_record(&meta.agent_cli, meta.attempt, &meta.attempt_id)
                        })
                        .unwrap_or_else(|| {
                            HandoffRecord::missing(&meta.agent_cli, meta.attempt, &meta.attempt_id)
                        })
                } else {
                    HandoffRecord::unsupported(&meta.agent_cli, meta.attempt, &meta.attempt_id)
                }
            })
        } else {
            None
        };
        *handoff_out = handoff_record.clone();
        if let Some(error) = stream_error {
            let current = capture_worktree_snapshot(&workspace_root);
            *file_observation_out = Some(compute_file_changes_with_status(
                baseline.as_ref(),
                current.as_ref(),
            ));
            return Err(error);
        }
        let stop_reason = stop_reason.ok_or(NodeExecutionError::SessionEndedWithoutStopReason)?;

        // An interactive node's first turn parks the node instead of completing it: the session
        // stays open for follow-up turns and the baseline is persisted for completion-time diffing.
        // A baseline is execution provenance, not a prerequisite, so a missing
        // (oversized/unavailable) baseline or a failed write still parks the node; its completion
        // later reports no file changes rather than failing the run.
        if config.interactive {
            let mut baseline_available = false;
            if let Some(baseline) = baseline.as_ref() {
                match persist_worktree_baseline(baselines_root, node_run_id, baseline) {
                    Ok(()) => baseline_available = true,
                    Err(error) => {
                        ora_warn!(node_run_id = %node_run_id, error = %error, "failed to persist worktree baseline; the node still parks and its completion reports no file changes")
                    }
                }
            }
            // The snapshot and the guarded status flip commit together so a `Pending` row always
            // has the completion facts the read projection parses.
            park_first_interactive_turn(
                transitions.clone(),
                FirstTurnPark {
                    sessions_root: sessions_root.to_path_buf(),
                    run_id: context.run.id.clone(),
                    node_run_id: node_run_id.clone(),
                    session_id: session_id.clone(),
                    output_contract: config.output_contract.clone(),
                    completion: config.completion.clone(),
                    completion_signal: config.completion_signal,
                    agent_signals: agent_signals.clone(),
                    attempt_id: completion_attempt.clone(),
                    auto_accept: config.auto_accept_agent_completion,
                    baseline_available,
                    handoff: handoff_record.clone(),
                    // A first turn the user stopped must still park as awaiting them, so the cause
                    // travels with the park instead of being read back from the stop reason.
                    stop_cause: StopCause::of_prompt_end(stream.end_cause()),
                },
            )
            .await?;
            return Ok(AgentNodeOutcome::AwaitingInput);
        }

        // Stop the node's session; the Ora record stays queryable.
        agent_runtime
            .stop_session(StopSessionRequest {
                session_id: session_id.to_string(),
            })
            .await?;

        // Record the worktree delta since this node started: the baseline was captured before the
        // prompt, so only this node's own changes are reported, not earlier nodes' work.
        let current = capture_worktree_snapshot(&workspace_root);
        let (file_changes, file_changes_status) =
            compute_file_changes_with_status(baseline.as_ref(), current.as_ref());
        *file_observation_out = Some((file_changes.clone(), file_changes_status));

        // Parse the optional structured value only after the final response is settled. The raw
        // response remains available to both successful completion and schema-failure reporting.
        let output = accumulator.into_output();
        let parsed = apply_output_contract(config.output_contract.as_ref(), output.clone(), &node.id);
        let mut payload_patch = None;
        if let Some(criteria) = &config.failure_block_criteria
            && let Some(reason) = payload::completion_stop_reason(stop_reason)
        {
            let verdict = payload::task_verdict_snapshot(criteria, verdict.as_ref(), clock.now_timestamp_millis());
            if verdict["status"] != "passed" {
                let structured_output = parsed.as_ref().ok().and_then(|(_, value)| value.as_ref());
                let mut patch = serde_json::json!({
                    "taskVerdict": verdict,
                    "file_changes_status": file_changes_status,
                    "blockedOutcome": {
                        "output": output,
                        "structuredOutput": structured_output,
                        "outputContractSatisfied": parsed.is_ok(),
                        "outputContractError": parsed.as_ref().err().map(ToString::to_string),
                        "stopReason": reason,
                        "fileChanges": file_changes,
                    },
                });
                if let Some(record) = &handoff_record {
                    patch["handoff"] = serde_json::to_value(record).unwrap_or(serde_json::Value::Null);
                }
                let transitions = transitions.clone();
                let run_id = context.run.id.clone();
                let node_run_id = node_run_id.clone();
                tokio::task::spawn_blocking(move || {
                    transitions.park_node_run(
                        &run_id,
                        &node_run_id,
                        &patch,
                        super::attention::ParkAttention::Publish,
                    )
                })
                .await
                .map_err(|source| RepositoryError::from_message(format!("task verdict park did not complete: {source}")))??;
                return Ok(AgentNodeOutcome::AwaitingInput);
            }
            payload_patch = Some(serde_json::json!({ "taskVerdict": verdict }));
        }

        let mut patch = payload_patch.take().unwrap_or_else(|| serde_json::json!({}));
        if let serde_json::Value::Object(map) = &mut patch {
            map.insert(
                "file_changes_status".to_string(),
                serde_json::Value::String(file_changes_status.to_string()),
            );
            if let Some(record) = &handoff_record {
                map.insert(
                    "handoff".to_string(),
                    serde_json::to_value(record).unwrap_or(serde_json::Value::Null),
                );
            }
        }
        payload_patch = Some(patch);
        let (output, structured_output) = parsed?;
        Ok(AgentNodeOutcome::Completed {
            output,
            structured_output,
            stop_reason,
            file_changes,
            payload_patch,
            handoff: handoff_record,
        })
    }
    .await;

    if outcome.is_err()
        && let Err(error) = agent_runtime
            .stop_session(StopSessionRequest {
                session_id: session_id.to_string(),
            })
            .await
    {
        // The original node error remains the actionable failure. Cleanup is best-effort, but the
        // warning keeps a leaked Running session diagnosable instead of silently masking it.
        ora_warn!(session_id = %session_id, error = %error, "failed to stop workflow session after node setup failed");
    }
    if outcome.is_err()
        && let Err(error) = agent_runtime
            .discard_unpublished_workflow_node_session(&session_id)
            .await
    {
        // A failed pre-binding Session must remain hidden in memory if cleanup cannot remove its
        // row. Keeping the original node error preserves the actionable failure for the engine.
        ora_warn!(session_id = %session_id, error = %error, "failed to discard unpublished workflow session after node setup failed");
    }
    // The attempt is over whether it parked, completed, or failed: no token may survive it.
    if let Some(attempt) = attempt_to_revoke.as_deref() {
        agent_signals.revoke_attempt(&format!("{node_run_id}"), attempt);
    }
    outcome
}

/// Waits for the next prompt event, or abandons the real owning stream when the E2E seam asks.
///
/// On a test drop request the executor calls `cancel_and_wait` on the same stream it owns. The
/// following `recv` returns `None`, so the existing missing-`Completed` error path runs naturally.
async fn next_prompt_event(
    stream: &mut ora_agent_runtime::SessionEventStream<PromptSessionEvent>,
    #[cfg(feature = "test-support")] owner_drop: Option<&OwnerStreamDropWaiter>,
) -> Result<Option<Result<PromptSessionEvent, RuntimeError>>, NodeExecutionError> {
    #[cfg(feature = "test-support")]
    if let Some(owner_drop) = owner_drop {
        return tokio::select! {
            event = stream.recv() => Ok(event),
            () = owner_drop.wait_for_drop() => {
                // Abandon the same owning stream the executor is consuming. Its state moves to
                // completed, so the following recv observes EOF without a `Completed` event.
                stream.cancel_and_wait().await?;
                Ok(stream.recv().await)
            }
        };
    }
    Ok(stream.recv().await)
}

/// Reads the agent identity a graph node declares.
///
/// Which agents exist depends on installed plugins, so the graph's value is carried through as
/// written instead of being checked against a fixed set. Whether that agent is installed is
/// answered later by the runtime, which reports an unavailable provider rather than an
/// unsupported one.
pub(super) fn resolve_agent_ref(value: &str) -> Result<ContractAgentRef, NodeExecutionError> {
    if value.trim().is_empty() {
        return Err(NodeExecutionError::MissingAgentRef);
    }
    Ok(value.to_string())
}

/// Resolves the current node's frozen catalog bindings to live formal storage `SKILL.md` paths.
///
/// References of different forms (a catalog ID, `local:<name>`, a bare name) can freeze to the same
/// skill, so delivery is deduplicated by catalog ID and the agent is told about each skill once.
fn resolve_required_skills(
    pool: &RepositoryPool,
    skills_root: &Path,
    payload: &WorkflowRunPayload,
    node_id: &str,
    skills: &[AgentSkill],
) -> Result<Vec<RequiredWorkflowSkill>, NodeExecutionError> {
    let bindings = payload.skill_receipt.bindings_for_node(node_id);
    let skill_repository = SqliteSkillRepository::new(pool.clone());
    let mut required = Vec::new();
    let mut delivered_catalog_ids = HashSet::new();
    for skill in skills.iter().filter(|skill| skill.enabled) {
        let binding = bindings
            .iter()
            .find(|binding| binding.skill_id == skill.skill_id)
            .ok_or_else(|| NodeExecutionError::MissingRequiredSkill {
                node_id: node_id.to_string(),
                skill_id: skill.skill_id.clone(),
            })?;
        let resolved = super::prerequisites::resolve_binding_skill_entry(
            skills_root,
            &skill_repository,
            binding,
        )
        .map_err(|error| match error {
            StartPrerequisitesError::Repository(source) => NodeExecutionError::Repository(source),
            _ => NodeExecutionError::MissingRequiredSkill {
                node_id: node_id.to_string(),
                skill_id: binding.skill_id.clone(),
            },
        })?
        .ok_or_else(|| NodeExecutionError::MissingRequiredSkill {
            node_id: node_id.to_string(),
            skill_id: binding.skill_id.clone(),
        })?;
        if !delivered_catalog_ids.insert(resolved.catalog_skill_id) {
            continue;
        }
        required.push(RequiredWorkflowSkill {
            invocation_name: binding.invocation_name.clone(),
            skill_md_path: resolved.skill_md_path,
        });
    }
    Ok(required)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ora_application::SkillRepository as _;
    use ora_application::StructuredTextExposure;
    use ora_application::{AgentOutputContract, NodeFailureKind};
    use ora_contracts::WorkflowRunLocale;
    use ora_db::{DatabaseBootstrapper, DatabaseLocation, default_migration_catalog};
    use ora_domain::{AuditFields, Namespace, Skill, SkillId};
    use tempfile::TempDir;

    fn test_pool(temp: &TempDir) -> RepositoryPool {
        DatabaseBootstrapper::new(crate::test_clock::TestClock)
            .bootstrap_repository_pool(
                &DatabaseLocation::path(temp.path().join("ora.sqlite3")),
                &default_migration_catalog().expect("migration catalog"),
            )
            .expect("bootstrap pool")
    }
    use pretty_assertions::assert_eq;

    /// Verifies a graph's agent identity is carried through instead of checked against a set.
    ///
    /// Which agents exist depends on installed plugins, so an identity this build has never heard
    /// of must reach the runtime and be reported as unavailable there, not rejected here.
    #[test]
    fn resolve_agent_ref_accepts_any_named_agent() {
        assert_eq!(
            ["ora-space.codex", "acme.my-agent"].map(|value| resolve_agent_ref(value).unwrap()),
            ["ora-space.codex".to_string(), "acme.my-agent".to_string()]
        );
        assert!(matches!(
            resolve_agent_ref("   "),
            Err(NodeExecutionError::MissingAgentRef)
        ));
    }

    /// The executor accepts only the typed locale and receipt persisted by run deployment.
    #[test]
    fn workflow_run_payload_reads_the_execution_metadata_frozen_on_the_run() {
        let expected = WorkflowRunPayload::new(WorkflowRunLocale::EnUs, Default::default());
        let payload = serde_json::to_string(&expected).unwrap();
        assert_eq!(
            parse_workflow_run_payload(Some(&payload)).unwrap(),
            expected
        );
        assert!(matches!(
            parse_workflow_run_payload(None),
            Err(NodeExecutionError::InvalidRunPayload)
        ));
    }

    /// A structured contract with `includeFinalText` returns the raw text and the parsed object.
    #[test]
    fn apply_output_contract_parses_and_keeps_text_when_requested() {
        let contract = AgentOutputContract::Structured {
            schema: serde_json::json!({
                "type": "object",
                "properties": { "approved": { "type": "boolean" } },
                "required": ["approved"]
            }),
            text_exposure: StructuredTextExposure::IncludeFinalText,
        };
        let (output, structured) = apply_output_contract(
            Some(&contract),
            Some(r#"{"approved": true}"#.to_string()),
            "review",
        )
        .unwrap();
        assert_eq!(output, Some(r#"{"approved": true}"#.to_string()));
        assert_eq!(structured, Some(serde_json::json!({ "approved": true })));
    }

    /// A structured-only contract still keeps the node's stable raw `output`.
    #[test]
    fn apply_output_contract_keeps_raw_output_when_structured_only() {
        let contract = AgentOutputContract::Structured {
            schema: serde_json::json!({ "type": "object" }),
            text_exposure: StructuredTextExposure::StructuredOnly,
        };
        let (output, structured) = apply_output_contract(
            Some(&contract),
            Some(r#"{"approved": true}"#.to_string()),
            "review",
        )
        .unwrap();
        assert_eq!(output, Some(r#"{"approved": true}"#.to_string()));
        assert_eq!(structured, Some(serde_json::json!({ "approved": true })));
    }

    /// A structured response that is not a JSON object or violates the schema fails the node.
    #[test]
    fn apply_output_contract_fails_on_invalid_or_nonconforming_json() {
        let contract = AgentOutputContract::Structured {
            schema: serde_json::json!({
                "type": "object",
                "properties": { "approved": { "type": "boolean" } },
                "required": ["approved"]
            }),
            text_exposure: StructuredTextExposure::StructuredOnly,
        };
        let invalid_json =
            apply_output_contract(Some(&contract), Some("no json here".to_string()), "review")
                .unwrap_err();
        let report = invalid_json.into_failure_report();
        assert!(report.message.contains("structured output failed"));
        assert_eq!(report.output, Some("no json here".to_string()));
        assert_eq!(report.kind, NodeFailureKind::StructuredOutput);
        assert!(!report.source_chain.is_empty());
        assert!(matches!(
            apply_output_contract(
                Some(&contract),
                Some(r#"{"approved": "yes"}"#.to_string()),
                "review"
            ),
            Err(NodeExecutionError::StructuredOutput { .. })
        ));
    }

    /// A session that ends without a stop reason has no underlying source error to chain.
    #[test]
    fn into_failure_report_for_session_ended_without_stop_reason_has_empty_chain() {
        let report = NodeExecutionError::SessionEndedWithoutStopReason.into_failure_report();
        assert_eq!(report.kind, NodeFailureKind::SessionEndedWithoutStopReason);
        assert_eq!(report.source_chain, Vec::<String>::new());
        assert_eq!(report.output, None);
    }

    /// A missing structured contract still preserves the node's raw text output.
    #[test]
    fn apply_output_contract_keeps_text_when_absent() {
        assert_eq!(
            apply_output_contract(None, Some("text".into()), "a").unwrap(),
            (Some("text".to_string()), None)
        );
    }

    /// Covers `specs/test-cases/desktop/core/agent/session/skill/workflow-skill-resolution.md`:
    /// node dispatch resolves frozen catalog IDs against live formal storage and fails cleanly
    /// when a catalog entry or its `SKILL.md` disappears before dispatch.
    #[test]
    fn required_skills_resolve_live_storage_paths_by_frozen_catalog_id() {
        let temp = TempDir::new().unwrap();
        let pool = test_pool(&temp);
        let skills_root = temp.path().join("atoms").join("skills");
        let review_dir = skills_root.join("review");
        std::fs::create_dir_all(&review_dir).unwrap();
        let review_skill_md = review_dir.join("SKILL.md");
        std::fs::write(
            &review_skill_md,
            "---\nname: review\ndescription: Reviews changes\n---\nInstructions\n",
        )
        .unwrap();
        SqliteSkillRepository::new(pool.clone())
            .create_skill(
                Skill::new(
                    SkillId::new("catalog-id"),
                    Namespace::local(),
                    "review",
                    "Reviews changes",
                    AuditFields::new(1, 1, /*is_deleted*/ false),
                )
                .unwrap(),
            )
            .unwrap();

        let payload = WorkflowRunPayload::new(
            WorkflowRunLocale::ZhCn,
            ora_application::WorkflowSkillReceipt {
                bindings: vec![ora_application::FrozenSkillBinding {
                    node_id: "review-node".to_string(),
                    skill_id: "catalog-id".to_string(),
                    catalog_skill_id: Some("catalog-id".to_string()),
                    invocation_name: "review".to_string(),
                }],
            },
        );
        let skills = vec![AgentSkill {
            skill_id: "catalog-id".to_string(),
            enabled: true,
        }];

        assert_eq!(
            resolve_required_skills(&pool, &skills_root, &payload, "review-node", &skills).unwrap(),
            vec![RequiredWorkflowSkill {
                invocation_name: "review".to_string(),
                skill_md_path: review_skill_md.clone(),
            }]
        );
        assert!(matches!(
            resolve_required_skills(&pool, &skills_root, &payload, "other-node", &skills),
            Err(NodeExecutionError::MissingRequiredSkill { node_id, skill_id })
                if node_id == "other-node" && skill_id == "catalog-id"
        ));

        // Different reference forms frozen to the same skill are delivered once.
        let aliased = WorkflowRunPayload::new(
            WorkflowRunLocale::ZhCn,
            ora_application::WorkflowSkillReceipt {
                bindings: ["local:review", "catalog-id"]
                    .map(|skill_id| ora_application::FrozenSkillBinding {
                        node_id: "review-node".to_string(),
                        skill_id: skill_id.to_string(),
                        catalog_skill_id: Some("catalog-id".to_string()),
                        invocation_name: "review".to_string(),
                    })
                    .to_vec(),
            },
        );
        assert_eq!(
            resolve_required_skills(
                &pool,
                &skills_root,
                &aliased,
                "review-node",
                &["local:review", "catalog-id"].map(|skill_id| AgentSkill {
                    skill_id: skill_id.to_string(),
                    enabled: true,
                }),
            )
            .unwrap(),
            vec![RequiredWorkflowSkill {
                invocation_name: "review".to_string(),
                skill_md_path: review_skill_md.clone(),
            }]
        );

        // Removing SKILL.md between run start and dispatch fails with MissingRequiredSkill.
        std::fs::remove_file(&review_skill_md).unwrap();
        assert!(matches!(
            resolve_required_skills(&pool, &skills_root, &payload, "review-node", &skills),
            Err(NodeExecutionError::MissingRequiredSkill { node_id, skill_id })
                if node_id == "review-node" && skill_id == "catalog-id"
        ));
    }

    /// Uninstalling a plugin skill frozen on a node must fail dispatch even when a same-named
    /// local skill is installed, both for bare-name bindings (carrying `catalog_skill_id`) and
    /// for legacy receipts storing the exact `plugin:` ID without `catalog_skill_id`.
    #[test]
    fn uninstalled_plugin_skill_never_falls_back_to_same_named_local_skill_at_dispatch() {
        let temp = TempDir::new().unwrap();
        let pool = test_pool(&temp);
        let skills_root = temp.path().join("atoms").join("skills");
        let local_dir = skills_root.join("review");
        std::fs::create_dir_all(&local_dir).unwrap();
        std::fs::write(
            local_dir.join("SKILL.md"),
            "---\nname: review\ndescription: Local review\n---\nLocal instructions\n",
        )
        .unwrap();
        let plugin_dir = temp
            .path()
            .join("plugins/installed/official/review-pack/1.0.0/assets/review");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(
            plugin_dir.join("SKILL.md"),
            "---\nname: review\ndescription: Plugin review\n---\nPlugin instructions\n",
        )
        .unwrap();

        let repo = SqliteSkillRepository::new(pool.clone());
        let plugin_id = ora_domain::PluginId::new("official", "review-pack").unwrap();
        repo.create_skill(
            Skill::new(
                SkillId::new("local-uuid"),
                Namespace::local(),
                "review",
                "Local review",
                AuditFields::new(1, 1, /*is_deleted*/ false),
            )
            .unwrap(),
        )
        .unwrap();
        repo.replace_plugin_skills(
            &plugin_id,
            "1.0.0",
            &[ora_db::PluginSkillProjection {
                name: "review".to_string(),
                description: "Plugin review".to_string(),
                package_root: plugin_dir.clone(),
            }],
            2,
        )
        .unwrap();

        let frozen_plugin_id = "plugin:official/review-pack:review";
        let payload = WorkflowRunPayload::new(
            WorkflowRunLocale::EnUs,
            ora_application::WorkflowSkillReceipt {
                bindings: vec![ora_application::FrozenSkillBinding {
                    node_id: "review-node".to_string(),
                    skill_id: "review".to_string(),
                    catalog_skill_id: Some(frozen_plugin_id.to_string()),
                    invocation_name: "review".to_string(),
                }],
            },
        );
        let bare_skills = vec![AgentSkill {
            skill_id: "review".to_string(),
            enabled: true,
        }];
        assert_eq!(
            resolve_required_skills(&pool, &skills_root, &payload, "review-node", &bare_skills)
                .unwrap(),
            vec![RequiredWorkflowSkill {
                invocation_name: "review".to_string(),
                skill_md_path: plugin_dir.join("SKILL.md"),
            }]
        );

        // A node reached outside the confirmed scope has no frozen binding. Even
        // an available catalog entry with the referenced name cannot authorize dispatch.
        assert!(matches!(
            resolve_required_skills(&pool, &skills_root, &payload, "outside-scope", &bare_skills),
            Err(NodeExecutionError::MissingRequiredSkill { node_id, skill_id })
                if node_id == "outside-scope" && skill_id == "review"
        ));
        // Uninstall plugin while same-named local skill remains active.
        repo.remove_plugin_skills(&plugin_id, 3).unwrap();
        assert!(matches!(
            resolve_required_skills(&pool, &skills_root, &payload, "review-node", &bare_skills),
            Err(NodeExecutionError::MissingRequiredSkill { node_id, skill_id })
                if node_id == "review-node" && skill_id == "review"
        ));

        // Legacy receipt without `catalog_skill_id` holding a `plugin:` ID must also fail closed.
        let legacy_plugin_payload = WorkflowRunPayload::new(
            WorkflowRunLocale::EnUs,
            ora_application::WorkflowSkillReceipt {
                bindings: vec![ora_application::FrozenSkillBinding {
                    node_id: "review-node".to_string(),
                    skill_id: frozen_plugin_id.to_string(),
                    catalog_skill_id: None,
                    invocation_name: "review".to_string(),
                }],
            },
        );
        let plugin_skills = vec![AgentSkill {
            skill_id: frozen_plugin_id.to_string(),
            enabled: true,
        }];
        assert!(matches!(
            resolve_required_skills(
                &pool,
                &skills_root,
                &legacy_plugin_payload,
                "review-node",
                &plugin_skills,
            ),
            Err(NodeExecutionError::MissingRequiredSkill { node_id, skill_id })
                if node_id == "review-node" && skill_id == frozen_plugin_id
        ));

        // Legacy receipt without `catalog_skill_id` holding a bare name still resolves local skill.
        let legacy_bare_payload = WorkflowRunPayload::new(
            WorkflowRunLocale::EnUs,
            ora_application::WorkflowSkillReceipt {
                bindings: vec![ora_application::FrozenSkillBinding {
                    node_id: "review-node".to_string(),
                    skill_id: "review".to_string(),
                    catalog_skill_id: None,
                    invocation_name: "review".to_string(),
                }],
            },
        );
        assert_eq!(
            resolve_required_skills(
                &pool,
                &skills_root,
                &legacy_bare_payload,
                "review-node",
                &bare_skills,
            )
            .unwrap(),
            vec![RequiredWorkflowSkill {
                invocation_name: "review".to_string(),
                skill_md_path: local_dir.join("SKILL.md"),
            }]
        );
    }
}
