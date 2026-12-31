//! One saved connection's own directory: who may act on it, and when it was last used.

mod reserve;
mod takeover;

pub use takeover::{Holder, Takeover, take_over};

use crate::helper::clock::Moment;
use crate::helper::durable::{Persist, read_json, replace_json};
use crate::helper::error::io_failure;
use crate::helper::fault;
use crate::helper::locks::wait_for;
use ora_remote_protocol::{Epoch, ErrorCode, RecordId, RecordIdentity, RemoteError};
use ora_utils::fs::ExclusiveFileLock;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Directory of all connections: `clients/<computer>/<connection>`.
pub const CONNECTIONS: &str = "clients";
/// Directory of the operations inside the one of the connection.
pub const OPERATIONS: &str = "ops";
/// Directory of the operations whose output was removed.
pub const CLOSED: &str = "closed";
/// When Ora was last connected.
pub const LAST_ONLINE: &str = "last_online.json";
/// Held for single steps: switching the epoch, or anything only the current helper may do.
pub const LOCK: &str = "lock";
/// Held by the current helper for as long as it lives.
pub const ONLINE_LOCK: &str = "online.lock";
/// Which helper that is, or was.
pub const HOLDER: &str = "helper.json";
const STAMP: &str = "record.json";
/// The lock is only held for single steps, so this is never used up on a working server.
const TURN_PATIENCE: Duration = Duration::from_secs(10);

/// Identifies the record and the helper that may currently change it. Both are compared: a
/// record that was created anew counts from the beginning.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Stamp {
    id: RecordId,
    epoch: Epoch,
}

/// The connection this helper serves.
pub struct Connection {
    directory: PathBuf,
    stamp: Stamp,
    previous_epoch: Epoch,
    /// Keeps the threads of this process apart. The lock file does not wait in order, and its
    /// retries would let them starve each other.
    turn: Mutex<()>,
    is_removed: AtomicBool,
    _online: ExclusiveFileLock,
}

/// The right to change something, until it is dropped. Never write to the stream while holding
/// it: Ora may not be reading, and a new helper waits for it.
pub struct Turn<'a> {
    _lock: ExclusiveFileLock,
    _turn: MutexGuard<'a, ()>,
}

impl Connection {
    pub fn epoch(&self) -> Epoch {
        self.stamp.epoch
    }

    pub fn identity(&self) -> RecordIdentity {
        RecordIdentity {
            id: self.stamp.id.clone(),
            previous_epoch: self.previous_epoch,
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn operations(&self) -> PathBuf {
        self.directory.join(OPERATIONS)
    }

    pub fn closed(&self) -> PathBuf {
        self.directory.join(CLOSED)
    }

    /// Does something that leads to more free space but needs a little first. On a full disk it is
    /// tried again with the space set aside for this.
    pub fn make_room<T>(&self, act: impl Fn() -> Result<T, RemoteError>) -> Result<T, RemoteError> {
        let first = fault::fail("disk-full")
            .map_err(|error| io_failure(self.directory.display(), &error))
            .and_then(|()| act());
        first.or_else(|error| {
            if error.code != ErrorCode::InsufficientSpace {
                return Err(error);
            }
            reserve::release(&self.directory);
            act()
        })
    }

    /// Sets that space aside again.
    pub fn refill_reserve(&self) {
        reserve::refill(&self.directory);
    }

    /// Waits for the right to act, and refuses it once a newer helper has taken over.
    pub fn turn(&self) -> Result<Turn<'_>, RemoteError> {
        let turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        self.expect_present()?;
        let lock = wait_for(&self.directory.join(LOCK), TURN_PATIENCE)?;
        let path = self.directory.join(STAMP);
        let current: Option<Stamp> =
            read_json(&path).map_err(|error| io_failure(path.display(), &error))?;
        if current.as_ref() != Some(&self.stamp) {
            return Err(RemoteError::new(
                ErrorCode::Superseded,
                "a newer login has taken over this connection",
            ));
        }
        Ok(Turn {
            _lock: lock,
            _turn: turn,
        })
    }

    /// Fails once the record was removed on request.
    pub fn expect_present(&self) -> Result<(), RemoteError> {
        if self.is_removed.load(Ordering::Relaxed) {
            return Err(RemoteError::new(
                ErrorCode::NotReady,
                "the record of this connection was removed",
            ));
        }
        Ok(())
    }

    /// Notes that Ora is there. The time limits of unused connections count from here.
    pub fn mark_online(&self) -> Result<(), RemoteError> {
        let path = self.directory.join(LAST_ONLINE);
        Moment::now()
            .and_then(|now| replace_json(&path, &now, Persist::Eventually))
            .map_err(|error| io_failure(path.display(), &error))
    }

    /// Removes the whole record. From here on nothing can be done with this connection.
    pub fn remove(&self, turn: Turn<'_>) -> Result<(), RemoteError> {
        let failed = |error: io::Error| io_failure(self.directory.display(), &error);
        let removed = set_aside(&self.directory).map_err(failed)?;
        self.is_removed.store(true, Ordering::Relaxed);
        drop(turn);
        fs::remove_dir_all(removed).map_err(failed)
    }
}

/// Takes a connection's directory out of use in one step, so that an interrupted removal never
/// leaves half a record. The caller holds the connection's lock and removes what is returned.
pub fn set_aside(directory: &Path) -> io::Result<PathBuf> {
    let connections = directory.parent().and_then(Path::parent);
    let connections = connections.ok_or(io::ErrorKind::InvalidInput)?;
    // Ids cannot start with a dot. The time keeps removals of the same process apart.
    let name = format!(
        "{REMOVED_PREFIX}{}-{}",
        std::process::id(),
        crate::helper::clock::now_ms()
    );
    let removed = connections.join(name);
    fs::rename(directory, &removed)?;
    Ok(removed)
}

/// How names of removed directories start.
pub const REMOVED_PREFIX: &str = ".removed-";
