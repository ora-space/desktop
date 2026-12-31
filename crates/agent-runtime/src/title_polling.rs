use super::super::RuntimeCommand;
use super::super::events::settle_idle_event;
use super::super::routing::{SessionControl, SessionEvent};
use super::super::support::contract_session;
use super::super::title_acquisition::PollAttempt;
use super::RuntimeActor;
use super::permission_not_pending;
use crate::AgentRuntimeHost;
use crate::host::RuntimeEvents;
use crate::host::SessionStore;
use agent_client_protocol_schema::v1::AGENT_METHOD_NAMES;
use agent_client_protocol_schema::v1::StopReason;
use agent_client_protocol_schema::v1::{
    ListSessionsRequest, ListSessionsResponse, SessionInfoUpdate, SessionUpdate,
};
use ora_contracts::StopSessionResponse;
use ora_domain::SessionTitle;
use ora_logging::{ora_debug, ora_warn};
use std::time::Duration;
use tokio::time::timeout;

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// Polls the provider's bounded session list without delaying user operations.
    pub(super) async fn run_title_poll(&mut self, attempt: PollAttempt) {
        if !self.title_acquisition.accepts_title() {
            return;
        }
        if !self.title_acquisition.should_send_list(attempt) {
            self.title_acquisition.finish_attempt(attempt);
            if matches!(attempt, PollAttempt::Final) {
                self.title_acquisition.close();
            }
            return;
        }

        let Some(mut channel) = self.channel.take() else {
            self.title_acquisition.close();
            self.mark_stopped();
            return;
        };
        if self.connection.ensure_channel_current(&channel).is_err() {
            drop(channel);
            self.mark_stopped();
            return;
        }
        let client = channel.connection.client.clone();
        let request = ListSessionsRequest::new().cwd(self.cwd.clone());
        let request = timeout(
            Duration::from_secs(5),
            client.request::<_, ListSessionsResponse>(AGENT_METHOD_NAMES.session_list, &request),
        );
        tokio::pin!(request);
        let mut final_attempt_pending = false;

        loop {
            // A ready user command must win even when the provider response becomes ready in the
            // same poll. Keeping the request below commands and terminal controls also prevents
            // its first write from starting when user work was already waiting in the actor queue.
            tokio::select! {
                biased;
                command = self.commands.recv() => {
                    let Some(command) = command else {
                        self.title_acquisition.close();
                        self.release().await;
                        return;
                    };
                    match command {
                        RuntimeCommand::Load { operation_id, events, accepted, cleanup } => {
                            self.channel = Some(channel);
                            self.title_acquisition.preempt_attempt(attempt);
                            // Reading the record cannot disturb the provider, so the channel this
                            // poll was using goes back to the actor untouched.
                            self.run_load(events, accepted).await;
                            self.record_cleanup(operation_id, Ok(()));
                            let _ = cleanup.send(Ok(()));
                            return;
                        }
                        RuntimeCommand::Prompt { request, accepted } => {
                            let crate::command::PromptCommand { resumed, operation_id, prompt, record_prompt, commit_admission, inactivity_policy, model, end_report, events } = request;
                            self.channel = Some(channel);
                            self.title_acquisition.preempt_attempt(attempt);
                            if let Some(prior) = &resumed
                                && let Err(error) = prior.validate(&self.connections, &self.session.agent_ref)
                            {
                                let _ = accepted.send(Err(error));
                                return;
                            }
                            // Admission goes through the same attach as the idle loop's. The
                            // channel is already back, so nothing is opened here; what still has
                            // to hold is that the provider carries the current MCP set.
                            match self.ensure_attached(model.as_deref()).await.and_then(|setup| {
                                if let Some(prior) = resumed { prior.check_epoch()?; }
                                if accepted.is_closed() { return Err(crate::support::runtime_unavailable()); }
                                if let Some(commit) = commit_admission { commit()?; }
                                Ok(setup)
                            }) {
                                Ok(setup) => {
                                    if accepted.send(Ok(crate::command::PromptAdmission::Accepted)).is_ok() && super::publish_setup(&events, setup) {
                                        self.run_prompt(operation_id, prompt, record_prompt, inactivity_policy, end_report, events).await;
                                        self.refresh_idle_mcp_if_owed().await;
                                    } else {
                                        end_report.record(super::PromptEndCause::StreamDropped);
                                    }
                                }
                                Err(error) => {
                                    let _ = accepted.send(Err(error));
                                }
                            }
                            return;
                        }
                        RuntimeCommand::Stop { response, .. } => {
                            self.channel = Some(channel);
                            self.title_acquisition.close();
                            self.stop_unload().await;
                            let _ = response.send(Ok(StopSessionResponse {
                                session: contract_session(self.session.clone()),
                            }));
                            return;
                        }
                        RuntimeCommand::RespondToPermission { response, .. } => {
                            self.channel = Some(channel);
                            self.title_acquisition.preempt_attempt(attempt);
                            let _ = response.send(Err(permission_not_pending()));
                            return;
                        }
                        RuntimeCommand::McpDesiredMaybeChanged => {
                            self.channel = Some(channel);
                            self.title_acquisition.preempt_attempt(attempt);
                            self.on_idle_mcp_desired_changed().await;
                            return;
                        }
                        RuntimeCommand::Cancel { operation_id, completion } => {
                            if let Some(completion) = completion { let _ = completion.send(self.cleanup_outcome(operation_id)); }
                            // A prompt stream sends this after its Completed event is consumed;
                            // it is not a cancellation of the independent title fallback.
                        }
                        RuntimeCommand::CancelActivePrompt { .. } => {}
                        // The poll borrows the channel; the session still has its provider.
                        RuntimeCommand::ReadOptions { response } => {
                            let _ = response.send(Some(channel.view_options(&self.reported_config_options)));
                        }
                        RuntimeCommand::InspectBranchState { response } => {
                            let options = channel.view_options(&self.reported_config_options);
                            let _ = response.send(crate::command::BranchActorState::Idle {
                                config_options: Some(options),
                                prompt_accepted: self.prompt_accepted,
                            });
                        }
                        RuntimeCommand::TakeIdleTurnTraffic { response } => {
                            // A title poll only borrows the idle channel; hand it back and drain
                            // as an idle actor would, so the answer is not lost to the poll.
                            if super::events::drain_idle_events(self, &mut channel).await {
                                self.turn_cancel.note_idle_traffic();
                            }
                            self.channel = Some(channel);
                            self.title_acquisition.preempt_attempt(attempt);
                            let _ = response.send(self.turn_cancel.take_idle_traffic());
                            return;
                        }
                        RuntimeCommand::ChangeConfig(request) => {
                            self.change_config(Some(&mut channel), request).await;
                            self.channel = Some(channel);
                            self.title_acquisition.preempt_attempt(attempt);
                            return;
                        }
                        RuntimeCommand::AdoptUserTitle { title, response } => {
                            self.channel = Some(channel);
                            self.adopt_user_title(title);
                            let _ = response.send(());
                            return;
                        }
                        RuntimeCommand::TitleUpdate { update } => {
                            self.observe_session_update(&update);
                        }
                        RuntimeCommand::TitlePoll {
                            attempt: PollAttempt::Final,
                        } if matches!(attempt, PollAttempt::First) => {
                            // The final timer may have fired while the first request was still
                            // active. Defer it until the current request restores the channel so
                            // the final fallback cannot be lost to an internal command.
                            final_attempt_pending = true;
                        }
                        RuntimeCommand::TitlePoll { .. } => {
                            // Duplicate or stale scheduler commands have no work while this
                            // attempt is already in flight.
                        }
                    }
                }
                control = channel.controls.recv() => {
                    match control {
                        Some(SessionControl::ConnectionLost(_)) | None => {
                            self.title_acquisition.close();
                            self.mark_stopped();
                            return;
                        }
                        Some(SessionControl::QueueOverflow) => {
                            self.title_acquisition.close();
                            self.isolate_channel(channel).await;
                            return;
                        }
                    }
                }
                result = &mut request => {
                    self.title_acquisition.finish_attempt(attempt);
                    match result {
                        Ok(Ok(response)) => {
                            if let Some(title) = response
                                .sessions
                                .into_iter()
                                .find(|session| {
                                    session.session_id.0.as_ref() == self.provider_session_id()
                                })
                                .and_then(|session| session.title)
                            {
                                self.persist_agent_title(&title);
                            }
                        }
                        Ok(Err(error)) => {
                            ora_debug!(
                                session_id = %self.session.id,
                                error = %error,
                                attempt = ?attempt,
                                "session/list title polling failed",
                            );
                        }
                        Err(_) => {
                            ora_debug!(
                                session_id = %self.session.id,
                                attempt = ?attempt,
                                "session/list title polling timed out",
                            );
                        }
                    }
                    if matches!(attempt, PollAttempt::Final) {
                        self.title_acquisition.close();
                    }
                    self.channel = Some(channel);
                    if final_attempt_pending
                        && let Some(command_sender) = self.command_sender.upgrade()
                    {
                        let _ = command_sender.send(RuntimeCommand::TitlePoll {
                            attempt: PollAttempt::Final,
                        });
                    }
                    return;
                }
                event = channel.events.recv() => {
                    match event {
                        Some(SessionEvent::Update(update, _)) => {
                            self.observe_session_update(&update.update);
                            // The other updates wait for the next prompt one by one; a catalog
                            // replaces every earlier one. Options are taken now and not again:
                            // the next stream starts from the ones the session is on.
                            match update.update {
                                SessionUpdate::AvailableCommandsUpdate(_) => {
                                    channel.retain_commands(&update);
                                }
                                SessionUpdate::ConfigOptionUpdate(_) => {}
                                _ => channel.pending_updates.push_back(update),
                            }
                        }
                        Some(SessionEvent::Response(response)) => {
                            let _ = self.settle_config_change(&mut channel, response);
                        }
                        Some(event) => {
                            settle_idle_event(&client, event).await;
                        }
                        None => {
                            self.title_acquisition.close();
                            self.mark_stopped();
                            return;
                        }
                    }
                }
            }
        }
    }

    /// Starts the bounded fallback window after the first prompt that proves the session is real.
    pub(super) fn maybe_start_title_acquisition(&mut self, stop_reason: StopReason) {
        if !matches!(
            stop_reason,
            StopReason::EndTurn | StopReason::MaxTokens | StopReason::MaxTurnRequests
        ) {
            return;
        }
        let Some(list_supported) = self.title_acquisition.list_supported_before_prompt() else {
            return;
        };

        let final_sender = self.command_sender.clone();
        let final_handle = self
            .scheduler
            .schedule_after(Duration::from_secs(10), async move {
                if let Some(final_sender) = final_sender.upgrade() {
                    let _ = final_sender.send(RuntimeCommand::TitlePoll {
                        attempt: PollAttempt::Final,
                    });
                }
            });
        let Ok(final_handle) = final_handle else {
            self.title_acquisition.close();
            return;
        };
        let first_handle = if list_supported {
            let first_sender = self.command_sender.clone();
            match self
                .scheduler
                .schedule_after(Duration::from_secs(3), async move {
                    if let Some(first_sender) = first_sender.upgrade() {
                        let _ = first_sender.send(RuntimeCommand::TitlePoll {
                            attempt: PollAttempt::First,
                        });
                    }
                }) {
                Ok(handle) => Some(handle),
                Err(error) => {
                    ora_debug!(
                        session_id = %self.session.id,
                        error = %error,
                        "session/list first title polling was not scheduled",
                    );
                    self.title_acquisition.close();
                    return;
                }
            }
        } else {
            None
        };
        self.title_acquisition
            .start_polling(list_supported, first_handle, final_handle);
    }

    /// Observes live ACP session updates for titles, config options, and parent compaction.
    pub(crate) fn observe_session_update(&mut self, update: &SessionUpdate) {
        self.observe_session_metadata(update);
        if let SessionUpdate::SessionInfoUpdate(info) = update
            && is_parent_compaction_completed(info)
        {
            self.forget_announcements();
        }
    }

    /// Observes replayed ACP session updates during an in-session MCP refresh `session/load`
    /// without letting historical compaction entries reset the live session's announced skills.
    pub(crate) fn observe_replayed_session_update(&mut self, update: &SessionUpdate) {
        self.observe_session_metadata(update);
    }

    /// Applies session title and config-option updates carried by an ACP notification.
    fn observe_session_metadata(&mut self, update: &SessionUpdate) {
        match update {
            SessionUpdate::SessionInfoUpdate(info) => {
                if let Some(title) = info.title.value() {
                    self.persist_agent_title(title);
                }
            }
            // An agent may reconfigure itself mid-turn, so what this actor answers loads with
            // stays level with what the provider last said rather than frozen at attach.
            SessionUpdate::ConfigOptionUpdate(config) => {
                self.reported_config_options = config.config_options.clone();
                // Announced whatever the value, so a view can tell its change was handled.
                self.events.session_options_changed(&self.session.id);
            }
            SessionUpdate::AvailableCommandsUpdate(commands) => {
                let count = commands.available_commands.len();
                // An agent may report often; only going over the limit is news.
                if !self.commands_exceed_limit {
                    crate::discovery::warn_when_commands_exceed_limit(
                        &self.session.agent_ref,
                        count,
                    );
                }
                self.commands_exceed_limit = crate::discovery::exceeds_shown_commands(count);
            }
            _ => {}
        }
    }

    /// Locks acquisition and records the user-chosen title so later agent titles cannot win.
    pub(super) fn adopt_user_title(&mut self, title: SessionTitle) {
        self.title_acquisition.close();
        self.session = self.session.clone().with_title(Some(title.clone()));
        match self.repository.update_session_title(
            &self.session.id,
            &title,
            self.clock.now_timestamp_millis(),
        ) {
            Ok(session) => self.session = session,
            Err(error) => {
                ora_warn!(
                    session_id = %self.session.id,
                    error = %error,
                    "failed to re-persist user session title after rename",
                );
            }
        }
    }

    /// Validates and persists a title, publishing invalidation only after the write succeeds.
    pub(super) fn persist_agent_title(&mut self, raw_title: &str) {
        if !self.title_acquisition.accepts_title() {
            return;
        }
        let Some(title) = self
            .title_acquisition
            .title_for(raw_title, self.session.title.is_some())
        else {
            return;
        };
        let title = match SessionTitle::parse(title) {
            Ok(title) => title,
            Err(error) => {
                ora_warn!(
                    session_id = %self.session.id,
                    error = %error,
                    "ignored invalid agent session title",
                );
                return;
            }
        };
        if self.session.title.as_ref() == Some(&title) {
            return;
        }
        match self.repository.update_session_title(
            &self.session.id,
            &title,
            self.clock.now_timestamp_millis(),
        ) {
            Ok(session) => {
                self.session = session;
                // A root first-question edit permits a single successful Agent rename.
                if self.session.edited_from_id.is_some() {
                    self.title_acquisition.close();
                }
                self.events.session_title_updated(&self.session.id);
            }
            Err(error) => {
                ora_warn!(
                    session_id = %self.session.id,
                    error = %error,
                    "failed to persist agent session title",
                );
            }
        }
    }
}

/// Reports whether a `SessionInfoUpdate` signals completed context compaction for the parent
/// session itself (ignoring started/failed states and child-session projections).
pub(crate) fn is_parent_compaction_completed(info: &SessionInfoUpdate) -> bool {
    let Some(meta) = info.meta.as_ref() else {
        return false;
    };
    if ora_history::child_source_id(Some(meta)).is_some() {
        return false;
    }
    meta.get("opencode/compaction")
        .and_then(|value| value.as_object())
        .and_then(|compaction| compaction.get("status"))
        .and_then(|status| status.as_str())
        == Some("completed")
}
