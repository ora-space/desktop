//! Running the requests of an open stream.

use crate::helper::clock::now_ms;
use crate::helper::error::invalid;
use crate::helper::operations::Operations;
use crate::helper::outbox::Outbox;
use crate::helper::packages::Packages;
use crate::helper::serve::encode;
use crate::helper::stop::Cancellation;
use crate::helper::{files, search};
use ora_remote_protocol::{
    Call, CancelRequest, CommitPackage, EditFile, Empty, ErrorCode, FindProjects, GetOperation,
    ListDirectory, ListOperations, OpenPackage, OperationId, OperationOutcome, OperationReport,
    OperationState, OperationSubject, ReadFile, RemoteError, RemoteProcesses, Request, RequestId,
    SearchContents, SearchNames, StartCommand, StatPaths, StopCommand, UnknownCall, UploadChunk,
    WaitCommand, WriteFile,
};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Requests that may be open at once. Ora stays far below it; it bounds threads and memory.
const MAX_OPEN_REQUESTS: usize = 64;

/// What the requests of one stream share.
pub struct Calls {
    outbox: Arc<Outbox>,
    operations: Arc<Operations>,
    packages: Packages,
    /// Held from checking a file to replacing it, so that sessions sharing the connection never
    /// overwrite each other.
    changes: Mutex<()>,
    open: Mutex<HashMap<RequestId, Cancellation>>,
}

impl Calls {
    pub fn new(outbox: Arc<Outbox>, operations: Arc<Operations>, private_directory: &Path) -> Self {
        Self {
            outbox,
            operations,
            packages: Packages::new(private_directory),
            changes: Mutex::new(()),
            open: Mutex::default(),
        }
    }

    /// Starts one request. Pieces of an upload are written right here: they must stay in order,
    /// and reading no further keeps Ora from sending faster than the disk writes.
    pub fn handle(self: &Arc<Self>, request: Request) {
        let id = request.id;
        let call = match Call::decode(request) {
            Ok(call) => call,
            Err(error) => return self.outbox.respond(id, Err(refusal(&error))),
        };
        match call {
            Call::CancelRequest(call) => {
                if let Some(cancellation) = self.open_requests().get(&call.request) {
                    cancellation.cancel();
                }
                self.operations.wake();
                self.outbox
                    .respond(id, encode::<CancelRequest>(Ok(Empty {})));
            }
            Call::UploadChunk(call) => self
                .outbox
                .respond(id, encode::<UploadChunk>(self.packages.receive(&call))),
            call => self.run_apart(id, call),
        }
    }

    /// Runs one request in its own thread.
    fn run_apart(self: &Arc<Self>, id: RequestId, call: Call) {
        let cancellation = Cancellation::default();
        {
            let mut open = self.open_requests();
            if open.len() >= MAX_OPEN_REQUESTS {
                drop(open);
                return self.outbox.respond(id, Err(overloaded()));
            }
            open.insert(id, cancellation.clone());
        }
        let calls = self.clone();
        let started = std::thread::Builder::new().spawn(move || {
            let result = calls.perform(call, &cancellation);
            calls.open_requests().remove(&id);
            calls.outbox.respond(id, result);
        });
        if started.is_err() {
            self.open_requests().remove(&id);
            self.outbox.respond(id, Err(overloaded()));
        }
    }

    /// Carries out one request and encodes its reply.
    fn perform(&self, call: Call, cancellation: &Cancellation) -> Result<Value, RemoteError> {
        match call {
            Call::StatPaths(call) => encode::<StatPaths>(files::stat(&call)),
            Call::ReadFile(call) => encode::<ReadFile>(files::read(&call, cancellation)),
            Call::ListDirectory(call) => encode::<ListDirectory>(files::list(&call)),
            Call::SearchContents(call) => {
                encode::<SearchContents>(search::contents(&call, cancellation))
            }
            Call::SearchNames(call) => encode::<SearchNames>(search::names(&call, cancellation)),
            Call::FindProjects(call) => {
                encode::<FindProjects>(search::projects(&call, cancellation))
            }
            Call::EditFile(call) => encode::<EditFile>(self.change(
                call.operation.clone(),
                OperationSubject::Edit {
                    path: call.path.clone(),
                },
                &files::Change::from(&call),
            )),
            Call::WriteFile(call) => encode::<WriteFile>(self.change(
                call.operation.clone(),
                OperationSubject::Write {
                    path: call.path.clone(),
                },
                &files::Change::from(&call),
            )),
            Call::OpenPackage(call) => encode::<OpenPackage>(self.packages.open(call.manifest)),
            Call::CommitPackage(call) => {
                encode::<CommitPackage>(self.packages.commit(&call.upload))
            }
            Call::StartCommand(call) => {
                encode::<StartCommand>(self.operations.start_command(&call))
            }
            Call::WaitCommand(call) => {
                encode::<WaitCommand>(self.operations.wait_command(&call, cancellation))
            }
            Call::StopCommand(call) => encode::<StopCommand>(self.operations.stop_command(&call)),
            Call::GetOperation(call) => encode::<GetOperation>(self.operations.get(&call)),
            Call::ListOperations(call) => encode::<ListOperations>(self.operations.list(&call)),
            _ => Err(RemoteError::new(
                ErrorCode::UnknownMethod,
                "this helper does not clean up yet",
            )),
        }
    }

    /// Changes one file. Everything slow happens before the lock is taken.
    fn change(
        &self,
        operation: OperationId,
        subject: OperationSubject,
        change: &files::Change<'_>,
    ) -> Result<OperationReport, RemoteError> {
        change.validate()?;
        let registered_at_ms = now_ms();
        let written = files::Staged::prepare(&operation, change).and_then(|staged| {
            let _turn = self.changes.lock().unwrap_or_else(PoisonError::into_inner);
            staged.replace()
        });
        Ok(OperationReport {
            operation,
            subject,
            epoch: self.operations.connection.epoch(),
            registered_at_ms,
            state: OperationState::Finished {
                at_ms: now_ms(),
                outcome: match written {
                    Ok(receipt) => OperationOutcome::Written(receipt),
                    Err(error) => OperationOutcome::NotExecuted(error),
                },
            },
            processes: RemoteProcesses::None,
            acknowledged: false,
        })
    }

    /// Gives up reads and searches, and waits until nothing is being started or replaced.
    pub fn finish(&self) {
        for cancellation in self.open_requests().values() {
            cancellation.cancel();
        }
        drop(self.changes.lock());
        // A failure means that a newer helper is in charge, so nothing of this one is under way.
        drop(self.operations.connection.turn());
    }

    /// Notes that Ora is still there.
    pub fn mark_online(&self) {
        // The next message tries again, and the limits it matters for are days long.
        let _ = self.operations.connection.mark_online();
    }

    fn open_requests(&self) -> MutexGuard<'_, HashMap<RequestId, Cancellation>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn overloaded() -> RemoteError {
    RemoteError::new(ErrorCode::Overloaded, "too many requests are open")
}

/// Answers a request that names no call of this version.
fn refusal(error: &UnknownCall) -> RemoteError {
    match error {
        UnknownCall::Method(_) => RemoteError::new(ErrorCode::UnknownMethod, error.to_string()),
        UnknownCall::Parameters(_) => invalid(error.to_string()),
    }
}
