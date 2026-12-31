use crate::agent::AgentApi;
use crate::agent_runtime::{AgentRuntime, AgentRuntimeSetup, open_agent_runtime};
use crate::app_event::AppEventHub;
use crate::clock::SystemClock;
use crate::error::BackendError;
use crate::native_session::NativeSessions;
use crate::plugin::{PluginApi, Plugins};
use crate::project::ProjectApi;
use crate::remote_agent::RemoteAgents;
use crate::remote_connection::{RemoteConnectionSetup, RemoteConnections};
use crate::remote_project::RemoteProjects;
use crate::scheduled_task::{ScheduledTaskApi, ScheduledTaskSetup};
use crate::server_skills::ServerSkills;
use crate::session::{Sessions, SessionsSetup};
use crate::settings::Settings;
use crate::skill::SkillApi;
use crate::skill_reconciliation::{
    SkillStorageReconciliationOutcome, SkillStorageRecovery, reconcile_skill_storage,
};
use crate::skill_revision::SkillRevision;
use crate::task::{TaskApi, TaskSetup};
use crate::workflow::WorkflowApi;
use crate::workflow::run::{WorkflowRunSetup, WorkflowRuns};
use crate::workflow::run::{
    build_workflow_run_engine, prune_orphaned_baselines, run_workflow_run_boot_sweep,
};
use crate::workspace::{AgentDirectories, WorkspaceApi};
use ora_application::ApplicationError;
use ora_db::{
    BootstrappedDatabase, DatabaseBootstrapper, DatabaseLocation, DatabaseOrigin,
    SqliteSessionRepository, default_migration_catalog,
};
use ora_scheduler::Scheduler;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use thiserror::Error;

/// Names the persistent paths required to construct the shared backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendPaths {
    /// Tauri application data root containing SQLite, sessions, and formal Skills.
    pub app_data_directory: PathBuf,
    /// Ora home root (`~/.ora`) containing plugins and worktrees.
    pub home_directory: PathBuf,
    /// Bundled Deno executable used for plugin activation.
    pub deno_path: PathBuf,
    /// Directory against which persisted relative local Workspace locations are resolved.
    ///
    /// Relative locations are stored against the directory from which `ORA_DATA_DIR`
    /// was created. Live process cwd is not used: Desktop `tauri dev` starts in
    /// `src-tauri`, which is not that directory.
    pub relative_path_base: PathBuf,
    /// IANA timezone used by backend-owned cron and delayed work.
    pub timezone: chrono_tz::Tz,
}

/// Reports failures that prevent the shared backend from opening persistent state.
#[derive(Debug, Error)]
pub enum BackendBootstrapError {
    #[error("failed to create backend directory {path:?}")]
    DirectoryCreate {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to bootstrap backend database")]
    Database(#[source] ora_db::DatabaseError),
    #[error("persisted worktree root is invalid: {path:?}")]
    InvalidWorktreeRoot { path: PathBuf },
    #[error("failed to load persisted user configuration")]
    UserConfig(#[source] BackendError),
    #[error("failed to initialize plugin lifecycle")]
    PluginLifecycle(#[source] ora_plugin_lifecycle::PluginLifecycleError),
    #[error("failed to initialize plugin management")]
    Plugin(#[source] BackendError),
    #[error("failed to synchronize installed plugin Skills")]
    PluginSkillCatalog(#[source] BackendError),
    #[error("failed to reconcile skill storage")]
    SkillStorage(#[source] ApplicationError),
    #[error("failed to initialize the host completion MCP server")]
    CompletionServer(#[source] std::io::Error),
    #[error("failed to initialize agent runtime")]
    AgentRuntime(#[source] BackendError),
    #[error("failed to reconcile skill storage")]
    SkillStorageReconciliation(
        #[source] crate::skill_reconciliation::SkillStorageReconciliationError,
    ),
}

/// Owns the concrete persisted use-case composition used by the Desktop adapter.
#[derive(Clone)]
pub struct Backend {
    project: Arc<ProjectApi>,
    scheduled_task: Arc<ScheduledTaskApi>,
    task: Arc<TaskApi>,
    workspace: WorkspaceApi,
    settings: Arc<Settings>,
    session: Arc<Sessions>,
    native_sessions: NativeSessions,
    agent_runtime: AgentRuntime,
    plugin: Plugins,
    skill: Arc<SkillApi>,
    agent: Arc<AgentApi>,
    workflow: Arc<WorkflowApi>,
    workflow_run: Arc<WorkflowRuns>,
    app_events: Arc<AppEventHub>,
    database_origin: DatabaseOrigin,
    update_admission: crate::worktree_admission::WorktreeAdmission,
    update_metadata_pool: ora_db::RepositoryPool,
    remote_agents: RemoteAgents,
    /// Keeps the loopback completion MCP server alive for this backend composition.
    _completion_server: Arc<crate::workflow::run::interactive::CompletionMcpServer>,
}

impl Backend {
    /// Opens persistent storage and composes domain interfaces with shared runtime ownership.
    ///
    /// Agent providers come from installed plugins discovered under `paths.home_directory`, which
    /// also owns their processes and default worktrees.
    pub fn open(paths: BackendPaths) -> Result<Self, BackendBootstrapError> {
        Self::open_with_prompt_inactivity_windows(paths, /*prompt_inactivity_windows*/ None)
    }

    /// Opens one E2E Backend whose prompt inactivity schedule is compressed for this instance.
    ///
    /// The shared runtime still owns retries, cancellation, and attribution; only the window
    /// lengths change so a test can observe the production schedule without waiting 45-120
    /// seconds. Production callers use [`Backend::open`] and keep the fixed windows.
    #[cfg(feature = "test-support")]
    pub fn open_with_test_prompt_inactivity_windows(
        paths: BackendPaths,
        prompt_inactivity_windows: &'static [std::time::Duration],
    ) -> Result<Self, BackendBootstrapError> {
        Self::open_with_prompt_inactivity_windows(paths, Some(prompt_inactivity_windows))
    }

    /// Opens the saved SSH connections with what the host provides for them. Contacts no server.
    pub fn open_remote_connections(&self, setup: RemoteConnectionSetup) -> RemoteConnections {
        let connections = RemoteConnections::open(
            self.update_metadata_pool.clone(),
            self.app_events.publisher(),
            setup,
        );
        self.remote_agents.attach(connections.clone());
        connections
    }

    /// Provides what agents have done on servers, and lets them go on. Somebody has to run
    /// [`RemoteAgents::watch`], or results that come after a turn are never passed on.
    pub fn remote_agents(&self) -> RemoteAgents {
        self.remote_agents.clone()
    }

    /// Provides creating, browsing and reading projects on servers over the given connections.
    pub fn remote_projects(&self, connections: RemoteConnections) -> RemoteProjects {
        RemoteProjects::new(self.projects(), self.workspaces(), connections)
    }

    /// Runs the production composition with an optional instance-local inactivity schedule.
    fn open_with_prompt_inactivity_windows(
        paths: BackendPaths,
        prompt_inactivity_windows: Option<&'static [std::time::Duration]>,
    ) -> Result<Self, BackendBootstrapError> {
        let database_path = paths.app_data_directory.join("ora.sqlite3");
        let skills_root = paths.app_data_directory.join("atoms").join("skills");
        let sessions_root = paths.app_data_directory.join("sessions");
        let scheduled_artifacts_root = paths.app_data_directory.join("scheduled-artifacts");
        let default_worktree_root = paths.home_directory.join("worktrees");
        ensure_directory(&paths.app_data_directory)?;
        ensure_directory(&scheduled_artifacts_root)?;
        ora_db::backup_database_before_0025(&database_path)
            .map_err(BackendBootstrapError::Database)?;
        ora_db::cleanup_legacy_managed_skills(&database_path);
        let catalog = default_migration_catalog().map_err(BackendBootstrapError::Database)?;
        let BootstrappedDatabase {
            pool,
            origin: database_origin,
        } = DatabaseBootstrapper::system()
            .bootstrap_database(&DatabaseLocation::path(&database_path), &catalog)
            .map_err(BackendBootstrapError::Database)?;
        // Reclaim interrupted branch-snapshot files before any session actor can read history.
        crate::session_history::cleanup_uncommitted_session_history(&pool, &sessions_root);
        let settings = Arc::new(Settings::new(pool.clone()));
        let stored_worktree_root = settings
            .worktree_root()
            .map_err(BackendBootstrapError::UserConfig)?;
        let configured_worktree_root = match stored_worktree_root {
            Some(root) => {
                if !root.is_absolute() || !root.is_dir() {
                    return Err(BackendBootstrapError::InvalidWorktreeRoot { path: root });
                }
                root
            }
            None => {
                ensure_directory(&default_worktree_root)?;
                default_worktree_root
            }
        };
        let storage_recovery = match reconcile_skill_storage(&pool, &skills_root)
            .map_err(BackendBootstrapError::SkillStorageReconciliation)?
        {
            SkillStorageReconciliationOutcome::Reconciled => SkillStorageRecovery::reconciled(),
            SkillStorageReconciliationOutcome::RootUnreachable => {
                SkillStorageRecovery::deferred(pool.clone(), skills_root.clone())
            }
        };
        crate::skill_reconciliation::cleanup_import_temp_sessions()
            .map_err(BackendBootstrapError::SkillStorageReconciliation)?;
        let clock = SystemClock;
        let app_events = Arc::new(AppEventHub::new());
        let skill_revision = SkillRevision::default();
        let plugin = Arc::new(
            PluginApi::open(
                pool.clone(),
                paths.home_directory.clone(),
                paths.deno_path,
                clock,
                app_events.publisher(),
                settings.clone(),
                skill_revision.clone(),
            )
            .map_err(BackendBootstrapError::Plugin)?,
        );
        plugin
            .sync_installed_skills()
            .map_err(BackendBootstrapError::PluginSkillCatalog)?;
        let scheduler = Scheduler::new(paths.timezone);
        let worktree_root = Arc::new(RwLock::new(configured_worktree_root));
        // Side files holding the worktree baseline an interactive node diffs at completion.
        let baselines_root = sessions_root.join("node-baselines");
        let relative_path_base = paths.relative_path_base;
        // Agents need an absolute working directory even when the data directory is configured
        // relatively, as development runs do.
        let agent_directories = AgentDirectories::new(
            relative_path_base
                .join(&paths.app_data_directory)
                .join("remote-agent-directories"),
        );
        let agent_signals = Arc::new(
            crate::workflow::run::interactive::AgentSignalStore::with_handoff_root(
                crate::workflow::run::handoffs_root(&sessions_root),
            ),
        );
        let completion_server = Arc::new(
            crate::workflow::run::interactive::CompletionMcpServer::start(agent_signals.clone())
                .map_err(BackendBootstrapError::CompletionServer)?,
        );
        let host_mcp_servers = vec![agent_client_protocol_schema::v1::McpServer::Http(
            agent_client_protocol_schema::v1::McpServerHttp::new(
                "ora-workflow-completion".to_string(),
                completion_server.endpoint(),
            ),
        )];
        let runtime_handle = crate::agent_runtime::LateRuntimeHandle::default();
        let remote_agents = RemoteAgents::new(
            pool.clone(),
            ServerSkills::new(pool.clone(), &skills_root),
            app_events.publisher(),
            runtime_handle.clone(),
        );
        // Compose one physical coordinator for every execution and mutation entry point.
        let git_cleanup_worker =
            crate::git_cleanup::GitCleanupWorker::new(pool.clone(), worktree_root.clone(), clock)
                .with_previous_generations(paths.app_data_directory.clone());
        let admission = git_cleanup_worker.handle().admission().clone();
        let agent_runtime = Arc::new(
            open_agent_runtime(AgentRuntimeSetup {
                admission: admission.clone(),
                plugin_host: plugin.clone(),
                pool: pool.clone(),
                home_directory: paths.home_directory.clone(),
                skills_root: skills_root.clone(),
                skill_revision: skill_revision.clone(),
                relative_path_base: relative_path_base.clone(),
                agent_directories: agent_directories.clone(),
                remote_agents: remote_agents.clone(),
                sessions_root: sessions_root.clone(),
                scheduler: scheduler.clone(),
                app_events: app_events.publisher(),
                runtime_handle: runtime_handle.clone(),
                host_mcp_servers,
                task_verdict_server: Some(agent_client_protocol_schema::v1::McpServer::Http(
                    agent_client_protocol_schema::v1::McpServerHttp::new(
                        "ora-workflow-task-verdict",
                        completion_server.verdict_endpoint(),
                    ),
                )),
                handoff_server: Some(agent_client_protocol_schema::v1::McpServer::Http(
                    agent_client_protocol_schema::v1::McpServerHttp::new(
                        "ora-workflow-handoff",
                        completion_server.handoff_endpoint(),
                    ),
                )),
                checklist_server: Some(agent_client_protocol_schema::v1::McpServer::Http(
                    agent_client_protocol_schema::v1::McpServerHttp::new(
                        "ora-workflow-checklist",
                        completion_server.checklist_endpoint(),
                    ),
                )),
            })
            .map_err(BackendBootstrapError::AgentRuntime)?,
        );
        runtime_handle.attach(&agent_runtime);
        #[cfg(feature = "test-support")]
        if let Some(prompt_inactivity_windows) = prompt_inactivity_windows {
            agent_runtime.set_test_prompt_inactivity_windows(prompt_inactivity_windows);
        }
        #[cfg(not(feature = "test-support"))]
        let _ = prompt_inactivity_windows;
        skill_revision.announce_with({
            // The runtime reads the catalog that announces, so holding it here would keep both.
            let runtime = Arc::downgrade(&agent_runtime);
            move || {
                if let Some(runtime) = runtime.upgrade() {
                    runtime.invalidate_discovered_commands();
                }
            }
        });
        plugin.set_mcp_wakeup({
            let runtime = agent_runtime.clone();
            Arc::new(move || runtime.notify_mcp_desired_changed())
        });
        let run_admissions = Arc::new(crate::workflow::run::RunAdmissions::new(admission.clone()));
        let restored_admissions = run_admissions
            .restore_running(&pool, &agent_runtime)
            .unwrap_or_default();
        // Build the run engine before the crash sweep so recovery can resume stalled runs.
        let workflow_run_assembly = build_workflow_run_engine(
            agent_runtime.clone(),
            pool.clone(),
            skills_root.clone(),
            sessions_root.clone(),
            baselines_root.clone(),
            clock,
            app_events.publisher(),
            agent_signals.clone(),
            run_admissions.clone(),
        );
        let workflow_run_engine = workflow_run_assembly.control;
        let run_locks = workflow_run_assembly.run_locks;
        let workflow_engine = workflow_run_assembly.engine;
        let workflow_transitions = workflow_run_assembly.transitions;
        let script_attempts = workflow_run_assembly.script_attempts;
        let driver_tasks = workflow_run_assembly.driver_tasks;
        #[cfg(feature = "test-support")]
        let owner_stream_drop = workflow_run_assembly.owner_stream_drop;

        // Crash recovery: fail orphaned node runs, then reconcile stalled Running runs left by a
        // previous process before serving new commands (best-effort; a failure must not block
        // startup).
        run_workflow_run_boot_sweep(&pool, &workflow_engine, &run_locks, clock);
        for run_id in restored_admissions {
            run_admissions.release_if_inactive(&pool, &run_id);
        }
        // Reclaim orphaned worktree-baseline side files left by a previous process.
        prune_orphaned_baselines(&pool, &baselines_root);
        crate::workflow::run::prune_orphaned_handoff_files(&pool, &sessions_root);

        // Durable Git cleanup: the worker's first pass replays every cleanup job
        // and expired provisioning lease a previous process left behind.
        let repository_gates = git_cleanup_worker.repository_gates();
        let git_cleanup = git_cleanup_worker.spawn();

        let workflow_run = Arc::new(WorkflowRuns::new(WorkflowRunSetup {
            pool: pool.clone(),
            skills_root: skills_root.clone(),
            sessions_root: sessions_root.clone(),
            baselines_root,
            agent_runtime: agent_runtime.clone(),
            engine: workflow_run_engine,
            raw_engine: workflow_engine,
            run_locks,
            transitions: workflow_transitions,
            plugin_api: plugin.clone(),
            clock,
            #[cfg(feature = "test-support")]
            owner_stream_drop,
            agent_signals,
            script_attempts,
            driver_tasks,
            run_admissions,
        }));

        let managed = crate::managed_chat::ManagedDirectories {
            root: paths.home_directory.join("chats"),
            admission: admission.clone(),
            base: relative_path_base.clone(),
        };
        let session = Arc::new(Sessions::new(SessionsSetup {
            pool: pool.clone(),
            skills_root: skills_root.clone(),
            sessions_root: sessions_root.clone(),
            agent_runtime: agent_runtime.clone(),
            remote_agents: remote_agents.clone(),
            workflow_turns: workflow_run.session_turns(),
            managed,
            app_events: app_events.publisher(),
        }));

        // Native-session ownership reads the same session rows and binding histories the
        // session domain owns; the handle stays read-only over both.
        let native_sessions = NativeSessions::new(
            SqliteSessionRepository::new(pool.clone()),
            sessions_root.clone(),
        );

        let task = Arc::new(TaskApi::new(TaskSetup {
            pool: pool.clone(),
            worktree_root: worktree_root.clone(),
            relative_path_base: relative_path_base.clone(),
            sessions_root: sessions_root.clone(),
            repository_gates,
            clock,
            git_cleanup: git_cleanup.clone(),
        }));
        let scheduled_task = Arc::new(ScheduledTaskApi::new(ScheduledTaskSetup {
            pool: pool.clone(),
            agent_runtime: AgentRuntime::new(agent_runtime.clone()),
            scheduler,
            tasks_api: task.clone(),
            sessions: session.clone(),
            clock,
            events: app_events.publisher(),
            artifacts_root: scheduled_artifacts_root,
        }));

        Ok(Self {
            scheduled_task,
            project: Arc::new(ProjectApi::new(
                pool.clone(),
                sessions_root,
                relative_path_base.clone(),
                agent_directories,
                clock,
                git_cleanup.clone(),
                remote_agents.clone(),
            )),
            task,
            workspace: WorkspaceApi::new(
                paths.home_directory.join("chats"),
                pool.clone(),
                git_cleanup,
                relative_path_base,
                worktree_root,
                settings.clone(),
            ),
            settings,
            session,
            native_sessions,
            plugin: Plugins::new(
                plugin,
                agent_runtime.clone(),
                Arc::new(crate::workflow::workflow_import(pool.clone(), clock)),
                Arc::new(crate::workflow::marketplace_workflow_import(
                    pool.clone(),
                    clock,
                )),
            ),
            agent_runtime: AgentRuntime::new(agent_runtime),
            skill: Arc::new(SkillApi::new(
                pool.clone(),
                skills_root.clone(),
                skill_revision,
                clock,
                storage_recovery,
            )),
            agent: Arc::new(AgentApi::new(pool.clone(), clock)),
            workflow: Arc::new(
                WorkflowApi::with_skills_root(pool.clone(), skills_root, clock)
                    .with_cancel_fences(workflow_run.cancel_fences()),
            ),
            workflow_run,
            app_events,
            database_origin,
            update_admission: admission,
            update_metadata_pool: pool,
            remote_agents,
            _completion_server: completion_server,
        })
    }

    /// Shares run use cases, including scheduling serialization and terminal session cleanup.
    pub fn workflow_runs(&self) -> Arc<WorkflowRuns> {
        self.workflow_run.clone()
    }

    /// Reads the application-wide impact without retaining an execution reservation.
    pub fn update_impact(&self) -> crate::UpdateImpact {
        let mut impact = self.update_admission.update_impact();
        if let crate::UpdateImpact::Known { work } = &mut impact {
            crate::worktree_admission::describe_update_work(&self.update_metadata_pool, work);
        }
        impact
    }

    /// Atomically validates the previously displayed work and prevents new execution starts.
    pub fn try_install_update(
        &self,
        impact: &crate::UpdateImpact,
    ) -> Option<crate::UpdateInstallAdmission> {
        self.update_admission.try_install_update(impact)
    }

    /// Returns the settings interface without exposing storage or runtime internals.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Shares configurable-agent use cases without exposing repositories or runtime control.
    pub fn agents(&self) -> Arc<AgentApi> {
        self.agent.clone()
    }

    /// Shares Skill catalog and import use cases.
    pub fn skills(&self) -> Arc<SkillApi> {
        self.skill.clone()
    }

    /// Shares definition/draft/version use cases independently of workflow-run execution.
    pub fn workflows(&self) -> Arc<WorkflowApi> {
        self.workflow.clone()
    }

    /// Shares complete project use cases, including aggregate deletion and cleanup notification.
    pub fn projects(&self) -> Arc<ProjectApi> {
        self.project.clone()
    }

    /// Shares local Scheduled Task definition use cases without exposing scheduler internals.
    pub fn scheduled_tasks(&self) -> Arc<ScheduledTaskApi> {
        self.scheduled_task.clone()
    }

    /// Shares task use cases without exposing Git provisioning gates or deletion transactions.
    pub fn tasks(&self) -> Arc<TaskApi> {
        self.task.clone()
    }

    /// Shares workspace lookup, path configuration, and Git review with the existing use leases.
    pub fn workspaces(&self) -> WorkspaceApi {
        self.workspace.clone()
    }

    /// Shares plugin use cases together with the runtime reconciliation each mutation requires.
    pub fn plugins(&self) -> Plugins {
        self.plugin.clone()
    }

    /// Shares session use cases without exposing actor or workflow synchronization internals.
    pub fn sessions(&self) -> Arc<Sessions> {
        self.session.clone()
    }

    /// Shares read-only views of agent-native sessions, including Ora-ownership identification
    /// backed by the shared session repository and binding histories.
    pub fn native_sessions(&self) -> NativeSessions {
        self.native_sessions.clone()
    }

    /// Shares the application invalidation source without giving consumers its publisher.
    pub fn app_events(&self) -> Arc<AppEventHub> {
        self.app_events.clone()
    }

    /// Reports whether this process created the database, which is true only on a fresh installation.
    pub fn database_origin(&self) -> DatabaseOrigin {
        self.database_origin
    }

    /// Shares readiness and model discovery without exposing supervisor or actor internals.
    pub fn agent_runtime(&self) -> AgentRuntime {
        self.agent_runtime.clone()
    }
}

/// Creates one required runtime directory and preserves its exact failing path.
fn ensure_directory(path: &Path) -> Result<(), BackendBootstrapError> {
    fs::create_dir_all(path).map_err(|source| BackendBootstrapError::DirectoryCreate {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::Backend;
    use crate::error::ErrorClassification;
    use crate::test_backend::backend_paths;
    use ora_contracts::{
        CreateAgentRequest, CreateProjectRequest, CreateSkillRequest, DeleteAgentRequest,
        DeleteProjectRequest, DeleteSkillRequest, GetProjectRequest, ListAgentsRequest,
        ListProjectsRequest, ListSkillsRequest, UpdateAgentRequest, UpdateProjectRequest,
        UpdateSkillRequest,
    };
    use ora_db::DatabaseOrigin;
    use pretty_assertions::assert_eq;
    use std::fs;
    use tempfile::TempDir;

    /// Verifies that only the composition that created the data root reports a fresh installation.
    #[test]
    fn reports_whether_this_process_created_the_database() {
        ora_logging::with_trace_logging(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(async {
                    let temporary = TempDir::new().expect("create temporary backend directory");
                    let origins = [(), ()].map(|()| {
                        Backend::open(backend_paths(temporary.path(), temporary.path()))
                            .expect("open backend")
                            .database_origin()
                    });
                    assert_eq!(origins, [DatabaseOrigin::Created, DatabaseOrigin::Existing]);
                });
        });
    }

    /// The runtime discovers with the revision the code that changes the Skills advances.
    #[test]
    fn discovery_counts_the_skill_changes_the_settings_commit() {
        ora_logging::with_trace_logging(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(async {
                    let temporary = TempDir::new().expect("create temporary backend directory");
                    let backend = Backend::open(backend_paths(temporary.path(), temporary.path()))
                        .expect("open backend");
                    let before = backend.agent_runtime().skill_revision();

                    backend
                        .skills()
                        .create(CreateSkillRequest {
                            name: "review".to_string(),
                            description: "Review changes".to_string(),
                            content: None,
                        })
                        .expect("create skill");

                    assert_ne!(backend.agent_runtime().skill_revision(), before);
                });
        });
    }

    /// Verifies the shared composition owns storage bootstrap and complete non-Git CRUD flows.
    #[test]
    fn opens_storage_and_serves_shared_crud_apis() {
        ora_logging::with_trace_logging(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(async {
                    let temporary = TempDir::new().expect("create temporary backend directory");
                    let database_path = temporary.path().join("data").join("ora.sqlite3");
                    let worktree_root = temporary.path().join("worktrees");
                    let backend = Backend::open(backend_paths(
                        database_path.parent().expect("database has parent"),
                        temporary.path(),
                    ))
                    .expect("open shared backend");

                    assert!(database_path.is_file());
                    assert!(worktree_root.is_dir());

                    let repository = temporary.path().join("repository");
                    fs::create_dir(&repository).expect("create project checkout");
                    let project = backend
                        .projects()
                        .create(CreateProjectRequest {
                            name: "Ora".to_string(),
                            main_workspace_path: repository.to_string_lossy().into_owned(),
                        })
                        .expect("create project")
                        .project;
                    let updated_project = backend
                        .projects()
                        .update(UpdateProjectRequest {
                            project_id: project.id.clone(),
                            name: "Ora Desktop".to_string(),
                        })
                        .expect("update project")
                        .project;
                    assert_eq!(updated_project.name, "Ora Desktop");
                    assert_eq!(
                        backend
                            .projects()
                            .list(ListProjectsRequest {})
                            .expect("list projects")
                            .projects,
                        vec![updated_project.clone()]
                    );

                    let skill = backend
                        .skills()
                        .create(CreateSkillRequest {
                            name: "review".to_string(),
                            description: "Review changes".to_string(),
                            content: None,
                        })
                        .expect("create skill")
                        .skill;
                    let skill = backend
                        .skills()
                        .update(UpdateSkillRequest {
                            skill_id: skill.id,
                            name: "review-code".to_string(),
                            description: "Review implementation changes".to_string(),
                            content: None,
                        })
                        .expect("update skill")
                        .skill;
                    assert_eq!(
                        backend
                            .skills()
                            .list(ListSkillsRequest {})
                            .expect("list skills")
                            .skills,
                        vec![skill.clone()]
                    );

                    let agent = backend
                        .agents()
                        .create(CreateAgentRequest {
                            name: "codex".to_string(),
                            description: "Coding agent".to_string(),
                            content: None,
                        })
                        .expect("create agent")
                        .agent;
                    let agent = backend
                        .agents()
                        .update(UpdateAgentRequest {
                            agent_id: agent.id,
                            name: "codex-desktop".to_string(),
                            description: "Desktop coding agent".to_string(),
                            content: None,
                        })
                        .expect("update agent")
                        .agent;
                    assert_eq!(
                        backend
                            .agents()
                            .list(ListAgentsRequest {})
                            .expect("list agents")
                            .agents,
                        vec![agent.clone()]
                    );

                    backend
                        .agents()
                        .delete(DeleteAgentRequest { agent_id: agent.id })
                        .expect("delete agent");
                    backend
                        .skills()
                        .delete(DeleteSkillRequest { skill_id: skill.id })
                        .expect("delete skill");
                    backend
                        .projects()
                        .delete(DeleteProjectRequest {
                            project_id: project.id.clone(),
                        })
                        .await
                        .expect("delete project");

                    let error = backend
                        .projects()
                        .get(GetProjectRequest {
                            project_id: project.id,
                        })
                        .expect_err("deleted project should be hidden");
                    assert_eq!(error.classification(), ErrorClassification::NotFound);
                    assert_eq!(error.public_error().code(), "project_not_found");
                });
        });
    }

    /// Verifies startup projects installed Skill plugins into the shared Skill catalog.
    #[test]
    fn opens_with_plugin_skills_written_to_the_existing_database_schema() {
        ora_logging::with_trace_logging(|| {
            let temporary = TempDir::new().expect("create temporary backend directory");
            let app_data_directory = temporary.path().join("app-data");
            let home_directory = temporary.path().join("ora-home");
            let package_root = home_directory.join("plugins/installed/official/review-pack/1.0.0");
            let skill_root = package_root.join("assets/review");
            fs::create_dir_all(&skill_root).expect("create installed Skill tree");
            fs::write(
                package_root.join("orax.toml"),
                "identifier = \"review-pack\"\nnamespace = \"official\"\nkind = \"skill\"\nversion = \"1.0.0\"\ndescription = \"Review skills\"\n",
            )
            .expect("write plugin manifest");
            fs::write(
                skill_root.join("SKILL.md"),
                "---\nname: review\ndescription: Reviews changes\n---\n# Review instructions\n",
            )
            .expect("write Skill manifest");

            let backend = Backend::open(backend_paths(&app_data_directory, &home_directory))
                .expect("open shared backend");

            assert!(app_data_directory.join("ora.sqlite3").is_file());
            assert!(home_directory.join("worktrees").is_dir());

            let skills = backend
                .skills()
                .list(ListSkillsRequest {})
                .expect("list plugin Skills")
                .skills;
            assert_eq!(skills.len(), 1);
            assert_eq!(skills[0].namespace, "official/review-pack");
            assert_eq!(skills[0].name, "review");
            assert_eq!(
                skills[0].source,
                ora_contracts::SkillSource::Plugin {
                    plugin_id: "official/review-pack".to_string(),
                    origin: ora_contracts::PluginOrigin::Official,
                }
            );
            assert_eq!(
                skills[0].availability,
                ora_contracts::SkillAvailability::Available
            );
        });
    }

    /// Verifies `Backend::open` surfaces a failed pre-`0025` backup instead of migrating a database
    /// whose recovery copy could not be written.
    #[test]
    fn fails_open_without_migrating_when_pre_0025_backup_fails() {
        ora_logging::with_trace_logging(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(async {
                    let temporary = TempDir::new().expect("create temporary backend directory");
                    let app_data_directory = temporary.path().join("app-data");
                    let home_directory = temporary.path().join("ora-home");
                    fs::create_dir_all(&app_data_directory).expect("create app-data");
                    let database_path = app_data_directory.join("ora.sqlite3");

                    let latest = ora_db::default_migration_catalog().expect("latest catalog");
                    let pre_0025 = ora_db::MigrationCatalog::new(
                        latest
                            .target_versions()
                            .iter()
                            .filter(|version| **version < "0025")
                            .map(|version| latest.migration(version).expect("migration").clone())
                            .collect(),
                    )
                    .expect("pre-0025 catalog");
                    let pool = ora_db::DatabaseBootstrapper::system()
                        .bootstrap_repository_pool(
                            &ora_db::DatabaseLocation::path(&database_path),
                            &pre_0025,
                        )
                        .expect("bootstrap pre-0025 db");
                    drop(pool);

                    // A non-empty directory at the temporary backup path keeps the stale temp file
                    // from being cleared, so the backup cannot be written.
                    let blocked_temp = app_data_directory.join("ora.sqlite3.pre-0025.bak.tmp");
                    fs::create_dir(&blocked_temp).expect("create blocking temp directory");
                    fs::write(blocked_temp.join("occupied"), b"keep").expect("fill temp dir");

                    let error = Backend::open(backend_paths(&app_data_directory, &home_directory))
                        .err()
                        .expect("open must fail when the pre-0025 backup cannot be written");
                    let message = match &error {
                        super::BackendBootstrapError::Database(
                            ora_db::DatabaseError::PreMigrationBackupFailed {
                                version: "0025",
                                message,
                                ..
                            },
                        ) => message.clone(),
                        other => panic!("unexpected bootstrap error: {other:?}"),
                    };
                    assert!(
                        message.contains("failed to clear stale temporary backup"),
                        "unexpected backup failure: {message}"
                    );
                    assert!(
                        !ora_db::pre_0025_backup_path(&database_path).exists(),
                        "a failed backup must not leave a backup file behind"
                    );

                    let verify = rusqlite::Connection::open(&database_path).expect("reopen sqlite");
                    let applied_0025: i64 = verify
                        .query_row(
                            "SELECT COUNT(*) FROM migrations WHERE version = '0025'",
                            [],
                            |row| row.get(0),
                        )
                        .unwrap();
                    assert_eq!(
                        applied_0025, 0,
                        "failed pre-0025 backup must abort startup before migration 0025 runs"
                    );
                    let effect_tables: i64 = verify
                        .query_row(
                            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name LIKE 'effect\\_%' ESCAPE '\\'",
                            [],
                            |row| row.get(0),
                        )
                        .unwrap();
                    assert!(
                        effect_tables > 0,
                        "legacy Effect tables must survive a failed pre-0025 backup"
                    );
                });
        });
    }

    /// Verifies `Backend::open` creates the pre-`0025` SQLite backup and removes unedited legacy
    /// Effect-managed skill directories before migration `0025` drops Effect tables, while keeping
    /// user-modified skill directories intact.
    #[test]
    fn opens_pre_0025_database_backs_up_and_cleans_legacy_managed_skills() {
        ora_logging::with_trace_logging(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(async {
                    let temporary = TempDir::new().expect("create temporary backend directory");
                    let app_data_directory = temporary.path().join("app-data");
                    let home_directory = temporary.path().join("ora-home");
                    let workspace = temporary.path().join("workspace");
                    fs::create_dir_all(&app_data_directory).expect("create app-data");
                    fs::create_dir_all(&workspace).expect("create workspace");
                    let database_path = app_data_directory.join("ora.sqlite3");

                    let latest = ora_db::default_migration_catalog().expect("latest catalog");
                    let pre_0025 = ora_db::MigrationCatalog::new(
                        latest
                            .target_versions()
                            .iter()
                            .filter(|version| **version < "0025")
                            .map(|version| latest.migration(version).expect("migration").clone())
                            .collect(),
                    )
                    .expect("pre-0025 catalog");
                    let pool = ora_db::DatabaseBootstrapper::system()
                        .bootstrap_repository_pool(
                            &ora_db::DatabaseLocation::path(&database_path),
                            &pre_0025,
                        )
                        .expect("bootstrap pre-0025 db");
                    drop(pool);

                    let clean_dir = workspace.join(".claude/skills/clean-skill");
                    fs::create_dir_all(&clean_dir).expect("create clean skill dir");
                    fs::write(clean_dir.join("SKILL.md"), "---\nname: clean-skill\n---\n")
                        .expect("write clean SKILL.md");
                    let clean_fp = ora_utils::directory::fingerprint_directory(
                        &clean_dir,
                        &[std::ffi::OsStr::new(".ora-managed.json")],
                    )
                    .expect("fingerprint clean dir")
                    .to_string();
                    fs::write(
                        clean_dir.join(".ora-managed.json"),
                        r#"{"schema_version":1,"resource":"res-1","managed_identity":"mi-clean"}"#,
                    )
                    .expect("write clean marker");

                    let drifted_dir = workspace.join(".claude/skills/drifted-skill");
                    fs::create_dir_all(&drifted_dir).expect("create drifted skill dir");
                    fs::write(
                        drifted_dir.join("SKILL.md"),
                        "---\nname: drifted-skill\n---\n",
                    )
                    .expect("write drifted SKILL.md");
                    let drifted_fp = ora_utils::directory::fingerprint_directory(
                        &drifted_dir,
                        &[std::ffi::OsStr::new(".ora-managed.json")],
                    )
                    .expect("fingerprint drifted dir")
                    .to_string();
                    fs::write(
                        drifted_dir.join(".ora-managed.json"),
                        r#"{"schema_version":1,"resource":"res-1","managed_identity":"mi-drift"}"#,
                    )
                    .expect("write drifted marker");
                    fs::write(drifted_dir.join("user-edit.txt"), "keep me")
                        .expect("mutate drifted dir");

                    let conn = rusqlite::Connection::open(&database_path).expect("open sqlite");
                    let locator_json = serde_json::json!({ "path": workspace }).to_string();
                    let descriptor_json = serde_json::json!({
                        "kind": "filesystem_directory_v1",
                        "descriptor": {
                            "workspace_root": workspace,
                            "relative_path": ".claude/skills",
                        }
                    })
                    .to_string();
                    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
                    conn.execute(
                        "INSERT INTO projects (id, name, created_at, updated_at, is_deleted)
                         VALUES ('p1', 'Proj', 1, 1, 0)",
                        [],
                    )
                    .unwrap();
                    conn.execute(
                        "INSERT INTO workspace_locations (id, location_kind, locator_version, locator_json, created_at, updated_at)
                         VALUES ('l1', 'local_filesystem', 1, ?1, 1, 1)",
                        [&locator_json],
                    )
                    .unwrap();
                    conn.execute(
                        "INSERT INTO workspaces (id, project_id, workspace_kind, location_id, lifecycle, created_at, updated_at, is_deleted)
                         VALUES ('w1', 'p1', 'main', 'l1', 'active', 1, 1, 0)",
                        [],
                    )
                    .unwrap();
                    conn.execute(
                        "INSERT INTO effect_scopes (id, scope_kind, workspace_id, lifecycle, generation, created_at, updated_at)
                         VALUES ('scope-1', 'workspace', 'w1', 'active', 1, 1, 1)",
                        [],
                    )
                    .unwrap();
                    conn.execute(
                        "INSERT INTO effect_sources (id, effect_kind, source_kind, namespace, identifier, lifecycle, publication_state, created_at, updated_at)
                         VALUES ('src-1', 'ora/skill', 'local', 'local', 'clean-skill', 'active', 'unpublished', 1, 1)",
                        [],
                    )
                    .unwrap();
                    conn.execute(
                        "INSERT INTO effect_revisions (id, source_id, revision_key, definition_kind, definition_version, definition_json, digest, availability, created_at, updated_at)
                         VALUES ('rev-1', 'src-1', 'v1', 'ora/skill.v1', 1, '{}', 'sha256:rev1', 'available', 1, 1)",
                        [],
                    )
                    .unwrap();
                    conn.execute(
                        "INSERT INTO effect_desired_effects (id, scope_id, revision_id, parameters_kind, parameters_version, parameters_json, selector_version, selector_json, created_at, updated_at)
                         VALUES ('desired-1', 'scope-1', 'rev-1', 'ora/skill', 1, '{}', 1, '{}', 1, 1)",
                        [],
                    )
                    .unwrap();
                    conn.execute(
                        "INSERT INTO effect_resources (
                            id, scope_id, resource_key, adapter_id, descriptor_version, descriptor_json,
                            materialization_format, lifecycle, claim_fence, created_at, updated_at
                         ) VALUES (
                            'res-1', 'scope-1', 'filesystem-directory:.claude/skills', 'ora/filesystem-directory', 1, ?1,
                            'ora/skill-directory.v1', 'active', 0, 1, 1
                         )",
                        [&descriptor_json],
                    )
                    .unwrap();
                    conn.execute(
                        "INSERT INTO effect_managed_items (
                            id, scope_id, resource_id, desired_effect_id, applied_revision_id,
                            native_identity, fingerprint, applied_generation, created_at, updated_at
                         ) VALUES
                            ('mi-clean', 'scope-1', 'res-1', 'desired-1', 'rev-1', 'clean-skill', ?1, 1, 1, 1),
                            ('mi-drift', 'scope-1', 'res-1', 'desired-1', 'rev-1', 'drifted-skill', ?2, 1, 1, 1)",
                        rusqlite::params![clean_fp, drifted_fp],
                    )
                    .unwrap();
                    drop(conn);

                    let backend = Backend::open(backend_paths(&app_data_directory, &home_directory))
                        .expect("open backend against pre-0025 database");
                    assert_eq!(backend.database_origin(), DatabaseOrigin::Existing);
                    drop(backend);

                    assert!(
                        ora_db::pre_0025_backup_path(&database_path).is_file(),
                        "Backend::open must create pre-0025 SQLite backup before migrating"
                    );
                    assert!(
                        !clean_dir.exists(),
                        "Backend::open must clean exact legacy Effect-managed skill directories before 0025 drops the ledger"
                    );
                    assert!(
                        drifted_dir.exists(),
                        "Backend::open must preserve user-modified skill directories"
                    );
                    let verify = rusqlite::Connection::open(&database_path).expect("reopen sqlite");
                    let effect_tables: i64 = verify
                        .query_row(
                            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name LIKE 'effect\\_%' ESCAPE '\\'",
                            [],
                            |row| row.get(0),
                        )
                        .unwrap();
                    assert_eq!(effect_tables, 0);
                });
        });
    }
}
