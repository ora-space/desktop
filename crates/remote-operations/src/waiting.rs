//! Waiting for an outcome and reading output.

use std::time::Duration;

use ora_domain::SessionId;
use ora_remote::CallError;
use ora_remote_protocol::limits::{OUTPUT_CHUNK_MAX_BYTES, WAIT_MAX};
use ora_remote_protocol::{
    ErrorCode, OperationId, OutputChunk, OutputFrom, RemoteError, WaitCommand,
};
use tokio::time::Instant;

use crate::access::{Access, Availability};
use crate::operation::{Operation, OperationState};
use crate::{RemoteOperations, StorageError};

/// Which output to return with the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputWanted {
    pub stdout: OutputFrom,
    pub stderr: OutputFrom,
    /// For each of the two.
    pub max_bytes: u32,
}

impl Default for OutputWanted {
    /// The end of both.
    fn default() -> Self {
        Self {
            stdout: OutputFrom::End,
            stderr: OutputFrom::End,
            max_bytes: OUTPUT_CHUNK_MAX_BYTES,
        }
    }
}

/// An operation after waiting for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub operation: Operation,
    pub output: Output,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    /// Writes have none, and neither has a command that never ran.
    None,
    Kept {
        stdout: OutputChunk,
        stderr: OutputChunk,
    },
    /// The server has removed it. The outcome is still valid.
    Removed,
    /// Only the server has it, and it cannot be asked now.
    Unreachable(Availability),
    /// The server could not read it.
    Failed(RemoteError),
}

impl RemoteOperations {
    /// Waits until the operation of this session has an outcome, for at most `limit`. Without a
    /// usable connection it returns at once with what is known. `None` if the session has no such
    /// operation.
    pub async fn wait(
        &self,
        session: &SessionId,
        id: &OperationId,
        limit: Duration,
        wanted: OutputWanted,
    ) -> Result<Option<Progress>, StorageError> {
        let deadline = Instant::now() + limit;
        let Some(operation) = self.get(session, id).await? else {
            return Ok(None);
        };
        let mut access = self.watch_access(&operation.connection);
        // A command can only be waited for on the server once the server has it.
        let is_enough = |operation: &Operation| match operation.state {
            OperationState::Finished(_) => true,
            OperationState::Started => operation.kind.is_command(),
            OperationState::Dispatched => false,
        };
        let operation = tokio::select! {
            changed = self.until(session, id, is_enough) => changed?,
            _ = access.wait_for(|access| !matches!(access, Access::Ready(_))) => None,
            () = tokio::time::sleep_until(deadline) => None,
        };
        let operation = match operation {
            Some(operation) => operation,
            None => match self.get(session, id).await? {
                Some(operation) => operation,
                None => return Ok(None),
            },
        };
        let has_run = match &operation.state {
            OperationState::Finished(crate::Outcome::NotExecuted(_)) => false,
            OperationState::Finished(_) | OperationState::Started => true,
            OperationState::Dispatched => false,
        };
        if !operation.kind.is_command() || !has_run {
            return Ok(Some(Progress {
                operation,
                output: Output::None,
            }));
        }
        let output = self.follow_output(&operation, deadline, wanted).await;
        // The answer may have brought the outcome.
        let operation = self.get(session, id).await?.unwrap_or(operation);
        Ok(Some(Progress { operation, output }))
    }

    /// Waits for a change after which `is_enough` holds. `None` if the operation is gone.
    async fn until(
        &self,
        session: &SessionId,
        id: &OperationId,
        is_enough: impl Fn(&Operation) -> bool,
    ) -> Result<Option<Operation>, StorageError> {
        let mut events = self.subscribe();
        loop {
            match self.get(session, id).await? {
                Some(operation) if !is_enough(&operation) => {}
                found => return Ok(found),
            }
            loop {
                match events.recv().await {
                    Ok(crate::OperationEvent::Changed { operation, .. }) if operation == *id => {
                        break;
                    }
                    Ok(_) => {}
                    // Missed events, so look again.
                    Err(_) => break,
                }
            }
        }
    }

    /// Asks the server, which answers once the command has ended or the time is over.
    async fn follow_output(
        &self,
        operation: &Operation,
        deadline: Instant,
        wanted: OutputWanted,
    ) -> Output {
        let link = match self.access(&operation.connection) {
            Access::Ready(link) => link,
            access => return Output::Unreachable(access.availability()),
        };
        let left = deadline
            .saturating_duration_since(Instant::now())
            .min(WAIT_MAX);
        let question = WaitCommand {
            operation: operation.id.clone(),
            wait_ms: u64::try_from(left.as_millis()).unwrap_or(u64::MAX),
            stdout: wanted.stdout,
            stderr: wanted.stderr,
            max_bytes: wanted.max_bytes.min(OUTPUT_CHUNK_MAX_BYTES),
        };
        match link.call(&question).await {
            Ok(progress) => {
                self.observe(&link, &progress.report).await;
                match (progress.stdout, progress.stderr) {
                    (OutputChunk::Removed, OutputChunk::Removed) => Output::Removed,
                    (stdout, stderr) => Output::Kept { stdout, stderr },
                }
            }
            // The whole record was removed after the outcome had been saved here.
            Err(CallError::Remote(error)) if error.code == ErrorCode::OperationNotFound => {
                Output::Removed
            }
            Err(CallError::Remote(error)) => Output::Failed(error),
            Err(CallError::UnreadableReply(detail)) => {
                Output::Failed(RemoteError::new(ErrorCode::Unrecognized, detail))
            }
            Err(CallError::NotSent(_) | CallError::Lost) => {
                Output::Unreachable(Availability::Disconnected)
            }
        }
    }
}
