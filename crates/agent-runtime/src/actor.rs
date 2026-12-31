use super::command::{ParkedResult, PromptAdmission, PromptCommand};
use super::connection::AgentAcpClient;
use super::events::drain_idle_events;
use super::replay::recorded_replay;
use super::routing::{SessionControl, SessionEvent};
use super::tool_timing::ToolTimings;
use super::*;
use crate::AgentRuntimeHost;
#[path = "actor_history.rs"]
mod actor_history;
#[path = "actor_mcp.rs"]
mod actor_mcp;
#[path = "actor_prompt.rs"]
pub(crate) mod actor_prompt;
#[path = "cleanup.rs"]
mod cleanup;
#[path = "title_polling.rs"]
mod title_polling;
mod usage;
use agent_client_protocol_schema::v1::AGENT_METHOD_NAMES;
use agent_client_protocol_schema::v1::CancelNotification;
use agent_client_protocol_schema::v1::StopReason;
use agent_client_protocol_schema::v1::{
    CloseSessionRequest, CloseSessionResponse, ConfigOptionUpdate, SessionUpdate,
};
use ora_logging::{ora_debug, ora_warn};
use tokio::time::timeout;

/// How far replaying Ora's record got before it stopped.
///
/// Only `Delivered` may complete the load stream. The other two are kept apart because
/// they differ in who still has to be told: an unreadable history owes the
/// client an error, while an abandoned one has no client left to send it to.
enum Replay {
    /// Every recorded line reached the client.
    Delivered,
    /// The history could not be read, and the client was told so.
    Unreadable,
    /// The client stopped listening partway through.
    Abandoned,
}

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// Serializes operations for one logical session while the shared connection remains concurrent.
    pub(super) async fn run(mut self) {
        // At most one close per actor. Local replay does not use the provider.
        let mut closing = tokio::task::JoinSet::new();
        let mut waiting: Option<oneshot::Sender<ParkedResult>> = None;
        let mut refresh = false;
        loop {
            if self.steering_port.take_retired() {
                if !matches!(
                    self.load_restoration,
                    crate::attach::LoadRestoration::RebuildRequired { .. }
                ) {
                    self.load_restoration = crate::attach::LoadRestoration::RebuildRequired {
                        model: crate::model_config::current_model(&self.reported_config_options),
                    };
                }
                if let Some(channel) = self.channel.take() {
                    self.isolate_channel(channel).await;
                }
            }
            self.announce_provider_change();
            // Residual events belong to the previous provider turn. Consume the current queue
            // snapshot before accepting a new command so they cannot cross turns. Turn traffic
            // among them is remembered for a caller judging a stopped turn.
            self.drain_idle_channel().await;
            let command = match self.channel.as_mut() {
                Some(channel) => {
                    if let Ok(control) = channel.controls.try_recv() {
                        self.handle_idle_control(Some(control)).await;
                        continue;
                    }
                    channel._registration.idle(true);
                    tokio::select! {
                        biased;
                        control = channel.controls.recv() => {
                            if channel._registration.idle(false) {
                                self.park_channel(&mut closing);
                            } else {
                                self.handle_idle_control(control).await;
                            }
                            continue;
                        }
                        command = self.commands.recv() => {
                            if channel._registration.idle(false) {self.park_channel(&mut closing);}
                            self.drain_idle_channel().await;
                            command
                        }
                        event = channel.events.recv() => {
                            if channel._registration.idle(false){self.park_channel(&mut closing);continue;}
                            let Some(event) = event else {
                                self.mark_stopped();
                                continue;
                            };
                            if super::events::is_turn_traffic(&event) {
                                self.turn_cancel.note_idle_traffic();
                            }
                            if let Some(mut channel) = self.channel.take() {
                                super::events::consume_idle_event(&mut self, &mut channel, event)
                                    .await;
                                self.channel = Some(channel);
                            }
                            continue;
                        }
                        arrival = self.host_tools.calls.next() => {
                            self.record_late_call(arrival.into_call());
                            continue;
                        }
                    }
                }
                None => tokio::select! {
                    finished = closing.join_next(), if !closing.is_empty() => {
                        let waiter = waiting.take();
                        let owed = std::mem::take(&mut refresh);
                        let Some(Ok(identity)) = finished else { continue };
                        // A replacement supervisor may reuse the generation number.
                        let current = self.connections.for_agent(&self.session.agent_ref)
                            .and_then(|owner| owner.ensure_identity_current(&identity));
                        if current.is_err() {
                            continue;
                        }
                        if let Some(waiter) = waiter {
                            let _ = waiter.send(Ok(identity));
                        }
                        if owed && self.command_sender.upgrade().is_some() {
                            self.on_idle_mcp_desired_changed().await;
                        }
                        continue;
                    }
                    command = self.commands.recv() => command,
                    arrival = self.host_tools.calls.next() => {
                        self.record_late_call(arrival.into_call());
                        continue;
                    }
                },
            };
            if matches!(command, None | Some(RuntimeCommand::Stop { .. })) {
                // Retirement owns the row from here. Discard deferred work before
                // joining the old close, even if it completed in this same poll.
                // Retirement and lost command channels still report unavailability.
                if let Some(waiter) = waiting.take()
                    && let Some(RuntimeCommand::Stop {
                        origin: command::StopOrigin::Explicit,
                        ..
                    }) = &command
                {
                    let _ = waiter.send(Err(prompt::cancelled_before_admission()));
                }
                refresh = false;
                while closing.join_next().await.is_some() {}
            }
            let Some(command) = command else {
                // The manager dropped this actor, which it only does when it is
                // replacing or deleting the row itself. Detaching from the
                // provider is still required, but persisting anything would write
                // a snapshot the manager has already moved past — that is exactly
                // how a switch's new binding gets reverted to Stopped.
                self.release().await;
                return;
            };
            match command {
                RuntimeCommand::Load {
                    cleanup,
                    operation_id,
                    events,
                    accepted,
                } => {
                    self.run_load(events, accepted).await;
                    self.record_cleanup(operation_id, Ok(()));
                    let _ = cleanup.send(Ok(()));
                }
                RuntimeCommand::Prompt { request, accepted } => {
                    if let Some(prior) = &request.resumed
                        && let Err(error) =
                            prior.validate(&self.connections, &self.session.agent_ref)
                    {
                        let _ = accepted.send(Err(error));
                        continue;
                    }
                    if !closing.is_empty() {
                        if waiting.as_ref().is_some_and(|waiter| !waiter.is_closed()) {
                            let _ = accepted.send(Err(session_busy()));
                            continue;
                        }
                        let (done, closed) = oneshot::channel();
                        if accepted
                            .send(Ok(PromptAdmission::Parked {
                                request: Box::new(request),
                                closed,
                            }))
                            .is_ok()
                        {
                            waiting = Some(done);
                        }
                        continue;
                    }
                    let PromptCommand {
                        resumed,
                        operation_id,
                        prompt,
                        record_prompt,
                        commit_admission,
                        inactivity_policy,
                        model,
                        end_report,
                        events,
                    } = request;
                    // A turn cancel addressed to an earlier prompt must not stop this one; one
                    // requested from here on, even before the write, does.
                    self.turn_cancel.clear();
                    // Conversations are opened without a provider, so a send is where one is
                    // acquired. Admission waits on that: a prompt that cannot reach an agent, or
                    // that cannot be given the MCP set configured right now, has to fail as the
                    // send it was, not as a turn that started and produced nothing.
                    match self
                        .ensure_attached(model.as_deref())
                        .await
                        .and_then(|setup| {
                            if record_prompt.queued
                                && model.as_deref().is_some_and(|expected| {
                                    !crate::model_config::confirms_model(
                                        &self.reported_config_options,
                                        expected,
                                    )
                                })
                            {
                                return Err(crate::support::agent_model_discovery_failed(
                                    std::io::Error::other("queued model was not confirmed"),
                                ));
                            }
                            if accepted.is_closed() {
                                return Err(runtime_unavailable());
                            }
                            if let Some(reservation) = &record_prompt.reservation {
                                reservation.verify_cwd(&self.cwd)?;
                            }
                            // The host can block during checkout verification.
                            if let Some(prior) = resumed {
                                prior.check_epoch()?;
                            }
                            if let Some(commit) = commit_admission {
                                commit()?;
                            }
                            Ok(setup)
                        }) {
                        Ok(setup) => {
                            if accepted.send(Ok(PromptAdmission::Accepted)).is_ok()
                                && publish_setup(&events, setup)
                            {
                                self.run_prompt(
                                    operation_id,
                                    prompt,
                                    record_prompt,
                                    inactivity_policy,
                                    end_report,
                                    events,
                                )
                                .await;
                                self.refresh_idle_mcp_if_owed().await;
                            } else {
                                // Setup never reached the owner, so the turn cannot have started.
                                end_report.record(PromptEndCause::StreamDropped);
                            }
                        }
                        Err(error) => {
                            let _ = accepted.send(Err(error));
                        }
                    }
                }
                RuntimeCommand::McpDesiredMaybeChanged if !closing.is_empty() => {
                    // Notifications carry no snapshot. Read Desired once after close.
                    refresh = true;
                }
                RuntimeCommand::McpDesiredMaybeChanged => {
                    self.on_idle_mcp_desired_changed().await;
                }
                RuntimeCommand::RespondToPermission { response, .. } => {
                    let _ = response.send(Err(permission_not_pending()));
                }
                RuntimeCommand::Stop { response, .. } => {
                    self.title_acquisition.close();
                    self.stop_unload().await;
                    let _ = response.send(Ok(StopSessionResponse {
                        session: contract_session(self.session.clone()),
                    }));
                }
                RuntimeCommand::CancelActivePrompt { .. } => {}
                RuntimeCommand::ReadOptions { response } => {
                    let options = self
                        .channel
                        .as_ref()
                        .map(|channel| channel.view_options(&self.reported_config_options));
                    let _ = response.send(options);
                }
                RuntimeCommand::TakeIdleTurnTraffic { response } => {
                    // The idle loop drained the queue before dispatching this command.
                    let _ = response.send(self.turn_cancel.take_idle_traffic());
                }
                RuntimeCommand::InspectBranchState { response } => {
                    let options = self
                        .channel
                        .as_ref()
                        .map(|channel| channel.view_options(&self.reported_config_options));
                    let _ = response.send(crate::command::BranchActorState::Idle {
                        config_options: options,
                        prompt_accepted: self.prompt_accepted,
                    });
                }
                RuntimeCommand::Cancel {
                    operation_id,
                    completion,
                } => {
                    if let Some(completion) = completion {
                        let result = self.cleanup_outcome(operation_id);
                        let _ = completion.send(result);
                    }
                }
                RuntimeCommand::ChangeConfig(request) => {
                    let mut channel = self.channel.take();
                    self.change_config(channel.as_mut(), request).await;
                    self.channel = channel;
                }
                RuntimeCommand::AdoptUserTitle { title, response } => {
                    self.adopt_user_title(title);
                    let _ = response.send(());
                }
                RuntimeCommand::TitlePoll { attempt } => {
                    self.run_title_poll(attempt).await;
                }
                RuntimeCommand::TitleUpdate { update } => {
                    self.observe_session_update(&update);
                }
            }
        }
    }

    /// Consumes what an idle session's provider sent since it was last looked at.
    async fn drain_idle_channel(&mut self) {
        let Some(mut channel) = self.channel.take() else {
            return;
        };
        if drain_idle_events(self, &mut channel).await {
            self.turn_cancel.note_idle_traffic();
        }
        self.channel = Some(channel);
    }

    /// Streams Ora's record to a client that opened this conversation.
    ///
    /// No provider call is made and no lifecycle state changes: a load is a read of the record Ora
    /// owns, and whether this session is attached is decided by prompts alone. An actor already
    /// holding a channel keeps it, and one holding none is not made to acquire one.
    async fn run_load(
        &mut self,
        events: mpsc::Sender<Result<LoadSessionEvent, RuntimeError>>,
        accepted: oneshot::Sender<Result<(), RuntimeError>>,
    ) {
        if accepted.send(Ok(())).is_err() {
            return;
        }
        // Ahead of the replay, and only while attached: these describe the provider serving this
        // conversation, so a view starts from the options the session is on, an empty list
        // included, and one without them knows to ask whether the session has a provider. Not
        // recorded — this is the session's present, not its transcript.
        if let Some(channel) = &self.channel {
            let update = SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(
                channel.view_options(&self.reported_config_options),
            ));
            if events
                .send(Ok(LoadSessionEvent::session_update(update)))
                .await
                .is_err()
            {
                return;
            }
        }
        // A catalog the client already received is gone once its window reloads, and the provider
        // does not report it again for a session it still holds.
        if let Some(update) = self
            .channel
            .as_ref()
            .and_then(SessionChannel::reported_commands)
            && events
                .send(Ok(LoadSessionEvent::session_update(update)))
                .await
                .is_err()
        {
            return;
        }
        if let Replay::Delivered = self.replay_recorded_history(&events).await {
            let _ = events.send(Ok(LoadSessionEvent::Completed)).await;
        }
    }

    /// Marks the session degraded when a recording attempt just broke its history.
    pub(super) fn settle_record(&mut self, outcome: RecordOutcome) {
        let RecordOutcome::JustFailed { reason } = outcome else {
            return;
        };
        ora_debug!(
            session_id = %self.session.id,
            path = %self.recorder.path().display(),
            "session history stopped recording",
        );
        self.persist_session_history_state(HistoryState::Degraded { reason });
    }

    /// Handles controls arriving while a registered session has no active operation.
    async fn handle_idle_control(&mut self, control: Option<SessionControl>) {
        match control {
            Some(SessionControl::QueueOverflow) => {
                self.title_acquisition.close();
                self.unload().await;
            }
            Some(SessionControl::ConnectionLost(_)) | None => self.mark_stopped(),
        }
    }

    /// Completes an interrupted prompt request with the connection-level failure.
    fn fail_prompt(
        &mut self,
        events: &mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
        end_report: &crate::PromptEndReport,
        error: RuntimeError,
    ) {
        let _ = end_report.send_terminal(events, Err(error));
        self.mark_stopped();
    }

    /// Drops in-memory tracking of what the provider session was already told.
    ///
    /// Called whenever the provider session context resets, detaches, or finishes context
    /// compaction so the next user prompt injects the complete catalog and introduction again.
    pub(crate) fn forget_announcements(&mut self) {
        self.announced_skills = None;
        self.host_tools.introduced = false;
    }

    /// Names the provider session this actor is talking to right now.
    ///
    /// Usually the binding in the row, but a session rebuilt after one that could not be restored
    /// lives only in memory until the transcript is delivered. Reading it from here rather than
    /// from the row is what keeps a status write — which refreshes the snapshot from the database —
    /// from silently swapping the live identity back to the one being replaced.
    pub(super) fn provider_session_id(&self) -> &str {
        match &self.rebuilt_binding {
            Some(rebuilt) => &rebuilt.agent_session_id,
            None => &self.session.agent_session_id,
        }
    }

    /// Announces that this session gained or lost its provider since the actor last looked.
    ///
    /// Looked at between operations: one that borrows the channel still holds the provider, and
    /// every path that loses it, whatever the cause, comes back here before anything else is read.
    fn announce_provider_change(&mut self) {
        let holds = self.channel.is_some();
        if holds != self.held_provider {
            self.held_provider = holds;
            self.events.session_options_changed(&self.session.id);
        }
    }

    /// Persists a stopped state after the provider session is detached or becomes unusable.
    fn mark_stopped(&mut self) {
        // mark_stopped clears the binding's options. Carry the last confirmed model into
        // the rebuild, where an explicit new choice still takes precedence.
        if self.steering_port.retired()
            && !matches!(
                self.load_restoration,
                crate::attach::LoadRestoration::RebuildRequired { .. }
            )
        {
            self.load_restoration = crate::attach::LoadRestoration::RebuildRequired {
                model: crate::model_config::current_model(&self.reported_config_options),
            };
        }

        self.channel = None;
        self.forget_announcements();
        self.reported_config_options.clear();
        self.title_acquisition.close();
        if self.session_mcp.preserve_provider_identity() {
            self.session_mcp.mcp_detached();
        } else {
            self.live_mcp = LiveMcpState::Inactive;
        }
        self.persist_session_status(SessionStatus::Stopped);
        ora_debug!(session_id = %self.session.id, "session marked stopped");
    }

    /// Persists lifecycle status and refreshes the actor snapshot from the single-column result.
    pub(super) fn persist_session_status(&mut self, status: SessionStatus) {
        match self.repository.update_session_status(
            &self.session.id,
            status,
            self.clock.now_timestamp_millis(),
        ) {
            Ok(session) => self.session = session,
            Err(error) => ora_warn!(
                session_id = %self.session.id,
                error = %error,
                "failed to persist session lifecycle status",
            ),
        }
    }

    /// Persists history state without allowing an older actor snapshot to overwrite title fields.
    fn persist_session_history_state(&mut self, history_state: HistoryState) {
        match self.repository.update_session_history_state(
            &self.session.id,
            &history_state,
            self.clock.now_timestamp_millis(),
        ) {
            Ok(session) => self.session = session,
            Err(error) => ora_warn!(
                session_id = %self.session.id,
                error = %error,
                "failed to persist session history state",
            ),
        }
    }
}

#[cfg(test)]
impl<H: AgentRuntimeHost> Drop for RuntimeActor<H> {
    /// Signals the test harness after the actor has released all of its dependencies.
    fn drop(&mut self) {
        if let Some(exit_probe) = self.exit_probe.take() {
            let _ = exit_probe.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::SystemClock;
    use crate::connection::ConnectionSupervisor;
    use crate::session_setup::AgentSessionBarriers;
    use crate::test_host::{InstalledAgents, RecordedEvents, TestHost};
    use crate::title_acquisition::TitleAcquisition;
    use crate::{MemorySessionStore, NoSessionMcp, NoSkillCatalog};
    use ora_domain::{
        AgentRef, AuditFields, PluginId, SessionId, SessionStatus, SessionTitle, WorkspaceId,
    };
    use ora_plugin_lifecycle::RedactionRegistry;
    use ora_scheduler::Scheduler;
    use std::collections::BTreeSet;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tempfile::TempDir;
    use tokio::sync::{mpsc, oneshot};
    use tokio::time::timeout;

    /// Builds an attach that reports no installed package for these CLI-only supervisor tests.
    fn test_plugin_host() -> Arc<InstalledAgents> {
        Arc::new(InstalledAgents::default())
    }

    /// Names one installed agent package the supervisor fixtures bind their sessions to.
    ///
    /// The agent identity is the package's whole canonical plugin id, which is exactly what a
    /// session persists in `agent_cli`.
    fn test_agent_source() -> (AgentRef, PluginId) {
        (
            AgentRef::parse("official/ora-space.codex").expect("agent identity"),
            PluginId::new("official", "ora-space.codex").expect("plugin id"),
        )
    }

    /// Verifies dropping the manager's last sender lets the actor task terminate and release its dependencies.
    #[tokio::test]
    async fn actor_exits_after_command_sender_is_dropped() {
        let temporary = TempDir::new().expect("create actor test directory");
        let store = MemorySessionStore::default();
        let scheduler = Scheduler::new(chrono_tz::UTC);
        let (agent_ref, agent_source) = test_agent_source();
        let plugin_host = test_plugin_host();
        let connections = ConnectionSupervisors::<TestHost>::start(
            plugin_host.clone(),
            RedactionRegistry::default(),
            store.clone(),
            temporary.path().to_path_buf(),
            SystemClock,
        );
        let connection = ConnectionSupervisor::start::<TestHost>(
            agent_ref.clone(),
            agent_source,
            Arc::new(Mutex::new(BTreeSet::new())),
            plugin_host.clone(),
            RedactionRegistry::default(),
            store.clone(),
            temporary.path().to_path_buf(),
            SystemClock,
        );
        let recorder = crate::history::SessionRecorder::open(
            &temporary.path().join("sessions"),
            "session-1",
            0,
            &ora_domain::HistoryState::Writable,
            crate::test_host::RecordedEvents::default(),
            crate::history::LocalHistoryClock,
        )
        .expect("open actor recorder");
        let session = ora_domain::Session::new(
            SessionId::new("session-1"),
            WorkspaceId::new("workspace-1"),
            agent_ref,
            "provider-session-1",
            SessionStatus::Stopped,
            ora_domain::SessionMcpSelection::Automatic,
            AuditFields::new(0, 0, false),
        );
        let (commands, command_receiver) = mpsc::unbounded_channel();
        let command_sender = commands.downgrade();
        let (exit_sender, exit) = oneshot::channel();
        let actor = RuntimeActor {
            steering_port: Default::default(),
            managed_version: None,
            cleanup_outcomes: HashMap::new(),
            session,
            cwd: temporary.path().to_path_buf(),
            repository: store,
            clock: SystemClock,
            connection,
            channel: None,
            commands: crate::command::CommandQueue::new(command_receiver),
            recorder,
            sessions_root: temporary.path().join("sessions"),
            connections,
            handoff: HandoffDebt::Settled,
            branch_handoff_in_turn: false,
            prompt_accepted: false,
            rebuilt_binding: None,
            load_restoration: Default::default(),
            reported_config_options: Vec::new(),
            held_provider: false,
            commands_exceed_limit: false,
            scheduler: scheduler.clone(),
            events: RecordedEvents::default(),
            title_acquisition: TitleAcquisition::disabled(),
            command_sender,
            session_mcp: NoSessionMcp::default(),
            host_tools: crate::host_tools::SessionTools::new(crate::NoHostTools),
            skill_catalog: NoSkillCatalog,
            announced_skills: None,
            barriers: Arc::new(AgentSessionBarriers::new()),
            live_mcp: LiveMcpState::Inactive,
            turn_cancel: Default::default(),
            #[cfg(feature = "test-support")]
            test_prompt_inactivity_windows: None,
            exit_probe: Some(exit_sender),
        };
        let actor_task = tokio::spawn(actor.run());

        drop(commands);
        timeout(Duration::from_secs(1), exit)
            .await
            .expect("actor should drop after its command channel closes")
            .expect("actor drop probe should remain connected");
        actor_task.await.expect("actor task should exit cleanly");
        scheduler.shutdown().await;
    }

    /// Verifies a user-chosen title locks acquisition so a later agent title is ignored.
    #[tokio::test]
    async fn user_rename_locks_title_against_later_agent_updates() {
        let temporary = TempDir::new().expect("create actor test directory");
        let store = MemorySessionStore::default();
        let scheduler = Scheduler::new(chrono_tz::UTC);
        let (agent_ref, agent_source) = test_agent_source();
        let plugin_host = test_plugin_host();
        let connections = ConnectionSupervisors::<TestHost>::start(
            plugin_host.clone(),
            RedactionRegistry::default(),
            store.clone(),
            temporary.path().to_path_buf(),
            SystemClock,
        );
        let connection = ConnectionSupervisor::start::<TestHost>(
            agent_ref.clone(),
            agent_source,
            Arc::new(Mutex::new(BTreeSet::new())),
            plugin_host.clone(),
            RedactionRegistry::default(),
            store.clone(),
            temporary.path().to_path_buf(),
            SystemClock,
        );
        let recorder = crate::history::SessionRecorder::open(
            &temporary.path().join("sessions"),
            "session-1",
            0,
            &ora_domain::HistoryState::Writable,
            crate::test_host::RecordedEvents::default(),
            crate::history::LocalHistoryClock,
        )
        .expect("open actor recorder");
        let session = ora_domain::Session::new(
            SessionId::new("session-1"),
            WorkspaceId::new("workspace-1"),
            agent_ref,
            "provider-session-1",
            SessionStatus::Stopped,
            ora_domain::SessionMcpSelection::Automatic,
            AuditFields::new(0, 0, false),
        );
        let (commands, command_receiver) = mpsc::unbounded_channel();
        let command_sender = commands.downgrade();
        let mut actor = RuntimeActor {
            steering_port: Default::default(),
            managed_version: None,
            cleanup_outcomes: HashMap::new(),
            session,
            cwd: temporary.path().to_path_buf(),
            repository: store,
            clock: SystemClock,
            connection,
            channel: None,
            commands: crate::command::CommandQueue::new(command_receiver),
            recorder,
            sessions_root: temporary.path().join("sessions"),
            connections,
            handoff: HandoffDebt::Settled,
            branch_handoff_in_turn: false,
            prompt_accepted: false,
            rebuilt_binding: None,
            load_restoration: Default::default(),
            reported_config_options: Vec::new(),
            held_provider: false,
            commands_exceed_limit: false,
            scheduler: scheduler.clone(),
            events: RecordedEvents::default(),
            title_acquisition: TitleAcquisition::awaiting_first_prompt(true),
            command_sender,
            session_mcp: NoSessionMcp::default(),
            host_tools: crate::host_tools::SessionTools::new(crate::NoHostTools),
            skill_catalog: NoSkillCatalog,
            announced_skills: None,
            barriers: Arc::new(AgentSessionBarriers::new()),
            live_mcp: LiveMcpState::Inactive,
            turn_cancel: Default::default(),
            #[cfg(feature = "test-support")]
            test_prompt_inactivity_windows: None,
            exit_probe: None,
        };
        let user_title = SessionTitle::parse("User title").expect("valid user title");
        actor.adopt_user_title(user_title.clone());
        actor.persist_agent_title("Agent title");
        assert_eq!(actor.session.title.as_ref(), Some(&user_title));
        assert!(!actor.title_acquisition.accepts_title());
        drop(commands);
        drop(actor);
        scheduler.shutdown().await;
    }

    /// Independently verifies `mark_stopped` and `unload` each clear in-memory `announced_skills`
    /// without relying on a subsequent `session/load` to mask a missing reset.
    #[tokio::test]
    async fn mark_stopped_and_unload_independently_clear_announced_skills() {
        let temporary = TempDir::new().expect("create actor test directory");
        let store = MemorySessionStore::default();
        let scheduler = Scheduler::new(chrono_tz::UTC);
        let (agent_ref, agent_source) = test_agent_source();
        let plugin_host = test_plugin_host();
        let connections = ConnectionSupervisors::<TestHost>::start(
            plugin_host.clone(),
            RedactionRegistry::default(),
            store.clone(),
            temporary.path().to_path_buf(),
            SystemClock,
        );
        let connection = ConnectionSupervisor::start::<TestHost>(
            agent_ref.clone(),
            agent_source,
            Arc::new(Mutex::new(BTreeSet::new())),
            plugin_host.clone(),
            RedactionRegistry::default(),
            store.clone(),
            temporary.path().to_path_buf(),
            SystemClock,
        );
        let recorder = crate::history::SessionRecorder::open(
            &temporary.path().join("sessions"),
            "session-1",
            0,
            &ora_domain::HistoryState::Writable,
            crate::test_host::RecordedEvents::default(),
            crate::history::LocalHistoryClock,
        )
        .expect("open actor recorder");
        let session = ora_domain::Session::new(
            SessionId::new("session-1"),
            WorkspaceId::new("workspace-1"),
            agent_ref,
            "provider-session-1",
            SessionStatus::Running,
            ora_domain::SessionMcpSelection::Automatic,
            AuditFields::new(0, 0, false),
        );
        store.create_session(session.clone()).unwrap();
        let (commands, command_receiver) = mpsc::unbounded_channel();
        let command_sender = commands.downgrade();
        let mut actor = RuntimeActor {
            steering_port: Default::default(),
            managed_version: None,
            cleanup_outcomes: HashMap::new(),
            session,
            cwd: temporary.path().to_path_buf(),
            repository: store,
            clock: SystemClock,
            connection,
            channel: None,
            commands: crate::command::CommandQueue::new(command_receiver),
            recorder,
            sessions_root: temporary.path().join("sessions"),
            connections,
            handoff: HandoffDebt::Settled,
            branch_handoff_in_turn: false,
            prompt_accepted: false,
            rebuilt_binding: None,
            load_restoration: Default::default(),
            reported_config_options: Vec::new(),
            held_provider: false,
            commands_exceed_limit: false,
            scheduler: scheduler.clone(),
            events: RecordedEvents::default(),
            title_acquisition: TitleAcquisition::disabled(),
            command_sender,
            session_mcp: NoSessionMcp::default(),
            host_tools: crate::host_tools::SessionTools::new(crate::NoHostTools),
            skill_catalog: NoSkillCatalog,
            announced_skills: Some(crate::skill_catalog::AnnouncedSkills::default()),
            barriers: Arc::new(AgentSessionBarriers::new()),
            live_mcp: LiveMcpState::Inactive,
            turn_cancel: Default::default(),
            #[cfg(feature = "test-support")]
            test_prompt_inactivity_windows: None,
            exit_probe: None,
        };

        actor.mark_stopped();
        assert_eq!(
            actor.announced_skills, None,
            "mark_stopped must clear announced_skills directly"
        );

        actor.announced_skills = Some(crate::skill_catalog::AnnouncedSkills::default());
        actor.unload().await;
        assert_eq!(
            actor.announced_skills, None,
            "unload must clear announced_skills directly"
        );

        drop(commands);
        drop(actor);
        scheduler.shutdown().await;
    }
}

/// Sends one attach's setup updates ahead of its turn, reporting whether a client is still there.
///
/// A closed queue means the caller abandoned the send before it began, so the turn is dropped
/// rather than started for nobody.
pub(super) fn publish_setup(
    events: &mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
    setup: Vec<SessionUpdate>,
) -> bool {
    setup.into_iter().all(|update| {
        events
            .try_send(Ok(PromptSessionEvent::SessionUpdate {
                update,
                tool_timing: None,
                seq: None,
            }))
            .is_ok()
    })
}
