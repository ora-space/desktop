//! ACP agent runtime shared by every Ora host.
//!
//! The runtime owns ACP session semantics: connection supervision, routing and backpressure, the
//! serialized session actor, prompt inactivity retry, recording, switching, and handoff. Hosts
//! supply storage, plugin processes, session setup, event delivery, and Workspace directories
//! through the traits in [`host`](AgentRuntimeHost).

mod actor;
mod attach;
mod clock;
mod command;
mod config_changes;
mod connection;
mod discovery;
mod end_cause;
mod error;
mod events;
mod handoff;
mod history;
mod host;
mod limits;
mod load;
mod manager_startup;
mod mcp_resolver;
mod memory_host;
mod model_config;
mod operations;
mod plugin_agent;
mod prompt;
mod prompt_liveness;
mod prompt_permissions;
mod prompt_retry;
mod prompt_wait;
mod record;
mod replay;
mod resend_settle;
mod restart_circuit;
mod routing;
mod scheduling;
mod session_config;
mod session_followers;
mod session_setup;
mod skill_catalog;
mod start;
mod stream;
mod subagent_update;
mod support;
mod suspend;
mod title_acquisition;
mod tool_timing;
mod turn_cancel;
mod turn_failure;

#[cfg(feature = "test-support")]
mod test_support;

#[cfg(test)]
mod history_tests;
#[cfg(test)]
mod host_start_tests;
#[cfg(test)]
mod load_tests;
#[cfg(test)]
mod test_host;
#[cfg(test)]
mod turn_failure_tests;

pub use end_cause::{PromptEndCause, PromptEndReport};
pub use error::{ErrorClassification, RuntimeError, SharedError};
pub use host::{
    AgentAttach, AgentPluginAttachment, AgentRuntimeHost, RuntimeEvents, SessionSetup,
    SessionStore, SkillCatalogEntry, SkillCatalogSnapshot, SkillCatalogSource, WorkspaceDirectory,
};
pub use mcp_resolver::{
    EligibleMcpMember, InstalledMcpCandidate, McpConfigurationEligibility, SessionMcpCatalog,
    SessionMcpConfigurationSource, SessionMcpError, SessionMcpErrorCode, effective_members,
    find_eligible_member, resolve_session_mcp, resolve_session_mcp_revision,
    revalidate_stdio_command,
};
pub use memory_host::{MemorySessionStore, MissingSession, NoSessionMcp, NoSkillCatalog};
pub use model_config::model_selector;
pub use operations::AgentRuntime;
pub use session_setup::{
    AgentSessionBarrier, AgentSessionBarriers, AgentSessionMcpCapabilities, BarrierGuard,
    BarrierReason, SessionMcpMemberRevision, SessionMcpRevision, SessionMcpSnapshot,
    SessionMcpTransportKind,
};
pub use skill_catalog::SKILL_DIRECTORIES_META_KEY;
pub use start::record_session_mcp_boundary;
pub use stream::SessionEventStream;

use attach::RebuiltBinding;
use clock::SystemClock;
use command::RuntimeCommand;
use handoff::HandoffDebt;
use history::{LocalHistoryClock, RecordOutcome, SessionRecorder};
use limits::*;
pub use prompt::AttemptInstruction;
use prompt::RecordedTurn;
use session_setup::LiveMcpState;
use support::*;
use title_acquisition::TitleAcquisition;

use agent_client_protocol_schema::v1::{ContentBlock, MessageId, SessionConfigOption};
use connection::{ConnectionStatus, ConnectionSupervisor, ConnectionSupervisors};
use ora_contracts::{
    CancelSessionPromptRequest, CancelSessionPromptResponse, DeleteSessionResponse,
    LoadSessionEvent, LoadSessionRequest, PromptSessionEvent, PromptSessionRequest,
    RespondToPermissionRequest, RespondToPermissionResponse, StartSessionRequest,
    StartSessionResponse, StopSessionRequest, StopSessionResponse, SwitchSessionAgentRequest,
    SwitchSessionAgentResponse,
};
use ora_contracts::{EmptyErrorParams, PublicError};
use ora_domain::{
    AgentRef, HistoryState, PromptInactivityPolicy, Session, SessionId, SessionMcpSelection,
    SessionStatus, SessionTitle, WorkspaceId,
};
use ora_history::{HandoffReason, read_session_history};
use ora_logging::{ora_debug, ora_warn};
use ora_plugin_lifecycle::RedactionRegistry;
use ora_scheduler::Scheduler;
use routing::SessionChannel;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
#[cfg(feature = "test-support")]
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// Coordinates one serialized actor per Ora session on its selected supervised CLI connection.
pub struct AgentRuntimeManager<H: AgentRuntimeHost> {
    inner: Arc<ManagerInner<H>>,
}

impl<H: AgentRuntimeHost> Clone for AgentRuntimeManager<H> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

struct ManagerInner<H: AgentRuntimeHost> {
    store: H::Store,
    directory: H::Directory,
    actors: RwLock<HashMap<SessionId, RuntimeActorHandle>>,
    /// Workflow sessions stay unpublished here until their durable node-run binding exists.
    unpublished_workflow_sessions: RwLock<HashSet<SessionId>>,
    lifecycle: tokio::sync::Mutex<()>,
    next_operation_id: AtomicU64,
    connections: ConnectionSupervisors<H>,
    sessions_root: PathBuf,
    session_mcp: H::Setup,
    skill_catalog: H::Skills,
    barriers: Arc<AgentSessionBarriers>,
    clock: SystemClock,
    scheduler: Scheduler,
    events: H::Events,
    /// E2E-only inactivity windows; `None` keeps the production constant schedule.
    #[cfg(feature = "test-support")]
    prompt_inactivity_windows: RwLock<Option<&'static [Duration]>>,
}

#[derive(Clone)]
struct RuntimeActorHandle {
    commands: mpsc::UnboundedSender<RuntimeCommand>,
    /// Shared with the actor so a turn cancel is seen before the prompt write and by the watchdog.
    turn_cancel: Arc<turn_cancel::TurnCancelState>,
}

struct RuntimeActor<H: AgentRuntimeHost> {
    cleanup_outcomes: HashMap<u64, Result<(), RuntimeError>>,
    session: Session,
    cwd: PathBuf,
    repository: H::Store,
    clock: SystemClock,
    connection: ConnectionSupervisor,
    channel: Option<SessionChannel>,
    commands: command::CommandQueue,
    recorder: SessionRecorder<H::Events>,
    sessions_root: PathBuf,
    /// Opens provider sessions when a prompt needs one this actor does not hold.
    connections: ConnectionSupervisors<H>,
    /// Whether the current provider binding still has to be told the conversation.
    ///
    /// A binding is established eagerly but told lazily, so this is answered from the record when
    /// the actor opens and settled once a prompt carries the transcript across.
    handoff: HandoffDebt,
    /// A provider session built to replace one that could not be restored, not yet in the row.
    rebuilt_binding: Option<RebuiltBinding<H>>,
    /// Whether this channel came from `session/load` and has not served a successful prompt yet.
    load_restoration: attach::LoadRestoration,
    /// What the provider this actor is attached to last reported as its configuration.
    ///
    /// Held rather than recorded because it describes the provider serving the conversation right
    /// now, not what was said in it. A load answers with it so that "this session reports options"
    /// means "this session is attached" — the client decides between configuring the live session
    /// and offering the agent's own catalog on exactly that, and inferring it from a stale absence
    /// would silently drop a model chosen for a session that could already have been told.
    reported_config_options: Vec<SessionConfigOption>,
    /// Whether this actor held a provider when it last looked, so that gaining or losing one is
    /// announced once, between operations.
    held_provider: bool,
    /// Whether the current provider session last reported more commands than shown, so each excess is
    /// logged once.
    commands_exceed_limit: bool,
    scheduler: Scheduler,
    events: H::Events,
    title_acquisition: TitleAcquisition,
    command_sender: mpsc::WeakUnboundedSender<RuntimeCommand>,
    session_mcp: H::Setup,
    skill_catalog: H::Skills,
    announced_skills: Option<skill_catalog::AnnouncedSkills>,
    barriers: Arc<AgentSessionBarriers>,
    live_mcp: LiveMcpState,
    turn_cancel: Arc<turn_cancel::TurnCancelState>,
    /// E2E-only schedule copied from the manager; production uses the shared constant.
    #[cfg(feature = "test-support")]
    test_prompt_inactivity_windows: Option<&'static [Duration]>,
    #[cfg(test)]
    exit_probe: Option<oneshot::Sender<()>>,
}

/// Controls whether a newly persisted session is visible before an owning workflow row commits.
#[derive(Clone, Copy)]
enum SessionVisibility {
    Published,
    UnpublishedWorkflow,
}

/// Groups the fixed dependencies the agent runtime is constructed from.
pub struct AgentRuntimeSetup<H: AgentRuntimeHost> {
    /// Owns the processes behind plugin-provided agents and the set of installed packages.
    pub attach: Arc<H::Attach>,
    /// Shared redaction registry, delivered into the plugin-log pipeline and registered into
    /// before a sensitive value reaches a plugin (ADR D2).
    pub redactions: RedactionRegistry,
    pub store: H::Store,
    pub directory: H::Directory,
    /// Resolves session MCP with the automatic selection; sessions narrow it to their own.
    pub session_setup: H::Setup,
    /// Supplies available Skills and readable Skill roots for session prompts and ACP setup.
    pub skill_catalog: H::Skills,
    pub events: H::Events,
    /// Neutral directory agent plugins start in before any session names a Workspace.
    pub home_directory: PathBuf,
    /// Root of Ora's session history records.
    pub sessions_root: PathBuf,
    pub scheduler: Scheduler,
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
        let session_mcp = self
            .inner
            .session_mcp
            .view_for_session(selection, host_capabilities);
        if host_capabilities == ora_domain::SessionHostCapabilities::WorkflowTaskVerdict
            && session_mcp.host_mcp_servers().is_empty()
        {
            return Err(crate::support::runtime_unavailable_because(
                "workflow task verdict MCP server is unavailable",
            ));
        }
        self.start_session_with_visibility(
            SessionId::new(uuid::Uuid::new_v4().to_string()),
            request,
            SessionVisibility::UnpublishedWorkflow,
            session_mcp,
            host_capabilities,
        )
        .await
    }

    /// Reconciles supervised agent connections with the currently installed plugin set.
    ///
    /// Every plugin operation that changes which packages exist calls this, so installs and
    /// uninstalls are reflected in the agent picker and in session routing without a restart.
    pub fn sync_plugin_agents(&self) {
        self.inner.connections.sync_plugin_agents();
    }

    /// Reports what one agent offers before any session exists.
    ///
    /// Discovery is delegated to the plugin on demand and is never cached by Ora.
    pub(crate) async fn discover_agent(
        &self,
        request: ora_contracts::DiscoverAgentRequest,
    ) -> Result<ora_contracts::DiscoverAgentResponse, RuntimeError> {
        let workspace_id = WorkspaceId::new(request.workspace_id);
        let cwd = self.workspace_cwd(&workspace_id)?;
        let agent_ref = domain_agent_ref(request.agent_ref)?;
        let connection = self.inner.connections.for_agent(&agent_ref)?.current()?;
        let scope = if request.include_commands {
            plugin_agent::DiscoveryScope::ModelsAndCommands {
                skills: skill_catalog::discovery_skills(&self.inner.skill_catalog, &workspace_id),
            }
        } else {
            plugin_agent::DiscoveryScope::Models
        };
        let discovered = plugin_agent::discover(&connection.runtime, &cwd, scope)
            .await
            .map_err(agent_model_discovery_failed)?;
        Ok(discovery::response(&agent_ref, discovered))
    }

    /// Reports the live ACP handshake status of every supervised agent runtime.
    ///
    /// The set is whatever this installation actually supervises, not a fixed list: an agent
    /// contributed by a plugin appears here exactly like a built-in one.
    pub(crate) fn agent_runtime_status(&self) -> ora_contracts::GetAgentRuntimeStatusResponse {
        ora_contracts::GetAgentRuntimeStatusResponse {
            statuses: self
                .inner
                .connections
                .statuses()
                .into_iter()
                .map(|(agent_ref, status)| ora_contracts::AgentRuntimeStatus {
                    agent_ref: agent_ref.into(),
                    status: match status {
                        ConnectionStatus::Ready => ora_contracts::AgentStatus::Ready,
                        ConnectionStatus::Starting => ora_contracts::AgentStatus::Starting,
                        ConnectionStatus::Unavailable => ora_contracts::AgentStatus::Unavailable,
                        ConnectionStatus::Failing => ora_contracts::AgentStatus::Failing,
                    },
                })
                .collect(),
        }
    }

    /// Locks first-title acquisition so a later agent title cannot overwrite a user rename.
    ///
    /// Missing actors are a no-op: restored sessions already start with acquisition disabled.
    pub async fn adopt_user_title(
        &self,
        session_id: &str,
        title: SessionTitle,
    ) -> Result<(), RuntimeError> {
        let session_id = SessionId::new(session_id);
        let Some(handle) = self.lookup_actor(&session_id)? else {
            return Ok(());
        };
        let (response, acknowledged) = oneshot::channel();
        handle
            .commands
            .send(RuntimeCommand::AdoptUserTitle { title, response })
            .map_err(|_error| runtime_unavailable())?;
        acknowledged.await.map_err(|_error| runtime_unavailable())
    }

    /// Captures workflow Sessions whose durable node-run binding is not visible yet.
    pub fn unpublished_workflow_session_ids(&self) -> Result<HashSet<String>, RuntimeError> {
        self.inner
            .unpublished_workflow_sessions
            .read()
            .map(|sessions| sessions.iter().map(ToString::to_string).collect())
            .map_err(|_poisoned| runtime_unavailable())
    }

    /// Publishes a workflow Session only after its node-run binding has committed.
    pub fn publish_workflow_node_session(
        &self,
        session_id: &SessionId,
    ) -> Result<(), RuntimeError> {
        self.unpublished_workflow_sessions_write()?
            .remove(session_id);
        Ok(())
    }

    /// Removes a workflow Session whose setup failed before any node-run binding was published.
    pub async fn discard_unpublished_workflow_node_session(
        &self,
        session_id: &SessionId,
    ) -> Result<(), RuntimeError> {
        let is_unpublished = self
            .inner
            .unpublished_workflow_sessions
            .read()
            .map(|sessions| sessions.contains(session_id))
            .map_err(|_poisoned| runtime_unavailable())?;
        if !is_unpublished {
            return Ok(());
        }

        self.delete_session(session_id.as_ref()).await?;
        self.unpublished_workflow_sessions_write()?
            .remove(session_id);
        Ok(())
    }

    /// Moves one existing conversation onto a different agent CLI.
    ///
    /// The incoming provider session is fully created before the lifecycle lock is taken.
    /// Nothing is torn down until that handshake succeeds, so a CLI that is
    /// unavailable leaves the conversation exactly where it was. Only the binding
    /// changes: the identifier, the task, and the recorded history all continue.
    pub async fn switch_agent(
        &self,
        request: SwitchSessionAgentRequest,
    ) -> Result<SwitchSessionAgentResponse, RuntimeError> {
        let session = self.find_session(&request.session_id)?;
        let session_mcp = self
            .inner
            .session_mcp
            .with_selection(session.mcp_selection.clone());
        let target = domain_agent_ref(request.agent_ref)?;
        if target == session.agent_ref {
            return Err(RuntimeError::new(
                ErrorClassification::InvalidRequest,
                PublicError::SessionAgentUnchanged(EmptyErrorParams {}),
                "session already runs on this agent CLI",
            ));
        }
        if let HistoryState::Degraded { .. } = session.history_state {
            return Err(history_degraded());
        }
        let cwd = self.workspace_cwd(&session.workspace_id)?;
        let start::PendingProviderSession {
            release,
            agent_session_id,
            channel,
            available_commands,
            config_options,
            mcp_revision,
            ..
        } = self
            .create_provider_session(
                &session.id,
                &session.workspace_id,
                &target,
                &cwd,
                request.model.as_deref(),
                &session_mcp,
            )
            .await?;
        // Only now is the move certain, so the old binding can be released. Its
        // context is not reusable afterwards: work done on the new agent would be
        // missing from it, and switching back re-injects the transcript instead.
        let previous = session.agent_ref.clone();

        let response = async {
            let _lifecycle = self.inner.lifecycle.lock().await;
            let supervisor = self.inner.connections.for_agent(&target)?;
            let (session, recorder) = self
                .rebind_to_provider(&session.id, &previous, &target, &agent_session_id)
                .await?;
            self.insert_actor(
                session.clone(),
                ActorSetup {
                    session_mcp,
                    cwd,
                    connection: supervisor,
                    channel: Some(channel),
                    recorder,
                    // The new agent knows nothing; the next prompt carries the transcript.
                    handoff: HandoffDebt::Recorded(HandoffReason::CrossAgentSwitch),
                    title_acquisition: TitleAcquisition::locked(),
                    live_mcp: LiveMcpState::Active(mcp_revision),
                    config_options: config_options.clone(),
                },
            )?;
            Ok::<_, RuntimeError>(SwitchSessionAgentResponse {
                session: contract_session(session),
                available_commands,
                config_options,
            })
        }
        .await?;

        release.commit();
        Ok(response)
    }

    /// Moves one stored session onto a freshly-created provider binding.
    async fn rebind_to_provider(
        &self,
        session_id: &SessionId,
        previous: &AgentRef,
        target: &AgentRef,
        agent_session_id: &str,
    ) -> Result<(Session, SessionRecorder<H::Events>), RuntimeError> {
        if let Some(handle) = self.lookup_actor(session_id)? {
            self.stop_actor(handle).await?;
        }
        self.actors_write()?.remove(session_id);

        let now = self.inner.clock.now_timestamp_millis();
        let repository = &self.inner.store;
        repository
            .update_session_binding(session_id, target.clone(), agent_session_id, now)
            .map_err(|source| RuntimeError::internal("failed to rebind agent session", source))?;
        let session = repository
            .update_session_status(session_id, SessionStatus::Running, now)
            .map_err(|source| RuntimeError::internal("failed to rebind agent session", source))?;
        ora_debug!(
            session_id = %session.id,
            from = %previous,
            to = %target,
            "session agent switched",
        );

        let mut opened = self.open_recorder(&session)?;
        let outcome = match opened.failure.take() {
            Some(reason) => RecordOutcome::JustFailed { reason },
            None => opened.recorder.record_agent_switch(
                previous.clone(),
                target.clone(),
                agent_session_id.to_string(),
            ),
        };
        Ok((self.settle_record(session, outcome), opened.recorder))
    }

    /// Routes one opaque permission response to the actor that registered the request.
    pub async fn respond_to_permission(
        &self,
        request: RespondToPermissionRequest,
    ) -> Result<RespondToPermissionResponse, RuntimeError> {
        let _lifecycle = self.inner.lifecycle.lock().await;
        let session = self.find_session(&request.session_id)?;
        let handle = self.actor_for(session)?;
        let (response_sender, response) = oneshot::channel();
        handle
            .commands
            .send(RuntimeCommand::RespondToPermission {
                request,
                response: response_sender,
            })
            .map_err(runtime_unavailable_with)?;
        response.await.map_err(runtime_unavailable_with)?
    }

    /// Cancels the active prompt without unloading the reusable session actor.
    pub fn cancel_session_prompt(
        &self,
        request: CancelSessionPromptRequest,
    ) -> Result<CancelSessionPromptResponse, RuntimeError> {
        let session = self.find_session(&request.session_id)?;
        if let Some(handle) = self.lookup_actor(&session.id)? {
            handle
                .commands
                .send(RuntimeCommand::CancelActivePrompt)
                .map_err(runtime_unavailable_with)?;
        }
        Ok(CancelSessionPromptResponse {})
    }

    /// Cancels the session's current prompt for a caller that must know whether the Agent
    /// answered by `deadline`. Unlike [`Self::cancel_session_prompt`], an unanswered cancel ends
    /// the prompt stream with an error instead of a cancelled completion, a prompt admitted but
    /// not yet written is never written, and a watchdog cancel already in progress is not resent.
    /// The first request of a prompt fixes the deadline.
    pub fn cancel_turn_prompt(
        &self,
        session_id: &str,
        deadline: tokio::time::Instant,
    ) -> Result<(), RuntimeError> {
        let session = self.find_session(session_id)?;
        if let Some(handle) = self.lookup_actor(&session.id)? {
            handle.turn_cancel.request(deadline);
            handle
                .commands
                .send(RuntimeCommand::CancelActivePrompt)
                .map_err(runtime_unavailable_with)?;
        }
        Ok(())
    }

    /// Reports whether turn traffic arrived on the idle session since its last prompt was
    /// admitted: anything but session-level notifications, including permission requests, which
    /// the idle actor answers cancelled. The idle actor settles such traffic as it arrives, so it
    /// never reaches the next prompt; reading the report forgets it. A busy actor answers `true`,
    /// because it cannot prove the session quiet.
    pub async fn take_idle_turn_traffic(&self, session_id: &str) -> Result<bool, RuntimeError> {
        let session = self.find_session(session_id)?;
        let Some(handle) = self.lookup_actor(&session.id)? else {
            return Ok(false);
        };
        let (response, received) = oneshot::channel();
        handle
            .commands
            .send(RuntimeCommand::TakeIdleTurnTraffic { response })
            .map_err(runtime_unavailable_with)?;
        received.await.map_err(runtime_unavailable_with)
    }

    /// Reads the options a session is on, without asking its agent or changing anything.
    ///
    /// Answers `None` when the session holds no provider, including one no actor has opened. The
    /// answer comes as soon as the actor reads its commands: at once during a turn, a title poll or
    /// an MCP refresh, after steps that read none, such as attaching or replaying a load.
    pub async fn get_session_options(
        &self,
        request: ora_contracts::GetSessionOptionsRequest,
    ) -> Result<ora_contracts::GetSessionOptionsResponse, RuntimeError> {
        let session = self.find_session(&request.session_id)?;
        let config_options = match self.lookup_actor(&session.id)? {
            None => None,
            Some(handle) => {
                let (response, received) = oneshot::channel();
                match handle
                    .commands
                    .send(RuntimeCommand::ReadOptions { response })
                {
                    // An actor that went away holds no provider either.
                    Err(_closed) => None,
                    Ok(()) => received.await.unwrap_or(None),
                }
            }
        };
        Ok(ora_contracts::GetSessionOptionsResponse { config_options })
    }

    /// Stops one logical session without terminating its shared CLI process.
    pub async fn stop_session(
        &self,
        request: StopSessionRequest,
    ) -> Result<StopSessionResponse, RuntimeError> {
        let _lifecycle = self.inner.lifecycle.lock().await;
        let session = self.find_session(&request.session_id)?;
        let Some(handle) = self.lookup_actor(&session.id)? else {
            return Ok(StopSessionResponse {
                session: contract_session(session),
            });
        };
        self.stop_actor(handle).await
    }

    /// Unloads one actor and removes only the Ora-owned session row.
    pub async fn delete_session(
        &self,
        session_id: &str,
    ) -> Result<DeleteSessionResponse, RuntimeError> {
        let _lifecycle = self.inner.lifecycle.lock().await;
        let session = self.find_session(session_id)?;
        if let Some(handle) = self.lookup_actor(&session.id)? {
            self.stop_actor(handle).await?;
        }
        let deleted = self
            .inner
            .store
            .soft_delete_session(&session.id, self.inner.clock.now_timestamp_millis())
            .map_err(|source| RuntimeError::internal("failed to delete agent session", source))?;
        if !deleted {
            return Err(session_not_found(session_id));
        }
        self.actors_write()?.remove(&session.id);
        // Best effort, like every history removal: the row is already gone, and a file left
        // behind is unreachable while failing here would leave the user unable to delete.
        if let Err(error) =
            ora_history::remove_session_history(&self.inner.sessions_root, session.id.as_ref())
        {
            ora_warn!(
                session_id = %session.id,
                error = %error,
                "failed to remove session history file",
            );
        }
        Ok(DeleteSessionResponse {
            session_id: session.id.to_string(),
        })
    }

    /// Waits for an actor to unload its provider session and persist the stopped state.
    async fn stop_actor(
        &self,
        handle: RuntimeActorHandle,
    ) -> Result<StopSessionResponse, RuntimeError> {
        let (response_sender, response) = oneshot::channel();
        handle
            .commands
            .send(RuntimeCommand::Stop {
                response: response_sender,
            })
            .map_err(runtime_unavailable_with)?;
        response.await.map_err(runtime_unavailable_with)?
    }

    /// Loads one non-deleted Ora session from durable storage.
    fn find_session(&self, session_id: &str) -> Result<Session, RuntimeError> {
        self.inner
            .store
            .find_session(&SessionId::new(session_id))
            .map_err(|source| RuntimeError::internal("failed to load session", source))?
            .ok_or_else(|| session_not_found(session_id))
    }

    /// Returns the live actor or restores one lazily after an application restart.
    fn actor_for(&self, session: Session) -> Result<RuntimeActorHandle, RuntimeError> {
        if let Some(handle) = self.lookup_actor(&session.id)? {
            return Ok(handle);
        }
        let cwd = self.workspace_cwd(&session.workspace_id)?;
        let connection = self.inner.connections.for_agent(&session.agent_ref)?;
        // Restore the capability the session was created with. Deriving it from the live actor is
        // impossible after a restart, and an ordinary view would silently drop the completion tool.
        let session_mcp = self
            .inner
            .session_mcp
            .view_for_session(session.mcp_selection.clone(), session.host_capabilities);
        let mut opened = self.open_recorder(&session)?;
        let session = match opened.failure.take() {
            Some(reason) => self.settle_record(session, RecordOutcome::JustFailed { reason }),
            None => session,
        };
        let handoff = opened
            .handoff_reason
            .map_or(HandoffDebt::Settled, HandoffDebt::Recorded);
        self.insert_actor(
            session,
            ActorSetup {
                session_mcp,
                cwd,
                connection,
                channel: None,
                recorder: opened.recorder,
                handoff,
                title_acquisition: TitleAcquisition::disabled(),
                live_mcp: LiveMcpState::Inactive,
                config_options: Vec::new(),
            },
        )
    }

    /// Reads the in-memory actor registry without creating a provider-side session.
    fn lookup_actor(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<RuntimeActorHandle>, RuntimeError> {
        self.inner
            .actors
            .read()
            .map(|actors| actors.get(session_id).cloned())
            .map_err(|_poisoned| runtime_unavailable())
    }

    /// Installs exactly one actor for an Ora session under the lifecycle lock.
    fn insert_actor(
        &self,
        session: Session,
        setup: ActorSetup<H>,
    ) -> Result<RuntimeActorHandle, RuntimeError> {
        let mut actors = self.actors_write()?;
        if let Some(handle) = actors.get(&session.id) {
            return Ok(handle.clone());
        }
        let (commands, receiver) = mpsc::unbounded_channel();
        let handle = RuntimeActorHandle {
            commands: commands.clone(),
            turn_cancel: Arc::default(),
        };
        actors.insert(session.id.clone(), handle.clone());
        // Setup already recorded its own excess.
        let commands_exceed_limit = setup.channel.as_ref().is_some_and(|channel| {
            discovery::exceeds_shown_commands(channel.available_commands.len())
        });
        #[cfg(feature = "test-support")]
        let test_prompt_inactivity_windows = *self
            .inner
            .prompt_inactivity_windows
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tokio::spawn(
            RuntimeActor {
                cleanup_outcomes: HashMap::new(),
                session,
                cwd: setup.cwd,
                repository: self.inner.store.clone(),
                clock: self.inner.clock,
                connection: setup.connection,
                channel: setup.channel,
                commands: command::CommandQueue::new(receiver),
                recorder: setup.recorder,
                sessions_root: self.inner.sessions_root.clone(),
                connections: self.inner.connections.clone(),
                handoff: setup.handoff,
                rebuilt_binding: None,
                load_restoration: Default::default(),
                reported_config_options: setup.config_options,
                held_provider: false,
                commands_exceed_limit,
                scheduler: self.inner.scheduler.clone(),
                events: self.inner.events.clone(),
                title_acquisition: setup.title_acquisition,
                command_sender: commands.downgrade(),
                session_mcp: setup.session_mcp,
                skill_catalog: self.inner.skill_catalog.clone(),
                announced_skills: None,
                barriers: self.inner.barriers.clone(),
                live_mcp: setup.live_mcp,
                turn_cancel: Arc::clone(&handle.turn_cancel),
                #[cfg(feature = "test-support")]
                test_prompt_inactivity_windows,
                #[cfg(test)]
                exit_probe: None,
            }
            .run(),
        );
        Ok(handle)
    }

    /// Converts registry poisoning into the stable runtime-unavailable contract.
    fn actors_write(
        &self,
    ) -> Result<std::sync::RwLockWriteGuard<'_, HashMap<SessionId, RuntimeActorHandle>>, RuntimeError>
    {
        self.inner
            .actors
            .write()
            .map_err(|_poisoned| runtime_unavailable())
    }

    /// Locks the unpublished workflow Session set for one ownership transition.
    fn unpublished_workflow_sessions_write(
        &self,
    ) -> Result<std::sync::RwLockWriteGuard<'_, HashSet<SessionId>>, RuntimeError> {
        self.inner
            .unpublished_workflow_sessions
            .write()
            .map_err(|_poisoned| runtime_unavailable())
    }
}

/// Groups the provider and persistence state needed to start one session actor.
struct ActorSetup<H: AgentRuntimeHost> {
    session_mcp: H::Setup,
    cwd: PathBuf,
    connection: ConnectionSupervisor,
    channel: Option<SessionChannel>,
    recorder: SessionRecorder<H::Events>,
    handoff: HandoffDebt,
    title_acquisition: TitleAcquisition,
    live_mcp: LiveMcpState,
    /// What the handshake that produced `channel` reported, empty when there is no channel.
    config_options: Vec<SessionConfigOption>,
}
