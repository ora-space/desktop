use super::checkpoint::{fail_dispatched_node, record_pre_node_checkpoint};
use super::handoff::HandoffAttempt;
use super::interactive::{
    AgentSignalStore, InteractiveVerdictPark, TaskVerdictAttempt, task_verdict_snapshot,
};
use super::last_failure::{previous_failure_for_injection, previous_handoff_for_dispatch};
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
mod agent_node;
#[cfg(test)]
mod inactivity_tests;
mod loop_exit;
pub(crate) use loop_exit::{DriverStopFailure, DriverStopReceipt, LoopExitTasks};
mod output;
mod payload;
mod session;
pub(crate) use agent_node::compose_attempt_instructions;
use agent_node::drive_agent_node;
pub(crate) use agent_node::{AgentNodeOutcome, resolve_agent_ref};
#[cfg(test)]
pub(crate) use agent_node::{capture_agent_baseline, resolve_required_skills};
pub(super) use output::AssistantOutputAccumulator;
pub(crate) use output::apply_output_contract;
use payload::report_outcome;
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
    run_locks: Arc<crate::git_cleanup::KeyedResourceLocks>,
    /// Execution backend for Script nodes; defaults to `LocalProcessBackend`, injectable in tests.
    script_backend: Arc<dyn super::script::ScriptExecutionBackend>,
    loop_exit_tasks: Arc<loop_exit::LoopExitTasks>,
    /// One-shot E2E control for abandoning a node's real owning prompt stream.
    #[cfg(feature = "test-support")]
    owner_stream_drop: Arc<OwnerStreamDropControl>,
}

impl WorkflowRunNodeExecutor {
    /// Shares the real driver registry with the debug stop coordinator.
    pub(crate) fn driver_tasks(&self) -> Arc<LoopExitTasks> {
        self.loop_exit_tasks.clone()
    }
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
        run_locks: Arc<crate::git_cleanup::KeyedResourceLocks>,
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
            run_locks,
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
        if self.admissions.check_update_admission().is_err() {
            // The engine already committed this attempt. A temporary installer must not
            // turn that durable scheduling decision into a business failure.
            let executor = self.clone();
            let node_run_id = node_run_id.clone();
            let node = node.clone();
            let graph = graph.clone();
            let context = context.clone();
            let scope_id = scope_id.clone();
            let variable_pool = variable_pool.clone();
            tokio::spawn(async move {
                loop {
                    if executor.admissions.check_update_admission().is_ok() {
                        let executor = executor.clone();
                        let dispatch_node_id = node_run_id.clone();
                        let node = node.clone();
                        let graph = graph.clone();
                        let context = context.clone();
                        let scope_id = scope_id.clone();
                        let variable_pool = variable_pool.clone();
                        let dispatch = tokio::task::spawn_blocking(move || {
                            let _gate = executor.run_locks.acquire_exclusive(context.run.id.as_ref());
                            let repository = SqliteWorkflowRunEngineRepository::new(executor.pool.clone());
                            match repository.find_node_run_by_id(&dispatch_node_id) {
                                Ok(Some(row)) if row.status == ora_domain::WorkflowNodeStatus::Running => {
                                    executor.dispatch(&dispatch_node_id, &node, &graph, &context, &scope_id, &variable_pool);
                                    true
                                }
                                Ok(_) => true,
                                Err(error) => {
                                    ora_warn!(node_run_id = %dispatch_node_id, error = ?error, "could not recheck deferred workflow node");
                                    false
                                }
                            }
                        }).await;
                        match dispatch {
                            Ok(true) => return,
                            Ok(false) => {}
                            Err(error) => {
                                ora_warn!(node_run_id = %node_run_id, error = %error, "deferred workflow dispatch worker panicked");
                                return;
                            }
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            });
            return;
        }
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
            let mut driver = driver;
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
                &mut driver,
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
                            | ora_application::NodeFailureKind::AgentInterrupted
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

#[cfg(test)]
mod tests {
    use super::payload::parse_workflow_run_payload;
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
