//! The recorded operations of one connection.

mod changes;
mod closed;
mod commands;
pub mod output;
mod record;
mod report;
mod retention;
mod settle;
mod unreadable;
mod watch;

pub use record::{Finished, GUARD, Record, Specification, StartedChange};
pub use report::has_running;

use crate::helper::clock::now_ms;
use crate::helper::command::shell::{Environment, login_environment};
use crate::helper::connection::Connection;
use crate::helper::error::{invalid, io_failure};
use crate::helper::outbox::Outbox;
use closed::Closed;
use ora_remote_protocol::{
    ErrorCode, GetOperation, ListOperations, OperationId, OperationLookup, OperationPage,
    OperationReport, OperationState, OperationSubject, RemoteError, RemoteProcesses, Sha256Digest,
    UnreadableOperation,
};
use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use unreadable::Described;
use watch::Watch;

/// Operations one page holds at most.
const MAX_PAGE: usize = 200;

/// Registers, carries out and reports operations.
pub struct Operations {
    pub connection: Connection,
    outbox: Arc<Outbox>,
    watch: Watch,
    environment: OnceLock<Environment>,
    /// Registrations of this helper so far. It only counts while it has the turn. No later helper
    /// has the same epoch, so nothing has to be carried over.
    registrations: AtomicU64,
}

/// Where an operation is kept.
enum Found {
    Open(Record),
    /// Acknowledged, and its output removed.
    Closed(Box<Closed>),
}

/// Whether a request is the first one with its id.
enum Registration {
    New(Record),
    Known(Box<OperationReport>),
}

impl Operations {
    /// Settles what the previous helper left open, follows the commands that are still running,
    /// and prepares for starting others.
    pub fn new(connection: Connection, outbox: Arc<Outbox>) -> Result<Arc<Self>, RemoteError> {
        let operations = Arc::new(Self {
            watch: Watch::new(),
            connection,
            outbox,
            environment: OnceLock::new(),
            registrations: AtomicU64::new(0),
        });
        operations.remove_leftovers()?;
        for (id, record) in operations.records()? {
            // One damaged record must not keep all others from being used. Asking for it reports
            // what is wrong with it.
            let Ok(report) = operations.report(&record) else {
                continue;
            };
            if is_unfinished(&report) {
                operations.follow(&id, &record);
            }
        }
        operations.connection.refill_reserve();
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
        match self.look_up(&request.operation) {
            Ok(Described::Known(report)) => Ok(OperationLookup::Found(report)),
            Ok(Described::Unreadable(operation)) => Ok(OperationLookup::Unreadable(operation)),
            Err(error) if error.code == ErrorCode::OperationNotFound => {
                Ok(OperationLookup::NotRecorded)
            }
            Err(error) => Err(error),
        }
    }

    /// Reports the operations that still need attention.
    pub fn list(&self, request: &ListOperations) -> Result<OperationPage, RemoteError> {
        let limit = (request.limit as usize).clamp(1, MAX_PAGE);
        let mut page = OperationPage::default();
        let mut last = None;
        let remaining = self
            .records()?
            .into_iter()
            .filter(|(id, _)| request.after.as_ref().is_none_or(|after| id > after));
        for (id, record) in remaining {
            if matches!(record.acknowledged(), Ok(Some(_))) && record.is_over() {
                continue;
            }
            let described = match self.look_up(&id) {
                Ok(Described::Known(report)) if report.acknowledged && !is_unfinished(&report) => {
                    continue;
                }
                Ok(described) => described,
                Err(error) if error.code == ErrorCode::OperationNotFound => continue,
                Err(error) => return Err(error),
            };
            if page.operations.len() + page.unreadable.len() == limit {
                page.next = last;
                break;
            }
            last = Some(id.clone());
            match described {
                Described::Known(report) => page.operations.push(*report),
                // It must not hide all the others.
                Described::Unreadable(operation) => page.unreadable.push(operation),
            }
        }
        Ok(page)
    }

    /// Every operation that was not closed, sorted by id.
    fn records(&self) -> Result<Vec<(OperationId, Record)>, RemoteError> {
        let directory = self.connection.operations();
        Record::all(&directory).map_err(|error| io_failure(directory.display(), &error))
    }

    /// Reports an operation the caller says exists.
    fn look_up(&self, id: &OperationId) -> Result<Described, RemoteError> {
        if let Err(error) = self.closed(id) {
            return Ok(Described::Unreadable(UnreadableOperation {
                operation: id.clone(),
                error,
                // Only operations without any are closed.
                processes: RemoteProcesses::None,
            }));
        }
        self.with(id, |found| match found {
            Found::Open(record) => self.examine(record),
            Found::Closed(closed) => Ok(Described::Known(Box::new(closed.report.clone()))),
        })
    }

    /// Does something with an operation the caller says exists. If it is closed meanwhile, it is
    /// done again with what is kept.
    fn with<T>(
        &self,
        id: &OperationId,
        act: impl Fn(&Found) -> Result<T, RemoteError>,
    ) -> Result<T, RemoteError> {
        let missing = || {
            RemoteError::new(
                ErrorCode::OperationNotFound,
                format!("no record of operation {id}"),
            )
        };
        let found = self.find(id)?.ok_or_else(missing)?;
        act(&found).or_else(|error| match (found, self.closed(id)?) {
            (Found::Open(_), Some(closed)) => act(&Found::Closed(closed)),
            _ => Err(error),
        })
    }

    /// Finds an operation. A closed one is looked for first, since an interruption may have left
    /// parts of its record.
    fn find(&self, id: &OperationId) -> Result<Option<Found>, RemoteError> {
        if let Some(closed) = self.closed(id)? {
            return Ok(Some(Found::Closed(closed)));
        }
        if let Some(record) = Record::find(&self.connection.operations(), id)? {
            return Ok(Some(Found::Open(record)));
        }
        // It may have been closed between the two.
        Ok(self.closed(id)?.map(Found::Closed))
    }

    /// Describes a request as it is recorded. Its place in the order comes with the registration.
    fn specify(
        &self,
        operation: &OperationId,
        subject: OperationSubject,
        request: &impl Serialize,
    ) -> Result<Specification, RemoteError> {
        let content = serde_json::to_vec(request).map_err(|error| invalid(error.to_string()))?;
        Ok(Specification {
            operation: operation.clone(),
            subject,
            request: Sha256Digest::of(&content),
            epoch: self.connection.epoch(),
            registered_at_ms: 0,
            registration: 0,
        })
    }

    /// Registers an operation, or finds the one registered by the same request before.
    fn register(&self, specification: &mut Specification) -> Result<Registration, RemoteError> {
        // A request that came before is answered even when nothing new is accepted.
        if self.find(&specification.operation)?.is_none() {
            self.ensure_space()?;
        }
        match self.register_once(specification) {
            // The account may have less space than the disk.
            Err(error) if error.code == ErrorCode::InsufficientSpace && self.free_space()? => {
                self.register_once(specification)
            }
            result => result,
        }
    }

    fn register_once(
        &self,
        specification: &mut Specification,
    ) -> Result<Registration, RemoteError> {
        let operations = self.connection.operations();
        let turn = self.connection.turn()?;
        let Some(found) = self.find(&specification.operation)? else {
            specification.registered_at_ms = now_ms();
            specification.registration = self.registrations.fetch_add(1, Ordering::Relaxed) + 1;
            return Record::register(&operations, specification)
                .map(Registration::New)
                .map_err(|error| io_failure(operations.display(), &error));
        };
        drop(turn);
        let request = match found {
            Found::Open(record) => record.specification()?.request,
            Found::Closed(closed) => closed.request,
        };
        if request != specification.request {
            return Err(RemoteError::new(
                ErrorCode::OperationConflict,
                format!(
                    "operation {} was registered with other content",
                    specification.operation
                ),
            ));
        }
        let report = self.look_up(&specification.operation)?.known()?;
        Ok(Registration::Known(Box::new(report)))
    }

    /// Reports an operation this helper has just worked on. An error would mean that nothing was
    /// started, so when the record cannot be read the operation counts as not finished yet.
    fn report_registered(&self, specification: Specification, record: &Record) -> OperationReport {
        self.report(record).unwrap_or(OperationReport {
            operation: specification.operation,
            subject: specification.subject,
            epoch: specification.epoch,
            registered_at_ms: specification.registered_at_ms,
            registration: specification.registration,
            state: OperationState::Registered,
            was_started: None,
            processes: RemoteProcesses::None,
            acknowledged: false,
        })
    }
}

/// Whether something of the operation may still happen.
fn is_unfinished(report: &OperationReport) -> bool {
    !matches!(report.state, OperationState::Finished { .. })
        || report.processes != RemoteProcesses::None
}
