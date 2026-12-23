//! Running the requests of an open stream.

use crate::helper::cleaning::{Leaving, remove_unused_connections, remove_unused_versions};
use crate::helper::error::invalid;
use crate::helper::limits::Limits;
use crate::helper::operations::Operations;
use crate::helper::outbox::Outbox;
use crate::helper::packages::Packages;
use crate::helper::serve::encode;
use crate::helper::stop::Cancellation;
use crate::helper::{files, search};
use ora_remote_protocol::{
    AcknowledgeOperation, Call, CancelRequest, CommitPackage, EditFile, Empty, ErrorCode,
    FindProjects, GetOperation, ListDirectory, ListOperations, OpenPackage, ReadFile, RemoteError,
    RemoveConnection, RemoveConnectionReply, Request, RequestId, SearchContents, SearchNames,
    StartCommand, StatPaths, StopCommand, UnknownCall, UploadChunk, WaitCommand, WriteFile,
};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Requests that may be open at once. Ora stays far below it; it bounds threads and memory.
const MAX_OPEN_REQUESTS: usize = 64;

/// What the requests of one stream share.
pub struct Calls {
    outbox: Arc<Outbox>,
    operations: Arc<Operations>,
    packages: Packages,
    private_directory: PathBuf,
    open: Mutex<HashMap<RequestId, Cancellation>>,
}

impl Calls {
    pub fn new(outbox: Arc<Outbox>, operations: Arc<Operations>, private_directory: &Path) -> Self {
        Self {
            outbox,
            operations,
            packages: Packages::new(private_directory),
            private_directory: private_directory.to_owned(),
            open: Mutex::default(),
        }
    }

    /// Starts one request. Pieces of an upload are written right here: they must stay in order,
    /// and reading no further keeps Ora from sending faster than the disk writes.
    pub fn handle(self: &Arc<Self>, request: Request) {
        let id = request.id;
        if let Err(error) = self.operations.connection.expect_present() {
            return self.outbox.respond(id, Err(error));
        }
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
            Call::EditFile(call) => encode::<EditFile>(self.operations.edit_file(&call)),
            Call::WriteFile(call) => encode::<WriteFile>(self.operations.write_file(&call)),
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
            Call::AcknowledgeOperation(call) => {
                encode::<AcknowledgeOperation>(self.operations.acknowledge(&call))
            }
            Call::RemoveConnection(_) => encode::<RemoveConnection>(self.remove_connection()),
            // The reading thread answers these before it hands a request over.
            Call::Hello(_)
            | Call::Ping(_)
            | Call::Shutdown(_)
            | Call::CancelRequest(_)
            | Call::UploadChunk(_) => Err(invalid("the request cannot be handled here")),
        }
    }

    /// Removes the record of this connection and the program only it used.
    fn remove_connection(&self) -> Result<RemoveConnectionReply, RemoteError> {
        let reply = self.operations.remove()?;
        if reply == RemoveConnectionReply::Removed {
            // Whatever is left is removed by the next helper of another connection.
            let _ = remove_unused_versions(&self.private_directory, Leaving::This);
        }
        Ok(reply)
    }

    /// Removes what is no longer needed, now and from time to time.
    pub fn clean_up(&self) {
        self.packages.remove_unused(&self.private_directory);
        while self.operations.connection.expect_present().is_ok() {
            // Everything that fails is tried again in the next round.
            let _ = self.operations.clean();
            let own = self.operations.connection.directory();
            let _ = remove_unused_connections(&self.private_directory, own);
            let _ = remove_unused_versions(&self.private_directory, Leaving::Nobody);
            std::thread::sleep(Limits::get().cleaning_interval());
        }
    }

    /// Gives up reads and searches, and waits until nothing is being started or replaced.
    pub fn finish(&self) {
        for cancellation in self.open_requests().values() {
            cancellation.cancel();
        }
        // A failure means that a newer helper is in charge, so nothing of this one is under way.
        drop(self.operations.connection.turn());
        self.mark_online();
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
