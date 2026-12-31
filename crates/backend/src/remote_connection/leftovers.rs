//! What a connection that is about to be deleted still has on its server.

use ora_contracts::RemoteCleaningProblem;
use ora_domain::RemoteConnectionId;
use ora_remote_operations::{RemoteOperations, RemovalError, StorageError};
use ora_remote_protocol::OperationSubject;
use tokio::task::JoinSet;

use crate::BackendError;

/// Ends what may still run without removing anything, and returns what cannot be confirmed to have
/// ended. The server ends that by itself once nobody has logged in for long enough.
pub(super) async fn end(
    operations: &RemoteOperations,
    connection: &RemoteConnectionId,
) -> Result<Vec<String>, BackendError> {
    let mut stopping = JoinSet::new();
    for operation in operations
        .unfinished(connection)
        .await
        .map_err(unreadable)?
    {
        let operations = operations.clone();
        stopping.spawn(async move { operations.stop_for_user(&operation.id, Vec::new()).await });
    }
    for stopped in stopping.join_all().await {
        stopped.map_err(unreadable)?;
    }
    let left = operations
        .unfinished(connection)
        .await
        .map_err(unreadable)?;
    Ok(left
        .iter()
        .map(|operation| name(&operation.subject))
        .collect())
}

pub(super) fn problem(error: RemovalError) -> Result<RemoteCleaningProblem, BackendError> {
    Ok(match error {
        RemovalError::StillRunning {
            operations,
            unreadable,
        } => RemoteCleaningProblem::StillRunning {
            commands: operations
                .iter()
                .map(|found| name(&found.subject))
                .collect(),
            unreadable: u32::try_from(unreadable.len()).unwrap_or(u32::MAX),
        },
        RemovalError::Unavailable(_) => RemoteCleaningProblem::Unavailable,
        RemovalError::Refused(error) => RemoteCleaningProblem::Refused {
            detail: error.message,
        },
        RemovalError::Storage(error) => return Err(unreadable(error)),
    })
}

fn name(subject: &OperationSubject) -> String {
    match subject {
        OperationSubject::Edit { path } | OperationSubject::Write { path } => path.to_string(),
        OperationSubject::Command { command, .. } => command.clone(),
    }
}

fn unreadable(error: StorageError) -> BackendError {
    BackendError::internal("remote operations are unreadable", error)
}
