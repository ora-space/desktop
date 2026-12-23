//! Why a write or command was not even recorded. In all these cases nothing was sent.

use thiserror::Error;

use crate::access::Availability;
use crate::log::StorageError;
use crate::operation::Operation;

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum Refusal {
    /// There is no usable connection. The request is not kept for later either.
    #[error("the server cannot be used now")]
    Unavailable(Availability),
    /// The session's agent does not know yet that these ended in an unknown way. Once it was told,
    /// see [`RemoteOperations::mark_told`](crate::RemoteOperations::mark_told), it may go on.
    #[error("the outcome of earlier operations is unknown")]
    UnknownOutcomes(Vec<Operation>),
    /// The user stopped the turn this call belongs to.
    #[error("the turn was stopped")]
    TurnStopped,
    #[error("the session was deleted")]
    SessionDeleted,
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Storage(#[from] StorageError),
}
