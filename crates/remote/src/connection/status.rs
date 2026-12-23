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

/// The state and what the person should know besides.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectionStatus {
    pub state: ConnectionState,
    /// Trouble with the remembered password or passphrase during the latest attempt.
    pub notice: Option<CredentialNotice>,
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

    pub(super) fn set(&self, state: ConnectionState) {
        self.0.send_if_modified(|status| {
            let changed = status.state != state;
            status.state = state;
            changed
        });
    }

    pub(super) fn notice(&self, notice: Option<CredentialNotice>) {
        self.0.send_if_modified(|status| {
            let changed = status.notice != notice;
            status.notice = notice;
            changed
        });
    }

    /// Shows progress of a new connection. While one is being restored, the steps in between are
    /// of no use to anybody.
    pub(super) fn advance(&self, state: ConnectionState) {
        self.0.send_if_modified(|status| {
            let shown = status.state == ConnectionState::Connecting;
            if shown {
                status.state = state;
            }
            shown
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
        self.board.0.send_if_modified(|status| {
            // The attempt may have ended meanwhile and shown something newer.
            let asking = status.state == ConnectionState::AwaitingInput;
            if asking {
                status.state = std::mem::take(&mut self.before);
            }
            asking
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
        self.board.set(ConnectionState::AwaitingInput);
        let answer = person.ask(question).await;
        drop(asking);
        answer
    }
}
