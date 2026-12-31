//! Background tasks as the user sees them: their output, their end, and what is left when a
//! session is deleted.

use std::time::Duration;

use ora_application::SessionRepository as _;
use ora_contracts::{
    ListRunningRemoteOperationsRequest, ListRunningRemoteOperationsResponse,
    ReadRemoteOutputRequest, ReadRemoteOutputResponse, RemoteOperationScope, RemoteOutput,
    RemoteStream, StopRemoteOperationRequest, StopRemoteOperationResponse,
};
use ora_db::SqliteSessionRepository;
use ora_domain::{RemoteConnectionId, SessionId};
use ora_logging::ora_warn;
use ora_remote_operations::{Availability, Operation, Output, OutputWanted, StorageError};
use ora_remote_protocol::{Bytes, OperationId, OutputChunk, ProcessRef};

use super::RemoteAgents;
use super::operation_view::operation_view;
use super::view::not_open;
use crate::BackendError;
use crate::repository_work::spawn_repository_work;

/// How long the panel waits for output before it says that the server does not answer.
const OUTPUT_TIME: Duration = Duration::from_secs(10);

impl RemoteAgents {
    /// The end of what a command has printed so far.
    pub async fn output(
        &self,
        request: ReadRemoteOutputRequest,
    ) -> Result<ReadRemoteOutputResponse, BackendError> {
        let connections = self.0.connections.get().ok_or_else(not_open)?;
        let session = SessionId::new(&request.session_id);
        let Ok(id) = OperationId::new(&request.operation_id) else {
            return Ok(ReadRemoteOutputResponse {
                output: RemoteOutput::None,
            });
        };
        let wanted = OutputWanted::default();
        let progress = connections
            .operations()
            .wait(&session, &id, Duration::ZERO, wanted);
        let output = match tokio::time::timeout(OUTPUT_TIME, progress).await {
            Err(_) => RemoteOutput::Unreachable,
            Ok(progress) => match progress.map_err(unreadable)?.map(|found| found.output) {
                None | Some(Output::None) => RemoteOutput::None,
                Some(Output::Kept { stdout, stderr }) => RemoteOutput::Kept {
                    stdout: stream(&stdout),
                    stderr: stream(&stderr),
                },
                Some(Output::Removed) => RemoteOutput::Removed,
                Some(Output::Unreachable(_)) => RemoteOutput::Unreachable,
                Some(Output::Failed(error)) => RemoteOutput::Failed {
                    detail: error.message,
                },
            },
        };
        Ok(ReadRemoteOutputResponse { output })
    }

    /// Ends a command or what it left behind. Without a connection the wish is kept until there
    /// is one, which the operation shows.
    pub async fn stop_operation(
        &self,
        request: StopRemoteOperationRequest,
    ) -> Result<StopRemoteOperationResponse, BackendError> {
        let connections = self.0.connections.get().ok_or_else(not_open)?;
        if let Ok(id) = OperationId::new(&request.operation_id) {
            let also = request
                .also
                .into_iter()
                .map(|process| ProcessRef {
                    pid: process.pid,
                    start_ticks: process.start_ticks,
                })
                .collect();
            connections
                .operations()
                .stop_for_user(&id, also)
                .await
                .map_err(unreadable)?;
        }
        Ok(StopRemoteOperationResponse {})
    }

    /// What a deletion would end, for the user to decide about it.
    pub async fn running(
        &self,
        request: ListRunningRemoteOperationsRequest,
    ) -> Result<ListRunningRemoteOperationsResponse, BackendError> {
        let connections = self.0.connections.get().ok_or_else(not_open)?;
        let operations = connections.operations();
        let mut running: Vec<Operation> = Vec::new();
        match request.scope {
            RemoteOperationScope::Sessions { session_ids } => {
                for id in session_ids {
                    let of_session = operations.list(&SessionId::new(id)).await;
                    running.extend(of_session.map_err(unreadable)?);
                }
                running.retain(Operation::may_run);
            }
            RemoteOperationScope::Connection { id } => {
                let id = RemoteConnectionId::new(id);
                running = operations.unfinished(&id).await.map_err(unreadable)?;
            }
        }
        // What is known about them is only as good as the connection.
        let is_certain = running.iter().all(|operation| {
            matches!(
                operations.availability(&operation.connection),
                Availability::Ready
            )
        });
        Ok(ListRunningRemoteOperationsResponse {
            operations: running.iter().map(operation_view).collect(),
            is_certain,
        })
    }

    /// Ends everything that deleted sessions have left on servers. Their agents are gone by now.
    /// What cannot be reached is ended when the server is back.
    pub(crate) async fn discard_sessions(&self, sessions: Vec<SessionId>) {
        let Some(connections) = self.0.connections.get() else {
            return;
        };
        for session in &sessions {
            if let Some(server) = self.0.server.get() {
                server.close(session);
            }
            if let Some(follow_ups) = self.0.follow_ups.get() {
                follow_ups.forget(session).await;
            }
        }
        if let Err(error) = connections.operations().discard_sessions(&sessions).await {
            ora_warn!(error = %error, "commands of deleted sessions may still run on their server");
        }
    }

    /// Does the same for sessions whose deletion was cut off by the end of Ora.
    pub(super) async fn discard_orphans(&self) {
        let Some(connections) = self.0.connections.get() else {
            return;
        };
        let Ok(all) = connections.list().await else {
            return;
        };
        let mut sessions = Vec::new();
        for connection in all.connections {
            let id = RemoteConnectionId::new(connection.id);
            match connections.operations().unfinished(&id).await {
                Ok(running) => sessions.extend(running.into_iter().filter_map(|run| run.session)),
                Err(error) => {
                    ora_warn!(error = %error, "it was not checked whether commands of deleted sessions run");
                }
            }
        }
        let pool = self.0.pool.clone();
        let orphans = spawn_repository_work(move || {
            let repository = SqliteSessionRepository::new(pool);
            // One that cannot be looked up counts as existing: its commands must not be ended.
            sessions.retain(|id| matches!(repository.find_session(id), Ok(None)));
            Ok(sessions)
        });
        match orphans.await {
            Ok(orphans) if !orphans.is_empty() => self.discard_sessions(orphans).await,
            Ok(_) => {}
            Err(error) => {
                ora_warn!(error = %error, "it was not checked whether commands of deleted sessions run");
            }
        }
    }
}

fn unreadable(error: StorageError) -> BackendError {
    BackendError::internal("remote operations are unreadable", error)
}

fn stream(chunk: &OutputChunk) -> RemoteStream {
    let OutputChunk::Kept {
        start,
        data: Bytes(data),
        lost,
        ..
    } = chunk
    else {
        return RemoteStream::default();
    };
    // The start may lie within a character.
    let partial = data
        .iter()
        .take(3)
        .take_while(|byte| *start > 0 && **byte & 0b1100_0000 == 0b1000_0000)
        .count();
    RemoteStream {
        text: String::from_utf8_lossy(&data[partial..]).into_owned(),
        is_cut: *start > 0 || *lost > 0,
    }
}

#[cfg(test)]
#[path = "tasks_tests.rs"]
mod tests;
