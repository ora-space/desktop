//! The directory of one operation. Every stage it reaches adds a file, and no file is ever
//! changed, so whatever interrupts it leaves a stage that can be told.

use crate::helper::clock::now_ms;
use crate::helper::durable::{Persist, create_json, read_json, replace_json, sync_directory};
use crate::helper::error::io_failure;
use crate::helper::locks::is_held;
use crate::helper::operations::output;
use crate::helper::private_directory::create;
use ora_remote_protocol::{
    Epoch, OperationId, OperationOutcome, OperationSubject, ProcessRef, RemoteError, Sha256Digest,
};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const SPECIFICATION: &str = "spec.json";
const STARTED: &str = "started.json";
const SUPERVISOR: &str = "supervisor.json";
const STOP: &str = "stop";
const RESULT: &str = "result.json";
const OVER: &str = "over";
const ACKNOWLEDGED: &str = "acknowledged.json";
/// Lock that only the supervisor holds, for as long as it lives.
pub const GUARD: &str = "guard";

/// Stage 1: what was asked for.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Specification {
    pub operation: OperationId,
    pub subject: OperationSubject,
    /// Digest of the complete request, to recognize the same id with other content. The request
    /// itself is not kept: it may hold file content or secrets of an environment.
    pub request: Sha256Digest,
    pub epoch: Epoch,
    pub registered_at_ms: u64,
}

/// Stage 2: from here on it may have had an effect.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Started {
    pub at_ms: u64,
    pub boot: String,
    /// Clock ticks since boot; every process of the operation starts at or after it.
    pub ticks: u64,
}

/// Stage 3: the final outcome.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Finished {
    pub at_ms: u64,
    pub outcome: OperationOutcome,
}

/// Stage 4: Ora saved the outcome.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Acknowledged {
    pub at_ms: u64,
}

/// One registered operation.
#[derive(Clone, Debug)]
pub struct Record {
    pub directory: PathBuf,
}

impl Record {
    /// Finds a registered operation.
    pub fn find(operations: &Path, id: &OperationId) -> Result<Option<Self>, RemoteError> {
        let directory = operations.join(id.as_str());
        match fs::symlink_metadata(&directory) {
            Ok(_) => Ok(Some(Self { directory })),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io_failure(directory.display(), &error)),
        }
    }

    /// Registers an operation in one step. The caller holds the connection's lock and has made
    /// sure that the id is free.
    pub fn register(operations: &Path, specification: &Specification) -> io::Result<Self> {
        let directory = operations.join(specification.operation.as_str());
        // Ids never start with a dot. An interrupted registration leaves this one behind.
        let unfinished = operations.join(format!(".{}", specification.operation));
        let _ = fs::remove_dir_all(&unfinished);
        create(&unfinished)?;
        create_json(
            &unfinished.join(SPECIFICATION),
            specification,
            Persist::Eventually,
        )
        .and_then(|()| fs::rename(&unfinished, &directory))
        .inspect_err(|_| {
            let _ = fs::remove_dir_all(&unfinished);
        })?;
        Ok(Self { directory })
    }

    pub fn specification(&self) -> Result<Specification, RemoteError> {
        self.read(SPECIFICATION)?.ok_or_else(|| {
            io_failure(
                self.path(SPECIFICATION).display(),
                &ErrorKind::NotFound.into(),
            )
        })
    }

    /// Marks the operation as begun. It is only begun once this survives a power failure;
    /// otherwise a record without this stage would no longer prove that nothing happened.
    pub fn start(&self, started: &Started) -> io::Result<()> {
        create_json(&self.path(STARTED), started, Persist::Now)?;
        fs::File::open(self.path(SPECIFICATION))?.sync_all()?;
        self.directory.parent().map_or(Ok(()), sync_directory)
    }

    pub fn started(&self) -> Result<Option<Started>, RemoteError> {
        self.read(STARTED)
    }

    /// Records the final outcome. The first one stays: a later call changes nothing.
    pub fn finish(&self, outcome: OperationOutcome) -> io::Result<()> {
        let finished = Finished {
            at_ms: now_ms(),
            outcome,
        };
        match create_json(&self.path(RESULT), &finished, Persist::Now) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
            result => result,
        }
    }

    pub fn finished(&self) -> Result<Option<Finished>, RemoteError> {
        self.read(RESULT)
    }

    /// Path of the outcome, for the supervisor, which reserves the space for it beforehand.
    pub fn result_path(&self) -> PathBuf {
        self.path(RESULT)
    }

    pub fn acknowledged(&self) -> Result<Option<Acknowledged>, RemoteError> {
        self.read(ACKNOWLEDGED)
    }

    /// The supervisor's process. Its number is also the Linux session of the command.
    pub fn supervisor(&self) -> Result<Option<ProcessRef>, RemoteError> {
        self.read(SUPERVISOR)
    }

    pub fn set_supervisor(&self, process: ProcessRef) -> io::Result<()> {
        replace_json(&self.path(SUPERVISOR), &process, Persist::Eventually)
    }

    /// Whether the supervisor still lives.
    pub fn is_supervised(&self) -> Result<bool, RemoteError> {
        is_held(&self.path(GUARD))
    }

    /// Asks for the end of the command. It is never taken back.
    pub fn request_stop(&self) -> io::Result<()> {
        touch(&self.path(STOP))
    }

    pub fn is_stop_requested(&self) -> bool {
        self.path(STOP).exists()
    }

    /// Notes that no process of the command is left. This is final too.
    pub fn set_over(&self) -> io::Result<()> {
        touch(&self.path(OVER))
    }

    pub fn is_over(&self) -> bool {
        self.path(OVER).exists()
    }

    /// Base name of the files that hold one output stream.
    pub fn output(&self, stream: output::Name) -> PathBuf {
        self.path(stream.file_name())
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.directory.join(name)
    }

    fn read<T: serde::de::DeserializeOwned>(&self, name: &str) -> Result<Option<T>, RemoteError> {
        let path = self.path(name);
        read_json(&path).map_err(|error| io_failure(path.display(), &error))
    }
}

/// Creates an empty marker file if it is missing.
fn touch(path: &Path) -> io::Result<()> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .map(drop)
}
