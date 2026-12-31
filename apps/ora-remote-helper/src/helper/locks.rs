//! Waiting for a lock file that another helper may hold.

use ora_remote_protocol::{ErrorCode, RemoteError};
use ora_utils::fs::{ExclusiveFileLock, ExclusiveLockError};
use std::fs::{File, TryLockError};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// Pause between two attempts. Blocking in the kernel instead was measured to notice a release
/// on a network file system only after many seconds.
const RETRY_INTERVAL: Duration = Duration::from_millis(20);

/// Takes a lock, trying again while another process holds it.
pub fn wait_for(path: &Path, patience: Duration) -> Result<ExclusiveFileLock, RemoteError> {
    let deadline = Instant::now() + patience;
    loop {
        match ExclusiveFileLock::try_acquire(path) {
            Ok(lock) => return Ok(lock),
            Err(ExclusiveLockError::Busy { .. }) if Instant::now() < deadline => {
                std::thread::sleep(RETRY_INTERVAL);
            }
            Err(error @ ExclusiveLockError::Busy { .. }) => {
                return Err(RemoteError::new(ErrorCode::LockBusy, error.to_string()));
            }
            Err(error @ ExclusiveLockError::Io { .. }) => {
                return Err(RemoteError::new(ErrorCode::LockFailed, error.to_string()));
            }
        }
    }
}

/// Whether another process holds the lock at `path`. Looking does not disturb: it neither
/// creates the file nor keeps anybody from looking at the same time.
pub fn is_held(path: &Path) -> Result<bool, RemoteError> {
    let failed = |error: io::Error| {
        RemoteError::new(
            ErrorCode::LockFailed,
            format!("{}: {error}", path.display()),
        )
    };
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(failed(error)),
    };
    match file.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(error)) => Err(failed(error)),
    }
}
