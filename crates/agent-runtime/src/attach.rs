//! Attaches one session to a provider at the moment a prompt needs one.
//!
//! Opening a conversation reads Ora's record and stops there, so every session an actor holds may
//! be unattached. The first prompt is what has to reach an agent, and this is where that happens:
//! restore the provider session the binding names, or, when it cannot be restored, build a new one
//! and let the transcript Ora owns carry the context across.

use super::handoff::HandoffDebt;
use super::routing::{SessionChannel, SessionControl, SessionEvent};
use super::start::{
    PendingProviderSession, ProviderSessionRelease, apply_model_intent, create_provider_session,
    record_session_mcp_boundary,
};
use super::support::{agent_timed_out, map_acp_error, protocol_violation, session_event_overflow};
use super::{RuntimeActor, session_setup_window};
use crate::AgentRuntimeHost;
use crate::RuntimeError;
use crate::host::SessionSetup;
use crate::host::SessionStore;
use crate::host::SkillCatalogSource;
use crate::session_setup::{LiveMcpState, SessionMcpRevision, SessionMcpSnapshot};
use agent_client_protocol_schema::v1::{
    AGENT_METHOD_NAMES, AvailableCommand, AvailableCommandsUpdate, ConfigOptionUpdate,
    LoadSessionRequest as AcpLoadSessionRequest, LoadSessionResponse, RequestPermissionOutcome,
    RequestPermissionResponse, SessionConfigOption, SessionId as AcpSessionId, SessionUpdate,
};
use ora_domain::{PluginId, SessionStatus};
use ora_logging::{ora_debug, ora_warn};
use std::collections::HashMap;
use tokio::time::{Instant, sleep};

/// How the current channel came to be.
///
/// `Restored` means it came from `session/load` and has not served a successful prompt yet;
/// a successful prompt clears it back to `NotRestored`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum LoadRestoration {
    #[default]
    NotRestored,
    Restored,
    /// The provider explicitly rejected this session. Do not trust a second load.
    RebuildRequired {
        model: Option<String>,
    },
}

/// Outcome of attempting to persist a pending rebuilt provider binding after prompt acceptance.
pub(super) enum RebuiltBindingCommit {
    /// No rebuilt binding was waiting to commit for this turn.
    NonePending,
    /// The session row updated and `AgentSwitched` (`from == to`) was appended to history.
    Committed,
    /// Updating the session row failed; nothing was written to history and the binding stays in memory.
    PersistFailed,
}

/// A provider session Ora created to replace one it could not restore, before the row knows.
///
/// The binding is deliberately not persisted here. A crash between building this session and
/// delivering the transcript would otherwise leave the row pointing at a provider session that
/// holds nothing, and no record says a handoff is owed — the conversation would silently continue
/// against an agent with no context. Keeping the old id in the row instead makes that same crash
/// self-repairing: the next prompt fails to restore it exactly as this one did, rebuilds, and
/// delivers the transcript again.
pub(super) struct RebuiltBinding<H: AgentRuntimeHost> {
    pub(super) agent_session_id: String,
    /// Releases the provider session unless the delivery that earns it commits.
    release: ProviderSessionRelease<H>,
}

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// Ensures this session holds a live provider channel carrying the MCP set configured now.
    ///
    /// Returns what the prompt stream starts with: the options the session is on, even none, and
    /// the commands an attach just observed.
    ///
    /// The MCP check runs either way. An attach resolved its Snapshot moments earlier, but the
    /// configured set can change between that handshake and admission, and a session that was
    /// already attached has not been asked at all since its last turn.
    ///
    /// `model` is the choice a picker had nowhere to put while this session held no provider. It
    /// belongs to acquiring one, so it is consumed by the attach and ignored when none happens: a
    /// session already holding a channel reports its own options and is configured through them.
    pub(super) async fn ensure_attached(
        &mut self,
        model: Option<&str>,
    ) -> Result<Vec<SessionUpdate>, RuntimeError> {
        let attaching = self.channel.is_none();
        let mut setup = match self.channel.as_ref() {
            Some(channel) => {
                self.connection.ensure_channel_current(channel)?;
                Vec::new()
            }
            None => self.attach_provider_session(model).await?,
        };
        // Node's final host commit checks freshness atomically. Do not turn a just-completed
        // attach into another process replacement when Desired raced its handshake.
        if !attaching || !self.session_mcp.preserve_provider_identity() {
            self.ensure_current_mcp().await?;
        }
        // Drain a named managed choice before publishing setup, so the picker and
        // the first-send check both see any configuration queued during attachment.
        if self.managed_version.is_some()
            && model.is_some()
            && let Some(mut channel) = self.channel.take()
        {
            super::events::drain_idle_events(self, &mut channel).await;
            self.channel = Some(channel);
        }
        // A retained channel may outlive admission on its supervisor. Refuse a new operation
        // once that owner begins retirement, even before its loss notification is delivered.
        let channel = self
            .channel
            .as_ref()
            .ok_or_else(super::support::session_stopped)?;
        self.connection.ensure_channel_current(channel)?;
        // Taken last: the MCP check may have reloaded the session and adopted other options.
        setup.retain(|update| !matches!(update, SessionUpdate::ConfigOptionUpdate(_)));
        setup.insert(
            0,
            SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(
                self.channel.as_ref().map_or_else(
                    || self.reported_config_options.clone(),
                    |channel| channel.view_options(&self.reported_config_options),
                ),
            )),
        );
        Ok(setup)
    }

    /// Acquires a provider channel for a session holding none, rebuilding when the old is unusable.
    ///
    /// Under the host policy that preserves the provider identity, a failed attach blocks the
    /// revision it attempted. Desired notifications are broadcast and level-triggered, so a live
    /// state left pending would turn every repeated observation of that revision into another
    /// process replacement or `session/load`; only a new revision or the next prompt retries it.
    pub(crate) async fn attach_provider_session(
        &mut self,
        model: Option<&str>,
    ) -> Result<Vec<SessionUpdate>, RuntimeError> {
        let mut attempted = None;
        let result = self
            .attach_provider_session_for(model, &mut attempted)
            .await;
        if result.is_err()
            && self.session_mcp.preserve_provider_identity()
            && let Some(desired) = attempted
        {
            self.live_mcp = LiveMcpState::Blocked { desired };
        }
        result
    }

    /// Performs one attach, recording in `attempted` the latest revision it tried to deliver.
    async fn attach_provider_session_for(
        &mut self,
        model: Option<&str>,
        attempted: &mut Option<SessionMcpRevision>,
    ) -> Result<Vec<SessionUpdate>, RuntimeError> {
        // Package replacement retires the entire supervisor, not just its process generation.
        // Pin the current supervisor for this attach and its MCP capability checks; the actor
        // and its durable conversation may outlive any number of installed incarnations.
        let recovered = self
            .connections
            .recover_mcp_replacement(&self.session.agent_ref, &self.session_mcp)
            .await?;
        self.connection = self.connections.for_agent(&self.session.agent_ref)?;
        let snapshot = self.resolve_mcp_snapshot()?;
        *attempted = Some(snapshot.revision().clone());
        if recovered
            && self
                .session_mcp
                .mcp_replacement_required(snapshot.revision())
        {
            let error = RuntimeError::mcp_retry_required();
            self.session_mcp.mcp_failed(&error);
            return Err(error);
        }
        self.replace_mcp_process_if_needed(&snapshot).await?;
        let latest = self.resolve_mcp_snapshot()?;
        *attempted = Some(latest.revision().clone());
        if self.session_mcp.mcp_replacement_required(latest.revision()) {
            let error = RuntimeError::mcp_retry_required();
            self.session_mcp.mcp_failed(&error);
            return Err(error);
        }
        if self.managed_version.is_some()
            && self
                .repository
                .managed_binding_stale(&self.session.id)
                .map_err(|error| {
                    RuntimeError::internal("failed to verify managed binding", error)
                })?
        {
            self.reported_config_options.clear();
            return self.rebuild_provider_session(model).await;
        }
        if let LoadRestoration::RebuildRequired { model: saved } = &self.load_restoration
            && !self.session_mcp.preserve_provider_identity()
        {
            // Isolation clears the old options. A new explicit pick still takes precedence.
            let model = model.or(saved.as_deref()).map(str::to_owned);
            self.reported_config_options.clear();
            return self.rebuild_provider_session(model.as_deref()).await;
        }
        let channel = self
            .connection
            .open_session_channel(self.provider_session_id(), self.session.id.as_ref())?;
        // Whatever an earlier attachment reported describes that one.
        self.reported_config_options.clear();
        let restored = if channel.connection.load_session_supported {
            // Resolved before the restore because `session/load` is the frame that carries MCP: an
            // agent restored without it would serve the turn against a stale server set. A Snapshot
            // that cannot be resolved fails the send rather than attaching without one.
            let snapshot = self.resolve_mcp_snapshot()?;
            *attempted = Some(snapshot.revision().clone());
            match self.restore_provider_session(channel, &snapshot).await {
                Ok(()) => {
                    self.load_restoration = LoadRestoration::Restored;
                    self.record_loaded_mcp(&snapshot);
                    // Applied against what this restore reported rather than the catalog the
                    // picker offered: only the agent can say whether it still serves that model.
                    self.apply_restored_model(model).await;
                    true
                }
                Err(error) => {
                    if self.session_mcp.preserve_provider_identity() {
                        self.session_mcp.mcp_failed(&error);
                        return Err(error.during_mcp());
                    }
                    // An agent that cannot restore this session is not a failed send: the
                    // conversation is Ora's, and a fresh provider session can be told it.
                    ora_debug!(
                        session_id = %self.session.id,
                        error = %error,
                        "provider session could not be restored; rebuilding it",
                    );
                    false
                }
            }
        } else {
            drop(channel);
            if self.session_mcp.preserve_provider_identity() {
                let error = crate::support::mcp_load_unsupported();
                self.session_mcp.mcp_failed(&error);
                return Err(error.during_mcp());
            }
            ora_debug!(
                session_id = %self.session.id,
                "agent does not support session/load; rebuilding the provider session",
            );
            false
        };
        match restored {
            true => {
                self.persist_session_status(SessionStatus::Running);
                Ok(setup_updates(
                    self.reported_config_options.clone(),
                    Vec::new(),
                ))
            }
            false => {
                self.load_restoration = LoadRestoration::NotRestored;
                self.rebuild_provider_session(model).await
            }
        }
    }

    /// Restores the provider session this binding names, keeping its channel on success.
    ///
    /// `session/load` is sent so the agent recovers the context it needs to answer the next
    /// prompt. Everything it recites on the way is discarded: what the user is shown came from
    /// Ora's record when the conversation was opened.
    pub(crate) async fn restore_provider_session(
        &mut self,
        mut channel: SessionChannel,
        snapshot: &SessionMcpSnapshot,
    ) -> Result<(), RuntimeError> {
        let client = channel.connection.client.clone();
        let agent_session_id = self.provider_session_id().to_string();
        let served = crate::host_tools::session_servers::<H>(
            self.session_mcp.host_mcp_servers(),
            &self.host_tools.tools,
            &self.session.id,
            &self.session.workspace_id,
            channel.connection.http_mcp_supported,
            crate::host_tools::Delivery::NewAgent,
        )
        .await?;
        channel.tool_access = served.access;
        let host_servers = served.servers;
        let redactable = crate::mcp_resolver::redactable_mcp_values(snapshot, &host_servers);
        // The plugin id is the supervised identity, not a re-lookup, so a value is never delivered
        // without a registration (ADR D2).
        let plugin_id = PluginId::parse(self.session.agent_ref.as_str())
            .map_err(|_| crate::support::runtime_unavailable())?;
        self.connections
            .redactions()
            .register(&plugin_id, redactable);
        let mut servers = snapshot.servers().to_vec();
        servers.extend(host_servers);
        let skill_entries = match self.skill_catalog.skill_catalog(&self.session.workspace_id) {
            Ok(snapshot) => snapshot.entries,
            Err(error) => {
                ora_warn!(
                    session_id = %self.session.id,
                    workspace_id = %self.session.workspace_id,
                    error = %error,
                    "failed to read skill catalog for session/load; omitting skill directory metadata",
                );
                Vec::new()
            }
        };
        let request = crate::skill_catalog::apply_skill_setup(
            AcpLoadSessionRequest::new(AcpSessionId::new(agent_session_id.clone()), &self.cwd)
                .mcp_servers(servers),
            channel.connection.additional_directories_supported,
            self.skill_catalog
                .extra_read_roots(&self.session.workspace_id),
            &skill_entries,
        );
        record_session_mcp_boundary(
            &self.session_mcp,
            &self.session.id,
            &self.session.agent_ref,
            Some(&agent_session_id),
            AGENT_METHOD_NAMES.session_load,
            snapshot,
            &self.cwd,
        );
        ora_debug!(session_id = %self.session.id, "session/load sent");
        let pending = client
            .start_session_request::<_, LoadSessionResponse>(
                AcpSessionId::new(agent_session_id),
                AGENT_METHOD_NAMES.session_load,
                &request,
            )
            .await
            .map_err(map_acp_error)?;
        // The restore reconnects the delivered MCP servers before responding, so its inactivity
        // window widens with the snapshot just like `session/new` does.
        let window = session_setup_window(snapshot);
        let deadline = sleep(window);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                // A response already queued behind earlier events is more useful than a deadline
                // that became ready at the same time.
                biased;
                event = channel.events.recv() => match event {
                    Some(SessionEvent::Update(update, _)) => {
                        // The agent is reciting history Ora already owns. Draining it keeps the
                        // queue clear and proves the provider is still working. Its command catalog
                        // is not history, so that one update is kept for the prompt being admitted.
                        channel.retain_commands(&update);
                        self.observe_session_update(&update.update);
                        deadline.as_mut().reset(Instant::now() + window);
                    }
                    Some(SessionEvent::Permission(permission)) => {
                        let _ = client
                            .respond(
                                &permission.request_id,
                                &RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled),
                            )
                            .await;
                        return Err(protocol_violation(
                            "permission request during session/load is unsupported",
                        ));
                    }
                    Some(SessionEvent::Response(response)) => {
                        if !pending.matches_response(&response) {
                            continue;
                        }
                        let response = pending.finish(response).map_err(map_acp_error)?;
                        ora_debug!(session_id = %self.session.id, "session/load completed");
                        self.forget_announcements();
                        self.channel = Some(channel);
                        if let Some(config_options) = response.config_options {
                            self.adopt_config_options(config_options);
                        }
                        return Ok(());
                    }
                    None => return Err(match channel.controls.try_recv(){
                        Ok(SessionControl::QueueOverflow)=>session_event_overflow("session event queue overflowed"),
                        Ok(SessionControl::ConnectionLost(error))=>error,
                        Err(_)=>super::support::runtime_unavailable(),
                    }),
                },
                control = channel.controls.recv() => match control {
                    Some(SessionControl::ConnectionLost(error)) => return Err(error),
                    Some(SessionControl::QueueOverflow) => {
                        return Err(session_event_overflow("session event queue overflowed"));
                    }
                    None => return Err(super::support::runtime_unavailable()),
                },
                () = &mut deadline => {
                    ora_debug!(session_id = %self.session.id, "session/load timed out");
                    self.cancel(&client, &HashMap::new()).await;
                    return Err(agent_timed_out("agent CLI session load timed out"));
                }
            }
        }
    }

    /// Creates a replacement provider session and owes it the conversation.
    ///
    /// The debt is only raised when none is outstanding: a switch that has not delivered its
    /// transcript yet already owes the same conversation and already keeps its own books.
    pub(crate) async fn rebuild_provider_session(
        &mut self,
        model: Option<&str>,
    ) -> Result<Vec<SessionUpdate>, RuntimeError> {
        // The prompt permit alone ends with admission failure. Pin a separate setup
        // permit to session/new through durable handoff or observed provider exit.
        let permit = match &self.managed_version {
            Some(version) => version
                .directory
                .reserve_managed(&self.session.workspace_id)?
                .map(std::sync::Arc::from),
            None => None,
        };
        let PendingProviderSession {
            release,
            agent_session_id,
            channel,
            available_commands,
            config_options,
            model_unconfirmed,
            mcp_revision,
            ..
        } = create_provider_session(
            &self.connections,
            &self.session_mcp,
            &self.host_tools.tools,
            &self.skill_catalog,
            &self.session.id,
            &self.session.workspace_id,
            &self.session.agent_ref,
            &self.cwd,
            model,
            permit,
        )
        .await?;
        // A workflow already has a bound executor. Do not publish the replacement
        // or send the pending input if selection silently fell back to a different model.
        if matches!(
            self.load_restoration,
            LoadRestoration::RebuildRequired { .. }
        ) && let Some(requested) = model
            && (model_unconfirmed
                || !crate::model_config::confirms_model(&config_options, requested))
        {
            return Err(super::support::agent_model_discovery_failed(
                std::io::Error::other(
                    "rebuilt workflow session did not confirm the requested model",
                ),
            ));
        }
        ora_debug!(
            session_id = %self.session.id,
            agent_session_id,
            "provider session rebuilt under the same agent",
        );
        self.forget_announcements();
        // A replacement is a new authorization context even if the provider
        // recycled its session id. Revoke before the new channel can handle tools.
        if let Some(version) = &self.managed_version {
            version
                .auto_allow
                .store(false, std::sync::atomic::Ordering::Release);
        }
        self.rebuilt_binding = Some(RebuiltBinding {
            agent_session_id,
            release,
        });
        if let HandoffDebt::Settled = self.handoff {
            self.handoff = HandoffDebt::Ephemeral;
        }
        self.channel = Some(channel);
        self.load_restoration = LoadRestoration::NotRestored;
        // `session/new` carried the current Snapshot, so the replacement starts Active on it
        // rather than owing the refresh that an attach through `session/load` has to record.
        self.live_mcp = LiveMcpState::Active(mcp_revision);
        self.persist_session_status(SessionStatus::Running);
        self.adopt_config_options(config_options.clone());
        // Setup already recorded the replacement's own excess.
        self.commands_exceed_limit =
            crate::discovery::exceeds_shown_commands(available_commands.len());
        Ok(setup_updates(config_options, available_commands))
    }

    /// Applies a pending model choice to the provider session this attach just restored.
    ///
    /// `session/new` applies its caller's intent inside the handshake, so only the restore path
    /// needs this. Nothing is owed when no choice was pending, which is every prompt after the
    /// first one a reopened conversation sends.
    async fn apply_restored_model(&mut self, model: Option<&str>) {
        let Some(model) = model else {
            return;
        };
        let Some(mut channel) = self.channel.take() else {
            return;
        };
        let agent_ref = self.session.agent_ref.clone();
        let agent_session_id = self.provider_session_id().to_string();
        let offered = self.reported_config_options.clone();
        let applied = apply_model_intent(
            &mut channel,
            &agent_ref,
            &agent_session_id,
            model,
            &offered,
            |channel, notification| {
                channel.retain_commands(&notification);
                self.observe_session_update(&notification.update);
            },
        )
        .await;
        if let Some(config_options) = applied {
            self.adopt_config_options(config_options);
        }
        self.channel = Some(channel);
    }

    /// Persists a rebuilt binding once the first handoff-settling prompt was accepted.
    ///
    /// The binding is only released to the row on a successful write, after which `AgentSwitched`
    /// (`from == to`) is appended to history so rotated provider ids stay traceable. A failed row
    /// write leaves the binding in memory without writing history, keeping the identity every later
    /// frame uses pointing at the session actually serving this turn, and leaving cleanup with the
    /// guard for an actor that ends before any row names it.
    pub(super) fn commit_rebuilt_binding(&mut self) -> RebuiltBindingCommit {
        let Some(agent_session_id) = self
            .rebuilt_binding
            .as_ref()
            .map(|rebuilt| rebuilt.agent_session_id.clone())
        else {
            return RebuiltBindingCommit::NonePending;
        };
        match self.repository.update_session_binding(
            &self.session.id,
            self.session.agent_ref.clone(),
            &agent_session_id,
            self.clock.now_timestamp_millis(),
        ) {
            Ok(session) => {
                self.session = session;
                if let Some(rebuilt) = self.rebuilt_binding.take() {
                    rebuilt.release.commit();
                }
                let outcome = self.recorder.record_agent_switch(
                    self.session.agent_ref.clone(),
                    self.session.agent_ref.clone(),
                    agent_session_id,
                );
                self.settle_record(outcome);
                RebuiltBindingCommit::Committed
            }
            Err(error) => {
                ora_warn!(
                    session_id = %self.session.id,
                    error = %error,
                    "failed to persist a rebuilt provider binding; keeping it in memory",
                );
                RebuiltBindingCommit::PersistFailed
            }
        }
    }
}

/// Renders what one handshake reported as the updates a prompt stream can carry ahead of its turn.
///
/// Both are session-scoped rather than part of the turn, and neither is recorded: they describe
/// the provider serving this conversation right now, not what was said in it. The options lead even
/// when there are none, because every stream of a session with a provider starts from them.
fn setup_updates(
    config_options: Vec<SessionConfigOption>,
    available_commands: Vec<AvailableCommand>,
) -> Vec<SessionUpdate> {
    let mut updates = vec![SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(
        config_options,
    ))];
    if !available_commands.is_empty() {
        updates.push(SessionUpdate::AvailableCommandsUpdate(
            AvailableCommandsUpdate::new(available_commands),
        ));
    }
    updates
}
