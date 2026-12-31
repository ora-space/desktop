//! Reading and writing the record off the async workers, and telling listeners about changes.

use std::time::{SystemTime, UNIX_EPOCH};

use ora_db::{DatabaseError, RemoteOperationFindings, SqliteRemoteOperationRepository};
use ora_domain::{RemoteConnectionId, RemoteOperation, RemoteOperationId, SessionId};
use ora_remote_protocol::OperationId;
use thiserror::Error;
use tokio::sync::broadcast;

use crate::OperationEvent;
use crate::operation::Operation;

/// The record on this computer could not be read or written.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("the record of remote operations failed: {0}")]
pub struct StorageError(String);

impl StorageError {
    pub(crate) fn unreadable(error: impl std::fmt::Display) -> Self {
        Self(error.to_string())
    }
}

impl From<DatabaseError> for StorageError {
    fn from(error: DatabaseError) -> Self {
        Self(error.to_string())
    }
}

#[derive(Clone)]
pub(crate) struct Log {
    repository: SqliteRemoteOperationRepository,
    events: broadcast::Sender<OperationEvent>,
}

impl Log {
    pub(crate) fn new(
        repository: SqliteRemoteOperationRepository,
        events: broadcast::Sender<OperationEvent>,
    ) -> Self {
        Self { repository, events }
    }

    /// Runs one piece of storage work. Once started it is finished, even if nobody waits for it.
    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&SqliteRemoteOperationRepository) -> Result<T, DatabaseError> + Send + 'static,
    ) -> Result<T, StorageError> {
        let repository = self.repository.clone();
        tokio::task::spawn_blocking(move || work(&repository))
            .await
            .map_err(StorageError::unreadable)?
            .map_err(StorageError::from)
    }

    /// Stores a new operation. Only afterwards it may be sent.
    pub(crate) async fn insert(&self, row: RemoteOperation) -> Result<Operation, StorageError> {
        let operation = Operation::try_from(row.clone())?;
        self.run(move |repository| repository.insert(&row)).await?;
        self.announce(std::slice::from_ref(&operation));
        Ok(operation)
    }

    /// Stores everything a check found, or nothing, and announces it afterwards.
    pub(crate) async fn settle(
        &self,
        findings: RemoteOperationFindings,
        change: impl FnMut(&mut RemoteOperation) + Send + 'static,
    ) -> Result<(), StorageError> {
        let rows = self
            .run(move |repository| repository.settle(&findings, now(), change))
            .await?;
        self.announce_changes(&rows);
        Ok(())
    }

    pub(crate) async fn find(&self, id: &OperationId) -> Result<Option<Operation>, StorageError> {
        self.stored(stored_id(id))
            .await?
            .map(Operation::try_from)
            .transpose()
    }

    /// The stored form, with what callers do not need to know.
    pub(crate) async fn stored(
        &self,
        id: RemoteOperationId,
    ) -> Result<Option<RemoteOperation>, StorageError> {
        self.run(move |repository| repository.find(&id)).await
    }

    pub(crate) async fn of_session(
        &self,
        session: SessionId,
    ) -> Result<Vec<Operation>, StorageError> {
        let rows = self
            .run(move |repository| repository.of_session(&session))
            .await?;
        rows.into_iter().map(Operation::try_from).collect()
    }

    /// See [`SqliteRemoteOperationRepository::open`].
    pub(crate) async fn open(
        &self,
        connection: RemoteConnectionId,
    ) -> Result<Vec<RemoteOperation>, StorageError> {
        self.run(move |repository| repository.open(&connection))
            .await
    }

    /// See [`SqliteRemoteOperationRepository::remove_discarded`].
    pub(crate) async fn remove_discarded(
        &self,
        connection: RemoteConnectionId,
    ) -> Result<(), StorageError> {
        self.run(move |repository| repository.remove_discarded(&connection))
            .await
    }

    /// See [`SqliteRemoteOperationRepository::remove_connection`].
    pub(crate) async fn remove_connection(
        &self,
        connection: RemoteConnectionId,
    ) -> Result<(), StorageError> {
        self.run(move |repository| repository.remove_connection(&connection))
            .await
    }

    /// See [`SqliteRemoteOperationRepository::last_registered`].
    pub(crate) async fn last_registered(
        &self,
        connection: RemoteConnectionId,
        record: String,
    ) -> Result<Option<RemoteOperation>, StorageError> {
        self.run(move |repository| repository.last_registered(&connection, &record))
            .await
    }

    /// Unknown outcomes of a session that its agent has not been told about.
    pub(crate) async fn untold_unknown(
        &self,
        session: SessionId,
    ) -> Result<Vec<Operation>, StorageError> {
        let rows = self
            .run(move |repository| repository.untold_unknown(&session))
            .await?;
        rows.into_iter().map(Operation::try_from).collect()
    }

    /// The same for all sessions of a connection.
    pub(crate) async fn untold_unknown_on(
        &self,
        connection: RemoteConnectionId,
    ) -> Result<Vec<Operation>, StorageError> {
        let rows = self
            .run(move |repository| repository.untold_unknown_on(&connection))
            .await?;
        rows.into_iter().map(Operation::try_from).collect()
    }

    /// Counts the unknown outcomes of a session as untold again.
    pub(crate) async fn untell_unknown(&self, session: SessionId) -> Result<(), StorageError> {
        self.run(move |repository| repository.untell_unknown(&session, now()))
            .await
    }

    /// Changes several operations at once and announces them.
    pub(crate) async fn update(
        &self,
        ids: Vec<RemoteOperationId>,
        change: impl FnMut(&mut RemoteOperation) + Send + 'static,
    ) -> Result<Vec<RemoteOperation>, StorageError> {
        let rows = self
            .run(move |repository| repository.update(&ids, now(), change))
            .await?;
        self.announce_changes(&rows);
        Ok(rows)
    }

    fn announce_changes(&self, rows: &[RemoteOperation]) {
        for row in rows {
            if let Ok(operation) = OperationId::new(row.id.as_ref()) {
                let _ = self.events.send(OperationEvent::Changed {
                    session: row.session_id.clone(),
                    operation,
                });
            }
        }
    }

    fn announce(&self, operations: &[Operation]) {
        for operation in operations {
            // Without a listener nobody needs to know.
            let _ = self.events.send(OperationEvent::Changed {
                session: operation.session.clone(),
                operation: operation.id.clone(),
            });
        }
    }
}

pub(crate) fn stored_id(id: &OperationId) -> RemoteOperationId {
    RemoteOperationId::new(id.as_str())
}

/// This computer's clock.
pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| {
            i64::try_from(time.as_millis()).unwrap_or(i64::MAX)
        })
}
