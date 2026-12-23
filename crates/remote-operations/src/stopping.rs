//! Ending commands. A wish to stop is stored before anything is sent, so it survives a lost
//! connection and a restart, and is carried out after the check of the next login.
//!
//! The server never hears of a wish it cannot be told right now. Until it confirms the end, the
//! command counts as "waiting to be stopped", never as stopped.

use std::collections::HashSet;
use std::time::Duration;

use ora_domain::{
    RemoteConnectionId, RemoteOperation, RemoteOperationKind, RemoteStop, RemoteStopRequester,
    SessionId,
};
use ora_logging::ora_warn;
use ora_remote::{CallError, HelperLink};
use ora_remote_protocol::{
    ErrorCode, OperationId, OperationReport, ProcessRef, RemoteError, RemoveConnection,
    RemoveConnectionReply, StopCommand,
};
use thiserror::Error;
use tokio::task::JoinSet;

use crate::access::{Access, Availability};
use crate::log::{StorageError, now, stored_id};
use crate::operation::{Operation, Outcome, UnknownOutcome};
use crate::{RemoteOperations, rules};

/// How long the server may take to end a command: a polite request first, then force.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// What must not begin anything any more. Turns and deleted sessions do not outlive this process,
/// so neither does this.
#[derive(Debug, Default)]
pub(crate) struct Closed {
    pub(crate) turns: HashSet<(SessionId, String)>,
    pub(crate) sessions: HashSet<SessionId>,
}

/// Why nothing was removed from the server.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RemovalError {
    /// These may still run; the server's record stays, so that they can be found again.
    #[error("commands may still be running on the server")]
    StillRunning(Vec<OperationReport>),
    #[error("the server cannot be used now")]
    Unavailable(Availability),
    #[error("the server did not remove its files: {0}")]
    Refused(RemoteError),
    #[error(transparent)]
    Storage(#[from] StorageError),
}

impl RemoteOperations {
    /// Ends a command of the session, or what it left behind, because its agent asks for it.
    /// Returns once that is confirmed, or with a pending stop. `None` if the session has no such
    /// operation. Writes and what is over already are returned as they are.
    pub async fn stop_for_agent(
        &self,
        session: &SessionId,
        id: &OperationId,
    ) -> Result<Option<Operation>, StorageError> {
        if self.get(session, id).await?.is_none() {
            return Ok(None);
        }
        self.stop(id, RemoteStopRequester::Agent, Vec::new()).await
    }

    /// The same because the user asks for it, whoever started the command. `also` names listed
    /// processes that may be unrelated to the command; they are only ended while the connection
    /// works, since the user picked them from what runs now.
    pub async fn stop_for_user(
        &self,
        id: &OperationId,
        also: Vec<ProcessRef>,
    ) -> Result<Option<Operation>, StorageError> {
        self.stop(id, RemoteStopRequester::User, also).await
    }

    async fn stop(
        &self,
        id: &OperationId,
        by: RemoteStopRequester,
        also: Vec<ProcessRef>,
    ) -> Result<Option<Operation>, StorageError> {
        let mut wanted = self
            .0
            .log
            .update(vec![stored_id(id)], move |row| want_stop(row, by))
            .await?;
        let Some(row) = wanted.pop() else {
            return Ok(None);
        };
        if (is_pending(&row) || !also.is_empty())
            && let Access::Ready(link) = self.access(&row.connection_id)
        {
            let (operations, row) = (self.clone(), row);
            // Goes on even if the caller gives up.
            let _ =
                tokio::spawn(async move { operations.carry_out(&link, &row, also).await }).await;
        }
        self.0.log.find(id).await
    }

    /// Ends the foreground commands of a turn the user stopped, and what they left behind.
    /// Background commands go on. Calls of the turn that arrive later are refused. Returns the
    /// commands once the wish is stored; the server is told in the background.
    pub async fn stop_turn(
        &self,
        session: &SessionId,
        turn: &str,
    ) -> Result<Vec<Operation>, StorageError> {
        // Nothing of the turn can be recorded between closing it and looking for its commands.
        let _admission = self.0.admission.write().await;
        crate::lock(&self.0.closed)
            .turns
            .insert((session.clone(), turn.to_owned()));
        let commands = self
            .list(session)
            .await?
            .into_iter()
            .filter(|operation| {
                operation.kind == RemoteOperationKind::ForegroundCommand
                    && operation.turn.as_deref() == Some(turn)
                    && operation.may_run()
            })
            .collect();
        self.stop_all(commands, |row| want_stop(row, RemoteStopRequester::User))
            .await
    }

    /// Gives up everything of deleted sessions: nothing new is accepted, their commands end, and
    /// their records are removed once the server confirmed that. The caller has told the user
    /// before, for which [`Self::list`] says what may still run.
    pub async fn discard_sessions(
        &self,
        sessions: &[SessionId],
    ) -> Result<Vec<Operation>, StorageError> {
        let _admission = self.0.admission.write().await;
        crate::lock(&self.0.closed)
            .sessions
            .extend(sessions.iter().cloned());
        let mut operations = Vec::new();
        for session in sessions {
            operations.extend(self.list(session).await?);
        }
        let connections: HashSet<_> = operations
            .iter()
            .map(|operation| operation.connection.clone())
            .collect();
        let discarded = self
            .stop_all(operations, |row| {
                want_stop(row, RemoteStopRequester::User);
                row.discarded = true;
            })
            .await?;
        for connection in connections {
            self.0.log.remove_discarded(connection).await?;
        }
        Ok(discarded.into_iter().filter(Operation::may_run).collect())
    }

    /// Ends everything of a connection that is about to be deleted, and then removes what the
    /// server keeps for it. Its projects and sessions are gone by now.
    pub async fn remove_from_server(
        &self,
        connection: &RemoteConnectionId,
    ) -> Result<(), RemovalError> {
        let link = match self.access(connection) {
            Access::Ready(link) => link,
            access => return Err(RemovalError::Unavailable(access.availability())),
        };
        let ids = self.0.log.open(connection.clone()).await?;
        let rows = self
            .0
            .log
            .update(ids.into_iter().map(|row| row.id).collect(), |row| {
                want_stop(row, RemoteStopRequester::User);
            })
            .await?;
        let mut stopping = JoinSet::new();
        for row in rows.into_iter().filter(is_pending) {
            let (operations, link) = (self.clone(), link.clone());
            stopping.spawn(async move { operations.carry_out(&link, &row, Vec::new()).await });
        }
        stopping.join_all().await;
        match link.call(&RemoveConnection {}).await {
            Ok(RemoveConnectionReply::Removed) => Ok(()),
            Ok(RemoveConnectionReply::StillRunning(reports)) => {
                Err(RemovalError::StillRunning(reports))
            }
            Err(CallError::Remote(error)) => Err(RemovalError::Refused(error)),
            Err(CallError::UnreadableReply(detail)) => Err(RemovalError::Refused(
                RemoteError::new(ErrorCode::Unrecognized, detail),
            )),
            // Repeating it later is harmless.
            Err(CallError::NotSent(_) | CallError::Lost) => {
                Err(RemovalError::Unavailable(Availability::Disconnected))
            }
        }
    }

    /// Forgets a connection that was deleted.
    pub async fn forget_connection(
        &self,
        connection: &RemoteConnectionId,
    ) -> Result<(), StorageError> {
        self.0.log.remove_connection(connection.clone()).await
    }

    /// Stores one change for all operations, and carries out the stops that follow from it.
    async fn stop_all(
        &self,
        operations: Vec<Operation>,
        change: impl FnMut(&mut RemoteOperation) + Send + 'static,
    ) -> Result<Vec<Operation>, StorageError> {
        let ids = operations
            .iter()
            .map(|operation| stored_id(&operation.id))
            .collect();
        let rows = self.0.log.update(ids, change).await?;
        for row in rows.iter().filter(|row| is_pending(row)) {
            if let Access::Ready(link) = self.access(&row.connection_id) {
                let (operations, row) = (self.clone(), row.clone());
                tokio::spawn(async move { operations.carry_out(&link, &row, Vec::new()).await });
            }
        }
        rows.into_iter().map(Operation::try_from).collect()
    }

    /// Tells the server about a stored wish to stop. Whatever is not confirmed stays stored.
    pub(crate) async fn carry_out(
        &self,
        link: &HelperLink,
        row: &RemoteOperation,
        also: Vec<ProcessRef>,
    ) {
        // The server may not know the command yet. Its first answer leads here again.
        let (Some(_), Ok(operation)) = (row.registered_at, OperationId::new(row.id.as_ref()))
        else {
            return;
        };
        let request = StopCommand {
            operation,
            also,
            wait_ms: u64::try_from(STOP_WAIT.as_millis()).unwrap_or(u64::MAX),
        };
        match link.call(&request).await {
            Ok(report) => {
                self.observe(link, &report).await;
            }
            // Nothing can be found out or done about it on the server any more.
            Err(CallError::Remote(error)) if error.code == ErrorCode::RecordDamaged => {
                let detail = error.message;
                let outcome = Outcome::Unknown(UnknownOutcome::RecordDamaged { detail });
                let concluded = self.0.log.update(vec![row.id.clone()], move |row| {
                    rules::conclude(row, &outcome, now());
                });
                if let Err(error) = concluded.await {
                    ora_warn!(operation = %row.id, error = %error, "outcome of a remote operation was not recorded");
                }
            }
            Err(error) => {
                ora_warn!(operation = %row.id, error = %error, "a remote command was not stopped yet");
            }
        }
    }
}

/// Notes a wish to stop. The user's wish outweighs the agent's, since it also means that nothing
/// of the kind is to be started again unasked.
fn want_stop(row: &mut RemoteOperation, by: RemoteStopRequester) {
    if !row.kind.is_command() || !rules::can_stop(row) {
        return;
    }
    let by = match row.stop {
        Some(RemoteStop {
            by: RemoteStopRequester::User,
            ..
        }) => RemoteStopRequester::User,
        Some(_) | None => by,
    };
    row.stop = Some(RemoteStop { by, pending: true });
}

pub(crate) fn is_pending(row: &RemoteOperation) -> bool {
    row.stop.is_some_and(|stop| stop.pending)
}
