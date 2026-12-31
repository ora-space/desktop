use super::RuntimeCommand;
use super::routing::{SessionControl, SessionEvent};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TryRecvError;

const MAX_EVENTS_BEFORE_COMMAND_POLL: usize = 32;

enum DeferredControl {
    Message(SessionControl),
    ChannelClosed,
}

impl DeferredControl {
    /// Converts a deferred control state back into the actor's input stream.
    fn into_input(self) -> ActiveInput {
        match self {
            Self::Message(control) => ActiveInput::Control(control),
            Self::ChannelClosed => ActiveInput::ControlsClosed,
        }
    }
}

/// Represents one ready source consumed by an active load or prompt actor.
#[expect(
    clippy::large_enum_variant,
    reason = "ActiveInput is consumed immediately; boxing would allocate every routed ACP update"
)]
pub(super) enum ActiveInput {
    Event(SessionEvent),
    EventsClosed,
    Control(SessionControl),
    ControlsClosed,
    Command(RuntimeCommand),
    CommandsClosed,
}

/// Counts only inputs that were ready when this deadline fired.
struct WaitBoundary {
    deadline: tokio::time::Instant,
    events_left: usize,
    commands_left: usize,
}

/// Preserves terminal-control ordering while bounding command latency during event bursts.
#[derive(Default)]
pub(super) struct ActiveInputState {
    deferred_control: Option<DeferredControl>,
    events_since_command_poll: usize,
    wait_boundary: Option<WaitBoundary>,
}

impl ActiveInputState {
    /// The original snapshot must finish even if its first progress frame renews the clock.
    pub(super) fn boundary_deadline(&self) -> Option<tokio::time::Instant> {
        self.wait_boundary
            .as_ref()
            .map(|boundary| boundary.deadline)
    }

    /// Release the drained snapshot before returning to the renewed clock.
    pub(super) fn clear_wait_boundary(&mut self) {
        self.wait_boundary = None;
    }

    /// Resolve the finite queue that was ready when this deadline fired. New unrelated traffic
    /// cannot starve expiry, while a ready terminal response retains its FIFO ordering.
    pub(super) fn at_wait_deadline(
        &mut self,
        deadline: tokio::time::Instant,
        events: &mut mpsc::Receiver<SessionEvent>,
        controls: &mut mpsc::UnboundedReceiver<SessionControl>,
        commands: &mut crate::command::CommandQueue,
        cancel: &crate::turn_cancel::TurnCancelState,
    ) -> Option<ActiveInput> {
        if self
            .wait_boundary
            .as_ref()
            .is_none_or(|entry| entry.deadline != deadline)
        {
            self.wait_boundary = Some(WaitBoundary {
                deadline,
                events_left: events.len(),
                commands_left: commands.len(),
            });
        }
        let boundary = self.wait_boundary.as_mut()?;
        if boundary.events_left > 0 {
            boundary.events_left -= 1;
            return events.try_recv().ok().map(ActiveInput::Event);
        }
        if boundary.commands_left > 0 {
            boundary.commands_left -= 1;
            return commands.try_recv().ok().map(ActiveInput::Command);
        }
        self.terminal_control(controls).or_else(|| {
            cancel.deadline().map(|_| {
                ActiveInput::Command(RuntimeCommand::CancelActivePrompt {
                    target_turn_id: None,
                })
            })
        })
    }

    /// After the queued events have drained, surface an already accepted terminal control.
    fn terminal_control(
        &mut self,
        controls: &mut mpsc::UnboundedReceiver<SessionControl>,
    ) -> Option<ActiveInput> {
        if let Some(control) = self.deferred_control.take() {
            return Some(control.into_input());
        }
        match controls.try_recv() {
            Ok(control) => Some(ActiveInput::Control(control)),
            Err(TryRecvError::Disconnected) => Some(ActiveInput::ControlsClosed),
            Err(TryRecvError::Empty) => None,
        }
    }

    /// Receives active actor input without letting a live event stream starve commands.
    ///
    /// Connection and overflow controls are emitted only after their route is detached. If a
    /// control wins the select, every event already queued ahead of it is therefore safe to drain
    /// before exposing the terminal control to the actor.
    pub(super) async fn recv(
        &mut self,
        events: &mut mpsc::Receiver<SessionEvent>,
        controls: &mut mpsc::UnboundedReceiver<SessionControl>,
        commands: &mut crate::command::CommandQueue,
    ) -> ActiveInput {
        if let Some(control) = self.deferred_control.take() {
            return match events.try_recv() {
                Ok(event) => {
                    self.deferred_control = Some(control);
                    ActiveInput::Event(event)
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => control.into_input(),
            };
        }

        if self.events_since_command_poll >= MAX_EVENTS_BEFORE_COMMAND_POLL {
            self.events_since_command_poll = 0;
            match commands.try_recv() {
                Ok(command) => return ActiveInput::Command(command),
                Err(TryRecvError::Disconnected) => return ActiveInput::CommandsClosed,
                Err(TryRecvError::Empty) => {}
            }
        }

        tokio::select! {
            event = events.recv() => match event {
                Some(event) => {
                    self.events_since_command_poll =
                        self.events_since_command_poll.saturating_add(1);
                    ActiveInput::Event(event)
                }
                // Detach publishes the terminal reason before dropping the last
                // sender. A ready EOF must not overwrite an accepted seal.
                None => match controls.try_recv() {
                    Ok(control) => ActiveInput::Control(control),
                    Err(_) => ActiveInput::EventsClosed,
                },
            },
            control = controls.recv() => {
                self.events_since_command_poll = 0;
                let control = match control {
                    Some(control) => DeferredControl::Message(control),
                    None => DeferredControl::ChannelClosed,
                };
                match events.try_recv() {
                    Ok(event) => {
                        self.deferred_control = Some(control);
                        ActiveInput::Event(event)
                    }
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => control.into_input(),
                }
            },
            command = commands.recv() => {
                self.events_since_command_poll = 0;
                match command {
                    Some(command) => ActiveInput::Command(command),
                    None => ActiveInput::CommandsClosed,
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ActiveInput, ActiveInputState, DeferredControl, MAX_EVENTS_BEFORE_COMMAND_POLL};
    use crate::RuntimeCommand;
    use crate::routing::{SessionControl, SessionEvent};
    use agent_client_protocol_schema::v1::SessionNotification;
    use agent_client_protocol_schema::v1::{SessionInfoUpdate, SessionUpdate};
    use tokio::sync::mpsc;

    /// At the deadline a ready answer wins, and newly queued updates cannot defer expiry.
    #[tokio::test(start_paused = true)]
    async fn bounded_deadline_takes_ready_response_before_expiry() {
        let (sender, mut events) = mpsc::channel(/*buffer*/ 4);
        let (_controls, mut controls) = mpsc::unbounded_channel();
        let (_commands, commands) = mpsc::unbounded_channel();
        let mut commands = crate::command::CommandQueue::new(commands);
        let response = crate::routing::tests::session_response("session-1").await;
        sender.try_send(SessionEvent::Response(response)).unwrap();
        let cancel = crate::turn_cancel::TurnCancelState::default();
        let deadline = tokio::time::Instant::now();
        let mut state = ActiveInputState::default();
        assert!(matches!(
            state.at_wait_deadline(deadline, &mut events, &mut controls, &mut commands, &cancel),
            Some(ActiveInput::Event(SessionEvent::Response(_)))
        ));
        sender
            .try_send(SessionEvent::update(SessionNotification::new(
                "session-1",
                SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new()),
            )))
            .unwrap();
        assert!(
            state
                .at_wait_deadline(deadline, &mut events, &mut controls, &mut commands, &cancel)
                .is_none()
        );
        cancel.request(deadline);
        assert!(matches!(
            state.at_wait_deadline(deadline, &mut events, &mut controls, &mut commands, &cancel),
            Some(ActiveInput::Command(
                crate::RuntimeCommand::CancelActivePrompt {
                    target_turn_id: None,
                }
            ))
        ));
    }

    /// A renewal changes the progress clock but leaves the original FIFO snapshot in charge.
    #[tokio::test(start_paused = true)]
    async fn renewed_wait_finishes_the_original_batch_before_resuming_work() {
        let (sender, mut events) = mpsc::channel(/*buffer*/ 2);
        let (_controls, mut controls) = mpsc::unbounded_channel();
        let (_commands, commands) = mpsc::unbounded_channel();
        let mut commands = crate::command::CommandQueue::new(commands);
        let terminal = crate::routing::tests::session_response("session-1").await;
        sender
            .try_send(SessionEvent::update(SessionNotification::new(
                "session-1",
                SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new()),
            )))
            .unwrap();
        sender.try_send(SessionEvent::Response(terminal)).unwrap();
        let mut state = ActiveInputState::default();
        let cancel = crate::turn_cancel::TurnCancelState::default();
        let original = tokio::time::Instant::now();
        assert!(matches!(
            state.at_wait_deadline(original, &mut events, &mut controls, &mut commands, &cancel),
            Some(ActiveInput::Event(SessionEvent::Update(_, _)))
        ));
        let renewed = original + std::time::Duration::from_secs(1800);
        let boundary = state.boundary_deadline().unwrap_or(renewed);
        assert_eq!(boundary, original);
        assert!(matches!(
            state.at_wait_deadline(boundary, &mut events, &mut controls, &mut commands, &cancel),
            Some(ActiveInput::Event(SessionEvent::Response(_)))
        ));
    }

    /// Verifies a terminal control cannot overtake events already accepted by the session FIFO.
    #[tokio::test]
    async fn drains_queued_events_before_a_terminal_control() {
        let (events_sender, mut events) = mpsc::channel(/*buffer*/ 1);
        let (_controls_sender, mut controls) = mpsc::unbounded_channel();
        let (_commands_sender, commands) = mpsc::unbounded_channel();
        let mut commands = crate::command::CommandQueue::new(commands);
        events_sender
            .send(SessionEvent::update(SessionNotification::new(
                "session-1",
                SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new()),
            )))
            .await
            .expect("queue session event");
        let mut state = ActiveInputState {
            wait_boundary: None,
            deferred_control: Some(DeferredControl::Message(SessionControl::QueueOverflow)),
            events_since_command_poll: 0,
        };

        assert!(matches!(
            state.recv(&mut events, &mut controls, &mut commands).await,
            ActiveInput::Event(SessionEvent::Update(_, _))
        ));
        assert!(matches!(
            state.recv(&mut events, &mut controls, &mut commands).await,
            ActiveInput::Control(SessionControl::QueueOverflow)
        ));
    }

    /// Both channel branches can win select after the last prefix item.
    #[tokio::test]
    async fn eof_never_masks_a_published_seal() {
        for _ in 0..64 {
            let (tx, mut events) = mpsc::channel(1);
            let (terminal, mut controls) = mpsc::unbounded_channel();
            let (_commands, rx) = mpsc::unbounded_channel();
            let mut commands = crate::command::CommandQueue::new(rx);
            tx.try_send(SessionEvent::update(SessionNotification::new(
                "session",
                SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new()),
            )))
            .unwrap();
            terminal.send(SessionControl::QueueOverflow).unwrap();
            drop((tx, terminal));
            let mut state = ActiveInputState::default();
            assert!(matches!(
                state.recv(&mut events, &mut controls, &mut commands).await,
                ActiveInput::Event(SessionEvent::Update(..))
            ));
            assert!(matches!(
                state.recv(&mut events, &mut controls, &mut commands).await,
                ActiveInput::Control(SessionControl::QueueOverflow)
            ));
        }
    }

    /// Verifies a ready command is forced through after a bounded event burst.
    #[tokio::test]
    async fn polls_commands_after_a_bounded_event_burst() {
        let (events_sender, mut events) =
            mpsc::channel(/*buffer*/ MAX_EVENTS_BEFORE_COMMAND_POLL + 1);
        let (_controls_sender, mut controls) = mpsc::unbounded_channel();
        let (commands_sender, commands) = mpsc::unbounded_channel();
        let mut commands = crate::command::CommandQueue::new(commands);
        for index in 0..=MAX_EVENTS_BEFORE_COMMAND_POLL {
            events_sender
                .send(SessionEvent::update(SessionNotification::new(
                    "session-1",
                    SessionUpdate::SessionInfoUpdate(
                        SessionInfoUpdate::new().title(format!("Update {index}")),
                    ),
                )))
                .await
                .expect("queue session event");
        }
        let mut state = ActiveInputState::default();
        for _ in 0..MAX_EVENTS_BEFORE_COMMAND_POLL {
            assert!(matches!(
                state.recv(&mut events, &mut controls, &mut commands).await,
                ActiveInput::Event(SessionEvent::Update(_, _))
            ));
        }
        commands_sender
            .send(RuntimeCommand::Cancel {
                operation_id: 7,
                completion: None,
            })
            .expect("queue cancel command");

        assert!(matches!(
            state.recv(&mut events, &mut controls, &mut commands).await,
            ActiveInput::Command(RuntimeCommand::Cancel {
                operation_id: 7,
                completion: None
            })
        ));
    }
}
