//! What can still be found out and done about an operation whose record cannot be read.
//!
//! Its command is found without the record: the supervisor by the lock only it holds, and what a
//! killed supervisor left behind by the mark in its environment. Both belong to this one operation
//! for certain, so ending them never hits anything else.

use crate::helper::clock::boot_id;
use crate::helper::error::io_failure;
use crate::helper::operations::record::{Effect, Started};
use crate::helper::operations::report::processes;
use crate::helper::operations::{Operations, Record, is_unfinished};
use ora_remote_protocol::{
    OperationId, OperationReport, RemoteError, RemoteProcesses, StopReply, UnreadableOperation,
};

/// Everything there is to say about an operation.
pub enum Described {
    Known(Box<OperationReport>),
    Unreadable(UnreadableOperation),
}

impl Described {
    /// For callers that cannot do anything without the record.
    pub fn known(self) -> Result<OperationReport, RemoteError> {
        match self {
            Self::Known(report) => Ok(*report),
            Self::Unreadable(operation) => Err(operation.error),
        }
    }

    /// Whether something of the operation may still happen.
    pub fn is_unfinished(&self) -> bool {
        match self {
            Self::Known(report) => is_unfinished(report),
            Self::Unreadable(operation) => operation.processes != RemoteProcesses::None,
        }
    }
}

impl From<Described> for StopReply {
    fn from(described: Described) -> Self {
        match described {
            Described::Known(report) => Self::Known(report),
            Described::Unreadable(operation) => Self::Unreadable(operation),
        }
    }
}

impl Operations {
    /// Describes an operation like [`Self::report`], as far as that is possible. An error means
    /// that nothing can be said about any operation, or that this one is not there any more.
    pub fn examine(&self, record: &Record) -> Result<Described, RemoteError> {
        let error = match self.report(record) {
            Ok(report) => return Ok(Described::Known(Box::new(report))),
            Err(error) => error,
        };
        // A helper that may not act any more would find something wrong with every record.
        drop(self.connection.turn()?);
        if !record.directory.exists() {
            return Err(error);
        }
        self.unreadable(record, error).map(Described::Unreadable)
    }

    /// Looks for the processes of an operation whose record cannot be read. This needs nothing
    /// from the record, so an error means that no process of the server can be looked at.
    pub fn unreadable(
        &self,
        record: &Record,
        error: RemoteError,
    ) -> Result<UnreadableOperation, RemoteError> {
        let processes = match self.start_of(record)? {
            Some(started) => processes(record, &started)?,
            None => RemoteProcesses::None,
        };
        Ok(UnreadableOperation {
            operation: record.id()?,
            error,
            processes,
        })
    }

    /// How the operation was started; `None` when it was not. Without a readable description a
    /// command is assumed, since changes of files leave no processes that could be found.
    pub fn start_of(&self, record: &Record) -> Result<Option<Started>, RemoteError> {
        if let Ok(started) = record.started() {
            return Ok(started);
        }
        let supervisor = record.supervisor().ok().flatten();
        Ok(Some(Started {
            at_ms: 0,
            boot: boot_id().map_err(|error| io_failure("/proc", &error))?,
            // Everything the command started came after its supervisor.
            ticks: supervisor.map_or(0, |supervisor| supervisor.start_ticks),
            effect: Effect::Command {
                mark: self.mark(&record.id()?),
            },
        }))
    }

    /// What the processes of a command carry in their environment.
    pub fn mark(&self, id: &OperationId) -> String {
        format!("{}-{id}", self.connection.identity().id)
    }
}
