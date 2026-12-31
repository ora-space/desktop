//! An operation as callers see it, and how its parts are written down.
//!
//! The JSON forms are stored for a long time. Fields may be added; existing ones keep their names.

use ora_domain::{
    RemoteConnectionId, RemoteOperation, RemoteOperationKind, RemoteOperationPhase, RemoteStop,
    SessionId,
};
use ora_remote_protocol::{
    EndStatus, OperationId, OperationOutcome, OperationSubject, RemoteError, RemoteProcesses,
    StopReason, WriteReceipt,
};
use serde::{Deserialize, Serialize};

use crate::log::StorageError;

/// One write or command on a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    pub id: OperationId,
    pub connection: RemoteConnectionId,
    /// `None` for an operation of the server's record that this computer knows nothing about,
    /// for example after its own data was restored from a backup.
    pub session: Option<SessionId>,
    pub turn: Option<String>,
    pub kind: RemoteOperationKind,
    /// The text of a command is empty when nobody knows it any more: neither this computer nor the
    /// server has a readable record. Its processes then tell what runs.
    pub subject: OperationSubject,
    pub state: OperationState,
    /// Processes that may still run, whatever the state.
    pub processes: RemoteProcesses,
    /// Somebody asked for the end of the command. It stays after the command has ended.
    pub stop: Option<RemoteStop>,
    /// The agent knows the outcome.
    pub told: bool,
    pub created_at_ms: i64,
    pub finished_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationState {
    /// Sent, or about to be. Without a connection this means: wait for the check after the next
    /// login, and do not do it again.
    Dispatched,
    /// It began and had not ended when the server was last heard of.
    Started,
    /// Final.
    Finished(Outcome),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// It certainly had no effect and never will have.
    NotExecuted(NotExecuted),
    Written(WriteReceipt),
    /// The command ended by itself, with whatever code.
    Exited(EndStatus),
    /// The command was ended before it was done.
    Stopped {
        reason: StopReason,
        status: EndStatus,
    },
    /// Nobody can prove what happened; part of it may have been done.
    Unknown(UnknownOutcome),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotExecuted {
    /// It never left this computer.
    NotSent { detail: String },
    /// It was sent, but the server never got to know it.
    NeverArrived,
    /// The server says so, and why.
    Refused(RemoteError),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnknownOutcome {
    /// The server knows the operation but has no proof of how it ended.
    Unproven { detail: String },
    /// The server's record of this operation cannot be read. What the command started may still
    /// run; [`Operation::processes`] says so, and it can be stopped.
    RecordDamaged { detail: String },
    /// The server's records were removed, or went back to an older state, so that a missing
    /// operation proves nothing.
    RecordsLost,
}

impl From<OperationOutcome> for Outcome {
    fn from(outcome: OperationOutcome) -> Self {
        match outcome {
            OperationOutcome::NotExecuted(error) => Self::NotExecuted(NotExecuted::Refused(error)),
            OperationOutcome::Written(receipt) => Self::Written(receipt),
            OperationOutcome::Exited(status) => Self::Exited(status),
            OperationOutcome::Stopped { reason, status } => Self::Stopped { reason, status },
            OperationOutcome::Unknown { detail } => {
                Self::Unknown(UnknownOutcome::Unproven { detail })
            }
        }
    }
}

impl Operation {
    pub fn outcome(&self) -> Option<&Outcome> {
        match &self.state {
            OperationState::Finished(outcome) => Some(outcome),
            OperationState::Dispatched | OperationState::Started => None,
        }
    }

    pub fn is_unknown(&self) -> bool {
        matches!(self.outcome(), Some(Outcome::Unknown(_)))
    }

    /// Whether anything of it may still be going on, as far as is known.
    pub fn may_run(&self) -> bool {
        self.outcome().is_none() || self.processes != RemoteProcesses::None
    }
}

impl TryFrom<RemoteOperation> for Operation {
    type Error = StorageError;

    fn try_from(row: RemoteOperation) -> Result<Self, StorageError> {
        let state = match (row.phase, &row.outcome) {
            (RemoteOperationPhase::Dispatched, _) => OperationState::Dispatched,
            (RemoteOperationPhase::Started, _) => OperationState::Started,
            (RemoteOperationPhase::Finished, outcome) => {
                OperationState::Finished(decode(outcome.as_deref().unwrap_or_default())?)
            }
        };
        Ok(Self {
            id: OperationId::new(row.id.as_ref()).map_err(StorageError::unreadable)?,
            connection: row.connection_id,
            session: row.session_id,
            turn: row.turn_id,
            kind: row.kind,
            subject: decode(&row.subject)?,
            state,
            processes: row
                .processes
                .as_deref()
                .map_or(Ok(RemoteProcesses::None), decode)?,
            stop: row.stop,
            told: row.told,
            created_at_ms: row.created_at,
            finished_at_ms: row.finished_at,
        })
    }
}

/// The stored form of a part of an operation.
pub(crate) fn encode(value: &impl Serialize) -> String {
    // Only maps with other keys than text can fail, and none of these types has one.
    serde_json::to_string(value).unwrap_or_default()
}

pub(crate) fn decode<T: for<'de> Deserialize<'de>>(text: &str) -> Result<T, StorageError> {
    serde_json::from_str(text).map_err(StorageError::unreadable)
}
