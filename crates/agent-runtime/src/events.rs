use super::RuntimeActor;
use super::RuntimeCommand;
use super::connection::AgentAcpClient;
use super::routing::{SessionChannel, SessionEvent};
use crate::AgentRuntimeHost;
use crate::RuntimeError;
use crate::actor::actor_prompt::produced_output;
use agent_client_protocol_schema::v1::{
    RequestPermissionOutcome, RequestPermissionResponse, SessionUpdate,
};
use ora_contracts::PromptSessionEvent;
use tokio::sync::mpsc;

/// Drains an idle session's event FIFO while preserving titles and options for the actor and the
/// command catalog for the next prompt.
///
/// Idle traffic must not leak into the next prompt, but dropping `SessionInfoUpdate` here would
/// lose a push title that arrived after attach and before the first eligible prompt, and dropping
/// `AvailableCommandsUpdate` would lose the only report an Agent sends after answering setup.
///
/// Returns whether any drained event was turn traffic, so an idle actor can report it.
pub(super) async fn drain_idle_events<H: AgentRuntimeHost>(
    actor: &mut RuntimeActor<H>,
    channel: &mut SessionChannel,
) -> bool {
    let mut traffic = false;
    // Bound the synchronous snapshot so a noisy provider cannot keep an idle actor
    // from returning to its command loop forever.
    let queued = channel.events.len();
    for _ in 0..queued {
        let Ok(event) = channel.events.try_recv() else {
            break;
        };
        traffic |= is_turn_traffic(&event);
        consume_idle_event(actor, channel, event).await;
    }
    traffic
}

/// Keeps the parts of one idle event that outlive it, then settles the event itself.
///
/// Options are taken here, at the event's turn: passing them on as a command would let a frame the
/// agent sent later overtake them.
pub(super) async fn consume_idle_event<H: AgentRuntimeHost>(
    actor: &mut RuntimeActor<H>,
    channel: &mut SessionChannel,
    event: SessionEvent,
) {
    match event {
        SessionEvent::Update(update, _) => {
            channel.retain_commands(&update);
            if matches!(update.update, SessionUpdate::ConfigOptionUpdate(_)) {
                actor.observe_session_update(&update.update);
            } else if let Some(title_updates) = actor.command_sender.upgrade() {
                let _ = title_updates.send(RuntimeCommand::TitleUpdate {
                    update: Box::new(update.update),
                });
            }
        }
        SessionEvent::Response(response) => {
            // An idle session has no stream to show it on.
            let _ = actor.settle_config_change(channel, response);
        }
        event @ SessionEvent::Permission(_) => {
            let client = channel.connection.client.clone();
            settle_idle_event(&client, event).await;
        }
    }
}

/// Whether an event belongs to a turn rather than to the session.
///
/// Session-level notifications (title, available commands, modes, config options, usage) are
/// sent between turns by design and do not count; every other update, including kinds this
/// runtime does not know, and every permission request does.
pub(super) fn is_turn_traffic(event: &SessionEvent) -> bool {
    match event {
        SessionEvent::Update(update, _) => !session_level(&update.update),
        SessionEvent::Permission(_) => true,
        SessionEvent::Response(_) => false,
    }
}

/// Whether an update describes the session rather than any turn.
fn session_level(update: &SessionUpdate) -> bool {
    matches!(
        update,
        SessionUpdate::SessionInfoUpdate(_)
            | SessionUpdate::AvailableCommandsUpdate(_)
            | SessionUpdate::CurrentModeUpdate(_)
            | SessionUpdate::ConfigOptionUpdate(_)
            | SessionUpdate::UsageUpdate(_)
    )
}

/// Settles one unexpected idle event without allowing it to leak into a later operation.
pub(super) async fn settle_idle_event(client: &AgentAcpClient, event: SessionEvent) {
    match event {
        SessionEvent::Permission(permission) => {
            let _ = client
                .respond(
                    &permission.request_id,
                    &RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled),
                )
                .await;
        }
        SessionEvent::Update(_, _) | SessionEvent::Response(_) => {}
    }
}

/// Drains a cancelled prompt through its response fence while preserving its history.
///
/// `observe` sees every update before it is recorded, so a caller that keeps judging the cancelled
/// attempt afterwards (the watchdog's resend wait) works from what the attempt really sent.
#[allow(clippy::too_many_arguments)]
pub(super) async fn settle_cancelled_prompt<Response, H: AgentRuntimeHost>(
    actor: &mut RuntimeActor<H>,
    channel: &mut SessionChannel,
    client: &AgentAcpClient,
    pending: ora_acp::PendingSessionRequest<Response>,
    events: &mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
    saw_output: &mut bool,
    followers: &mut crate::session_followers::SessionFollowers,
    mut observe: impl FnMut(&SessionUpdate),
) -> Option<Result<Response, ora_acp::AcpError>>
where
    Response: serde::de::DeserializeOwned,
{
    loop {
        match channel.events.recv().await {
            Some(SessionEvent::Update(update, _)) => {
                observe(&update.update);
                *saw_output |= produced_output(&update.update);
                channel.observe_commands(&update.update);
                actor.observe_session_update(&update.update);
                let Some(update) = actor.host_tools.calls.merge(update.update) else {
                    continue;
                };
                let outcome = actor.recorder.record_update(&update);
                actor.settle_record(outcome);
                followers.send_update(&update, None);
                let _ = events.try_send(Ok(PromptSessionEvent::SessionUpdate {
                    update,
                    tool_timing: None,
                    seq: None,
                }));
            }
            Some(SessionEvent::Permission(permission)) => {
                let _ = client
                    .respond(
                        &permission.request_id,
                        &RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled),
                    )
                    .await;
            }
            Some(SessionEvent::Response(response)) => {
                if !pending.matches_response(&response) {
                    if let Some(update) = actor.settle_config_change(channel, response) {
                        followers.send_update(&update, None);
                        let _ = events.try_send(Ok(PromptSessionEvent::SessionUpdate {
                            update,
                            tool_timing: None,
                            seq: None,
                        }));
                    }
                    continue;
                }
                return Some(pending.finish(response));
            }
            None => return None,
        }
    }
}

/// Records events already queued when cancellation settlement exceeds its grace period.
pub(super) async fn drain_queued_prompt_events<H: AgentRuntimeHost>(
    actor: &mut RuntimeActor<H>,
    channel: &mut SessionChannel,
    client: &AgentAcpClient,
    events: &mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
    saw_output: &mut bool,
    followers: &mut crate::session_followers::SessionFollowers,
) {
    // Only drain the snapshot that was accepted before isolation was requested. Events
    // arriving after this point belong to the abandoned provider request.
    let queued = channel.events.len();
    for _ in 0..queued {
        let Ok(event) = channel.events.try_recv() else {
            break;
        };
        match event {
            SessionEvent::Update(update, _) => {
                *saw_output |= produced_output(&update.update);
                actor.observe_session_update(&update.update);
                let Some(update) = actor.host_tools.calls.merge(update.update) else {
                    continue;
                };
                let outcome = actor.recorder.record_update(&update);
                actor.settle_record(outcome);
                followers.send_update(&update, None);
                let _ = events.try_send(Ok(PromptSessionEvent::SessionUpdate {
                    update,
                    tool_timing: None,
                    seq: None,
                }));
            }
            SessionEvent::Permission(permission) => {
                let _ = client
                    .respond(
                        &permission.request_id,
                        &RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled),
                    )
                    .await;
            }
            SessionEvent::Response(response) => {
                if let Some(update) = actor.settle_config_change(channel, response) {
                    followers.send_update(&update, None);
                    let _ = events.try_send(Ok(PromptSessionEvent::SessionUpdate {
                        update,
                        tool_timing: None,
                        seq: None,
                    }));
                }
            }
        }
    }
}
