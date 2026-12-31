//! The directory of one operation. Every stage it reaches adds a file, and no file is ever
//! changed, so whatever interrupts it leaves a stage that can be told.

use crate::helper::clock::{boot_id, now_ms};
use crate::helper::command::SUPERVISE;
use crate::helper::durable::{Persist, create_json, read_json, replace_json, sync_directory};
use crate::helper::error::{invalid, io_failure};
use crate::helper::locks::is_held;
use crate::helper::operations::output;
use crate::helper::private_directory::create;
use crate::helper::processes::session_leader_with;
use ora_remote_protocol::{
    Epoch, ErrorCode, OperationId, OperationOutcome, OperationSubject, ProcessRef, RemoteError,
    RemotePath, Sha256Digest,
};
use ora_utils::process::linux_boot_ticks;
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const SPECIFICATION: &str = "spec.json";
const STAGED: &str = "staged.json";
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
    /// Place among the registrations of its helper. Zero in records of earlier versions.
    #[serde(default)]
    pub registration: u64,
}

/// Stage 2: from here on it may have had an effect.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Started {
    pub at_ms: u64,
    pub boot: String,
    /// Clock ticks since boot; every process of the operation starts at or after it.
    pub ticks: u64,
    pub effect: Effect,
}

/// What an operation does once it is started.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Change(StartedChange),
    Command {
        /// Carried by the processes of the command in their environment. It names the record as
        /// well, so that equal ids of different connections are never mixed up.
        mark: String,
    },
}

impl Started {
    pub fn now(effect: Effect) -> io::Result<Self> {
        Ok(Self {
            at_ms: now_ms(),
            boot: boot_id()?,
            ticks: linux_boot_ticks()?,
            effect,
        })
    }
}

/// What a started write is about to do, to tell from the file whether it did.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StartedChange {
    pub real_path: RemotePath,
    pub outside_project: bool,
    /// Content the file has before; `None` when it does not exist.
    pub before: Option<Sha256Digest>,
    pub after: Sha256Digest,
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

    /// Every registered operation that was not closed, sorted by id.
    pub fn all(operations: &Path) -> io::Result<Vec<(OperationId, Self)>> {
        let mut records = Vec::new();
        for entry in fs::read_dir(operations)? {
            let entry = entry?;
            // Unfinished and removed records start with a dot, which an id cannot.
            let name = entry.file_name().into_string().ok();
            if let Some(id) = name.and_then(|name| OperationId::new(name).ok()) {
                let directory = entry.path();
                records.push((id, Self { directory }));
            }
        }
        records.sort_by(|(left, _), (right, _)| left.cmp(right));
        Ok(records)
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
            // A power failure must not leave a registered operation without its description.
            Persist::Now,
        )
        .and_then(|()| fs::rename(&unfinished, &directory))
        .inspect_err(|_| {
            let _ = fs::remove_dir_all(&unfinished);
        })?;
        Ok(Self { directory })
    }

    /// The id says so even when nothing in the record can be read.
    pub fn id(&self) -> Result<OperationId, RemoteError> {
        let name = self.directory.file_name().and_then(OsStr::to_str);
        name.and_then(|name| OperationId::new(name).ok())
            .ok_or_else(|| invalid(format!("{} names no operation", self.directory.display())))
    }

    pub fn specification(&self) -> Result<Specification, RemoteError> {
        self.read(SPECIFICATION)?
            .ok_or_else(|| self.lacks(SPECIFICATION))
    }

    fn lacks(&self, name: &str) -> RemoteError {
        RemoteError::new(
            ErrorCode::RecordDamaged,
            format!("{} is missing", self.path(name).display()),
        )
    }

    /// Notes where the new content of a write is collected, before that file is created.
    pub fn set_staged(&self, path: &Path) -> io::Result<()> {
        replace_json(&self.path(STAGED), &path, Persist::Eventually)
    }

    pub fn staged(&self) -> Result<Option<PathBuf>, RemoteError> {
        self.read(STAGED)
    }

    /// Marks the operation as begun. It is only begun once this survives a power failure;
    /// otherwise a record without this stage would no longer prove that nothing happened.
    pub fn start(&self, started: &Started) -> io::Result<()> {
        create_json(&self.path(STARTED), started, Persist::Now)?;
        self.directory.parent().map_or(Ok(()), sync_directory)
    }

    /// How it was started; `None` proves that it was not. What a supervisor leaves shows that
    /// the mark was there and got lost.
    pub fn started(&self) -> Result<Option<Started>, RemoteError> {
        if let Some(started) = self.read(STARTED)? {
            return Ok(Some(started));
        }
        if ![GUARD, SUPERVISOR].iter().any(|it| self.path(it).exists()) {
            return Ok(None);
        }
        // It may have been started since the first look.
        self.read(STARTED)?
            .map(Some)
            .ok_or_else(|| self.lacks(STARTED))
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

    /// Notes that Ora saved the outcome. The first time counts.
    pub fn acknowledge(&self) -> io::Result<()> {
        let acknowledged = Acknowledged { at_ms: now_ms() };
        match create_json(&self.path(ACKNOWLEDGED), &acknowledged, Persist::Now) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
            result => result,
        }
    }

    pub fn acknowledged(&self) -> Result<Option<Acknowledged>, RemoteError> {
        self.read(ACKNOWLEDGED)
    }

    /// The supervisor's process as recorded. Its number is also the Linux session of the command.
    pub fn supervisor(&self) -> Result<Option<ProcessRef>, RemoteError> {
        self.read(SUPERVISOR)
    }

    pub fn set_supervisor(&self, process: ProcessRef) -> io::Result<()> {
        replace_json(&self.path(SUPERVISOR), &process, Persist::Eventually)
    }

    /// The process that supervises the command right now. If its record is missing or cannot be
    /// read, the lock it holds tells which one it is.
    pub fn living_supervisor(&self) -> io::Result<Option<ProcessRef>> {
        match self.supervisor() {
            Ok(Some(supervisor)) => Ok(Some(supervisor)),
            Ok(None) | Err(_) => session_leader_with(SUPERVISE, &self.path(GUARD)),
        }
    }

    /// Whether the supervisor still lives.
    pub fn is_supervised(&self) -> Result<bool, RemoteError> {
        is_held(&self.path(GUARD))
    }

    /// The same when the lock cannot be looked at: then the process that has it open tells.
    pub fn has_supervisor(&self) -> io::Result<bool> {
        match self.is_supervised() {
            Ok(is_supervised) => Ok(is_supervised),
            Err(_) => Ok(session_leader_with(SUPERVISE, &self.path(GUARD))?.is_some()),
        }
    }

    /// Asks for the end of the command. It is never taken back.
    pub fn request_stop(&self) -> io::Result<()> {
        touch(&self.path(STOP))
    }

    pub fn is_stop_requested(&self) -> io::Result<bool> {
        self.path(STOP).try_exists()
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
        read_json(&path).map_err(|error| unreadable(&path, &error))
    }
}

/// Describes why a file of a record cannot be read. Content that makes no sense never will, which
/// is not the same as a failure that may pass.
pub fn unreadable(path: &Path, error: &io::Error) -> RemoteError {
    match error.kind() {
        ErrorKind::InvalidData => RemoteError::new(
            ErrorCode::RecordDamaged,
            format!("{}: {error}", path.display()),
        ),
        _ => io_failure(path.display(), error),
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
