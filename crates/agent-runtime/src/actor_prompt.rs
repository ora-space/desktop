//! One prompt turn: admission, provider streaming, and the end it reports.
//!
//! Kept apart from the actor's command loop so the turn's many termination paths stay readable
//! together: each one records why the turn ended before its owner can observe it settled.

use super::handoff::{AgentPrompt, prompt_for_agent, rebuild_prompt};
use super::prompt_liveness::PromptLiveness;
use super::prompt_retry::{StalledPrompt, retry_stalled_prompt};
use super::scheduling::{ActiveInput, ActiveInputState};
use super::session_followers::{FollowerOutput, SessionFollowers};
use super::title_acquisition::PollAttempt;
use super::tool_timing::ToolTimings;
use super::*;
use crate::attach::{LoadRestoration, RebuiltBindingCommit};
use crate::config_changes::TurnChannelEnd;
use crate::host::SkillCatalogSource;
use agent_client_protocol_schema::v1::SessionId as AcpSessionId;
use agent_client_protocol_schema::v1::{PromptRequest, PromptResponse, StopReason};
use ora_history::TurnEndedBy;
use ora_logging::{ora_debug, ora_warn};
use stale_load::{PromptAttempt, describes_provider, stale_load_retry_allowed};

pub(crate) use stale_load::produced_output;

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// Runs one prompt attempt; a stale restored session can rebuild and call this again once.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_prompt_attempt(
        &mut self,
        operation_id: u64,
        turn_id: String,
        prompt: Vec<ContentBlock>,
        record_prompt: RecordedTurn,
        inactivity_policy: PromptInactivityPolicy,
        end_report: PromptEndReport,
        events: mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
        mut attempt: PromptAttempt,
    ) {
        let original_prompt = prompt.clone();
        // Followers belong to the logical turn, so take them before any early return can drop
        // the attempt without a terminal boundary.
        let mut followers = attempt
            .followers
            .take()
            .unwrap_or_else(SessionFollowers::new);
        // An exit without a terminal provider response cannot prove remote work stopped.
        self.record_cleanup(operation_id, Err(runtime_unavailable()));
        let Some(mut channel) = self.channel.take() else {
            // Nothing was sent, so no side of the turn can be credited with ending it.
            end_report.record(PromptEndCause::Unknown);
            followers.finish(StopReason::Cancelled);
            return;
        };
        let client = channel.connection.client.clone();
        // Catch events that arrived after the previous operation ended but before this command
        // was accepted. Setup updates in `pending_updates` are intentional and stay separate.
        drain_idle_events(self, &mut channel).await;
        if let Ok(control) = channel.controls.try_recv() {
            match control {
                SessionControl::QueueOverflow => {
                    end_report.record(PromptEndCause::Unknown);
                    let _ = end_report.send_terminal(
                        &events,
                        Err(session_event_overflow("session event queue overflowed")),
                    );
                    self.isolate_channel(channel).await;
                    // A rebuild resend continues a recorded turn, which fails on Ora's side (D2).
                    if attempt.skip_record {
                        let failure = crate::turn_failure::internal_failure();
                        self.end_turn_with(StopReason::Cancelled, None, Some(failure), false);
                    }
                    followers.finish(StopReason::Cancelled);
                    return;
                }
                SessionControl::ConnectionLost(error) => {
                    end_report.record(PromptEndCause::SessionCrashed);
                    self.fail_prompt(&events, &end_report, error);
                    // The Agent was lost before the rebuild resend of a recorded turn (D2).
                    if attempt.skip_record {
                        let failure = crate::turn_failure::agent_unavailable_failure();
                        self.end_turn_with(StopReason::Cancelled, None, Some(failure), false);
                    }
                    followers.finish(StopReason::Cancelled);
                    return;
                }
            }
        }
        while let Some(notification) = channel.pending_updates.pop_front() {
            let update = match notification.update {
                // Never taken again: the stream already started from the options the session is on.
                SessionUpdate::ConfigOptionUpdate(_) => continue,
                update => {
                    self.observe_session_update(&update);
                    update
                }
            };
            // Only a retry already has followers here, and they joined on the session it replaced.
            if describes_provider(&update) {
                followers.send_update(&update, None);
            }
            if events
                .try_send(Ok(PromptSessionEvent::SessionUpdate {
                    update,
                    tool_timing: None,
                    seq: None,
                }))
                .is_err()
            {
                end_report.record(PromptEndCause::StreamDropped);
                self.end_on_channel(channel, TurnChannelEnd::Untold).await;
                // The host stopped reading the recorded turn's events (D1).
                if attempt.skip_record {
                    self.end_turn_with(
                        StopReason::Cancelled,
                        Some(TurnEndedBy::SessionEnd),
                        None,
                        false,
                    );
                }
                followers.finish(StopReason::Cancelled);
                return;
            }
        }
        let content_count = prompt.len();
        // Cheap cutoff only; the transcript is rendered if the prompt actually fails. It is taken
        // before the current prompt is recorded, so the rebuilt agent receives history up to this
        // turn and the prompt exactly once.
        let retry_cutoff = (record_prompt.allow_rebuild
            && attempt.allow_retry
            && self.load_restoration == LoadRestoration::Restored)
            .then(|| self.recorder.durable_bytes());
        let AgentPrompt {
            blocks,
            settles_handoff,
            prefix_len,
            branch_handoff,
        } = match attempt.blocks.take() {
            Some(prompt) => prompt,
            None => match prompt_for_agent(self, &prompt) {
                Ok(prompt) => prompt,
                Err(error) => {
                    end_report.record(PromptEndCause::Unknown);
                    let _ = end_report.send_terminal(&events, Err(error));
                    self.channel = Some(channel);
                    followers.finish(StopReason::Cancelled);
                    return;
                }
            },
        };
        let (blocks, catalog_commit) = match self
            .skill_catalog
            .skill_catalog(&self.session.workspace_id)
        {
            Ok(current_skills) => {
                let skill_injection = crate::skill_catalog::prepare_skill_catalog_injection(
                    self.announced_skills.as_ref(),
                    &current_skills,
                );
                let blocks = crate::skill_catalog::quote_handoff_skill_mentions(
                    blocks,
                    &current_skills.entries,
                    prefix_len,
                );
                let blocks = match &skill_injection {
                    Some(injection) => crate::skill_catalog::insert_catalog_block(
                        blocks,
                        injection.block_text.clone(),
                        prefix_len,
                    ),
                    None => blocks,
                };
                (blocks, Some(skill_injection))
            }
            Err(error) => {
                ora_warn!(
                    session_id = %self.session.id,
                    workspace_id = %self.session.workspace_id,
                    error = %error,
                    "failed to read skill catalog for prompt; skipping catalog injection for this turn",
                );
                (blocks, None)
            }
        };
        if branch_handoff
            && blocks
                .first()
                .and_then(|block| match block {
                    ContentBlock::Text(text) => Some(text.text.len()),
                    _ => None,
                })
                .is_some_and(|bytes| bytes > ora_history::BRANCH_TRANSCRIPT_MAX_BYTES)
        {
            end_report.record(PromptEndCause::Unknown);
            let _ = end_report.send_terminal(&events, Err(branch_transcript_too_large()));
            self.channel = Some(channel);
            followers.finish(StopReason::Cancelled);
            return;
        }
        let recorded = record_prompt.blocks.as_deref().unwrap_or(&prompt);
        let mut user_message_seq = None;
        let stopped_recording = if attempt.skip_record {
            false
        } else {
            let (outcome, seq) = match record_prompt.message_id.clone() {
                Some(message_id) => self.recorder.record_identified_prompt(recorded, message_id),
                None => self.recorder.record_prompt(recorded),
            };
            user_message_seq = seq;
            let stopped = matches!(outcome, RecordOutcome::JustFailed { .. });
            self.settle_record(outcome);
            stopped
        };
        if stopped_recording {
            // A turn already streaming is allowed to finish, because the agent's
            // work is real whether or not the file kept it. This one has not
            // started: nothing is lost by refusing it, and running it would put
            // the conversation somewhere the record cannot follow.
            end_report.record(PromptEndCause::Unknown);
            let _ = end_report.send_terminal(&events, Err(history_degraded()));
            self.channel = Some(channel);
            followers.finish(StopReason::Cancelled);
            return;
        }
        if self.turn_cancel.deadline().is_some() && !attempt.skip_record {
            self.finish_unsent_prompt(channel, &end_report, &events, &mut followers);
            return;
        }
        let agent_session_id = self.provider_session_id().to_string();
        let mut request = PromptRequest::new(agent_session_id.clone(), blocks);
        if let Some(instruction) = &record_prompt.attempt_instruction {
            request.prompt.push(instruction());
        }
        if let Some(reservation) = &record_prompt.reservation
            && let Err(error) = reservation.admit_provider_attempt()
        {
            end_report.record(PromptEndCause::Unknown);
            self.end_turn_with(
                StopReason::Cancelled,
                None,
                error.turn_failure().cloned(),
                false,
            );
            let _ = end_report.send_terminal(&events, Err(error));
            self.channel = Some(channel);
            followers.finish(StopReason::Cancelled);
            return;
        }
        ora_debug!(session_id = %self.session.id, content_count = content_count, policy = ?inactivity_policy, "session/prompt sent");
        let mut pending = match crate::prompt_reservation::send_prompt_request(
            &channel.connection,
            AcpSessionId::new(agent_session_id.clone()),
            &request,
            record_prompt.reservation.as_ref(),
        )
        .await
        {
            Ok(pending) => {
                self.prompt_accepted = true;
                let _ = events.try_send(Ok(PromptSessionEvent::PromptAccepted {
                    turn_id: turn_id.clone(),
                    user_message_seq,
                    handoff_settled: settles_handoff,
                }));
                // Commit announced skill paths only once the ACP request is accepted on the wire:
                // any failure before admission or send leaves the next prompt free to re-emit.
                // A catalog read error skips both injection and commit so the next turn retries
                // against the previous announced baseline. An initial turn with a readable empty
                // catalog records the empty announced set (ADR D3) so a skill installed later
                // arrives as an incremental update rather than full.
                if let Some(skill_injection) = catalog_commit {
                    if let Some(injection) = skill_injection {
                        self.announced_skills = Some(injection.next_announced);
                    } else {
                        self.announced_skills.get_or_insert_with(Default::default);
                    }
                }
                pending
            }
            Err(error) => {
                // The request never reached the agent, so a transcript this prompt
                // was carrying is still owed and stays owed — in memory and, since
                // no delivery was recorded, across a restart as well.
                end_report.record(PromptEndCause::Unknown);
                // A transport failure while sending is the Agent's absence (D2/D7).
                let error = map_prompt_error(error);
                self.end_turn_with(
                    StopReason::Cancelled,
                    None,
                    error.turn_failure().cloned(),
                    false,
                );
                let _ = end_report.send_terminal(&events, Err(error));
                self.isolate_channel(channel).await;
                followers.finish(StopReason::Cancelled);
                return;
            }
        };
        let mut liveness = self.prompt_liveness(&record_prompt, inactivity_policy);
        if settles_handoff {
            self.settle_accepted_handoff(branch_handoff, agent_session_id);
        }
        let mut permissions = crate::prompt_permissions::PromptPermissions::default();
        let mut input_state = ActiveInputState::default();
        let mut saw_output = false;
        let mut permission_seen = false;
        let mut tool_timings = ToolTimings::default();
        loop {
            // At expiry, drain only the inputs already ready at the boundary. A flowing
            // queue of unrelated notifications must not postpone a timeout indefinitely.
            let input = if let Some(deadline) = liveness.wait_deadline() {
                let boundary = input_state.boundary_deadline().unwrap_or(deadline);
                if tokio::time::Instant::now() >= boundary {
                    let next = input_state.at_wait_deadline(
                        boundary,
                        &mut channel.events,
                        &mut channel.controls,
                        &mut self.commands,
                        &self.turn_cancel,
                    );
                    if next.is_none() && boundary != deadline {
                        input_state.clear_wait_boundary();
                        continue;
                    }
                    next
                } else if self.turn_cancel.deadline().is_none()
                    && let Some(permission) = permissions.take_deferred()
                {
                    Some(ActiveInput::Event(SessionEvent::Permission(permission)))
                } else {
                    tokio::select! {
                        biased;
                        () = tokio::time::sleep_until(deadline) => continue,
                        input = input_state.recv(&mut channel.events, &mut channel.controls, &mut self.commands) => Some(input),
                    }
                }
            } else {
                tokio::select! {
                    input = input_state.recv(&mut channel.events, &mut channel.controls, &mut self.commands) => Some(input),
                    () = liveness.wait(), if inactivity_policy == PromptInactivityPolicy::Timeout => None,
                }
            };
            let Some(input) = input else {
                if liveness.wait_deadline().is_some() {
                    self.finish_expired_wait(
                        channel,
                        pending,
                        liveness.snapshot(),
                        crate::turn_cancel::PromptStop {
                            operation_id,
                            client: &client,
                            permissions: &permissions.pending,
                            events: &events,
                            end_report: &end_report,
                            followers: &mut followers,
                            tool_timings: &tool_timings,
                            saw_output: &mut saw_output,
                        },
                    )
                    .await;
                    return;
                }
                match retry_stalled_prompt(
                    self,
                    &mut channel,
                    pending,
                    operation_id,
                    &turn_id,
                    &events,
                    &mut liveness,
                    &mut permissions.pending,
                    &mut request,
                    record_prompt.attempt_instruction.as_deref(),
                    record_prompt.reservation.as_ref(),
                    &mut saw_output,
                    &mut followers,
                )
                .await
                {
                    StalledPrompt::Resent(resent) => {
                        tool_timings = ToolTimings::default();
                        pending = resent;
                        continue;
                    }
                    StalledPrompt::Cancelled { stop, answer } => {
                        // A stop that reached the watchdog's waits ends the turn as that stop,
                        // never re-sent.
                        self.finish_wait_stop(
                            channel,
                            stop,
                            answer,
                            crate::turn_cancel::PromptStop {
                                operation_id,
                                client: &client,
                                permissions: &permissions.pending,
                                events: &events,
                                end_report: &end_report,
                                followers: &mut followers,
                                tool_timings: &tool_timings,
                                saw_output: &mut saw_output,
                            },
                        )
                        .await;
                        return;
                    }
                    StalledPrompt::Overflowed => {
                        self.fail_overflowed_prompt(
                            channel,
                            crate::turn_cancel::PromptStop {
                                operation_id,
                                client: &client,
                                permissions: &permissions.pending,
                                events: &events,
                                end_report: &end_report,
                                followers: &mut followers,
                                tool_timings: &tool_timings,
                                saw_output: &mut saw_output,
                            },
                        )
                        .await;
                        return;
                    }
                    StalledPrompt::Failed(error) => {
                        // The inactivity schedule gave up: this is a system timeout, never the
                        // user's own stop, even though both end the turn as `Cancelled`.
                        end_report.record(PromptEndCause::InactivityTimeout);
                        let turn_failure = error.turn_failure().cloned();
                        self.end_timed_turn_with(
                            StopReason::Cancelled,
                            &tool_timings,
                            None,
                            turn_failure,
                            saw_output,
                        );
                        followers.finish(StopReason::Cancelled);
                        let _ = end_report.send_terminal(&events, Err(error));
                        self.isolate_channel(channel).await;
                        return;
                    }
                }
            };
            match input {
                ActiveInput::Event(SessionEvent::Update(update, arrived)) => {
                    saw_output |= produced_output(&update.update);
                    // Record before forwarding: a client that drops mid-turn must not also cost
                    // the durable record of what the provider produced.
                    channel.observe_commands(&update.update);
                    self.observe_session_update(&update.update);
                    let update = update.update;
                    liveness.observe_at(
                        &update,
                        if liveness.wait_deadline().is_some() {
                            arrived
                        } else {
                            tokio::time::Instant::now()
                        },
                    );
                    let tool_timing = tool_timings.observe(&update);
                    let outcome = match &tool_timing {
                        Some(timing) => self.recorder.record_timed_update(&update, timing),
                        None => self.recorder.record_update(&update),
                    };
                    self.settle_record(outcome);
                    let Err(delivery) = follow::forward_update(
                        &channel,
                        &mut followers,
                        &events,
                        update,
                        tool_timing,
                    ) else {
                        continue;
                    };
                    let (cause, ended_by, error) = match delivery {
                        follow::OwnerDeliveryError::Closed => (
                            PromptEndCause::StreamDropped,
                            Some(TurnEndedBy::SessionEnd),
                            None,
                        ),
                        // The provider update is already recorded. Signal Ora's failure to the
                        // still-live owner after the admitted prefix via its bounded terminal slot.
                        follow::OwnerDeliveryError::Full => (
                            PromptEndCause::Unknown,
                            None,
                            Some(
                                session_event_overflow("prompt output queue overflowed")
                                    .with_turn_failure(crate::turn_failure::internal_failure()),
                            ),
                        ),
                    };
                    end_report.record(cause);
                    self.end_timed_turn_with(
                        StopReason::Cancelled,
                        &tool_timings,
                        ended_by,
                        error
                            .as_ref()
                            .and_then(|failure| failure.turn_failure().cloned()),
                        error.is_some() && saw_output,
                    );
                    followers.finish(StopReason::Cancelled);
                    self.accept_changes_on(&mut channel);
                    self.cancel(&client, &permissions.pending).await;
                    if let Some(error) = error {
                        let _ = end_report.send_terminal(&events, Err(error));
                    }
                    self.isolate_channel(channel).await;
                    return;
                }
                ActiveInput::Event(SessionEvent::Permission(permission)) => {
                    permission_seen = true;
                    if let Err(error) = permissions
                        .answer(
                            &client,
                            &self.session.id,
                            permission,
                            &mut liveness,
                            input_state.boundary_deadline(),
                        )
                        .await
                    {
                        ora_warn!(session_id = %self.session.id, error = %error, "failed to answer permission request");
                        end_report.record(PromptEndCause::Unknown);
                        // An unanswerable permission request fails on Ora's side (D2).
                        self.end_timed_turn_with(
                            StopReason::Cancelled,
                            &tool_timings,
                            None,
                            Some(crate::turn_failure::internal_failure()),
                            saw_output,
                        );
                        followers.finish(StopReason::Cancelled);
                        self.cancel(&client, &permissions.pending).await;
                        self.isolate_channel(channel).await;
                        return;
                    }
                }
                ActiveInput::Event(SessionEvent::Response(response)) => {
                    if !pending.matches_response(&response) {
                        if let Some(update) = self.settle_config_change(&mut channel, response) {
                            followers.send_update(&update, None);
                            let _ = events.try_send(Ok(PromptSessionEvent::SessionUpdate {
                                update,
                                tool_timing: None,
                                seq: None,
                            }));
                        }
                        continue;
                    }
                    if !permissions.pending.is_empty() {
                        // The prompt answered during arbitration. Release its deferred requests before reusing the channel.
                        let _ = tokio::time::timeout(
                            CANCELLATION_GRACE,
                            crate::prompt_permissions::cancel_pending(
                                &client,
                                &permissions.pending,
                            ),
                        )
                        .await;
                    }
                    match pending.finish(response) {
                        Ok(response) => {
                            self.finish_completed_prompt(
                                channel,
                                response,
                                operation_id,
                                crate::turn_cancel::PromptEnd {
                                    events: &events,
                                    end_report: &end_report,
                                    followers: &mut followers,
                                    tool_timings: &tool_timings,
                                    saw_output,
                                },
                            )
                            .await;
                        }
                        Err(error) => {
                            // A restored workflow session can be rebuilt only after explicit
                            // rejection of this provider session, never on a generic RPC failure.
                            let retry_cutoff = retry_cutoff.filter(|_| {
                                !record_prompt.workflow
                                    || (!permission_seen
                                        && crate::support::provider_session_invalid(&error))
                            });
                            self.handle_prompt_failure(
                                operation_id,
                                turn_id,
                                original_prompt,
                                record_prompt,
                                inactivity_policy,
                                channel,
                                error,
                                events,
                                end_report,
                                followers,
                                &tool_timings,
                                saw_output,
                                retry_cutoff,
                            )
                            .await;
                            return;
                        }
                    }
                    return;
                }
                // A lost connection both reports itself and closes the queue, and either may be read
                // first, so both end the turn the same way. The events and controls senders live in
                // the same ACP route, so a closed controls queue is the same teardown, not the host.
                lost @ (ActiveInput::Control(SessionControl::ConnectionLost(_))
                | ActiveInput::EventsClosed
                | ActiveInput::ControlsClosed) => {
                    let error = match lost {
                        ActiveInput::Control(SessionControl::ConnectionLost(error)) => error,
                        _ => runtime_unavailable(),
                    };
                    end_report.record(PromptEndCause::SessionCrashed);
                    // The Agent died or the transport broke before any cancel was written: the
                    // turn fails as `agent_unavailable` (D2/D7), on the record and the error alike.
                    let error =
                        error.with_turn_failure(crate::turn_failure::agent_unavailable_failure());
                    self.end_timed_turn_with(
                        StopReason::Cancelled,
                        &tool_timings,
                        None,
                        error.turn_failure().cloned(),
                        saw_output,
                    );
                    followers.finish(StopReason::Cancelled);
                    self.fail_prompt(&events, &end_report, error);
                    return;
                }
                ActiveInput::Control(SessionControl::QueueOverflow) => {
                    self.fail_overflowed_prompt(
                        channel,
                        crate::turn_cancel::PromptStop {
                            operation_id,
                            client: &client,
                            permissions: &permissions.pending,
                            events: &events,
                            end_report: &end_report,
                            followers: &mut followers,
                            tool_timings: &tool_timings,
                            saw_output: &mut saw_output,
                        },
                    )
                    .await;
                    return;
                }
                ActiveInput::Command(RuntimeCommand::RespondToPermission { request, response }) => {
                    let result =
                        respond_permission(&client, request, &mut permissions.pending).await;
                    let _ = response.send(result);
                }
                ActiveInput::Command(RuntimeCommand::Cancel {
                    operation_id: cancelled,
                    completion,
                }) if followers.contains(cancelled) => {
                    // Waiting for a view's disk replay must not stall the independent prompt.
                    let cleanup = followers.remove_and_wait(cancelled);
                    tokio::spawn(async move {
                        let result = cleanup.await;
                        if let Some(completion) = completion {
                            let _ = completion.send(result);
                        }
                    });
                }
                ActiveInput::Command(command)
                    if matches!(
                        &command,
                        RuntimeCommand::CancelActivePrompt { target_turn_id }
                            if target_turn_id
                                .as_deref()
                                .is_none_or(|target| target == turn_id)
                    ) || matches!(
                        &command,
                        RuntimeCommand::Cancel {
                            operation_id: cancelled,
                            ..
                        } if *cancelled == operation_id
                    ) =>
                {
                    let notify_owner = matches!(command, RuntimeCommand::CancelActivePrompt { .. });
                    let completion = match command {
                        RuntimeCommand::Cancel { completion, .. } => completion,
                        _ => None,
                    };
                    self.settle_prompt_cancel(
                        channel,
                        pending,
                        crate::turn_cancel::PromptStop {
                            operation_id,
                            client: &client,
                            permissions: &permissions.pending,
                            events: &events,
                            end_report: &end_report,
                            followers: &mut followers,
                            tool_timings: &tool_timings,
                            saw_output: &mut saw_output,
                        },
                        notify_owner,
                        completion,
                    )
                    .await;
                    return;
                }
                ActiveInput::Command(RuntimeCommand::Stop { response }) => {
                    self.stop_session_during_prompt(
                        channel,
                        crate::turn_cancel::PromptStop {
                            operation_id,
                            client: &client,
                            permissions: &permissions.pending,
                            events: &events,
                            end_report: &end_report,
                            followers: &mut followers,
                            tool_timings: &tool_timings,
                            saw_output: &mut saw_output,
                        },
                        /*cancel*/ true,
                        response,
                    )
                    .await;
                    return;
                }
                ActiveInput::Command(RuntimeCommand::Prompt { accepted, .. }) => {
                    let _ = accepted.send(Err(session_busy()));
                }
                ActiveInput::Command(RuntimeCommand::Load {
                    cleanup,
                    operation_id,
                    events,
                    accepted,
                }) => {
                    self.follow_prompt(
                        operation_id,
                        &turn_id,
                        &channel,
                        &mut followers,
                        FollowerOutput {
                            events,
                            completion: cleanup,
                        },
                        accepted,
                    );
                }
                ActiveInput::Command(RuntimeCommand::ChangeConfig(request)) => {
                    self.change_config(Some(&mut channel), request).await;
                }
                ActiveInput::Command(RuntimeCommand::AdoptUserTitle { title, response }) => {
                    self.adopt_user_title(title);
                    let _ = response.send(());
                }
                ActiveInput::Command(RuntimeCommand::Cancel {
                    operation_id,
                    completion,
                }) => {
                    if let Some(completion) = completion {
                        let _ = completion.send(self.cleanup_outcome(operation_id));
                    }
                }
                ActiveInput::Command(RuntimeCommand::CancelActivePrompt { .. }) => {}
                // A running prompt is not quiet; the question is only asked between turns.
                ActiveInput::Command(RuntimeCommand::TakeIdleTurnTraffic { response }) => {
                    let _ = response.send(true);
                }
                ActiveInput::Command(RuntimeCommand::InspectBranchState { response }) => {
                    let _ = response.send(crate::command::BranchActorState::Busy);
                }
                // The channel is borrowed, not gone: the session still has its provider.
                ActiveInput::Command(RuntimeCommand::ReadOptions { response }) => {
                    let _ =
                        response.send(Some(channel.view_options(&self.reported_config_options)));
                }
                ActiveInput::Command(RuntimeCommand::McpDesiredMaybeChanged) => {
                    self.note_desired_mcp();
                }
                ActiveInput::Command(RuntimeCommand::TitlePoll {
                    attempt: PollAttempt::First,
                }) => {
                    self.title_acquisition.finish_attempt(PollAttempt::First);
                }
                ActiveInput::Command(RuntimeCommand::TitlePoll {
                    attempt: PollAttempt::Final,
                }) => {
                    self.title_acquisition.finish_attempt(PollAttempt::Final);
                    self.title_acquisition.close();
                }
                ActiveInput::Command(RuntimeCommand::TitleUpdate { update }) => {
                    self.observe_session_update(&update);
                }
                ActiveInput::CommandsClosed => {
                    self.end_prompt_without_commands(
                        channel,
                        crate::turn_cancel::PromptStop {
                            operation_id,
                            client: &client,
                            permissions: &permissions.pending,
                            events: &events,
                            end_report: &end_report,
                            followers: &mut followers,
                            tool_timings: &tool_timings,
                            saw_output: &mut saw_output,
                        },
                        /*cancel*/ true,
                    )
                    .await;
                    return;
                }
            }
        }
    }
}

#[path = "actor_prompt/acceptance.rs"]
mod acceptance;
#[path = "actor_prompt/completion.rs"]
mod completion;
#[path = "actor_prompt/entry.rs"]
mod entry;
#[path = "actor_prompt/failure.rs"]
mod failure;
#[path = "actor_prompt/follow.rs"]
mod follow;
#[path = "actor_prompt/stale_load.rs"]
mod stale_load;
#[cfg(test)]
#[path = "actor_prompt/tests.rs"]
mod tests;
