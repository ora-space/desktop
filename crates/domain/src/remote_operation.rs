use crate::{DomainModelError, RemoteConnectionId, RemoteOperationId, SessionId};

/// What a remote operation does. Foreground commands belong to the turn that started them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteOperationKind {
    Edit,
    Write,
    ForegroundCommand,
    BackgroundCommand,
}

impl RemoteOperationKind {
    /// Returns the stable text stored in SQLite for this kind.
    pub fn database_value(self) -> &'static str {
        match self {
            Self::Edit => "edit",
            Self::Write => "write",
            Self::ForegroundCommand => "foreground_command",
            Self::BackgroundCommand => "background_command",
        }
    }

    /// Converts a persisted kind into the supported domain value.
    pub fn from_database_value(value: &str) -> Result<Self, DomainModelError> {
        [
            Self::Edit,
            Self::Write,
            Self::ForegroundCommand,
            Self::BackgroundCommand,
        ]
        .into_iter()
        .find(|kind| kind.database_value() == value)
        .ok_or_else(|| DomainModelError::InvalidRemoteOperationKind(value.to_owned()))
    }

    /// Only commands have processes, so only they can be stopped.
    pub fn is_command(self) -> bool {
        matches!(self, Self::ForegroundCommand | Self::BackgroundCommand)
    }
}

/// How far an operation is known to have come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteOperationPhase {
    /// Recorded here. Whether the server knows it is not certain yet.
    Dispatched,
    /// The server said that it began.
    Started,
    /// The outcome is known and never changes again.
    Finished,
}

impl RemoteOperationPhase {
    /// Returns the stable text stored in SQLite for this phase.
    pub fn database_value(self) -> &'static str {
        match self {
            Self::Dispatched => "dispatched",
            Self::Started => "started",
            Self::Finished => "finished",
        }
    }

    /// Converts a persisted phase into the supported domain value.
    pub fn from_database_value(value: &str) -> Result<Self, DomainModelError> {
        [Self::Dispatched, Self::Started, Self::Finished]
            .into_iter()
            .find(|phase| phase.database_value() == value)
            .ok_or_else(|| DomainModelError::InvalidRemoteOperationPhase(value.to_owned()))
    }
}

/// Who wanted a command to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteStopRequester {
    Agent,
    User,
}

impl RemoteStopRequester {
    /// Returns the stable text stored in SQLite for the requester.
    pub fn database_value(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::User => "user",
        }
    }

    /// Converts a persisted requester into the supported domain value.
    pub fn from_database_value(value: &str) -> Result<Self, DomainModelError> {
        [Self::Agent, Self::User]
            .into_iter()
            .find(|requester| requester.database_value() == value)
            .ok_or_else(|| DomainModelError::InvalidRemoteStopRequester(value.to_owned()))
    }
}

/// A wish to end a command. It is kept for good, because what follows from a stop depends on who
/// asked for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteStop {
    pub by: RemoteStopRequester,
    /// Not confirmed yet: the command may still run.
    pub pending: bool,
}

/// The place of an operation in the order in which the server registered them in one record.
/// Clocks do not tell it: requests arrive side by side, and a clock may be set back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RemoteRegistration {
    /// The login whose helper registered it.
    pub epoch: i64,
    /// Counts the registrations of that helper.
    pub number: i64,
}

/// One write or command on a server, as this computer remembers it.
///
/// The JSON texts belong to the crate that carries operations out; storage only keeps them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteOperation {
    pub id: RemoteOperationId,
    pub connection_id: RemoteConnectionId,
    /// `None` for an operation that was found on the server but is not on record here.
    pub session_id: Option<SessionId>,
    pub turn_id: Option<String>,
    pub kind: RemoteOperationKind,
    /// JSON: what it acts on.
    pub subject: String,
    /// Identity of the server's record at the time of dispatch.
    pub record_id: String,
    /// `None` as long as the server never mentioned it, and again once its record is known to be
    /// gone.
    pub registration: Option<RemoteRegistration>,
    pub phase: RemoteOperationPhase,
    /// JSON; present exactly when the phase is `Finished`.
    pub outcome: Option<String>,
    /// The outcome is that nobody can tell.
    pub is_unknown: bool,
    /// JSON: processes that may still run. `None` once nothing does.
    pub processes: Option<String>,
    /// The server was told that the outcome is saved here, or has nothing left to be told.
    pub acknowledged: bool,
    pub stop: Option<RemoteStop>,
    /// Its session was deleted, so nobody waits for it any more.
    pub discarded: bool,
    /// The agent knows the outcome.
    pub told: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub finished_at: Option<i64>,
}
