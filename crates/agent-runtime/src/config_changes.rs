//! Orders configuration answers with the other frames of their session and settles the changes that
//! are still waiting for one when their provider session goes.

use crate::command::ConfigChangeRequest;
use crate::events::settle_idle_event;
use crate::routing::{SessionChannel, SessionEvent};
use crate::support::session_stopped;
use crate::support::{agent_timed_out, map_acp_error, runtime_unavailable};
use crate::{AgentRuntimeHost, RuntimeActor, RuntimeError, SESSION_SETUP_TIMEOUT};
use agent_client_protocol_schema::v1::{
    AGENT_METHOD_NAMES, ConfigOptionUpdate, SessionConfigId, SessionConfigOption,
    SessionConfigOptionValue, SessionNotification, SessionUpdate, SetSessionConfigOptionRequest,
    SetSessionConfigOptionResponse,
};
use ora_acp::{PendingSessionRequest, SessionResponse};
use std::future::Future;
use std::pin::Pin;
use tokio::sync::oneshot::{self, error::TryRecvError};
use tokio::time::timeout;

/// How a turn ended on its channel, which decides the channel and the changes still in flight on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TurnChannelEnd {
    /// The session can go on and the turn's receiver was told how it ended: the channel stays.
    Told,
    /// The session could go on, but telling the turn's receiver failed (its stream is closed or
    /// full). The host gives the channel up, which is no failure of the agent, so the changes in
    /// flight are made.
    Untold,
    /// The agent left the session unusable. The channel goes and the changes in flight fail.
    Unusable,
}

impl TurnChannelEnd {
    /// Names the end of a turn from what is left of its session and of its receiver.
    pub(crate) fn of(session: SessionAfterTurn, receiver: TurnReceiver) -> Self {
        match (session, receiver) {
            (SessionAfterTurn::Unusable, _) => Self::Unusable,
            (SessionAfterTurn::Usable, TurnReceiver::Told) => Self::Told,
            (SessionAfterTurn::Usable, TurnReceiver::Gone) => Self::Untold,
        }
    }
}

/// Whether the provider session can serve another turn after this one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SessionAfterTurn {
    Usable,
    Unusable,
}

impl SessionAfterTurn {
    /// A session the agent still holds after the turn: the turn ended in a way it recovers from
    /// (`reusable`: a failure it can go on after, or a cancel it confirmed stopped) and the session
    /// was not lost (`session_invalid`).
    pub(crate) fn after(reusable: bool, session_invalid: bool) -> Self {
        if reusable && !session_invalid {
            Self::Usable
        } else {
            Self::Unusable
        }
    }
}

/// Whether the turn's receiver took the event that ended it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TurnReceiver {
    Told,
    Gone,
}

impl TurnReceiver {
    /// Reads what sending the turn's last event came to.
    pub(crate) fn from_send<T, E>(sent: &Result<T, E>) -> Self {
        if sent.is_ok() { Self::Told } else { Self::Gone }
    }
}

/// What a caller waiting for a configuration change is told.
pub(crate) type ConfigChangeOutcome = Result<(), RuntimeError>;

/// Writes one request the actor did not wait for.
pub(crate) type ConfigChangeWrite = Pin<Box<dyn Future<Output = Result<(), RuntimeError>> + Send>>;

/// How a configuration change is on its way to the agent.
pub(crate) enum ConfigChangeRoute {
    /// The actor waits for the answer, and tells the caller what came of it.
    Asked {
        /// What is left of writing the request, when the agent was not reading.
        write: Option<ConfigChangeWrite>,
        outcome: oneshot::Receiver<ConfigChangeOutcome>,
    },
}

/// The changes one provider session was asked for and has not answered.
///
/// They live with its channel because only that channel carries their answers. Dropping it is what
/// fails them, so a change the host gave up on itself has to be accepted before.
#[derive(Default)]
pub(crate) struct ConfigChanges {
    unanswered: Vec<UnansweredChange>,
}

/// One change, and the caller waiting for it unless it gave up.
struct UnansweredChange {
    pending: PendingSessionRequest<SetSessionConfigOptionResponse>,
    caller: Option<oneshot::Sender<ConfigChangeOutcome>>,
    /// Told once the request is written, when that was left to the caller.
    written: Option<oneshot::Receiver<()>>,
}

impl ConfigChanges {
    /// Reports every change as made, although its answer can no longer arrive.
    ///
    /// For a provider session the host gave up: the agent was asked, and nothing suggests that it
    /// refused. A session lost to its agent must not come here.
    pub(crate) fn accept(&mut self) {
        for change in self.unanswered.drain(..) {
            change.tell(Ok(()));
        }
    }

    /// Forgets the changes whose callers gave up before the agent was asked.
    fn forget_unasked(&mut self) {
        self.unanswered
            .retain_mut(|change| match change.written.as_mut() {
                Some(written) => match written.try_recv() {
                    Ok(()) => {
                        change.written = None;
                        true
                    }
                    Err(TryRecvError::Empty) => true,
                    Err(TryRecvError::Closed) => false,
                },
                None => true,
            });
    }

    /// Takes out the change this response answers.
    fn answered_by(&mut self, response: &SessionResponse) -> Option<UnansweredChange> {
        let index = self
            .unanswered
            .iter()
            .position(|change| change.pending.matches_response(response))?;
        Some(self.unanswered.remove(index))
    }
}

impl UnansweredChange {
    /// Tells the caller what came of the change.
    fn tell(self, outcome: ConfigChangeOutcome) {
        if let Some(caller) = self.caller {
            let _ = caller.send(outcome);
        }
    }
}

/// Registers a change on the stream that carries a provider session's other frames, and returns what
/// is left to write.
fn prepare(
    channel: &SessionChannel,
    agent_session_id: &str,
    config_id: &SessionConfigId,
    value: &SessionConfigOptionValue,
) -> (
    PendingSessionRequest<SetSessionConfigOptionResponse>,
    ConfigChangeWrite,
) {
    let (pending, write) = channel.connection.client.prepare_session_request(
        agent_client_protocol_schema::v1::SessionId::new(agent_session_id.to_string()),
        AGENT_METHOD_NAMES.session_set_config_option,
        &SetSessionConfigOptionRequest::new(
            agent_session_id.to_string(),
            config_id.clone(),
            value.clone(),
        ),
    );
    (
        pending,
        Box::pin(async move { write.await.map_err(map_acp_error) }),
    )
}

/// Asks a provider session being set up for one option, reading its frames up to the answer.
///
/// `observe` is given every update that came before the answer, in order. An answer that comes too
/// late for this setup is adopted by whoever reads the channel then.
pub(crate) async fn ask_during_setup(
    channel: &mut SessionChannel,
    agent_session_id: &str,
    config_id: &SessionConfigId,
    value: &SessionConfigOptionValue,
    mut observe: impl FnMut(&mut SessionChannel, SessionNotification),
) -> Result<Vec<SessionConfigOption>, RuntimeError> {
    let (pending, write) = prepare(channel, agent_session_id, config_id, value);
    let read = timeout(SESSION_SETUP_TIMEOUT, async {
        write.await?;
        loop {
            match channel.events.recv().await {
                Some(SessionEvent::Update(update, _)) => observe(channel, update),
                Some(SessionEvent::Response(response)) if pending.matches_response(&response) => {
                    return Ok(response);
                }
                Some(event) => {
                    let client = channel.connection.client.clone();
                    settle_idle_event(&client, event).await;
                }
                None => return Err(runtime_unavailable()),
            }
        }
    })
    .await;
    match read {
        Ok(Ok(response)) => Ok(pending
            .finish(response)
            .map_err(map_acp_error)?
            .config_options),
        Ok(Err(error)) => Err(error),
        Err(_elapsed) => {
            channel.config_changes.unanswered.push(UnansweredChange {
                pending,
                caller: None,
                written: None,
            });
            Err(agent_timed_out("agent configuration timed out"))
        }
    }
}

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// Asks the provider behind `channel` for one option, or leaves that to a caller when there is
    /// none.
    pub(crate) async fn change_config(
        &mut self,
        channel: Option<&mut SessionChannel>,
        request: ConfigChangeRequest,
    ) {
        let ConfigChangeRequest {
            config_id,
            value,
            accepted,
        } = request;
        // A caller that gave up before the actor got here never asked for anything.
        if accepted.is_closed() {
            return;
        }
        // Without a provider there are no current options to change: the choice is the view's
        // intent for the next attach.
        let Some(channel) = channel else {
            let _ = accepted.send(Err(session_stopped()));
            return;
        };
        if let Err(error) = self.connection.ensure_channel_current(channel) {
            let _ = accepted.send(Err(error));
            return;
        }
        let (pending, mut write) = prepare(channel, self.provider_session_id(), &config_id, &value);
        // Written here while the agent reads, which keeps changes in the order they were asked for.
        // An agent that does not must hold up its caller alone: this actor still has to stop.
        let write = tokio::select! {
            biased;
            written = &mut write => match written {
                Ok(()) => None,
                Err(error) => {
                    let _ = accepted.send(Err(error));
                    return;
                }
            },
            () = std::future::ready(()) => Some(write),
        };
        let (write, written) = match write {
            Some(write) => {
                let (report, written) = oneshot::channel();
                let write: ConfigChangeWrite = Box::pin(async move {
                    write.await?;
                    let _ = report.send(());
                    Ok(())
                });
                (Some(write), Some(written))
            }
            None => (None, None),
        };
        channel.config_changes.forget_unasked();
        let (caller, outcome) = oneshot::channel();
        channel.config_changes.unanswered.push(UnansweredChange {
            pending,
            caller: Some(caller),
            written,
        });
        let _ = accepted.send(Ok(ConfigChangeRoute::Asked { write, outcome }));
    }

    /// Settles the change this response answers, if it answers one.
    ///
    /// Called from every place that reads a session's frames, at the answer's turn among them. Returns
    /// the options to show when its caller is gone, because nobody else tells the views then.
    pub(crate) fn settle_config_change(
        &mut self,
        channel: &mut SessionChannel,
        response: SessionResponse,
    ) -> Option<SessionUpdate> {
        let UnansweredChange {
            pending, caller, ..
        } = channel.config_changes.answered_by(&response)?;
        let outcome = match pending.finish(response) {
            Ok(answer) => {
                self.adopt_config_options(answer.config_options);
                Ok(())
            }
            Err(error) => Err(map_acp_error(error)),
        };
        let made = outcome.is_ok();
        if let Some(caller) = caller {
            let _ = caller.send(outcome);
        }
        // The caller learns only that the change was made; every view, the caller's included,
        // learns what it left the session on from the streams this goes to.
        made.then(|| {
            SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(
                channel.view_options(&self.reported_config_options),
            ))
        })
    }

    /// Takes the options one answer carries, as if the agent had reported them.
    pub(crate) fn adopt_config_options(&mut self, config_options: Vec<SessionConfigOption>) {
        self.observe_session_update(&SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(
            config_options,
        )));
    }

    /// Ends a turn on its channel as `end` says: see [`TurnChannelEnd`].
    pub(crate) async fn end_on_channel(
        &mut self,
        mut channel: SessionChannel,
        end: TurnChannelEnd,
    ) {
        match end {
            TurnChannelEnd::Told => self.channel = Some(channel),
            TurnChannelEnd::Untold => {
                self.accept_changes_on(&mut channel);
                self.isolate_channel(channel).await;
            }
            TurnChannelEnd::Unusable => self.isolate_channel(channel).await,
        }
    }

    /// Reports the unanswered changes of a session the host gives up as made.
    pub(crate) fn accept_changes_on(&self, channel: &mut SessionChannel) {
        channel.config_changes.accept();
    }
}

#[cfg(test)]
mod tests {
    use super::{ConfigChanges, UnansweredChange};
    use ora_acp::{AcpError, AcpPeer, AcpTransport};
    use pretty_assertions::assert_eq;
    use serde_json::{Value, json};
    use tokio::sync::{mpsc, oneshot};

    /// Takes every frame, because nothing here is answered.
    struct Sink;

    impl AcpTransport for Sink {
        async fn send(&self, _message: Value) -> Result<(), AcpError> {
            Ok(())
        }
    }

    /// Only a change that can no longer be written is forgotten, however often that is looked at.
    #[tokio::test]
    async fn only_changes_that_were_never_written_are_forgotten() {
        let (_inbound, messages) = mpsc::unbounded_channel();
        let peer = AcpPeer::spawn(messages, Sink);
        let mut changes = ConfigChanges::default();
        let mut expect = |written| {
            let (pending, _write) = peer.client.prepare_session_request(
                agent_client_protocol_schema::v1::SessionId::new("session-1"),
                "session/set_config_option",
                &json!({}),
            );
            changes.unanswered.push(UnansweredChange {
                pending,
                caller: None,
                written,
            });
        };
        let (done, written) = oneshot::channel();
        done.send(()).unwrap();
        let (_waiting, unwritten) = oneshot::channel();
        let (gone, given_up) = oneshot::channel::<()>();
        drop(gone);
        expect(Some(written));
        expect(Some(unwritten));
        expect(Some(given_up));
        expect(None);

        for _ in 0..2 {
            changes.forget_unasked();
            assert_eq!(changes.unanswered.len(), 3);
        }
    }
}
