//! One saved connection's own directory: who may act on it, and when it was last used.

use crate::helper::clock::Moment;
use crate::helper::durable::{Persist, read_json, replace_json};
use crate::helper::error::io_failure;
use crate::helper::locks::wait_for;
use crate::helper::operations::LAST_ONLINE;
use crate::helper::private_directory::create;
use ora_remote_protocol::{ComputerId, ConnectionId, Epoch, ErrorCode, RemoteError};
use ora_utils::fs::ExclusiveFileLock;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

const CONNECTIONS: &str = "clients";
const LOCK: &str = "lock";
const EPOCH: &str = "epoch.json";
/// The lock is only held for single steps, so this is never used up on a working server.
const TURN_PATIENCE: Duration = Duration::from_secs(10);

/// The connection this helper serves.
pub struct Connection {
    directory: PathBuf,
    epoch: Epoch,
    /// Keeps the threads of this process apart. The lock file does not wait in order, and its
    /// retries would let them starve each other.
    turn: Mutex<()>,
}

/// The right to change something, until it is dropped. Never write to the stream while holding
/// it: Ora may not be reading, and a new helper waits for it.
pub struct Turn<'a> {
    _lock: ExclusiveFileLock,
    _turn: MutexGuard<'a, ()>,
}

impl Connection {
    /// Begins a new epoch for the connection.
    pub fn open(
        private_directory: &Path,
        computer: &ComputerId,
        connection: &ConnectionId,
        known_epoch: Epoch,
    ) -> Result<Self, RemoteError> {
        let directory = private_directory
            .join(CONNECTIONS)
            .join(computer.as_str())
            .join(connection.as_str());
        create(&directory.join(crate::helper::operations::DIRECTORY))
            .map_err(|error| io_failure(directory.display(), &error))?;
        let _lock = wait_for(&directory.join(LOCK), TURN_PATIENCE)?;
        let epoch = Epoch::new(recorded_epoch(&directory)?.max(known_epoch).value() + 1);
        replace_json(&directory.join(EPOCH), &epoch, Persist::Now)
            .map_err(|error| io_failure(directory.display(), &error))?;
        let connection = Self {
            directory,
            epoch,
            turn: Mutex::new(()),
        };
        connection.mark_online()?;
        Ok(connection)
    }

    pub fn epoch(&self) -> Epoch {
        self.epoch
    }

    pub fn operations(&self) -> PathBuf {
        self.directory.join(crate::helper::operations::DIRECTORY)
    }

    /// Waits for the right to act, and refuses it once a newer helper has taken over.
    pub fn turn(&self) -> Result<Turn<'_>, RemoteError> {
        let turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        let lock = wait_for(&self.directory.join(LOCK), TURN_PATIENCE)?;
        if recorded_epoch(&self.directory)? != self.epoch {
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

    /// Notes that Ora is there. The time limits of unused connections count from here.
    pub fn mark_online(&self) -> Result<(), RemoteError> {
        let path = self.directory.join(LAST_ONLINE);
        Moment::now()
            .and_then(|now| replace_json(&path, &now, Persist::Eventually))
            .map_err(|error| io_failure(path.display(), &error))
    }
}

/// The epoch on disk; zero in a new directory.
fn recorded_epoch(directory: &Path) -> Result<Epoch, RemoteError> {
    let path = directory.join(EPOCH);
    read_json(&path)
        .map(Option::unwrap_or_default)
        .map_err(|error| io_failure(path.display(), &error))
}
