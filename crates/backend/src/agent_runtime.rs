//! Desktop host for the shared ACP agent runtime.
//!
//! `ora-agent-runtime` owns every session semantic; this module supplies what only Desktop knows:
//! session rows in SQLite, agent plugins reached through [`PluginApi`], Session MCP resolved from
//! installed packages and their Settings, application events, and Workspace directories resolved
//! against the bootstrap path base. Runtime failures cross back into Desktop as [`BackendError`]
//! unchanged, so callers observe exactly the errors they did before the runtime was shared.

mod events;
#[cfg(test)]
mod events_tests;
#[cfg(test)]
mod host_tests;
#[cfg(test)]
mod session_directory_tests;
#[cfg(test)]
mod unavailable_session_tests;

use crate::BackendError;
use crate::app_event::AppEventPublisher;
use crate::plugin::PluginApi;
use crate::remote_agent::RemoteAgents;
use crate::session_setup::{
    SessionMcpError, SessionMcpHost, observe_session_mcp_health, resolve_session_mcp,
    resolve_session_mcp_revision,
};
use crate::skill_catalog::DesktopSkillCatalog;
use crate::skill_revision::SkillRevision;
use crate::task::resolve_workspace_cwd;
use crate::workspace::{AgentDirectories, WorkspaceExecution};
pub(crate) use events::{DesktopRuntimeEvents, LateRuntimeHandle};
use ora_agent_runtime::{
    AgentAttach, AgentPluginAttachment, AgentRuntimeHost, AgentSessionMcpCapabilities,
    RuntimeError, SessionDirectory, SessionMcpRevision, SessionMcpSnapshot, SessionSetup,
    SessionStore, WorkspaceDirectory,
};
use ora_application::{RepositoryError, SessionRepository, WorkflowRunEngineRepository};
use ora_contracts::{
    DiscoverAgentRequest, DiscoverAgentResponse, GetAgentRuntimeStatusRequest,
    GetAgentRuntimeStatusResponse, InstalledPluginContribution, ListInstalledPluginsRequest,
    StopPluginRequest,
};
use ora_db::{RepositoryPool, SqliteSessionRepository};
use ora_domain::{
    AgentRef, HistoryState, PluginId, Session, SessionId, SessionMcpSelection, SessionStatus,
    SessionTitle, WorkspaceId,
};
use ora_plugin_lifecycle::{ConnectionError, PluginLifecycleError};
use ora_scheduler::Scheduler;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The runtime as Desktop composes it.
pub(crate) type AgentRuntimeManager = ora_agent_runtime::AgentRuntimeManager<DesktopRuntimeHost>;

/// Reports shared agent readiness and performs on-demand model discovery without exposing actors,
/// supervisor lifecycle control, or session creation to runtime-status consumers.
#[derive(Clone)]
pub struct AgentRuntime {
    inner: ora_agent_runtime::AgentRuntime<DesktopRuntimeHost>,
}

impl AgentRuntime {
    /// Captures the same manager used by sessions, plugins, and workflow execution.
    pub(crate) fn new(manager: Arc<AgentRuntimeManager>) -> Self {
        Self {
            inner: ora_agent_runtime::AgentRuntime::new(manager),
        }
    }

    /// Reports the Skill revision a discovery would be given now.
    #[cfg(test)]
    pub(crate) fn skill_revision(&self) -> u64 {
        self.inner.skill_revision()
    }

    /// Observes shared model discovery attempts before workspace or provider I/O.
    #[cfg(feature = "test-support")]
    pub fn discovery_attempt_count(&self) -> u64 {
        self.inner.discovery_attempt_count()
    }
    /// Reports whether each application-scoped CLI runtime is ready, starting, or unavailable.
    pub fn status(
        &self,
        request: GetAgentRuntimeStatusRequest,
    ) -> Result<GetAgentRuntimeStatusResponse, BackendError> {
        Ok(self.inner.status(request)?)
    }

    /// Discovers what one agent offers in a workspace without creating a session.
    pub async fn discover(
        &self,
        request: DiscoverAgentRequest,
    ) -> Result<DiscoverAgentResponse, BackendError> {
        if request.workspace_id == ":managed-discovery:" {
            return Err(crate::task::workspace_unavailable());
        }
        Ok(self.inner.discover(request).await?)
    }

    /// Discover in the dedicated neutral environment, never in an existing chat.
    pub async fn discover_managed(
        &self,
        request: ora_contracts::DiscoverManagedRequest,
    ) -> Result<DiscoverAgentResponse, BackendError> {
        Ok(self
            .inner
            .discover(DiscoverAgentRequest {
                agent_ref: request.agent_ref,
                include_commands: request.include_commands,
                workspace_id: ":managed-discovery:".into(),
            })
            .await?)
    }
}

/// Names Desktop's implementation of every runtime host interface.
pub(crate) struct DesktopRuntimeHost;

impl AgentRuntimeHost for DesktopRuntimeHost {
    type Store = DesktopSessionStore;
    type Attach = PluginApi;
    type Setup = SessionMcpHost;
    type Skills = DesktopSkillCatalog;
    type Events = DesktopRuntimeEvents;
    type Directory = DesktopWorkspaceDirectory;
    type Tools = RemoteAgents;
}

/// Groups the fixed Desktop dependencies the agent runtime is constructed from.
pub(crate) struct AgentRuntimeSetup {
    pub admission: crate::worktree_admission::WorktreeAdmission,
    /// Owns the processes behind plugin-provided agents and the set of installed packages.
    pub plugin_host: Arc<PluginApi>,
    pub pool: RepositoryPool,
    pub home_directory: PathBuf,
    pub skills_root: PathBuf,
    pub skill_revision: SkillRevision,
    pub relative_path_base: PathBuf,
    /// Supplies the working directory of Agents whose project is on a server.
    pub agent_directories: AgentDirectories,
    /// Serves the tools of Agents whose project is on a server.
    pub remote_agents: RemoteAgents,
    pub sessions_root: PathBuf,
    pub scheduler: Scheduler,
    pub app_events: AppEventPublisher,
    /// Lets the runtime's events see which workflow sessions it has not yet bound; the caller
    /// attaches the manager once it is built.
    pub runtime_handle: LateRuntimeHandle,
    /// Host-owned MCP servers delivered beside the selected plugin servers.
    pub host_mcp_servers: Vec<agent_client_protocol_schema::v1::McpServer>,
    /// Ephemeral server reserved for automatic task-verdict sessions.
    pub task_verdict_server: Option<agent_client_protocol_schema::v1::McpServer>,
    /// Ephemeral server reserved for node-handoff submissions.
    pub handoff_server: Option<agent_client_protocol_schema::v1::McpServer>,
    /// Ephemeral server reserved for runtime deliverable checklist declarations.
    pub checklist_server: Option<agent_client_protocol_schema::v1::McpServer>,
}

/// Builds the Desktop runtime, reconciling stale rows and starting one supervisor per agent.
pub(crate) fn open_agent_runtime(
    setup: AgentRuntimeSetup,
) -> Result<AgentRuntimeManager, BackendError> {
    let AgentRuntimeSetup {
        admission,
        plugin_host,
        pool,
        home_directory,
        skills_root,
        skill_revision,
        relative_path_base,
        agent_directories,
        remote_agents,
        sessions_root,
        scheduler,
        app_events,
        runtime_handle,
        host_mcp_servers,
        task_verdict_server,
        handoff_server,
        checklist_server,
    } = setup;
    let skill_catalog =
        DesktopSkillCatalog::new(pool.clone(), skills_root, &home_directory, skill_revision);
    Ok(AgentRuntimeManager::new(
        ora_agent_runtime::AgentRuntimeSetup {
            session_setup: SessionMcpHost::from_plugin_api(plugin_host.clone()).with_host_servers(
                host_mcp_servers,
                task_verdict_server,
                handoff_server,
                checklist_server,
            ),
            host_tools: remote_agents,
            attach: plugin_host.clone(),
            redactions: plugin_host.lifecycle().redaction_registry(),
            store: DesktopSessionStore { pool: pool.clone() },
            skill_catalog,
            directory: DesktopWorkspaceDirectory {
                chats_root: home_directory.join("chats"),
                pool: pool.clone(),
                relative_path_base,
                agent_directories,
                admission,
            },
            events: DesktopRuntimeEvents::new(app_events, pool, runtime_handle),
            home_directory,
            sessions_root,
            scheduler,
        },
    )?)
}

/// Session rows in the Desktop SQLite database.
///
/// Holds the pool rather than a repository so each runtime call opens its repository the way
/// every other Desktop use case does.
#[derive(Clone)]
pub(crate) struct DesktopSessionStore {
    pool: RepositoryPool,
}

impl DesktopSessionStore {
    fn repository(&self) -> SqliteSessionRepository {
        SqliteSessionRepository::new(self.pool.clone())
    }
}

impl SessionStore for DesktopSessionStore {
    type Error = RepositoryError;

    fn is_managed_chat(&self, workspace_id: &WorkspaceId) -> Result<bool, RepositoryError> {
        ora_db::SqliteWorkspaceRepository::new(self.pool.clone())
            .find_managed(workspace_id.as_ref())
            .map(|v| v.is_some())
            .map_err(RepositoryError::new)
    }
    fn managed_binding_stale(&self, id: &SessionId) -> Result<bool, RepositoryError> {
        ora_db::SqliteWorkspaceRepository::new(self.pool.clone())
            .managed_binding_stale(id.as_ref())
            .map_err(RepositoryError::new)
    }
    // Take the durable claim at the wire boundary. A preflight failure stays retryable,
    // whereas a crash between this update and the receipt stays ambiguous.
    fn claim_managed_delivery(
        &self,
        id: &SessionId,
        intent: Option<&str>,
    ) -> Result<(), RepositoryError> {
        let repo = ora_db::SqliteWorkspaceRepository::new(self.pool.clone());
        let session = self
            .find_session(id)?
            .ok_or_else(|| RepositoryError::from_message("missing managed session"))?;
        let chat = repo
            .find_managed(session.workspace_id.as_ref())
            .map_err(RepositoryError::new)?
            .ok_or_else(|| RepositoryError::from_message("missing managed workspace"))?;
        if chat.session_id.as_deref() != Some(id.as_ref())
            || matches!(chat.delivery.as_str(), "accepted" | "acknowledged")
        {
            return if intent.is_none() {
                Ok(())
            } else {
                Err(RepositoryError::from_message(
                    "first delivery already claimed",
                ))
            };
        }
        if intent != Some(chat.intent_id.as_str()) {
            return Err(RepositoryError::from_message(
                "missing or mismatched first delivery intent",
            ));
        }
        if !repo
            .mark_managed_sending(&chat.intent_id, id.as_ref())
            .map_err(RepositoryError::new)?
        {
            return Err(RepositoryError::from_message(
                "first delivery is unresolved",
            ));
        }
        Ok(())
    }

    fn release_managed_delivery(
        &self,
        id: &SessionId,
        intent: &str,
    ) -> Result<(), RepositoryError> {
        ora_db::SqliteWorkspaceRepository::new(self.pool.clone())
            .release_managed_delivery(intent, id.as_ref())
            .map(|_| ())
            .map_err(RepositoryError::new)
    }

    fn mark_managed_accepted(&self, id: &SessionId) -> Result<(), RepositoryError> {
        let repo = ora_db::SqliteWorkspaceRepository::new(self.pool.clone());
        if let Some(session) = self.find_session(id)?
            && let Some(chat) = repo
                .find_managed(session.workspace_id.as_ref())
                .map_err(RepositoryError::new)?
            && chat.session_id.as_deref() == Some(id.as_ref())
            && chat.delivery == "unknown"
        {
            repo.mark_managed_accepted(&chat.intent_id, id.as_ref())
                .map_err(RepositoryError::new)?;
        }
        Ok(())
    }

    fn delete_versions(
        &self,
        entry: &str,
        expected: &[(String, bool)],
        now: i64,
    ) -> Result<bool, RepositoryError> {
        self.repository().delete_versions(entry, expected, now)
    }
    fn finish_history_cleanup(&self, id: &str) -> Result<(), RepositoryError> {
        self.repository().finish_history_cleanup(id)
    }
    fn accept_version(
        &self,
        session: &Session,
        title: Option<&SessionTitle>,
    ) -> Result<Session, RepositoryError> {
        self.repository().accept_version(&session.id, title)
    }

    fn create_session(&self, session: Session) -> Result<Session, RepositoryError> {
        self.repository().create_session(session)
    }

    fn find_session(&self, session_id: &SessionId) -> Result<Option<Session>, RepositoryError> {
        self.repository().find_session(session_id)
    }

    fn list_sessions(&self) -> Result<Vec<Session>, RepositoryError> {
        self.repository().list_sessions()
    }

    fn update_session_title(
        &self,
        session_id: &SessionId,
        title: &SessionTitle,
        now: i64,
    ) -> Result<Session, RepositoryError> {
        self.repository()
            .update_automatic_title(session_id, title, now)
    }

    fn update_session_status(
        &self,
        session_id: &SessionId,
        status: SessionStatus,
        now: i64,
    ) -> Result<Session, RepositoryError> {
        self.repository()
            .update_session_status(session_id, status, now)
    }

    fn update_session_binding(
        &self,
        session_id: &SessionId,
        agent_ref: AgentRef,
        agent_session_id: &str,
        now: i64,
    ) -> Result<Session, RepositoryError> {
        self.repository()
            .update_session_binding(session_id, agent_ref, agent_session_id, now)
    }

    fn update_session_history_state(
        &self,
        session_id: &SessionId,
        history_state: &HistoryState,
        now: i64,
    ) -> Result<Session, RepositoryError> {
        self.repository()
            .update_session_history_state(session_id, history_state, now)
    }

    fn soft_delete_session(
        &self,
        session_id: &SessionId,
        deleted_at: i64,
    ) -> Result<bool, RepositoryError> {
        self.repository()
            .soft_delete_session(session_id, deleted_at)
    }
}

impl AgentAttach for PluginApi {
    type StopError = PluginLifecycleError;

    /// Only agent-kind packages supply an agent; ids in the snapshot are canonical, so one that
    /// does not parse cannot occur and is skipped rather than failing the whole reconciliation.
    fn installed_agent_plugins(&self) -> Vec<PluginId> {
        self.list(ListInstalledPluginsRequest {})
            .plugins
            .into_iter()
            .filter(|plugin| {
                matches!(
                    plugin.contribution,
                    InstalledPluginContribution::Agent { .. }
                )
            })
            .filter_map(|plugin| PluginId::parse(&plugin.id).ok())
            .collect()
    }

    fn is_installed(&self, plugin_id: &PluginId) -> bool {
        self.list(ListInstalledPluginsRequest {})
            .plugins
            .iter()
            .any(|plugin| plugin.id == plugin_id.canonical())
    }

    async fn attach_agent(
        &self,
        plugin_id: &PluginId,
    ) -> Result<AgentPluginAttachment, ConnectionError> {
        let attachment = PluginApi::attach_agent(self, plugin_id).await?;
        Ok(AgentPluginAttachment {
            runtime: attachment.connection.runtime().process().clone(),
            notifications: attachment.notifications,
        })
    }

    async fn stop_plugin(&self, plugin_id: &PluginId) -> Result<(), PluginLifecycleError> {
        self.stop(StopPluginRequest {
            plugin_id: plugin_id.to_string(),
        })
        .await
        .map(|_stopped| ())
    }
}

impl SessionSetup for SessionMcpHost {
    fn with_selection(&self, selection: SessionMcpSelection) -> Self {
        SessionMcpHost::with_selection(self, selection)
    }

    fn for_directory(&self, directory: &SessionDirectory) -> Self {
        SessionMcpHost::for_directory(self, directory)
    }

    fn workflow_view(&self, selection: SessionMcpSelection) -> Self {
        SessionMcpHost::workflow_view(self, selection)
    }

    fn task_verdict_view(&self, selection: SessionMcpSelection) -> Self {
        SessionMcpHost::task_verdict_view(self, selection)
    }

    fn handoff_view(&self, selection: SessionMcpSelection) -> Self {
        SessionMcpHost::handoff_view(self, selection)
    }

    fn checklist_view(&self, selection: SessionMcpSelection) -> Self {
        SessionMcpHost::checklist_view(self, selection)
    }

    fn view_for_session(
        &self,
        selection: SessionMcpSelection,
        capabilities: ora_domain::SessionHostCapabilities,
    ) -> Self {
        SessionMcpHost::for_capabilities(self, selection, capabilities)
    }

    fn selection(&self) -> &SessionMcpSelection {
        &self.selection
    }

    fn host_mcp_servers(&self) -> Vec<agent_client_protocol_schema::v1::McpServer> {
        SessionMcpHost::host_mcp_servers(self)
    }

    fn has_host_capability(&self, capability: ora_domain::SessionHostCapabilities) -> bool {
        SessionMcpHost::supports_capability(self, capability)
    }

    fn desired_mcp_revision(&self) -> Result<SessionMcpRevision, RuntimeError> {
        resolve_session_mcp_revision(self, self, &self.selection).map_err(mcp_runtime_error)
    }

    fn resolve_mcp(
        &self,
        cwd: &Path,
        capabilities: AgentSessionMcpCapabilities,
    ) -> Result<SessionMcpSnapshot, RuntimeError> {
        resolve_session_mcp(self, self, cwd, capabilities, &self.selection)
            .map_err(mcp_runtime_error)
    }

    fn observe_mcp_health(&self, session_id: &SessionId, cwd: &Path) {
        observe_session_mcp_health(self, session_id, cwd);
    }

    fn plugin_id_for_agent(&self, agent_ref: &AgentRef) -> Option<PluginId> {
        SessionMcpHost::plugin_id_for_agent(self, agent_ref)
    }
}

/// Reports a Session MCP failure with the public error Desktop has always returned for it.
fn mcp_runtime_error(error: SessionMcpError) -> RuntimeError {
    RuntimeError::from(crate::session_setup::mcp_into_backend(error))
}

/// Resolves a Workspace's local directory against the bootstrap path base.
pub(crate) struct DesktopWorkspaceDirectory {
    chats_root: PathBuf,
    pool: RepositoryPool,
    relative_path_base: PathBuf,
    agent_directories: AgentDirectories,
    admission: crate::worktree_admission::WorktreeAdmission,
}

impl DesktopWorkspaceDirectory {
    /// Resolves where Agent processes run for a Workspace that belongs to a project.
    fn project_directory(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<SessionDirectory, RuntimeError> {
        match crate::task::workspace_execution(&self.pool, workspace_id)? {
            WorkspaceExecution::Local(path) => {
                crate::task::absolute_project_root(path, &self.relative_path_base)
                    .map(SessionDirectory::Project)
            }
            WorkspaceExecution::Remote(_) => self
                .agent_directories
                .ensure(workspace_id)
                .map(SessionDirectory::AgentOnly),
        }
        .map_err(RuntimeError::from)
    }
}

impl WorkspaceDirectory for DesktopWorkspaceDirectory {
    fn discovery_cwd(&self) -> Result<PathBuf, RuntimeError> {
        Ok(crate::managed_chat::discover(&self.chats_root).map_err(crate::managed_chat::local)?)
    }
    fn reserve_managed(
        &self,
        id: &WorkspaceId,
    ) -> Result<Option<Box<dyn Send + Sync>>, RuntimeError> {
        use crate::managed_chat::{db, local, lock, verified};
        use crate::worktree_admission::{Holder, WorktreeRegion};
        let repo = ora_db::SqliteWorkspaceRepository::new(self.pool.clone());
        let Some(chat) = repo.find_managed(id.as_ref()).map_err(db)? else {
            return Ok(None);
        };
        let lease = lock(&self.chats_root, id.as_ref(), false).map_err(local)?;
        let path = verified(&self.chats_root, &chat)?;
        let region = WorktreeRegion::resolve_shared(&path)
            .map_err(|e| BackendError::internal("managed directory admission", e))?;
        let permit = self
            .admission
            .try_shared(
                region,
                Holder {
                    kind: "session",
                    id: id.to_string(),
                    name: "Chat".into(),
                    status: "starting",
                },
            )
            .map_err(BackendError::from)?;
        repo.mark_managed_used(id.as_ref(), &chat.identity)
            .map_err(db)?;
        Ok(Some(Box::new((lease, permit))))
    }
    fn workspace_cwd(&self, workspace_id: &WorkspaceId) -> Result<PathBuf, RuntimeError> {
        if let Some(path) =
            crate::managed_chat::resolve(&self.pool, &self.chats_root, workspace_id.as_ref())?
        {
            return Ok(path);
        }
        resolve_workspace_cwd(&self.pool, workspace_id, &self.relative_path_base)
            .map_err(RuntimeError::from)
    }

    fn session_directory(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<SessionDirectory, RuntimeError> {
        // A chat without a project runs in its own verified directory, which holds its files.
        if let Some(path) =
            crate::managed_chat::resolve(&self.pool, &self.chats_root, workspace_id.as_ref())?
        {
            return Ok(SessionDirectory::Project(path));
        }
        self.project_directory(workspace_id)
    }

    fn admit_prompt(
        &self,
        session: &Session,
        workflow_owner: Option<&ora_domain::WorkflowRunId>,
    ) -> Result<Option<Arc<dyn ora_agent_runtime::PromptReservation>>, RuntimeError> {
        use crate::worktree_admission::{Holder, WorktreeRegion};

        let repo = ora_db::SqliteWorkspaceRepository::new(self.pool.clone());
        let id = session.workspace_id.as_ref();
        let (path, managed) =
            if let Some(chat) = repo.find_managed(id).map_err(crate::managed_chat::db)? {
                let lease = crate::managed_chat::lock(&self.chats_root, id, false)
                    .map_err(crate::managed_chat::local)?;
                let path = crate::managed_chat::verified(&self.chats_root, &chat)?;
                (path, Some((lease, self.chats_root.clone(), chat)))
            } else {
                (
                    self.project_directory(&session.workspace_id)?.into_path(),
                    None,
                )
            };
        let region = WorktreeRegion::resolve_shared(&path).map_err(|error| {
            BackendError::internal("cannot verify session worktree identity", error)
        })?;
        let workflow = if workflow_owner.is_some() {
            None
        } else {
            ora_db::SqliteWorkflowRunEngineRepository::new(self.pool.clone())
                .find_node_run_by_session_id(&session.id)
                .map_err(|error| {
                    BackendError::internal("cannot resolve prompt workflow ownership", error)
                })?
        };
        let scheduled = if workflow_owner.is_some() || workflow.is_some() {
            None
        } else {
            ora_db::SqliteScheduledRunRepository::new(self.pool.clone())
                .active_run_for_session(&session.id)
                .map_err(|error| {
                    BackendError::internal("cannot resolve prompt scheduled ownership", error)
                })?
        };
        // Owning workflow prompts reserve before the actor publishes its session binding.
        // Their caller supplies the durable run identity; interactive follow-up prompts recover
        // the already committed binding from the database.
        let parent = workflow_owner
            .map(|run| ("run", run.as_ref()))
            .or_else(|| workflow.as_ref().map(|node| ("run", node.run_id.as_ref())))
            .or_else(|| scheduled.as_ref().map(|id| ("scheduled_run", id.as_ref())));
        let ticket = self
            .admission
            .try_shared_with_parent(
                region,
                Holder {
                    kind: "session",
                    id: session.id.to_string(),
                    name: session
                        .title
                        .as_ref()
                        .map(|title| title.as_str().to_owned())
                        .unwrap_or_else(|| session.id.to_string()),
                    status: "running",
                },
                parent,
            )
            .map_err(BackendError::from)?;
        if let Some((lease, root, chat)) = managed {
            repo.mark_managed_used(id, &chat.identity)
                .map_err(crate::managed_chat::db)?;
            return Ok(Some(Arc::new(DesktopPrompt {
                ticket,
                _lease: lease,
                root,
                chat,
            })));
        }
        Ok(Some(Arc::new(ticket)))
    }
}

/// Owns one runtime operation stream and reports its failures as Desktop errors.
///
/// Dropping an incomplete stream cancels its operation exactly as the runtime stream does; the
/// wrapper only converts error types at the Desktop boundary.
pub struct SessionEventStream<Event> {
    inner: ora_agent_runtime::SessionEventStream<Event>,
}

impl<Event: Send + 'static> SessionEventStream<Event> {
    /// Uses the publisher's cleanup future to confirm its owned worker has exited.
    pub(crate) fn with_cleanup<F, Fut>(
        receiver: tokio::sync::mpsc::Receiver<Result<Event, RuntimeError>>,
        cleanup: F,
    ) -> Self
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), BackendError>> + Send + 'static,
    {
        Self {
            inner: ora_agent_runtime::SessionEventStream::with_cleanup(
                receiver,
                move || async move { cleanup().await.map_err(RuntimeError::from) },
            ),
        }
    }

    /// Runs workflow restoration after the operation owner has settled, retaining the first failure.
    pub(crate) fn attach_cleanup<F, Fut>(self, cleanup: F) -> Self
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), BackendError>> + Send + 'static,
    {
        Self {
            inner: self
                .inner
                .attach_cleanup(move || async move { cleanup().await.map_err(RuntimeError::from) }),
        }
    }

    /// Receives the next ordered backend event.
    pub async fn recv(&mut self) -> Option<Result<Event, BackendError>> {
        self.inner
            .recv()
            .await
            .map(|item| item.map_err(BackendError::from))
    }

    /// Returns a buffered item without waiting during HTTP shutdown.
    pub fn try_recv(&mut self) -> Option<Result<Event, BackendError>> {
        self.inner
            .try_recv()
            .map(|item| item.map_err(BackendError::from))
    }

    /// Hands the turn owner the same report the runtime writes, so cleanup can read it later.
    pub(crate) fn end_report(&self) -> Option<ora_agent_runtime::PromptEndReport> {
        self.inner.end_report()
    }

    /// Requests cancellation once and waits for owner cleanup followed by workflow restoration.
    pub async fn cancel_and_wait(&mut self) -> Result<(), BackendError> {
        self.inner
            .cancel_and_wait()
            .await
            .map_err(BackendError::from)
    }
}

impl<Event> From<ora_agent_runtime::SessionEventStream<Event>> for SessionEventStream<Event> {
    fn from(inner: ora_agent_runtime::SessionEventStream<Event>) -> Self {
        Self { inner }
    }
}

/// Retain the ID lease until the same terminal evidence as the physical ticket.
struct DesktopPrompt {
    ticket: crate::worktree_admission::SharedTicket,
    _lease: std::fs::File,
    root: PathBuf,
    chat: ora_db::ManagedChat,
}
impl ora_agent_runtime::PromptReservation for DesktopPrompt {
    fn mark_stop_unconfirmed(&self) {
        self.ticket.mark_stop_unconfirmed()
    }
    fn admit_provider_attempt(&self) -> Result<(), RuntimeError> {
        crate::managed_chat::verified(&self.root, &self.chat)?;
        self.ticket.admit_provider_attempt()
    }
    fn is_provider_attempt_temporarily_blocked(&self, e: &RuntimeError) -> bool {
        self.ticket.is_provider_attempt_temporarily_blocked(e)
    }
    fn verify_cwd(&self, path: &Path) -> Result<(), RuntimeError> {
        if crate::managed_chat::verified(&self.root, &self.chat)? != path {
            return Err(crate::task::workspace_unavailable().into());
        }
        self.ticket.verify_cwd(path)
    }
}
