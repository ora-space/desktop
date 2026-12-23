//! The state of a connection as the interface and the tools see it.

use std::sync::{Arc, Mutex};

use tokio::sync::watch;

use super::ConnectFailure;
use crate::failure::{LoginFailure, RejectedAnswer};
use crate::link::HelperLink;
use crate::login::{Answer, Answers, Question, lock};
use crate::sign_in::CredentialNotice;

/// Why only the person can continue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginDemand {
    /// Nothing usable is remembered, or the server asks something else.
    Input,
    Rejected(RejectedAnswer),
}

/// Where a connection stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ConnectionState {
    #[default]
    Disconnected,
    Connecting,
    /// The person is being asked something.
    AwaitingInput,
    /// Logged in; the helper is being uploaded or started.
    Preparing,
    /// The only state in which anything can be done on the server.
    Connected(HelperLink),
    /// The connection was up and comes back by itself. `last` is why it is not up yet.
    Reconnecting {
        last: Option<ConnectFailure>,
    },
    /// Another attempt needs the person's input.
    LoginRequired(LoginDemand),
    /// Something else has to be solved first, or the person may try again later.
    Failed(ConnectFailure),
}

impl ConnectionState {
    /// The state a failed attempt leaves behind when it is not repeated.
    pub(super) fn after(failure: ConnectFailure) -> Self {
        match failure {
            ConnectFailure::Login(LoginFailure::Cancelled { .. }) => Self::Disconnected,
            ConnectFailure::Login(LoginFailure::InputRequired) => {
                Self::LoginRequired(LoginDemand::Input)
            }
            ConnectFailure::Login(LoginFailure::Rejected(answer)) => {
                Self::LoginRequired(LoginDemand::Rejected(answer))
            }
            failure => Self::Failed(failure),
        }
    }
}

/// The state, whether the person is behind it, and what they should know besides. The first three
/// fields change together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectionStatus {
    pub state: ConnectionState,
    /// The attempt that runs, or the one that made the connection that is up, was started or
    /// joined by the person: they connected, logged in, tried again or changed the connection.
    /// `false` for what Ora does by itself, which includes going back to the old address.
    pub by_person: bool,
    /// Changes whenever it becomes the person's turn and again when that is over. It is their turn
    /// while the state waits for them (`AwaitingInput`, `LoginRequired`, `Failed`, `Disconnected`)
    /// and during an attempt of theirs. A connection nobody has used since Ora started waits for
    /// nobody.
    ///
    /// Two equal values, the later one read in `Connected`, mean that everything between them
    /// happened without the person, also what was too short for a watcher to see. Losing a
    /// connection does not change the value, so the one read while it was up still stands for the
    /// moment it broke.
    pub person_turns: u64,
    /// Trouble with the remembered password or passphrase during the latest attempt.
    pub notice: Option<CredentialNotice>,
}

impl ConnectionStatus {
    /// Applies a change and keeps `person_turns` in step with it. Tells whether anything differs.
    fn update(&mut self, change: impl FnOnce(&mut Self)) -> bool {
        let before = self.clone();
        change(self);
        // Turns begin and end alternately, starting with none.
        let was_their_turn = before.person_turns % 2 == 1;
        let is_their_turn = match self.state {
            ConnectionState::AwaitingInput
            | ConnectionState::LoginRequired(_)
            | ConnectionState::Failed(_) => true,
            ConnectionState::Disconnected => was_their_turn || before.state != self.state,
            ConnectionState::Connecting
            | ConnectionState::Preparing
            | ConnectionState::Reconnecting { .. } => self.by_person,
            ConnectionState::Connected(_) => false,
        };
        if is_their_turn != was_their_turn {
            self.person_turns += 1;
        }
        *self != before
    }
}

/// Publishes the state.
#[derive(Debug, Clone)]
pub(super) struct StatusBoard(Arc<watch::Sender<ConnectionStatus>>);

impl Default for StatusBoard {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(ConnectionStatus::default())))
    }
}

impl StatusBoard {
    pub(super) fn subscribe(&self) -> watch::Receiver<ConnectionStatus> {
        self.0.subscribe()
    }

    pub(super) fn state(&self) -> ConnectionState {
        self.0.borrow().state.clone()
    }

    fn update(&self, change: impl FnOnce(&mut ConnectionStatus)) {
        self.0.send_if_modified(|status| status.update(change));
    }

    /// An attempt starts. One that restores a connection keeps showing `Reconnecting`.
    pub(super) fn begin(&self, by_person: bool, is_new: bool) {
        self.update(|status| {
            status.by_person = by_person;
            if is_new {
                status.state = ConnectionState::Connecting;
            }
        });
    }

    /// The person wants the connection that is being made anyway.
    pub(super) fn join(&self) {
        self.update(|status| status.by_person = true);
    }

    /// Shows what an attempt or a connection has led to.
    pub(super) fn set(&self, state: ConnectionState) {
        self.update(|status| {
            status.by_person &= matches!(state, ConnectionState::Connected(_));
            status.state = state;
        });
    }

    pub(super) fn notice(&self, notice: Option<CredentialNotice>) {
        self.update(|status| status.notice = notice);
    }

    /// Shows progress of a new connection. While one is being restored, the steps in between are
    /// of no use to anybody.
    pub(super) fn advance(&self, state: ConnectionState) {
        self.update(|status| {
            if status.state == ConnectionState::Connecting {
                status.state = state;
            }
        });
    }
}

/// Passes questions on to the person, if there is one, and shows that one is open.
pub(super) struct Desk<A> {
    person: Arc<Mutex<Option<A>>>,
    board: StatusBoard,
}

impl<A> Desk<A> {
    pub(super) fn new(person: Arc<Mutex<Option<A>>>, board: StatusBoard) -> Self {
        Self { person, board }
    }
}

/// Puts the previous state back, also when `ssh` stops waiting for the answer.
struct Asking<'a> {
    board: &'a StatusBoard,
    before: ConnectionState,
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.board.update(|status| {
            // The attempt may have ended meanwhile and shown something newer.
            if status.state == ConnectionState::AwaitingInput {
                status.state = std::mem::take(&mut self.before);
            }
        });
    }
}

impl<A: Answers + Clone> Answers for Desk<A> {
    async fn ask(&self, question: Question) -> Answer {
        let Some(person) = lock(&self.person).clone() else {
            return Answer::Unattended;
        };
        let asking = Asking {
            board: &self.board,
            before: self.board.state(),
        };
        self.board
            .update(|status| status.state = ConnectionState::AwaitingInput);
        let answer = person.ask(question).await;
        drop(asking);
        answer
    }
}
