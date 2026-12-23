//! Running the requests of an open stream.

use crate::helper::error::invalid;
use crate::helper::outbox::Outbox;
use crate::helper::packages::Packages;
use crate::helper::serve::encode;
use crate::helper::stop::Cancellation;
use crate::helper::{files, search};
use ora_remote_protocol::{
    Call, CancelRequest, CommitPackage, EditFile, Empty, Epoch, ErrorCode, FindProjects,
    ListDirectory, OpenPackage, OperationId, OperationOutcome, OperationReport, OperationState,
    OperationSubject, ReadFile, RemoteError, RemoteProcesses, Request, RequestId, SearchContents,
    SearchNames, StatPaths, UnknownCall, UploadChunk, WriteFile,
};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// Requests that may be open at once. Ora stays far below it; it bounds threads and memory.
const MAX_OPEN_REQUESTS: usize = 64;

/// What the requests of one stream share.
pub struct Calls {
    outbox: Arc<Outbox>,
    epoch: Epoch,
    packages: Packages,
    /// Held from checking a file to replacing it, so that sessions sharing the connection never
    /// overwrite each other.
    changes: Mutex<()>,
    open: Mutex<HashMap<RequestId, Cancellation>>,
}

impl Calls {
    pub fn new(outbox: Arc<Outbox>, epoch: Epoch, private_directory: &Path) -> Self {
        Self {
            outbox,
            epoch,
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
            _ => Err(RemoteError::new(
                ErrorCode::UnknownMethod,
                "this helper does not run commands yet",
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
            epoch: self.epoch,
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

    /// Gives up reads and searches, and waits until no file is being replaced.
    pub fn finish(&self) {
        for cancellation in self.open_requests().values() {
            cancellation.cancel();
        }
        drop(self.changes.lock());
    }

    fn open_requests(&self) -> MutexGuard<'_, HashMap<RequestId, Cancellation>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Current wall clock for records and replies; they only order and display events.
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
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
