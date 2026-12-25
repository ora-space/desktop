//! This computer's record of the writes and commands it asked servers to do.
//!
//! Every operation is stored here before it is sent, under an id that is never used twice. Nothing
//! is ever sent again: after a lost connection or a restart Ora asks the server what became of its
//! operations, and what nobody can prove is reported as unknown.
//!
//! The crate knows connections, sessions and turns only as ids. It decides nothing about agents:
//! what they are told, and when they continue, is up to the caller.

mod access;
mod check;
mod dispatch;
mod files;
mod log;
mod operation;
mod reads;
mod refusal;
mod rules;
mod stopping;
mod waiting;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ora_db::{RepositoryPool, SqliteRemoteOperationRepository};
use ora_domain::{RemoteConnectionId, SessionId};
use tokio::sync::{RwLock, broadcast};

pub use access::Availability;
use access::Desk;
pub use dispatch::{CommandRequest, EditRequest, Owner, WriteRequest};
pub use files::ReadError;
use log::Log;
pub use log::StorageError;
pub use operation::{NotExecuted, Operation, OperationState, Outcome, UnknownOutcome};
pub use reads::Gap;
use reads::Reads;
pub use refusal::Refusal;
use stopping::Closed;
pub use stopping::RemovalError;
pub use waiting::{Output, OutputWanted, Progress};

/// Changes a slow listener may fall behind; it can always read the current state instead.
const WAITING_EVENTS: usize = 1024;

/// Something a listener may want to look at again. Events may be missed; the record is what counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationEvent {
    /// The operation is new or has changed.
    Changed {
        session: Option<SessionId>,
        operation: ora_remote_protocol::OperationId,
    },
    /// The earlier operations are looked up after a login, and writes and commands are accepted.
    /// These ended in an unknown way without their agents knowing it, whether this login found
    /// that out or an earlier one; see [`RemoteOperations::untold_unknown`].
    Checked {
        connection: RemoteConnectionId,
        unknown: Vec<ora_remote_protocol::OperationId>,
    },
    /// Looking them up failed and will be tried again.
    CheckFailed {
        connection: RemoteConnectionId,
        problem: String,
    },
}

/// The operations of all connections. Clones share one state.
#[derive(Clone)]
pub struct RemoteOperations(Arc<Inner>);

struct Inner {
    log: Log,
    desks: Mutex<HashMap<RemoteConnectionId, Arc<Desk>>>,
    /// Shared while an operation is admitted and stored, exclusive while a group of them is
    /// stopped: nothing slips in between.
    admission: Arc<RwLock<()>>,
    closed: Mutex<Closed>,
    reads: Mutex<Reads>,
    events: broadcast::Sender<OperationEvent>,
}

impl RemoteOperations {
    /// Opens the record. Nothing is contacted.
    pub fn new(pool: RepositoryPool) -> Self {
        let events = broadcast::Sender::new(WAITING_EVENTS);
        Self(Arc::new(Inner {
            log: Log::new(SqliteRemoteOperationRepository::new(pool), events.clone()),
            desks: Mutex::default(),
            admission: Arc::default(),
            closed: Mutex::default(),
            reads: Mutex::default(),
            events,
        }))
    }

    /// Changes from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<OperationEvent> {
        self.0.events.subscribe()
    }

    /// Everything a session started, the oldest first.
    pub async fn list(&self, session: &SessionId) -> Result<Vec<Operation>, StorageError> {
        self.0.log.of_session(session.clone()).await
    }

    /// Commands and writes on a server that may still be going on, whoever started them.
    pub async fn unfinished(
        &self,
        connection: &RemoteConnectionId,
    ) -> Result<Vec<Operation>, StorageError> {
        let rows = self.0.log.open(connection.clone()).await?;
        let mut operations = Vec::new();
        for row in rows {
            let operation = Operation::try_from(row)?;
            if operation.may_run() {
                operations.push(operation);
            }
        }
        Ok(operations)
    }

    /// Operations on a server that ended in an unknown way without the agents of their sessions
    /// knowing it. An event may be missed, for example when Ora ends; this never is.
    pub async fn untold_unknown(
        &self,
        connection: &RemoteConnectionId,
    ) -> Result<Vec<Operation>, StorageError> {
        self.0.log.untold_unknown_on(connection.clone()).await
    }

    /// Notes that the session's agent now knows these outcomes. Call it only once the text that
    /// says so has reached the agent: a session may write and run commands again as soon as none
    /// of its unknown outcomes is left untold.
    pub async fn mark_told(
        &self,
        session: &SessionId,
        ids: &[ora_remote_protocol::OperationId],
    ) -> Result<(), StorageError> {
        let session = session.clone();
        self.0
            .log
            .update(ids.iter().map(log::stored_id).collect(), move |row| {
                if row.session_id.as_ref() == Some(&session) && row.finished_at.is_some() {
                    row.told = true;
                }
            })
            .await
            .map(drop)
    }

    /// One operation, only if it belongs to the session.
    pub async fn get(
        &self,
        session: &SessionId,
        id: &ora_remote_protocol::OperationId,
    ) -> Result<Option<Operation>, StorageError> {
        let found = self.0.log.find(id).await?;
        Ok(found.filter(|operation| operation.session.as_ref() == Some(session)))
    }
}

/// Nothing here panics while it holds a lock, and what it guards stays usable if it did.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
