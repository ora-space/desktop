//! The recorded operations of one connection.

mod commands;
pub mod output;
mod record;
mod report;
mod watch;

pub use record::{Finished, GUARD, Record, Specification, Started};

use crate::helper::command::shell::{Environment, login_environment};
use crate::helper::connection::Connection;
use crate::helper::outbox::Outbox;
use ora_remote_protocol::{
    ErrorCode, GetOperation, ListOperations, OperationId, OperationLookup, OperationPage,
    OperationReport, RemoteError,
};
use std::sync::{Arc, OnceLock};
use watch::Watch;

/// Directory of all operations inside the one of the connection.
pub const DIRECTORY: &str = "ops";
/// File beside it that says when Ora was last connected.
pub const LAST_ONLINE: &str = "last_online.json";
/// Operations one page holds at most.
const MAX_PAGE: usize = 200;

/// Registers, carries out and reports operations.
pub struct Operations {
    pub connection: Connection,
    outbox: Arc<Outbox>,
    watch: Watch,
    environment: OnceLock<Environment>,
}

impl Operations {
    /// Follows the commands that are still running, and prepares for starting others.
    pub fn new(connection: Connection, outbox: Arc<Outbox>) -> Result<Arc<Self>, RemoteError> {
        let operations = Arc::new(Self {
            watch: Watch::new(),
            connection,
            outbox,
            environment: OnceLock::new(),
        });
        for id in operations.ids()? {
            let record = operations.expect(&id)?;
            if record.started()?.is_some() && !(record.finished()?.is_some() && record.is_over()) {
                operations.follow(&id, &record);
            }
        }
        let watching = operations.clone();
        std::thread::spawn(move || watching.watch_commands());
        // Login scripts may take a while. Asking now keeps the first command from waiting.
        let asking = operations.clone();
        std::thread::spawn(move || {
            asking.environment();
        });
        Ok(operations)
    }

    /// Lets waiting requests notice that they were cancelled.
    pub fn wake(&self) {
        self.watch.wake();
    }

    /// The environment of the account's login shell, asked for once.
    fn environment(&self) -> &Environment {
        self.environment.get_or_init(login_environment)
    }

    /// Reports one operation, or that there is no record of it.
    pub fn get(&self, request: &GetOperation) -> Result<OperationLookup, RemoteError> {
        match Record::find(&self.connection.operations(), &request.operation)? {
            Some(record) => Ok(OperationLookup::Found(Box::new(self.report(&record)?))),
            None => Ok(OperationLookup::NotRecorded),
        }
    }

    /// Reports the operations that still need attention.
    pub fn list(&self, request: &ListOperations) -> Result<OperationPage, RemoteError> {
        let limit = (request.limit as usize).clamp(1, MAX_PAGE);
        let mut operations: Vec<OperationReport> = Vec::new();
        let ids = self.ids()?;
        let remaining = ids
            .into_iter()
            .filter(|id| request.after.as_ref().is_none_or(|after| id > after));
        for id in remaining {
            let Some(record) = Record::find(&self.connection.operations(), &id)? else {
                continue;
            };
            if record.acknowledged()?.is_some() && record.is_over() {
                continue;
            }
            if operations.len() == limit {
                let next = operations.last().map(|report| report.operation.clone());
                return Ok(OperationPage { operations, next });
            }
            operations.push(self.report(&record)?);
        }
        Ok(OperationPage {
            operations,
            next: None,
        })
    }

    /// Every registered id, sorted.
    fn ids(&self) -> Result<Vec<OperationId>, RemoteError> {
        let directory = self.connection.operations();
        let failed =
            |error: std::io::Error| crate::helper::error::io_failure(directory.display(), &error);
        let mut ids = Vec::new();
        for entry in std::fs::read_dir(&directory).map_err(failed)? {
            let name = entry.map_err(failed)?.file_name().into_string();
            // Unfinished registrations start with a dot, which an id cannot.
            ids.extend(name.ok().and_then(|name| OperationId::new(name).ok()));
        }
        ids.sort();
        Ok(ids)
    }

    /// The record of an operation the caller says exists.
    fn expect(&self, id: &OperationId) -> Result<Record, RemoteError> {
        Record::find(&self.connection.operations(), id)?.ok_or_else(|| {
            RemoteError::new(
                ErrorCode::OperationNotFound,
                format!("no record of operation {id}"),
            )
        })
    }
}
