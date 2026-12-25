//! The runtime and the connections, as following up uses them.

use futures::future::BoxFuture;
use ora_contracts::{EmptyErrorParams, PublicError};
use ora_domain::{RemoteConnectionId, SessionId};
use ora_remote_operations::Availability;

use super::follow_up::{StartError, Surroundings, Usable};
use super::{LastUsable, person_turns};
use crate::agent_runtime::LateRuntimeHandle;
use crate::remote_connection::RemoteConnections;
use crate::{BackendError, ErrorClassification};

pub(super) struct RuntimeTurns {
    pub(super) runtime: LateRuntimeHandle,
    pub(super) connections: RemoteConnections,
    pub(super) last_usable: LastUsable,
}

fn busy() -> BackendError {
    BackendError::new(
        ErrorClassification::Conflict,
        PublicError::SessionBusy(EmptyErrorParams {}),
        "another turn of the session was first",
    )
}

impl From<BackendError> for StartError {
    fn from(error: BackendError) -> Self {
        match error.public_error() {
            PublicError::SessionBusy(_) => Self::Busy,
            _ => Self::Failed(error),
        }
    }
}

impl From<StartError> for BackendError {
    fn from(error: StartError) -> Self {
        match error {
            StartError::Busy => busy(),
            StartError::Failed(error) => error,
        }
    }
}

impl Surroundings for RuntimeTurns {
    fn is_usable(&self, connection: &RemoteConnectionId) -> bool {
        self.connections.operations().availability(connection) == Availability::Ready
    }

    fn usable(&self, connection: &RemoteConnectionId) -> BoxFuture<'static, Option<Usable>> {
        let is_usable = self.is_usable(connection);
        let (connections, last_usable) = (self.connections.clone(), self.last_usable.clone());
        let connection = connection.clone();
        Box::pin(async move {
            if !is_usable {
                return None;
            }
            let turns = person_turns(&connections, &connection).await;
            Some(Usable {
                turns,
                needed_person: last_usable.get(&connection) != turns,
            })
        })
    }

    fn start(
        &self,
        session: SessionId,
        admit: Box<dyn FnOnce() -> bool + Send + Sync>,
    ) -> BoxFuture<'static, Result<(), StartError>> {
        let runtime = self.runtime.manager();
        Box::pin(async move {
            // Ora is ending. The result stays on record.
            let Some(runtime) = runtime else {
                return Err(StartError::Busy);
            };
            let commit = move || if admit() { Ok(()) } else { Err(busy().into()) };
            let mut events = runtime
                .continue_session(&session, commit)
                .await
                .map_err(BackendError::from)?;
            // A turn ends when nobody reads what it sends. How it ended is reported to the tools.
            tokio::spawn(async move { while events.recv().await.is_some() {} });
            Ok(())
        })
    }
}
