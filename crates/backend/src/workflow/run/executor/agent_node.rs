//! Driving one Agent node session from start through prompt settlement.
//!
//! Separated from executor composition so the dispatch lifecycle and this long session chain stay
//! independently reviewable; it owns prompt assembly, host instruction issuance, streaming and the
//! attempt's handoff/file-change observation.

use super::first_turn_park::{FirstTurnPark, park_first_interactive_turn};
use super::payload::parse_workflow_run_payload;
use super::*;

/// The result of one driven agent node turn.
#[allow(clippy::large_enum_variant)]
pub(crate) enum AgentNodeOutcome {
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
    /// A task verdict was committed independently of the engine's completion callback.
    TaskVerdictSettled,
}

/// Captures the baseline for one Agent node.
///
/// Completion declarations are a gate only for interactive nodes. An automatic node that keeps a
/// stale `completion.files` declaration after `interactive` is turned off must keep the ordinary
/// Git-visible baseline, or declared ignored/large files would appear in its automatic diff even
/// though no completion file check runs.
pub(crate) fn capture_agent_baseline(
    worktree_root: &Path,
    config: &AgentConfig,
) -> Option<WorktreeBaseline> {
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
pub(super) async fn drive_agent_node(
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
    driver: &mut super::loop_exit::DriverGuard,
    #[cfg(feature = "test-support")] owner_stream_drop: &OwnerStreamDropControl,
) -> Result<AgentNodeOutcome, NodeExecutionError> {
    // The graph and configuration checks precede any provider side effect.
    driver.mark_isolated();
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
    if config
        .completion
        .as_ref()
        .is_some_and(|completion| completion.checklist)
    {
        host_capabilities = host_capabilities.union(SessionHostCapabilities::WorkflowChecklist);
    }
    if !config.interactive {
        // Automatic sessions never persist their one-shot host tools; a restored row keeps none.
        host_capabilities = host_capabilities.union(SessionHostCapabilities::RuntimeOnly);
    }
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let attempt = repository.find_node_run_by_id(node_run_id)?;
    let current = attempt
        .as_ref()
        .ok_or(NodeExecutionError::SessionBindingRejected)?;
    if !config.retry.permits_agent_attempt(&repository, current)? {
        return Err(NodeExecutionError::SessionBindingRejected);
    }
    let existing_payload = attempt.as_ref().and_then(|row| row.payload.clone());
    let pinned =
        super::routing::retry_binding(&repository, attempt.as_ref(), scope_id, node, config)?;
    let mut route = super::routing::Route::default();
    let result = super::routing::start_routed_session(
        &mut route,
        agent_runtime,
        config,
        context.run.workspace_id.as_ref(),
        &context.run.id,
        &run_payload,
        pinned.as_ref(),
        host_capabilities,
        driver,
    )
    .await;
    let evidence = route.evidence(config);
    let (session_id, agent_ref, active_model) = match result {
        Ok(session) => session,
        Err(error) => {
            if !matches!(error, NodeExecutionError::SessionBindingRejected) {
                repository.record_executor_route(node_run_id, &evidence)?;
            }
            return Err(error);
        }
    };
    let handoff_enabled = config.handoff;

    // Kept outside the attempt block so a failed or abandoned attempt still revokes its token.
    let mut attempt_to_revoke: Option<String> = None;
    let mut checklist_attempt: Option<ChecklistAttempt> = None;
    let mut handoff_attempt: Option<HandoffAttempt> = None;
    let mut handoff_meta: Option<HandoffAttemptMeta> = None;
    let mut handoff_started = false;
    let outcome: Result<AgentNodeOutcome, NodeExecutionError> = async {
        // Provider readiness and session creation can outlive cancellation, when no session
        // was yet published to the node. Take the ordinary cleanup path before any checkpoint,
        // attempt token or prompt can be created for that retired node.
        if !repository.find_node_run_by_id(node_run_id)?.is_some_and(|row| {
            row.status == ora_domain::WorkflowNodeStatus::Running
        }) {
            return Err(NodeExecutionError::SessionBindingRejected);
        }
        repository.record_executor_route(node_run_id, &evidence)?;
        let active_model = active_model.ok_or_else(|| NodeExecutionError::WorkflowModelNotFound {
            agent_ref: agent_ref.clone(),
            model_id: config.executor.model_id.clone(),
        })?;
        // The agent connection's HTTP MCP support decides whether the handoff tool was delivered.
        // A lookup failure is a node error inside this block so the started session is cleaned up.
        let http_mcp_supported = if config.handoff {
            Some(agent_runtime.connection_http_mcp_supported(agent_ref.as_str())?)
        } else {
            None
        };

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
        let iteration = attempt.as_ref().and_then(|row| row.iteration);
        let previous =
            repository.find_last_failed_attempt(&context.run.id, &node.id, iteration, scope_id)?;
        let previous_failure =
            previous_failure_for_injection(run_payload.inject_last_failure, previous.as_ref());
        let previous_handoff = previous_handoff_for_dispatch(
            config.handoff,
            run_payload.inject_last_failure,
            previous.as_ref(),
        );
        let retry_handoff = previous_handoff
            .as_ref()
            .map(|handoff| render_handoff_retry_injection(handoff, node, run_payload.locale));
        let node_runs = repository.list_node_runs_in_scope(scope_id)?;
        // Objective facts read every attempt that can touch this run's worktree: all scopes of this
        // run plus other runs of the same workspace, so a predecessor running beside a container
        // member or a concurrent run still reports that its window was shared (ADR D4.3).
        let node_run_history =
            repository.list_shared_worktree_attempts(&context.workspace.id, &context.run.id)?;
        // Provenance resolves owners, titles and attempt metadata against the root execution
        // graph; a Loop body receives only its subgraph for scheduling and would otherwise lose
        // shells around loop-carried and outer predecessor variables.
        let provenance_graph =
            ora_application::WorkflowGraph::parse(&context.graph_json).unwrap_or_else(|_| graph.clone());
        let provenance_runs = repository.list_node_runs(&context.run.id)?;

        // Render {{#node.variable.path#}} placeholders with provenance shells around cross-node
        // node output, against the committed variable pool, so unresolvable references fail before
        // the node starts.
        let mut rendered_node = node.clone();
        if let Some(agent_config) = rendered_node.agent_config.as_mut() {
            agent_config.prompt =
                super::super::prompt_provenance::render_prompt_with_provenance(
                &config.prompt,
                variable_pool,
                &provenance_graph,
                &node.id,
                &provenance_runs,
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
        let attempt_number = super::super::handoff::attempt_number_after(previous.as_ref());
        let mut instructions: Vec<ora_agent_runtime::AttemptInstruction> = Vec::new();
        if let Some(turn) = completion_attempt.as_ref() {
            instructions.push(
                agent_signals.prompt_instruction(node_run_id.to_string(), turn.clone()),
            );
        }
        if config
            .completion
            .as_ref()
            .is_some_and(|completion| completion.checklist)
            && let Some(turn) = completion_attempt.as_ref()
        {
            let handle = ChecklistAttempt::begin(
                agent_signals.checklists.clone(),
                node_run_id.as_ref(),
                turn,
                run_payload.locale,
                existing_payload.as_deref(),
            );
            instructions.push(handle.instruction());
            checklist_attempt = Some(handle);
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
                agent_cli: agent_ref.clone(),
                supported,
            });
        }
        let verdict_attempt = if let Some(criteria) = config.failure_block_criteria.as_ref() {
            let attempt = agent_signals.task_verdicts.begin(node_run_id.as_ref(), completion_attempt.as_deref().unwrap_or_else(|| node_run_id.as_ref()), || {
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
        let instruction = compose_attempt_instructions(instructions).or(instruction_block).map(|instruction| {
            if let Some(attempt) = verdict_attempt.as_ref() { attempt.guard_instruction(instruction) } else { instruction }
        });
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

        // Bind the session in the serialized actor's admission callback, after provider/MCP
        // setup but before the actual prompt. The binding transaction and cancel transaction
        // now decide their order: a cancelled row rejects the send, while an admitted session
        // is already visible to cancellation. A chat load cannot overtake the owning actor
        // command because it is still being processed.
        let request = PromptSessionRequest {
                session_id: session_id.to_string(),
                prompt,
                record_prompt: None,
                selected_skills: Vec::new(),
                // The node's executor model was applied by the `startSession` above, which is
                // still holding this session's provider; there is no attach left to carry one.
                model: None,
            };
        let instruction = instruction.map(Arc::new);
        let mut stream = loop {
            let attempt_instruction = instruction.as_ref().map(|instruction| {
                let instruction = instruction.clone();
                Box::new(move || instruction()) as ora_agent_runtime::AttemptInstruction
            });
            let binding_transitions = transitions.clone();
            let binding_run = context.run.id.clone();
            let binding_node = node_run_id.clone();
            let binding_session = session_id.clone();
            let binding_runtime = agent_runtime.clone();
            let binding_clock = *clock;
            let executor = ora_application::AgentExecutor {
                only_agent: None,
                agent_cli: agent_ref.clone(), model_id: active_model.clone(),
            };
            match agent_runtime.prompt_workflow_session_with_admission(
                request.clone(), &context.run.id, config.prompt_inactivity, attempt_instruction, move || {
                    match binding_transitions.bind_agent_session(
                        &binding_run,
                        &binding_node,
                        &binding_session,
                        &executor,
                        binding_clock.now_timestamp_millis(),
                    ).map_err(|source| RuntimeError::internal("failed to bind workflow node session", source))? {
                        BindWorkflowNodeSessionResult::Bound => binding_runtime.publish_workflow_node_session(&binding_session),
                        BindWorkflowNodeSessionResult::NotRunning | BindWorkflowNodeSessionResult::NotFound => Err(RuntimeError::internal(
                            "workflow node stopped before prompt admission", NodeExecutionError::SessionBindingRejected,
                        )),
                    }
                }
            ).await {
                Ok(stream) => break stream,
                Err(error) if crate::worktree_admission::is_installation_busy(error.public_error()) => {
                    if !repository.find_node_run_by_id(node_run_id)?.is_some_and(|row| row.status == ora_domain::WorkflowNodeStatus::Running) {
                        return Err(NodeExecutionError::SessionBindingRejected);
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                Err(error) => return Err(error.into()),
            }
        };
        if pinned.is_none() && route.used_fallback() {
            transitions.model_switched(&context.run.id, &agent_ref, &active_model);
        }
        // Only an attempt that actually entered a model send contributes a handoff observation.
        handoff_started = handoff_meta.is_some();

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
                Ok(Some(Ok(
                    PromptSessionEvent::PermissionRequest(_)
                    | PromptSessionEvent::TurnStarted { .. }
                    | PromptSessionEvent::PromptAccepted { .. },
                ))) => {}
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
        let (verdict, handoff_submission, checklist_declaration) =
            agent_signals.task_verdicts.serialize_host_attempt(|| {
                if let Some(attempt) = completion_attempt.as_deref() {
                    agent_signals.retire_attempt_token(node_run_id.as_ref(), attempt);
                }
                (
                    verdict_attempt.and_then(TaskVerdictAttempt::seal),
                    handoff_attempt.as_ref().and_then(HandoffAttempt::seal),
                    checklist_attempt.as_ref().and_then(ChecklistAttempt::seal),
                )
            });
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
                    verdict: config.failure_block_criteria.as_ref().map(|criteria| InteractiveVerdictPark { criteria: criteria.clone(), verdict, workspace_root: Some(workspace_root.clone()), evaluated_at: clock.now_timestamp_millis() }),
                    baselines_root: baselines_root.to_path_buf(),
                    worktree_root: workspace_root.clone(),
                    existing_payload,
                    checklist: checklist_declaration,
                    // A first turn the user stopped must still park as awaiting them, so the cause
                    // travels with the park instead of being read back from the stop reason.
                    stop_cause: super::super::completion_snapshot::stop_cause_of_prompt_end(
                        stream.end_cause(),
                    ),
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
            let verdict = task_verdict_snapshot(criteria, verdict.as_ref(), clock.now_timestamp_millis());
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
                let parked = tokio::task::spawn_blocking(move || {
                    transitions.park_node_run(
                        &run_id,
                        &node_run_id,
                        &patch,
                        super::super::attention::ParkAttention::Publish,
                    )
                })
                .await
                .map_err(|source| RepositoryError::from_message(format!("task verdict park did not complete: {source}")))??;
                return Ok(if parked.result == ora_application::AdvanceWorkflowRunResult::Advanced {
                    AgentNodeOutcome::TaskVerdictSettled
                } else {
                    AgentNodeOutcome::AwaitingInput
                });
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

    if outcome.is_err() {
        if agent_runtime
            .is_unpublished_workflow_session(&session_id)
            .unwrap_or(false)
        {
            // Report the original node failure without waiting indefinitely for an unprompted
            // provider to acknowledge closure. Keep the same driver alive for cancel/debug/Loop
            // to observe its independent cleanup evidence.
            driver.retain_failed_startup(&context.run.id);
            let runtime = agent_runtime.clone();
            let mut cleanup_driver = driver.clone();
            let session = session_id.clone();
            tokio::spawn(async move {
                cleanup_failed_session(&runtime, &session, &mut cleanup_driver, true).await;
            });
        } else {
            cleanup_failed_session(agent_runtime, &session_id, driver, false).await;
        }
    }
    // The attempt is over whether it parked, completed, or failed: no token may survive it.
    if let Some(attempt) = attempt_to_revoke.as_deref() {
        agent_signals.revoke_attempt(&format!("{node_run_id}"), attempt);
        agent_signals
            .checklists
            .revoke_attempt(node_run_id.as_ref(), attempt);
    }
    outcome
}

pub(super) async fn cleanup_failed_session(
    runtime: &AgentRuntimeManager,
    session_id: &SessionId,
    driver: &mut super::loop_exit::DriverGuard,
    unpublished: bool,
) -> bool {
    let isolated = runtime
        .confirm_unpublished_workflow_session_isolation(session_id)
        .await;
    if let Err(error) = &isolated {
        ora_warn!(%session_id, %error, "unpublished workflow provider isolation was not confirmed");
    }
    let stopped = runtime
        .stop_session(StopSessionRequest {
            session_id: session_id.to_string(),
        })
        .await;
    if let Err(error) = &stopped {
        ora_warn!(%session_id, %error, "failed to stop workflow session after node setup failed");
    }
    if unpublished && isolated.is_ok() {
        // Preserve the original provider proof. A transient failure persisting local retirement
        // must not strand an already isolated workflow behind a permanent recovery fence.
        let mut discarded = runtime.discard_isolated_workflow_session(session_id).await;
        while let Err(error) = &discarded {
            ora_warn!(%session_id, %error, "failed to discard isolated workflow session; retrying local cleanup");
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            discarded = runtime.discard_isolated_workflow_session(session_id).await;
        }
        // Successful discard stops any remaining actor and removes the unpublished row.
        driver.mark_isolated();
        true
    } else {
        let discarded = runtime
            .discard_unpublished_workflow_node_session(session_id)
            .await;
        if let Err(error) = &discarded {
            ora_warn!(%session_id, %error, "failed to discard unpublished workflow session after node setup failed");
        }
        if isolated.is_ok() && stopped.is_ok() && discarded.is_ok() {
            driver.mark_isolated();
            return true;
        }
        false
    }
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
pub(crate) fn resolve_agent_ref(value: &str) -> Result<ContractAgentRef, NodeExecutionError> {
    if value.trim().is_empty() {
        return Err(NodeExecutionError::MissingAgentRef);
    }
    Ok(value.to_string())
}

/// Resolves the current node's frozen catalog bindings to live formal storage `SKILL.md` paths.
///
/// References of different forms (a catalog ID, `local:<name>`, a bare name) can freeze to the same
/// skill, so delivery is deduplicated by catalog ID and the agent is told about each skill once.
pub(crate) fn resolve_required_skills(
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
        let resolved = super::super::prerequisites::resolve_binding_skill_entry(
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
