//! How a connection stands, as far as an agent has to know.

use ora_remote::{ConnectionState, ConnectionStatus};

/// What keeps a server from being used, or that nothing does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    pub state: ServerState,
    /// Nobody had to help so far. If the count of the person's turns is still this one when the
    /// server can be used, the agent goes on by itself. Otherwise somebody has to let it.
    pub resumes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerState {
    /// The connection is up. Earlier operations may still have to be looked up.
    Connected,
    /// It was lost and comes back by itself, unless this keeps happening.
    Reconnecting {
        reason: Option<String>,
    },
    Connecting,
    /// Only the user can go on, in a dialog of Ora.
    LoginRequired,
    Failed {
        reason: String,
    },
    /// Nobody is trying to connect.
    Disconnected,
    /// The user deleted the connection. Its sessions stay, and none can use the server again.
    Deleted,
}

impl Standing {
    /// `turns_when_usable` is the count of the person's turns from when the server could last be
    /// used, or zero if it could not since Ora was started.
    pub fn of(status: &ConnectionStatus, turns_when_usable: u64) -> Self {
        let state = match &status.state {
            ConnectionState::Connected(_) => ServerState::Connected,
            ConnectionState::Reconnecting { last } => ServerState::Reconnecting {
                reason: last.as_ref().map(ToString::to_string),
            },
            ConnectionState::Connecting | ConnectionState::Preparing => ServerState::Connecting,
            ConnectionState::AwaitingInput | ConnectionState::LoginRequired(_) => {
                ServerState::LoginRequired
            }
            ConnectionState::Failed(failure) => ServerState::Failed {
                reason: failure.to_string(),
            },
            ConnectionState::Disconnected => ServerState::Disconnected,
        };
        let resumes = match state {
            // Calls that wait for the check count from the moment the connection broke.
            ServerState::Connected => status.person_turns == turns_when_usable,
            ServerState::Reconnecting { .. } | ServerState::Connecting => !status.by_person,
            ServerState::LoginRequired
            | ServerState::Failed { .. }
            | ServerState::Disconnected
            | ServerState::Deleted => false,
        };
        Self {
            state,
            resumes: resumes.then_some(status.person_turns),
        }
    }

    /// Of a connection that was deleted while its session stayed.
    pub fn deleted() -> Self {
        Self {
            state: ServerState::Deleted,
            resumes: None,
        }
    }

    /// Whether waiting a moment may help.
    pub(crate) fn is_coming(&self) -> bool {
        matches!(
            self.state,
            ServerState::Connected | ServerState::Reconnecting { .. } | ServerState::Connecting
        )
    }
}
