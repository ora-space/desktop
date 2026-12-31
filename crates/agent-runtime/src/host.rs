//! Host interfaces the agent runtime is composed from.
//!
//! The runtime owns ACP session semantics; everything that depends on where it runs — how session
//! rows are stored, how an agent plugin process is reached, which MCP servers a session receives,
//! who hears about lifecycle events, and which directory a Workspace maps to — is supplied by the
//! host through these traits. Desktop implements them over SQLite and its plugin API; a sandbox
//! Node implements them over its own ledger and plugin lifecycle.

use crate::error::RuntimeError;
use crate::session_setup::{AgentSessionMcpCapabilities, SessionMcpRevision, SessionMcpSnapshot};
use agent_client_protocol_schema::v1::McpServer;
use ora_domain::{
    AgentRef, HistoryState, PluginId, Session, SessionHostCapabilities, SessionId,
    SessionMcpSelection, SessionStatus, SessionTitle, WorkspaceId,
};
use ora_history::HistoryLine;
use ora_plugin_lifecycle::{ConnectionError, InboundNotification};
use ora_plugin_runtime::PluginRuntime;
use std::collections::BTreeSet;
use std::error::Error;
use std::future::Future;
use std::path::{Path, PathBuf};
use tokio::sync::mpsc;

/// Bundles one host's implementations of every runtime interface.
///
/// Each capability is an associated type so the runtime is monomorphized per host instead of
/// dispatching through trait objects, and so a host names its whole composition in one place.
pub trait AgentRuntimeHost: Send + Sync + 'static {
    type Store: SessionStore;
    type Attach: AgentAttach;
    type Setup: SessionSetup;
    type Skills: SkillCatalogSource;
    type Events: RuntimeEvents;
    type Directory: WorkspaceDirectory;
    type Tools: crate::HostTools;
}

/// Durable storage for Ora Session rows.
///
/// Implementations are cheap handles: the runtime clones one per actor and per operation. Every
/// update returns the complete current row, because the actor replaces its in-memory copy with it
/// rather than patching fields it assumes the store did not touch.
pub trait SessionStore: Clone + Send + Sync + 'static {
    type Error: Error + Send + Sync + 'static;

    /// Query explicit workspace ownership. Errors must never fall back to unattended mode.
    fn is_managed_chat(&self, _workspace_id: &WorkspaceId) -> Result<bool, Self::Error> {
        Ok(false)
    }

    /// Atomically claim a first delivery just before the ACP write. A missing receipt
    /// after this point is ambiguous; hosts must refuse to replay that intent.
    fn claim_managed_delivery(
        &self,
        _session_id: &SessionId,
        _intent: Option<&str>,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Release only a first delivery that the transport proved never entered its queue.
    fn release_managed_delivery(
        &self,
        _session_id: &SessionId,
        _intent: &str,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Record admission only once the provider transport accepts the first prompt.
    fn mark_managed_accepted(&self, _session_id: &SessionId) -> Result<(), Self::Error> {
        Ok(())
    }

    /// A restored directory must not be opened with its previous provider binding.
    fn managed_binding_stale(&self, _session_id: &SessionId) -> Result<bool, Self::Error> {
        Ok(false)
    }

    /// Only hosts with atomic membership validation can delete a whole entry.
    fn delete_versions(
        &self,
        _entry: &str,
        _expected: &[(String, bool)],
        _now: i64,
    ) -> Result<bool, Self::Error> {
        Ok(false)
    }
    /// Mark a committed history cleanup complete.
    fn finish_history_cleanup(&self, _id: &str) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Record the first successful provider admission for a version.
    fn accept_version(
        &self,
        session: &Session,
        title: Option<&SessionTitle>,
    ) -> Result<Session, Self::Error> {
        let mut accepted = session.clone();
        accepted.edit_accepted = Some(true);
        if accepted.title.is_none() {
            accepted.title = title.cloned();
        }
        Ok(accepted)
    }

    /// Persists a newly created session and returns the stored snapshot.
    fn create_session(&self, session: Session) -> Result<Session, Self::Error>;

    /// Loads one visible session by identifier.
    fn find_session(&self, session_id: &SessionId) -> Result<Option<Session>, Self::Error>;

    /// Lists every visible session in storage order.
    fn list_sessions(&self) -> Result<Vec<Session>, Self::Error>;

    /// Updates only the durable display title and returns the complete current row.
    fn update_session_title(
        &self,
        session_id: &SessionId,
        title: &SessionTitle,
        now: i64,
    ) -> Result<Session, Self::Error>;

    /// Updates only lifecycle status and returns the complete current row.
    fn update_session_status(
        &self,
        session_id: &SessionId,
        status: SessionStatus,
        now: i64,
    ) -> Result<Session, Self::Error>;

    /// Updates only provider binding and returns the complete current row.
    fn update_session_binding(
        &self,
        session_id: &SessionId,
        agent_ref: AgentRef,
        agent_session_id: &str,
        now: i64,
    ) -> Result<Session, Self::Error>;

    /// Updates only history state and returns the complete current row.
    fn update_session_history_state(
        &self,
        session_id: &SessionId,
        history_state: &HistoryState,
        now: i64,
    ) -> Result<Session, Self::Error>;

    /// Marks a session deleted and returns whether a visible session was affected.
    fn soft_delete_session(
        &self,
        session_id: &SessionId,
        deleted_at: i64,
    ) -> Result<bool, Self::Error>;
}

/// A running agent plugin process together with a lossless stream of what it emits.
///
/// The notification stream must cover exactly the process generation `runtime` addresses, so a
/// restarted plugin can never leak frames into a connection that belonged to its predecessor.
pub struct AgentPluginAttachment {
    pub runtime: PluginRuntime,
    pub notifications: mpsc::UnboundedReceiver<InboundNotification>,
}

/// Reaches the agent plugin processes the runtime speaks ACP through.
///
/// The host owns plugin processes; the runtime only attaches to one, speaks the agent contract
/// over it, and asks the host to stop it when a connection generation ends. Which plugins exist is
/// likewise the host's answer, so a host that serves one agent reports exactly that one.
pub trait AgentAttach: Send + Sync + 'static {
    /// Exclusive lifecycle hosts require a fresh turn/target before retrying a failed process.
    fn automatic_restarts(&self) -> bool {
        true
    }
    /// Why the host could not stop a plugin; the runtime only logs it.
    type StopError: Error + Send + Sync + 'static;

    /// Supplies a live, sensitive startup context only for this host's frozen execution.
    fn model_context(&self) -> Option<ora_plugin_protocol::AgentModelContext> {
        None
    }

    /// Lists the canonical ids of installed plugins that contribute an agent.
    fn installed_agent_plugins(&self) -> Vec<PluginId>;

    /// Reports whether any installed plugin, of any kind, carries this canonical id.
    fn is_installed(&self, plugin_id: &PluginId) -> bool;

    /// Returns a connection to a running plugin, starting the installed plugin when it is stopped.
    fn attach_agent(
        &self,
        plugin_id: &PluginId,
    ) -> impl Future<Output = Result<AgentPluginAttachment, ConnectionError>> + Send;

    /// Stops one plugin process after its agent generation failed or shut down.
    fn stop_plugin(
        &self,
        plugin_id: &PluginId,
    ) -> impl Future<Output = Result<(), Self::StopError>> + Send;
}

/// Resolves the MCP servers every ACP `session/new` and `session/load` sends.
///
/// A value is a session-scoped view: `with_selection` narrows the host's shared source to one
/// session's stored selection without mutating it. Implementations must be side-effect free apart
/// from `observe_mcp_health`, because the runtime re-reads the Desired revision whenever it is
/// woken and compares revisions in memory.
pub trait SessionSetup: Clone + Send + Sync + 'static {
    /// A host may rotate its exclusively owned process before another MCP-bearing load.
    fn mcp_replacement_required(&self, _revision: &SessionMcpRevision) -> bool {
        false
    }
    /// Default hosts have no process-local MCP budget.
    fn replace_mcp_process(&self) -> impl Future<Output = Result<(), RuntimeError>> + Send {
        async { Ok(()) }
    }
    /// Exclusive process owners may initiate termination before supervisor cleanup. Every host
    /// must finish retiring the old supervisor before installing a successor.
    fn replace_after_retirement(
        &self,
        retire: impl Future<Output = ()> + Send,
    ) -> impl Future<Output = Result<(), RuntimeError>> + Send {
        async move {
            retire.await;
            self.replace_mcp_process().await
        }
    }
    /// Records each MCP-bearing request, including requests whose response later fails.
    fn mcp_request_started(&self, _revision: &SessionMcpRevision) {}
    /// Node lifecycle sessions retain provider identity through detach and never rebuild on load failure.
    fn preserve_provider_identity(&self) -> bool {
        false
    }

    /// Reports actual ACP acceptance, independently of the host's connection health observations.
    fn mcp_loaded(&self, _revision: &SessionMcpRevision) {}

    /// Host state retains the last active identity while marking the current attempt blocked.
    fn mcp_failed(&self, _error: &RuntimeError) {}

    /// Losing a channel invalidates current delivery without forgetting the provider identity.
    fn mcp_detached(&self) {}
    /// Creates a session-local view without mutating the shared source.
    fn with_selection(&self, selection: SessionMcpSelection) -> Self;

    /// Narrows a view to what may be delivered to an Agent running in `directory`.
    ///
    /// A host whose servers take the project directory as an argument must drop them when the
    /// Agent runs outside the project. Every later revision and resolution of the returned view
    /// has to agree on the narrower set, or a live session would look permanently out of date.
    fn for_directory(&self, _directory: &SessionDirectory) -> Self {
        self.clone()
    }

    /// Creates a workflow-owned view that also carries host-only capabilities.
    ///
    /// Ordinary sessions must use [`Self::with_selection`], which excludes those capabilities even
    /// when the same host implements them.
    fn workflow_view(&self, selection: SessionMcpSelection) -> Self {
        self.with_selection(selection)
    }

    /// Creates a workflow-owned view with the ephemeral task-verdict capability.
    fn task_verdict_view(&self, selection: SessionMcpSelection) -> Self {
        self.with_selection(selection)
    }

    /// Creates a workflow-owned view carrying the node-handoff capability.
    fn handoff_view(&self, selection: SessionMcpSelection) -> Self {
        self.with_selection(selection)
    }

    /// Creates a workflow-owned view carrying the runtime checklist capability.
    fn checklist_view(&self, selection: SessionMcpSelection) -> Self {
        self.with_selection(selection)
    }

    /// Creates the session view implied by the capability set the session was created with.
    ///
    /// The frozen node decides which host tools are present and the persisted session carries
    /// the durable members across a restart, so restore and creation share this mapping.
    fn view_for_session(
        &self,
        selection: SessionMcpSelection,
        capabilities: SessionHostCapabilities,
    ) -> Self {
        let requested = [
            (SessionHostCapabilities::WorkflowCompletion, 0_u8),
            (SessionHostCapabilities::WorkflowTaskVerdict, 1),
            (SessionHostCapabilities::WorkflowHandoff, 2),
            (SessionHostCapabilities::WorkflowChecklist, 3),
        ];
        let active: Vec<u8> = requested
            .iter()
            .filter(|(capability, _)| capabilities.contains(*capability))
            .map(|(_, index)| *index)
            .collect();
        match active.as_slice() {
            [] => self.with_selection(selection),
            [0] => self.workflow_view(selection),
            [1] => self.task_verdict_view(selection),
            [2] => self.handoff_view(selection),
            [3] => self.checklist_view(selection),
            _ => self.composed_view(selection, capabilities),
        }
    }

    /// Creates a view carrying several host capabilities at once.
    ///
    /// The default fails explicitly instead of silently dropping members; composable hosts
    /// (such as Desktop's SessionMcpHost) override `view_for_session` or this hook.
    fn composed_view(
        &self,
        _selection: SessionMcpSelection,
        _capabilities: SessionHostCapabilities,
    ) -> Self {
        panic!("host must override view_for_session to compose multiple host capabilities")
    }

    /// Reports whether one host-only capability's MCP route is actually configured.
    fn has_host_capability(&self, _capability: SessionHostCapabilities) -> bool {
        !self.host_mcp_servers().is_empty()
    }

    /// The selection this view resolves.
    fn selection(&self) -> &SessionMcpSelection;

    /// Host-owned servers delivered beside the selected plugin MCP servers.
    ///
    /// These are not part of the session selection or its revision; they are a runtime capability
    /// the host injects into every ACP setup for this session view.
    fn host_mcp_servers(&self) -> Vec<McpServer> {
        Vec::new()
    }

    /// Builds the secret-free Desired revision without producing ACP payloads.
    fn desired_mcp_revision(&self) -> Result<SessionMcpRevision, RuntimeError>;

    /// Resolves one complete Snapshot for a single ACP setup or refresh.
    fn resolve_mcp(
        &self,
        cwd: &Path,
        capabilities: AgentSessionMcpCapabilities,
    ) -> Result<SessionMcpSnapshot, RuntimeError>;

    /// Schedules the host's observation of the servers just delivered to one session.
    fn observe_mcp_health(&self, session_id: &SessionId, cwd: &Path);

    /// Translates a Session's agent identity into the plugin that owns its barrier.
    fn plugin_id_for_agent(&self, agent_ref: &AgentRef) -> Option<PluginId>;
}

/// Receives the lifecycle notifications a host surfaces to its clients.
///
/// Delivery is best effort and must not block: the runtime publishes from inside session actors.
pub trait RuntimeEvents: Clone + Send + Sync + 'static {
    /// A live request, or its withdrawal. Never persist tool arguments in notification text.
    fn managed_permission(
        &self,
        _session_id: &SessionId,
        _request_id: &str,
        _pending: Option<&ora_contracts::SessionPermissionRequest>,
    ) {
    }

    /// Opts a host into bounded-rate pending snapshots, independent of durable history callbacks.
    fn wants_record_previews(&self) -> bool {
        false
    }

    /// Replaces the host's still-open records. This callback is optional, lossy and memory-only.
    fn record_preview(&self, _session_id: &SessionId, _records: &[ora_history::AssembledRecord]) {}
    /// A session's persisted title changed.
    fn session_title_updated(&self, session_id: &SessionId);

    /// A session's options may have changed: its actor took options from the agent, or it no
    /// longer has a provider.
    ///
    /// Says only which session; a client reads the options from the session. Sent for every
    /// adopted options frame, whether or not its value changed, and whether or not a turn is
    /// running, so a view without a stream never misses a change it could otherwise observe.
    fn session_options_changed(&self, session_id: &SessionId);

    /// Commands discovered from this agent were discovered with other Skills.
    fn agent_models_invalidated(&self, agent_ref: &AgentRef);

    /// One line was just appended to a session's history file.
    ///
    /// Called synchronously from the session's actor after the line is in the file and before the
    /// next one is written, so a host that mirrors the conversation elsewhere sees every line
    /// exactly once, in file order, never one the file lacks, and after a crash is behind the file
    /// by at most one line. A host may do a short durable write here; anything slower stalls the
    /// session. A host with no mirror ignores it.
    fn record_settled(&self, session_id: &SessionId, line: &HistoryLine);
}

/// The local directory an Agent process works in, and whether the project is there.
///
/// The two facts travel together because a project on another machine still needs a local process
/// directory, and that directory must never be handed to anything that expects project files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionDirectory {
    /// The Agent runs inside the project's own files.
    Project(PathBuf),
    /// The project lives elsewhere; this directory only gives the Agent process somewhere to run.
    AgentOnly(PathBuf),
}

impl SessionDirectory {
    /// Returns the absolute ACP `cwd`, whichever kind of directory it is.
    pub fn path(&self) -> &Path {
        match self {
            Self::Project(path) | Self::AgentOnly(path) => path,
        }
    }

    /// Consumes the value into the absolute ACP `cwd`.
    pub fn into_path(self) -> PathBuf {
        match self {
            Self::Project(path) | Self::AgentOnly(path) => path,
        }
    }
}

/// Maps a Workspace onto the directories its work happens in.
pub trait WorkspaceDirectory: Send + Sync + 'static {
    /// A neutral directory reserved for pre-session discovery.
    fn discovery_cwd(&self) -> Result<PathBuf, RuntimeError> {
        Err(crate::support::runtime_unavailable())
    }

    /// Acquire identity and directory permits before a managed provider can see the cwd.
    fn reserve_managed(
        &self,
        _workspace_id: &WorkspaceId,
    ) -> Result<Option<Box<dyn Send + Sync>>, RuntimeError> {
        Ok(None)
    }

    /// Resolves the absolute local directory holding one Workspace's project files.
    ///
    /// A host whose Workspace has no local project files must fail here instead of substituting
    /// another directory, because callers read and write project content under the result.
    fn workspace_cwd(&self, workspace_id: &WorkspaceId) -> Result<PathBuf, RuntimeError>;

    /// Resolves the directory Agent processes of one Workspace run in.
    ///
    /// The answer must be stable for a Workspace: some Agents file their own conversations under
    /// the directory they started in and cannot find them again from another one.
    fn session_directory(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<SessionDirectory, RuntimeError> {
        self.workspace_cwd(workspace_id)
            .map(SessionDirectory::Project)
    }

    /// Reserves the actual workspace for a new prompt before any user-turn side effects. Hosts
    /// without a worktree coordinator need no reservation. The owning workflow is supplied before
    /// its opening session has a published binding.
    fn admit_prompt(
        &self,
        _session: &Session,
        _workflow_owner: Option<&ora_domain::WorkflowRunId>,
    ) -> Result<Option<std::sync::Arc<dyn PromptReservation>>, RuntimeError> {
        Ok(None)
    }
}

/// Owned eligibility for an Agent turn. Its last owner releases it; a wire observer retains an
/// owner until the exact response or confirmed process exit, even if the actor stops waiting.
pub trait PromptReservation: Send + Sync + 'static {
    fn mark_stop_unconfirmed(&self);

    /// Checks whether the host still admits a new wire attempt of this turn.
    fn admit_provider_attempt(&self) -> Result<(), RuntimeError> {
        Ok(())
    }

    /// Identifies a temporary host admission failure that permits an existing turn to wait.
    fn is_provider_attempt_temporarily_blocked(&self, _error: &RuntimeError) -> bool {
        false
    }

    /// Verifies the actual provider cwd still belongs to the acquired physical checkout.
    fn verify_cwd(&self, _cwd: &Path) -> Result<(), RuntimeError> {
        Ok(())
    }
}

/// One available Skill delivered to an Agent session by prompt catalog and setup metadata.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SkillCatalogEntry {
    /// Display or invocation name of the Skill.
    pub name: String,
    /// Human-readable description telling the Agent when to read the Skill.
    pub description: String,
    /// How the Agent gets the Skill, which is also what identifies it.
    pub locator: SkillLocator,
}

/// What an Agent needs to know to get at one Skill.
///
/// The order decides between Skills of the same name in the catalog.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum SkillLocator {
    /// Native absolute path of the Skill's `SKILL.md`, in the Skill's package directory. The Agent
    /// reads it itself.
    File(PathBuf),
    /// The Skill's id for the tool named by [`SkillAccess::Tool`]. The Agent gets no path: the
    /// files are not yet where it needs them.
    Id(String),
}

/// How the Agent of a session gets the Skills of its catalog.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SkillAccess {
    /// It reads their `SKILL.md`.
    #[default]
    File,
    /// It calls one of the host's tools. Both names are exact, since an Agent that has not seen the
    /// tool yet would otherwise guess them.
    Tool {
        name: &'static str,
        argument: &'static str,
    },
}

/// One point-in-time reading of a host's available Skill catalog.
///
/// `entries` contains every Skill whose package was read and verified usable.
/// `unreadable` records the Skills whose package could not be read due to a per-entry
/// I/O or permission error ("unknown" availability): the runtime neither announces them as newly
/// added nor announces already-announced ones as removed, while continuing to deliver every
/// readable entry normally.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SkillCatalogSnapshot {
    /// Readable, verified Skill entries available for delivery.
    pub entries: Vec<SkillCatalogEntry>,
    /// Catalog rows whose usability could not be verified due to I/O errors.
    pub unreadable: BTreeSet<SkillLocator>,
    /// How the Agent gets the Skills.
    pub access: SkillAccess,
}

/// Supplies available Skills and readable Skill storage roots for Agent sessions.
///
/// Desktop reads currently available local and plugin Skills from its catalog and exposes the two
/// stable Skill storage roots; `ora-node` returns empty snapshots and roots so Node sessions
/// receive no prompt injection, no `additionalDirectories`, and no Skill setup metadata.
pub trait SkillCatalogSource: Clone + Send + Sync + 'static {
    /// Reads the current Skill catalog snapshot visible for sessions in `workspace_id`.
    ///
    /// Returns an error only when the catalog itself cannot be read (for example a database
    /// failure); the runtime treats a catalog-level failure as a skipped turn without committing
    /// `announced_skills`. Per-package read failures are reported in
    /// [`SkillCatalogSnapshot::unreadable`] so one unreadable package does not hide other
    /// skills or trigger false removal deltas.
    fn skill_catalog(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<SkillCatalogSnapshot, RuntimeError>;

    /// Counts the changes to the catalog or to what of it is available, within this process.
    ///
    /// It advances with every such change and never returns to an earlier value. Reading the catalog
    /// may be what notices one.
    fn revision(&self) -> u64;

    /// Lists stable parent directories under which the Skill packages for sessions in
    /// `workspace_id` reside. Empty if those sessions do not read the packages.
    fn extra_read_roots(&self, workspace_id: &WorkspaceId) -> Vec<PathBuf>;
}
