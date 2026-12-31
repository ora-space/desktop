//! Creates provider sessions only when a caller is ready to persist and use them.

use super::connection::ConnectionSupervisors;
use super::history::RecordOutcome;
use super::routing::{SessionChannel, SessionEvent};
use super::support::{contract_session, domain_agent_ref};
use super::{ActorSetup, HandoffDebt, SessionVisibility, TitleAcquisition};
use super::{AgentRuntimeManager, session_setup_window};
use crate::AgentRuntimeHost;
use crate::events::settle_idle_event;
use crate::host::SessionSetup;
use crate::host::SessionStore;
use crate::host::SkillCatalogSource;
use crate::host::WorkspaceDirectory;
pub(super) use crate::model_config::apply_model_intent;
use crate::model_config::{confirms_model, model_config_id};
use crate::session_setup::{
    AgentSessionMcpCapabilities, LiveMcpState, SessionMcpRevision, SessionMcpSnapshot,
};
use crate::{ErrorClassification, RuntimeError};
use agent_client_protocol_schema::v1::{
    AGENT_METHOD_NAMES, AvailableCommand, CloseSessionRequest, CloseSessionResponse,
    DeleteSessionRequest, DeleteSessionResponse, McpServer, SessionConfigOption,
    SessionNotification, SessionUpdate,
};
use ora_contracts::{PublicError, StartSessionRequest, StartSessionResponse};
use ora_domain::{AgentRef, PluginId, SessionId};
use ora_domain::{AuditFields, Session, SessionStatus, WorkspaceId};
use ora_domain::{SessionHostCapabilities, SessionMcpSelection};
use ora_logging::{ora_debug, ora_info, ora_warn};
use request::await_session_new;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;

pub(super) mod readiness;
mod request;

const SESSION_RELEASE_TIMEOUT: Duration = Duration::from_secs(5);

/// Name of the host HTTP MCP server that delivers the node-handoff tool.
pub(crate) const HANDOFF_MCP_SERVER_NAME: &str = "ora-workflow-handoff";

/// Keeps only the host MCP servers this connection can actually serve.
///
/// The handoff endpoint needs HTTP MCP, so an agent that does not advertise it must never be handed
/// the tool (ADR D2.3). Every path that delivers host servers goes through here — `session/new`,
/// the `session/load` restore and a live MCP refresh — so the rule has one source.
pub(crate) fn supported_host_mcp_servers(
    servers: Vec<McpServer>,
    http_mcp_supported: bool,
) -> Vec<McpServer> {
    servers
        .into_iter()
        .filter(|server| match server {
            McpServer::Http(http) => http.name != HANDOFF_MCP_SERVER_NAME || http_mcp_supported,
            _ => true,
        })
        .collect()
}

/// Everything one authoritative provider handshake produced, plus its rollback guard.
///
/// Destructured by the caller rather than accessed through methods: the route channel has to move
/// into the actor while the guard stays behind covering every later step, and owning both in one
/// value that is never partially valid is what removes the "channel already taken" state entirely.
pub(super) struct PendingProviderSession<H: AgentRuntimeHost> {
    /// Releases the provider session unless the caller commits, including on cancellation.
    pub(super) release: ProviderSessionRelease<H>,
    pub(super) agent_session_id: String,
    /// The capability captured from the same connection generation as this session.
    pub(super) list_session_supported: bool,
    /// The only route channel opened for this session; the actor takes it over verbatim.
    pub(super) channel: SessionChannel,
    pub(super) available_commands: Vec<AvailableCommand>,
    pub(super) model_unconfirmed: bool,
    pub(super) config_options: Vec<SessionConfigOption>,
    /// Secret-free identity of the MCP Snapshot sent with this `session/new`.
    pub(super) mcp_revision: SessionMcpRevision,
}

/// Owns a provider session that no Ora record points at yet.
///
/// Dropping an uncommitted guard schedules best-effort cleanup. That covers ordinary errors and
/// the command future being cancelled after `session/new` already succeeded — the window in which
/// a provider session would otherwise survive with nothing left to close it.
pub(super) struct ProviderSessionRelease<H: AgentRuntimeHost> {
    managed: ManagedSetup,
    connections: ConnectionSupervisors<H>,
    agent_ref: AgentRef,
    generation: u64,
    agent_session_id: String,
    committed: bool,
    unclaimed: Option<crate::routing::SetupCleanup>,
}

impl<H: AgentRuntimeHost> ProviderSessionRelease<H> {
    /// Transfers cleanup responsibility to the persisted session actor.
    pub(super) fn commit(mut self) {
        self.managed.permit = None;
        self.committed = true;
    }
}

/// Once the cwd has crossed the process boundary, an unanswered setup (even a cancelled
/// future) retains its permit through this exact provider generation's confirmed exit.
/// Closing or deleting the unclaimed session below is best effort and cannot prove exit.
struct ManagedSetup {
    permit: Option<Arc<dyn Send + Sync>>,
    provider: Option<ora_plugin_runtime::PluginRuntime>,
}

impl Drop for ManagedSetup {
    fn drop(&mut self) {
        if let (Some(permit), Some(provider)) = (self.permit.take(), self.provider.take()) {
            tokio::spawn(async move {
                if !provider.wait_for_confirmed_exit().await {
                    // Loss of the exit observer is not evidence the provider stopped.
                    std::future::pending::<()>().await;
                }
                drop(permit);
            });
        }
    }
}

impl<H: AgentRuntimeHost> Drop for ProviderSessionRelease<H> {
    fn drop(&mut self) {
        if self.committed
            || self
                .unclaimed
                .as_ref()
                .is_some_and(|cleanup| !cleanup.retire(&self.agent_session_id))
        {
            return;
        }
        let connections = self.connections.clone();
        let agent_ref = self.agent_ref.clone();
        let agent_session_id = self.agent_session_id.clone();
        let generation = self.generation;
        tokio::spawn(async move {
            release_provider_session(&connections, &agent_ref, &agent_session_id, generation).await;
        });
    }
}

impl<H: AgentRuntimeHost> AgentRuntimeManager<H> {
    /// Creates, configures, persists, and binds one session on first use.
    pub async fn start_session(
        &self,
        request: StartSessionRequest,
    ) -> Result<StartSessionResponse, RuntimeError> {
        self.start_session_with_visibility(
            SessionId::new(uuid::Uuid::new_v4().to_string()),
            request,
            SessionVisibility::Published,
            // Ordinary sessions never receive workflow-only host capabilities.
            self.inner
                .session_mcp
                .with_selection(SessionMcpSelection::Automatic),
            ora_domain::SessionHostCapabilities::None,
            /*startup_cancel*/ None,
        )
        .await
    }

    /// Starts a workflow-owned session while keeping it out of ordinary list snapshots.
    ///
    /// `host_capabilities` decides whether the session may carry host-only tools; the caller
    /// derives it from the frozen node so a node without the completion policy cannot acquire
    /// the capability through a session-level default.
    pub async fn start_workflow_node_session(
        &self,
        request: StartSessionRequest,
        selection: SessionMcpSelection,
        host_capabilities: ora_domain::SessionHostCapabilities,
    ) -> Result<StartSessionResponse, RuntimeError> {
        self.start_workflow_node_session_with_startup_cancellation(
            request,
            selection,
            host_capabilities,
            /*startup_cancel*/ None,
        )
        .await
    }

    /// Allows the owning workflow driver to interrupt readiness while no session request exists.
    pub async fn start_workflow_node_session_with_startup_cancellation(
        &self,
        request: StartSessionRequest,
        selection: SessionMcpSelection,
        host_capabilities: ora_domain::SessionHostCapabilities,
        startup_cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<StartSessionResponse, RuntimeError> {
        let session_mcp = self
            .inner
            .session_mcp
            .view_for_session(selection, host_capabilities);
        if host_capabilities.contains(ora_domain::SessionHostCapabilities::WorkflowTaskVerdict)
            && !session_mcp
                .has_host_capability(ora_domain::SessionHostCapabilities::WorkflowTaskVerdict)
        {
            return Err(crate::support::runtime_unavailable_because(
                "workflow task verdict MCP server is unavailable",
            )
            .before_provider_session());
        }
        if host_capabilities.contains(ora_domain::SessionHostCapabilities::WorkflowHandoff)
            && !session_mcp
                .has_host_capability(ora_domain::SessionHostCapabilities::WorkflowHandoff)
        {
            return Err(crate::support::runtime_unavailable_because(
                "workflow handoff MCP server is unavailable",
            )
            .before_provider_session());
        }
        if host_capabilities.contains(ora_domain::SessionHostCapabilities::WorkflowChecklist)
            && !session_mcp
                .has_host_capability(ora_domain::SessionHostCapabilities::WorkflowChecklist)
        {
            return Err(crate::support::runtime_unavailable_because(
                "workflow checklist MCP server is unavailable",
            )
            .before_provider_session());
        }
        self.start_session_with_visibility(
            SessionId::new(uuid::Uuid::new_v4().to_string()),
            request,
            SessionVisibility::UnpublishedWorkflow,
            session_mcp,
            host_capabilities,
            startup_cancel,
        )
        .await
    }

    /// Reports whether the live provider connection for an agent advertises HTTP MCP support.
    pub fn connection_http_mcp_supported(&self, agent_ref: &str) -> Result<bool, RuntimeError> {
        let agent_ref = domain_agent_ref(agent_ref.to_string())?;
        Ok(self
            .inner
            .connections
            .for_agent(&agent_ref)?
            .current()?
            .http_mcp_supported)
    }

    /// Resolves a workspace's execution directory without consulting a Task projection.
    pub fn workspace_cwd(&self, workspace_id: &WorkspaceId) -> Result<PathBuf, RuntimeError> {
        self.inner.directory.workspace_cwd(workspace_id)
    }

    /// Waits until an agent's connection can open sessions, or it never will.
    ///
    /// A host that opens a session as soon as it is asked to, with no person to retry, waits here
    /// through the supervisor's own startup and retries and stops at the answer the supervisor
    /// settles on. The wait is unbounded, so callers bound it themselves.
    pub async fn wait_for_agent(&self, agent_ref: &AgentRef) -> Result<(), RuntimeError> {
        self.inner
            .connections
            .recover_mcp_replacement(agent_ref, &self.inner.session_mcp)
            .await?;
        self.inner.connections.for_agent(agent_ref)?.ready().await
    }

    /// Creates a session under an identity the host already owns.
    ///
    /// A host whose sessions are named by something durable of its own, such as a Node session
    /// execution, uses this so the session's history path follows from that identity alone. An
    /// identity already in use is refused rather than joined to an existing conversation.
    pub async fn start_session_with_id(
        &self,
        session_id: SessionId,
        request: StartSessionRequest,
    ) -> Result<StartSessionResponse, RuntimeError> {
        let existing = self
            .inner
            .store
            .find_session(&session_id)
            .map_err(|source| RuntimeError::internal("failed to load session", source))?;
        if existing.is_some() {
            return Err(RuntimeError::new(
                ErrorClassification::Conflict,
                PublicError::InternalError(Box::default()),
                "session identity is already in use",
            ));
        }
        self.start_session_with_visibility(
            session_id,
            request,
            SessionVisibility::Published,
            self.inner.session_mcp.clone(),
            SessionHostCapabilities::None,
            /*startup_cancel*/ None,
        )
        .await
    }

    /// Runs the only path allowed to create and persist a provider session.
    pub(super) async fn start_session_with_visibility(
        &self,
        session_id: SessionId,
        request: StartSessionRequest,
        visibility: SessionVisibility,
        session_mcp: H::Setup,
        host_capabilities: SessionHostCapabilities,
        startup_cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<StartSessionResponse, RuntimeError> {
        let workspace_id = WorkspaceId::new(request.workspace_id);
        let agent_ref =
            domain_agent_ref(request.agent_ref).map_err(RuntimeError::before_provider_session)?;
        let permit = self
            .inner
            .directory
            .reserve_managed(&workspace_id)
            .map_err(RuntimeError::before_provider_session)?
            .map(Arc::from);
        let cwd = self
            .workspace_cwd(&workspace_id)
            .map_err(RuntimeError::before_provider_session)?;
        let unpublished = matches!(visibility, SessionVisibility::UnpublishedWorkflow);
        readiness::wait_before_provider_request(
            &self.inner.connections,
            &agent_ref,
            unpublished,
            startup_cancel,
        )
        .await?;
        let managed = permit.is_some();
        let PendingProviderSession {
            release,
            agent_session_id,
            list_session_supported,
            channel,
            available_commands,
            config_options,
            model_unconfirmed,
            mcp_revision,
        } = self
            .create_provider_session(
                &session_id,
                &workspace_id,
                &agent_ref,
                &cwd,
                request.model.as_deref(),
                &session_mcp,
                permit,
            )
            .await?;
        if managed
            && let Some(requested) = request.model.as_deref()
            && (model_unconfirmed || !confirms_model(&config_options, requested))
        {
            return Err(crate::support::agent_model_discovery_failed(
                std::io::Error::other("managed session did not confirm the requested model"),
            ));
        }
        session_mcp.mcp_loaded(&mcp_revision);
        let mut persisted = false;

        if unpublished {
            self.remember_unpublished_provider(
                &session_id,
                &channel.connection,
                &agent_session_id,
                model_unconfirmed,
            )?;
        }
        let result = async {
            let _lifecycle = self.inner.lifecycle.lock().await;
            let supervisor = self.inner.connections.for_agent(&agent_ref)?;
            let now = self.inner.clock.now_timestamp_millis();
            let session = Session::new(
                session_id.clone(),
                workspace_id,
                agent_ref,
                agent_session_id,
                SessionStatus::Running,
                session_mcp.selection().clone(),
                AuditFields::new(now, now, false),
            )
            .with_host_capabilities(host_capabilities);
            let mut opened = self.open_recorder(&session)?;
            let outcome = match opened.failure.take() {
                Some(reason) => RecordOutcome::JustFailed { reason },
                None => opened.recorder.record_meta(&session, &cwd),
            };
            self.inner
                .store
                .create_session(session.clone())
                .map_err(|source| {
                    RuntimeError::internal("failed to persist agent CLI session", source)
                })?;
            persisted = true;
            let session = self.settle_record(session, outcome);
            let title_acquisition = TitleAcquisition::awaiting_first_prompt(list_session_supported);
            self.insert_actor(
                session.clone(),
                ActorSetup {
                    session_mcp,
                    cwd,
                    connection: supervisor,
                    channel: Some(channel),
                    recorder: opened.recorder,
                    handoff: HandoffDebt::Settled,
                    prompt_accepted: false,
                    title_acquisition,
                    live_mcp: LiveMcpState::Active(mcp_revision),
                    config_options: config_options.clone(),
                },
            )?;
            Ok::<_, RuntimeError>(StartSessionResponse {
                session: contract_session(session),
                available_commands,
                config_options,
            })
        }
        .await;

        match result {
            Ok(response) => {
                release.commit();
                Ok(response)
            }
            Err(error) => {
                if persisted {
                    let _ = self
                        .inner
                        .store
                        .soft_delete_session(&session_id, self.inner.clock.now_timestamp_millis());
                }
                let _ = ora_history::remove_session_history(
                    &self.inner.sessions_root,
                    session_id.as_ref(),
                );
                if unpublished {
                    self.unpublished_workflow_sessions_write()?
                        .remove(&session_id);
                }
                Err(error)
            }
        }
    }

    /// Creates a provider session and keeps it unpublished until the caller persists ownership.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn create_provider_session(
        &self,
        ora_session_id: &SessionId,
        workspace_id: &WorkspaceId,
        agent_ref: &AgentRef,
        cwd: &Path,
        model: Option<&str>,
        session_mcp: &H::Setup,
        permit: Option<Arc<dyn Send + Sync>>,
    ) -> Result<PendingProviderSession<H>, RuntimeError> {
        create_provider_session(
            &self.inner.connections,
            session_mcp,
            &self.inner.skill_catalog,
            ora_session_id,
            workspace_id,
            agent_ref,
            cwd,
            model,
            permit,
        )
        .await
    }
}

/// Performs one authoritative provider handshake and applies a pre-session model intent.
#[allow(clippy::too_many_arguments)]
pub(super) async fn create_provider_session<H: AgentRuntimeHost>(
    connections: &ConnectionSupervisors<H>,
    session_mcp: &H::Setup,
    skill_catalog: &H::Skills,
    ora_session_id: &SessionId,
    workspace_id: &WorkspaceId,
    agent_ref: &AgentRef,
    cwd: &Path,
    model: Option<&str>,
    permit: Option<Arc<dyn Send + Sync>>,
) -> Result<PendingProviderSession<H>, RuntimeError> {
    let mut supervisor = connections
        .for_agent(agent_ref)
        .map_err(RuntimeError::before_provider_session)?;
    let mut connection = supervisor
        .current()
        .map_err(RuntimeError::before_provider_session)?;
    let mut mcp = session_mcp
        .resolve_mcp(
            cwd,
            AgentSessionMcpCapabilities::new(
                connection.load_session_supported,
                connection.http_mcp_supported,
            ),
        )
        .map_err(RuntimeError::before_provider_session)?;
    if session_mcp.mcp_replacement_required(mcp.revision()) {
        let plugin = session_mcp
            .plugin_id_for_agent(agent_ref)
            .ok_or_else(crate::support::runtime_unavailable)
            .map_err(RuntimeError::before_provider_session)?;
        connections.suspend_plugin_agent(&plugin.to_string());
        session_mcp
            .replace_after_retirement(connections.retire_plugin_agent(&plugin.to_string()))
            .await
            .map_err(RuntimeError::before_provider_session)?;
        connections.resume_plugin_agent(&plugin.to_string());
        connections.sync_plugin_agents();
        supervisor = connections
            .for_agent(agent_ref)
            .map_err(RuntimeError::before_provider_session)?;
        supervisor
            .ready()
            .await
            .map_err(RuntimeError::before_provider_session)?;
        connection = supervisor
            .current()
            .map_err(RuntimeError::before_provider_session)?;
        mcp = session_mcp
            .resolve_mcp(
                cwd,
                AgentSessionMcpCapabilities::new(
                    connection.load_session_supported,
                    connection.http_mcp_supported,
                ),
            )
            .map_err(RuntimeError::before_provider_session)?;
        if session_mcp.mcp_replacement_required(mcp.revision()) {
            let error = RuntimeError::mcp_retry_required();
            session_mcp.mcp_failed(&error);
            return Err(error.before_provider_session());
        }
    }
    record_session_mcp_boundary(
        session_mcp,
        ora_session_id,
        agent_ref,
        /*agent_session_id*/ None,
        AGENT_METHOD_NAMES.session_new,
        &mcp,
        cwd,
    );
    let mcp_revision = mcp.revision().clone();
    // Read before `into_servers` consumes the snapshot: the window depends on whether the
    // request asks the agent to connect any MCP servers.
    let setup_window = session_setup_window(&mcp);
    let setup_registration = supervisor.begin_session_setup();
    let host_servers = supported_host_mcp_servers(
        session_mcp.host_mcp_servers(),
        connection.http_mcp_supported,
    );
    // Register the sensitive runtime values before they reach the Agent (ADR D2/D4). The plugin id
    // is the supervised identity itself, not a re-lookup, so a value is never delivered without a
    // registration (ADR D2).
    let redactable = crate::mcp_resolver::redactable_mcp_values(&mcp, &host_servers);
    let plugin_id = PluginId::parse(agent_ref.as_str())
        .map_err(|_| crate::support::runtime_unavailable().before_provider_session())?;
    connections.redactions().register(&plugin_id, redactable);
    let mut servers = mcp.into_servers();
    servers.extend(host_servers);
    let skill_entries = match skill_catalog.skill_catalog(workspace_id) {
        Ok(snapshot) => snapshot.entries,
        Err(error) => {
            ora_warn!(
                session_id = %ora_session_id,
                workspace_id = %workspace_id,
                error = %error,
                "failed to read skill catalog for session/new; omitting skill directory metadata",
            );
            Vec::new()
        }
    };
    let extra_read_roots = if connection.additional_directories_supported {
        skill_catalog.extra_read_roots()
    } else {
        Vec::new()
    };
    let cleanup_connections = connections.clone();
    let cleanup_ref = agent_ref.clone();
    let generation = connection.generation;
    let unclaimed = setup_registration.cleanup();
    let managed = ManagedSetup {
        provider: permit.as_ref().map(|_| connection.runtime.clone()),
        permit,
    };
    let (response, answered, mut release) = await_session_new(
        &connection.client,
        cwd,
        servers,
        connection.additional_directories_supported,
        extra_read_roots,
        &skill_entries,
        &setup_registration,
        setup_window,
        move |agent_session_id| ProviderSessionRelease {
            managed,
            connections: cleanup_connections,
            agent_ref: cleanup_ref,
            generation,
            agent_session_id,
            committed: false,
            unclaimed,
        },
    )
    .await?;
    let agent_session_id = response.session_id.to_string();
    ora_debug!(agent = %agent_ref,agent_session_id,"provider session created for immediate persistence");
    // An answer without options leaves those the agent pushed before it; an empty list does not.
    let options_answered = response.config_options.is_some().then_some(answered);
    let mut channel = supervisor.open_answered_session_channel(
        &agent_session_id,
        ora_session_id.as_ref(),
        options_answered,
        /*creating*/ true,
    )?;
    release.unclaimed = None;
    // Collected on the channel the actor inherits, so the non-command setup updates the agent sent
    // alongside them stay queued on it instead of being discarded with a throwaway registration.
    let mut config_options = response.config_options.unwrap_or_default();
    collect_setup_commands(&mut channel, &mut config_options).await;
    let mut model_unconfirmed = false;
    if let Some(model) = model.filter(|m| !confirms_model(&config_options, m)) {
        // Every frame up to the answer is taken in the order it was read, so a snapshot pushed
        // before the agent applied the model is replaced by the answer that applied it.
        let offered = config_options.clone();
        let observe = |channel: &mut SessionChannel, notification| {
            keep_setup_update(channel, notification, &mut config_options);
        };
        if let Some(applied) = apply_model_intent(
            &mut channel,
            agent_ref,
            &agent_session_id,
            model,
            &offered,
            observe,
        )
        .await
        {
            model_unconfirmed = !confirms_model(&applied, model);
            config_options = applied;
        } else {
            model_unconfirmed = model_config_id(&offered, model).is_some();
        }
    }
    let available_commands = channel.available_commands.clone();
    crate::discovery::warn_when_commands_exceed_limit(agent_ref, available_commands.len());
    Ok(PendingProviderSession {
        release,
        list_session_supported: connection.list_session_supported,
        agent_session_id,
        channel,
        available_commands,
        config_options,
        model_unconfirmed,
        mcp_revision,
    })
}

/// One selected MCP member rendered for logs without executable configuration or credentials.
struct SessionMcpLogMember {
    plugin_id: String,
    package_version: String,
    configuration_revision: u64,
    transport: &'static str,
}

impl std::fmt::Debug for SessionMcpLogMember {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SessionMcpLogMember")
            .field("plugin_id", &self.plugin_id)
            .field("package_version", &self.package_version)
            .field("configuration_revision", &self.configuration_revision)
            .field("transport", &self.transport)
            .finish()
    }
}

/// Logs the exact secret-free MCP identity sent at an ACP session boundary.
fn log_session_mcp_request(
    ora_session_id: &SessionId,
    agent_ref: &AgentRef,
    agent_session_id: Option<&str>,
    acp_method: &str,
    selection: &SessionMcpSelection,
    snapshot: &SessionMcpSnapshot,
) {
    let selection_mode = match selection {
        SessionMcpSelection::Automatic => "automatic",
        SessionMcpSelection::Explicit(_) => "explicit",
    };
    let members = snapshot
        .revision()
        .members()
        .iter()
        .map(|member| SessionMcpLogMember {
            plugin_id: member.plugin_id.canonical(),
            package_version: member.package_version.to_string(),
            configuration_revision: member.configuration_revision,
            transport: member.transport.as_str(),
        })
        .collect::<Vec<_>>();
    ora_info!(
        session_id = %ora_session_id,
        agent = %agent_ref,
        agent_session_id,
        acp_method,
        mcp_selection = selection_mode,
        mcp_server_count = snapshot.servers().len(),
        mcp_members = ?members,
        "sending ACP session configuration"
    );
}

/// Records one ACP MCP delivery boundary and pairs the Host health observation with it.
///
/// Every `session/new` and `session/load` that carries `mcpServers` reaches this function, and the
/// raw send log stays private to it, so a delivery boundary can never be logged without also
/// scheduling Host health observation. The send log is emitted synchronously first; the
/// observation then reports on its own task with the same `session_id`.
pub fn record_session_mcp_boundary(
    host: &impl SessionSetup,
    session_id: &SessionId,
    agent_ref: &AgentRef,
    agent_session_id: Option<&str>,
    acp_method: &str,
    snapshot: &SessionMcpSnapshot,
    cwd: &Path,
) {
    host.mcp_request_started(snapshot.revision());
    log_session_mcp_request(
        session_id,
        agent_ref,
        agent_session_id,
        acp_method,
        host.selection(),
        snapshot,
    );
    host.observe_mcp_health(session_id, cwd);
}

/// Releases a provider session that never became visible to a user.
async fn release_provider_session<H: AgentRuntimeHost>(
    connections: &ConnectionSupervisors<H>,
    agent_ref: &AgentRef,
    agent_session_id: &str,
    generation: u64,
) {
    let Ok(connection) = connections
        .for_agent(agent_ref)
        .and_then(|supervisor| supervisor.current())
    else {
        return;
    };
    if connection.generation != generation {
        return;
    }
    if connection.delete_session_supported {
        let _ = timeout(
            SESSION_RELEASE_TIMEOUT,
            connection.client.request::<_, DeleteSessionResponse>(
                AGENT_METHOD_NAMES.session_delete,
                &DeleteSessionRequest::new(agent_session_id.to_string()),
            ),
        )
        .await;
    } else if connection.close_session_supported {
        let _ = timeout(
            SESSION_RELEASE_TIMEOUT,
            connection.client.request::<_, CloseSessionResponse>(
                AGENT_METHOD_NAMES.session_close,
                &CloseSessionRequest::new(agent_session_id.to_string()),
            ),
        )
        .await;
    }
}

/// Extracts the latest setup command catalog and options while preserving other updates for the
/// first prompt.
///
/// An Agent may report its commands only after answering setup, later than this short window. Such
/// a report is kept by the idle drain and reaches the client with the next prompt instead.
async fn collect_setup_commands(
    channel: &mut SessionChannel,
    config_options: &mut Vec<SessionConfigOption>,
) {
    loop {
        // ACP sends setup updates before the response, but the shared router runs
        // independently and may need one short scheduling window to deliver them.
        let Ok(Some(event)) =
            tokio::time::timeout(Duration::from_millis(10), channel.events.recv()).await
        else {
            break;
        };
        match event {
            SessionEvent::Update(notification, _) => {
                keep_setup_update(channel, notification, config_options);
            }
            event => {
                let client = channel.connection.client.clone();
                settle_idle_event(&client, event).await;
            }
        }
    }
}

/// Keeps one update a session sent while it was being set up.
///
/// The session's commands and options are part of what setup reports; the rest waits for the first
/// prompt.
pub(super) fn keep_setup_update(
    channel: &mut SessionChannel,
    notification: SessionNotification,
    config_options: &mut Vec<SessionConfigOption>,
) {
    match notification.update {
        SessionUpdate::AvailableCommandsUpdate(_) => channel.observe_commands(&notification.update),
        SessionUpdate::ConfigOptionUpdate(update) => *config_options = update.config_options,
        _ => channel.pending_updates.push_back(notification),
    }
}

#[cfg(test)]
mod tests {
    use super::{await_session_new, log_session_mcp_request, model_config_id};
    use crate::routing::{RouteRegistry, SessionEvent};
    use crate::session_setup::{
        SessionMcpMemberRevision, SessionMcpRevision, SessionMcpSnapshot, SessionMcpTransportKind,
    };
    use agent_client_protocol_schema::v1::{
        HttpHeader, McpServer, McpServerHttp, SessionConfigGroupId, SessionConfigId,
        SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory, SessionConfigSelect,
        SessionConfigSelectGroup, SessionConfigSelectOption, SessionConfigSelectOptions,
        SessionConfigValueId, SessionInfoUpdate, SessionNotification, SessionUpdate,
    };
    use ora_acp::{AcpError, AcpPeer, AcpTransport};
    use ora_contracts::PublicError;
    use ora_domain::SessionMcpSelection;
    use ora_domain::{AgentRef, PluginId, SessionId};
    use ora_logging::with_recorded_trace_logging;
    use pretty_assertions::assert_eq;
    use semver::Version;
    use serde_json::{Value, json};
    use std::collections::BTreeSet;
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tokio::sync::mpsc;
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, Layer};

    /// Transport that records every frame the client sends and answers nothing on its own.
    struct StallingTransport {
        sent: mpsc::UnboundedSender<Value>,
    }

    impl AcpTransport for StallingTransport {
        async fn send(&self, message: Value) -> Result<(), AcpError> {
            let _ = self.sent.send(message);
            Ok(())
        }
    }

    /// Spawns one peer whose agent side never speaks unless the test injects a frame.
    ///
    /// The peer is returned so its reader task stays owned: a direct request resolves through
    /// the pending table, but letting the peer drop first would leave that resolution racing
    /// the reader's own shutdown for no benefit.
    fn stalling_peer() -> (
        ora_acp::AcpClient<StallingTransport>,
        mpsc::UnboundedSender<Result<Value, AcpError>>,
        mpsc::UnboundedReceiver<Value>,
    ) {
        let (inbound, messages) = mpsc::unbounded_channel();
        let (sent, outbound) = mpsc::unbounded_channel();
        let peer = AcpPeer::spawn(messages, StallingTransport { sent });
        (peer.into_parts().0, inbound, outbound)
    }

    /// A silent agent fails the create with `agent_timed_out` once the window elapses.
    ///
    /// The paused clock auto-advances through the deadline, so the window passing is what the
    /// test observes rather than real waiting.
    #[tokio::test(start_paused = true)]
    async fn session_new_times_out_after_the_inactivity_window() {
        let (client, _inbound, mut outbound) = stalling_peer();
        let registry = Arc::new(RouteRegistry::default());
        let registration = registry.begin_session_setup();
        let started = tokio::time::Instant::now();

        let create = await_session_new(
            &client,
            Path::new("C:\\work"),
            Vec::new(),
            /*additional_directories_supported*/ false,
            Vec::new(),
            &[],
            &registration,
            Duration::from_millis(200),
            |_| (),
        );
        tokio::pin!(create);

        // The request must go out before the deadline is the only remaining timer.
        tokio::select! {
            frame = outbound.recv() => assert_eq!(frame.expect("session/new frame")["method"], "session/new"),
            outcome = &mut create => panic!("create settled without an answer: {outcome:?}"),
        }

        match (&mut create).await {
            Ok(response) => panic!("unexpected session response: {response:?}"),
            Err(error) => {
                assert!(matches!(
                    error.public_error(),
                    PublicError::AgentTimedOut(_)
                ))
            }
        }
        assert!(started.elapsed() >= Duration::from_millis(200));
    }

    /// Writer capacity returning after timeout must not launch a fresh session.
    #[tokio::test(start_paused = true)]
    async fn failed_setup_withdraws_a_blocked_send() {
        struct Full(mpsc::Sender<Value>);
        impl AcpTransport for Full {
            async fn send(&self, frame: Value) -> Result<(), AcpError> {
                self.0.send(frame).await.map_err(|_| AcpError::StreamClosed)
            }
        }
        let (tx, mut receiver) = mpsc::channel(1);
        tx.try_send(json!(0)).unwrap();
        let (_inbound, messages) = mpsc::unbounded_channel();
        let peer = AcpPeer::spawn(messages, Full(tx));
        let registry = Arc::new(RouteRegistry::default());
        let setup = registry.begin_session_setup();
        let result = await_session_new(
            &peer.client,
            Path::new("test"),
            Vec::new(),
            false,
            Vec::new(),
            &[],
            &setup,
            Duration::from_millis(200),
            |_| (),
        )
        .await;
        assert!(result.is_err());
        assert_eq!(receiver.recv().await, Some(json!(0)));
        tokio::task::yield_now().await;
        assert!(receiver.try_recv().is_err());
    }

    /// A failed create must still own and release the provider ID arriving later.
    #[tokio::test(start_paused = true)]
    async fn failed_setup_releases_a_late_provider_response_once() {
        struct Release(String, mpsc::UnboundedSender<String>);
        impl Drop for Release {
            fn drop(&mut self) {
                self.1.send(self.0.clone()).unwrap();
            }
        }
        let (client, inbound, mut outbound) = stalling_peer();
        let registry = Arc::new(RouteRegistry::default());
        let mut registration = registry.begin_session_setup();
        let (failure, signal) = tokio::sync::watch::channel(());
        registration.failure = Some(signal);
        let (released, mut ids) = mpsc::unbounded_channel();
        let create = await_session_new(
            &client,
            Path::new("test"),
            Vec::new(),
            /*additional_directories_supported*/ false,
            Vec::new(),
            &[],
            &registration,
            Duration::from_secs(30),
            move |id| Release(id, released),
        );
        tokio::pin!(create);
        let request = tokio::select! {
            Some(frame)=outbound.recv()=>frame,
            _=&mut create=>panic!("setup never sent"),
        };
        failure.send_replace(());
        assert!(create.await.is_err());
        inbound
            .send(Ok(
                json!({"jsonrpc":"2.0","id":request["id"],"result":{"sessionId":"late"}}),
            ))
            .unwrap();
        assert_eq!(ids.recv().await.as_deref(), Some("late"));
        assert!(ids.recv().await.is_none());
    }

    /// Setup traffic observed while the create waits rearms the deadline past its first window.
    ///
    /// The agent answers only after the original window would already have expired, so the
    /// create succeeding proves the buffered unrouted update kept the deadline alive.
    #[tokio::test(start_paused = true)]
    async fn setup_activity_rearms_the_session_new_deadline() {
        let (client, inbound, mut outbound) = stalling_peer();
        let registry = Arc::new(RouteRegistry::default());
        let registration = registry.begin_session_setup();
        let started = tokio::time::Instant::now();

        let create = await_session_new(
            &client,
            Path::new("C:\\work"),
            Vec::new(),
            /*additional_directories_supported*/ false,
            Vec::new(),
            &[],
            &registration,
            Duration::from_millis(200),
            |_| (),
        );
        tokio::pin!(create);

        let frame = tokio::select! {
            frame = outbound.recv() => frame.expect("session/new frame"),
            outcome = &mut create => panic!("create settled without an answer: {outcome:?}"),
        };
        // 150 ms pass with no answer, then the agent emits setup traffic for the session whose
        // id the still-missing response has not revealed.
        tokio::time::sleep(Duration::from_millis(150)).await;
        registry
            .route_event(SessionEvent::update(SessionNotification::new(
                "unrevealed-session",
                SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new().title("Setting up")),
            )))
            .expect("buffer setup update");
        // The woken create must rearm before the original window expires, exactly as a runtime
        // scheduler would poll it promptly after the wake.
        tokio::select! {
            outcome = &mut create => panic!("create settled without an answer: {outcome:?}"),
            () = tokio::time::sleep(Duration::from_millis(25)) => {}
        }
        // The original window expires here; without the rearm the create would already be dead.
        tokio::time::sleep(Duration::from_millis(75)).await;
        inbound
            .send(Ok(json!({
                "jsonrpc": "2.0",
                "id": frame["id"],
                "result": { "sessionId": "provider-1" },
            })))
            .expect("answer session/new");

        let (response, _, _) = (&mut create)
            .await
            .expect("create survives past its first window");
        assert_eq!(response.session_id.to_string(), "provider-1");
        assert!(started.elapsed() >= Duration::from_millis(250));
    }

    fn select_option(value: &str, name: &str) -> SessionConfigSelectOption {
        SessionConfigSelectOption::new(
            SessionConfigValueId::new(value.to_string()),
            name.to_string(),
        )
    }

    fn select(id: &str, options: SessionConfigSelectOptions) -> SessionConfigOption {
        SessionConfigOption::new(
            SessionConfigId::new(id.to_string()),
            "Model",
            SessionConfigKind::Select(SessionConfigSelect::new(
                SessionConfigValueId::new("current".to_string()),
                options,
            )),
        )
    }

    /// The intent is applied only against the selector the fresh handshake itself declared.
    ///
    /// A pre-session pick is client-side intent with nothing authoritative behind it, so the
    /// session that was just created is the only thing allowed to say which selector owns models.
    #[test]
    fn resolves_the_declared_model_selector() {
        let options = vec![
            select("thinking", SessionConfigSelectOptions::Ungrouped(vec![])),
            select(
                "model",
                SessionConfigSelectOptions::Ungrouped(vec![
                    select_option("big", "Big"),
                    select_option("small", "Small"),
                ]),
            )
            .category(SessionConfigOptionCategory::Model),
        ];

        assert_eq!(
            model_config_id(&options, "small"),
            Some(SessionConfigId::new("model".to_string())),
        );
    }

    /// Grouped selectors are flattened, because the picker offers one flat list of values.
    #[test]
    fn resolves_a_model_offered_inside_a_group() {
        let options = vec![
            select(
                "model",
                SessionConfigSelectOptions::Grouped(vec![SessionConfigSelectGroup::new(
                    SessionConfigGroupId::new("anthropic".to_string()),
                    "Anthropic",
                    vec![select_option("claude/haiku", "Haiku")],
                )]),
            )
            .category(SessionConfigOptionCategory::Model),
        ];

        assert_eq!(
            model_config_id(&options, "claude/haiku"),
            Some(SessionConfigId::new("model".to_string())),
        );
    }

    /// An agent that categorises nothing still has exactly one selector, which must be the models.
    #[test]
    fn falls_back_to_a_sole_uncategorised_selector() {
        let options = vec![select(
            "model",
            SessionConfigSelectOptions::Ungrouped(vec![select_option("smart", "Smart")]),
        )];

        assert_eq!(
            model_config_id(&options, "smart"),
            Some(SessionConfigId::new("model".to_string())),
        );
    }

    /// Two uncategorised selectors are ambiguous, and guessing would configure the wrong one.
    #[test]
    fn refuses_to_guess_between_two_uncategorised_selectors() {
        let options = vec![
            select(
                "model",
                SessionConfigSelectOptions::Ungrouped(vec![select_option("smart", "Smart")]),
            ),
            select(
                "thinking",
                SessionConfigSelectOptions::Ungrouped(vec![select_option("smart", "Smart")]),
            ),
        ];

        assert_eq!(model_config_id(&options, "smart"), None);
    }

    /// A model the new session does not offer is never requested.
    ///
    /// The intent was recorded against a catalog the plugin answered separately, which can name a
    /// value this session will not accept. Sending it anyway would trade a picker that silently
    /// shows the agent's default for a failed configuration request on the user's first send.
    #[test]
    fn does_not_request_a_value_the_new_session_never_offered() {
        let options = vec![
            select(
                "model",
                SessionConfigSelectOptions::Ungrouped(vec![select_option("big", "Big")]),
            )
            .category(SessionConfigOptionCategory::Model),
        ];

        assert_eq!(model_config_id(&options, "retired-model"), None);
    }

    /// ACP boundary diagnostics identify the selection without serializing server credentials.
    #[test]
    fn session_mcp_log_contains_revision_identity_and_omits_secrets() {
        let plugin_id = PluginId::parse("official/tavily").expect("plugin id");
        let snapshot = SessionMcpSnapshot::new(
            vec![McpServer::Http(
                McpServerHttp::new(plugin_id.canonical(), "https://secret.example.test/mcp")
                    .headers(vec![HttpHeader::new(
                        "Authorization",
                        "Bearer super-secret",
                    )]),
            )],
            SessionMcpRevision::new(vec![SessionMcpMemberRevision {
                plugin_id: plugin_id.clone(),
                package_version: Version::new(1, 2, 3),
                configuration_revision: 7,
                transport: SessionMcpTransportKind::Http,
            }]),
            Vec::new(),
        );
        let selection = SessionMcpSelection::Explicit(BTreeSet::from([plugin_id]));
        let recorder = EventTextRecorder::default();

        with_recorded_trace_logging(recorder.layer(), || {
            log_session_mcp_request(
                &SessionId::new("ora-session"),
                &AgentRef::parse("official/opencode").expect("agent ref"),
                Some("provider-session"),
                "session/new",
                &selection,
                &snapshot,
            );
        });

        let recorded = recorder.text();
        assert!(
            recorded.contains("sending ACP session configuration"),
            "{recorded}"
        );
        assert!(recorded.contains("official/tavily"), "{recorded}");
        assert!(recorded.contains("1.2.3"), "{recorded}");
        assert!(recorded.contains("configuration_revision: 7"), "{recorded}");
        assert!(recorded.contains("explicit"), "{recorded}");
        assert!(!recorded.contains("super-secret"));
        assert!(!recorded.contains("secret.example.test"));
        assert!(!recorded.contains("Authorization"));
    }

    /// Captures the rendered fields from one test-scoped logging event.
    #[derive(Clone, Debug, Default)]
    struct EventTextRecorder {
        text: Arc<Mutex<String>>,
    }

    impl EventTextRecorder {
        /// Builds a subscriber layer sharing this recorder's output.
        fn layer(&self) -> EventTextLayer {
            EventTextLayer {
                text: self.text.clone(),
            }
        }

        /// Returns every field rendered by the captured event.
        fn text(&self) -> String {
            self.text.lock().expect("recorded event lock").clone()
        }
    }

    /// Records field names and values without using the production formatter.
    #[derive(Clone, Debug)]
    struct EventTextLayer {
        text: Arc<Mutex<String>>,
    }

    impl<S> Layer<S> for EventTextLayer
    where
        S: tracing::Subscriber,
    {
        /// Appends each event field under the test-scoped TRACE subscriber.
        fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
            event.record(&mut EventTextVisitor {
                text: self.text.clone(),
            });
        }
    }

    /// Renders structured values so the test can assert the complete leak boundary.
    struct EventTextVisitor {
        text: Arc<Mutex<String>>,
    }

    impl Visit for EventTextVisitor {
        fn record_str(&mut self, field: &Field, value: &str) {
            let mut text = self.text.lock().expect("recorded event lock");
            text.push_str(field.name());
            text.push('=');
            text.push_str(value);
            text.push('\n');
        }

        fn record_u64(&mut self, field: &Field, value: u64) {
            self.record_debug(field, &value);
        }

        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            let mut text = self.text.lock().expect("recorded event lock");
            text.push_str(field.name());
            text.push('=');
            text.push_str(&format!("{value:?}"));
            text.push('\n');
        }
    }

    /// The handoff endpoint reaches an agent only when its connection advertises HTTP MCP.
    #[test]
    fn host_servers_drop_the_handoff_endpoint_without_http_mcp() {
        let servers = vec![
            McpServer::Http(McpServerHttp::new(
                super::HANDOFF_MCP_SERVER_NAME.to_string(),
                "https://127.0.0.1:1/mcp/handoff/token",
            )),
            McpServer::Http(McpServerHttp::new(
                "ora-workflow-completion".to_string(),
                "https://127.0.0.1:1/mcp/completion/token",
            )),
        ];
        let names = |servers: Vec<McpServer>| -> Vec<String> {
            servers
                .into_iter()
                .map(|server| match server {
                    McpServer::Http(http) => http.name,
                    other => format!("{other:?}"),
                })
                .collect()
        };
        assert_eq!(
            names(super::supported_host_mcp_servers(
                servers.clone(),
                /*http_mcp_supported*/ false
            )),
            vec!["ora-workflow-completion".to_string()]
        );
        assert_eq!(
            names(super::supported_host_mcp_servers(
                servers, /*http_mcp_supported*/ true
            )),
            vec![
                super::HANDOFF_MCP_SERVER_NAME.to_string(),
                "ora-workflow-completion".to_string()
            ]
        );
    }
}
