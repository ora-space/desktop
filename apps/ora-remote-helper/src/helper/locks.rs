//! Waiting for a lock file that another helper may hold.

use ora_remote_protocol::{ErrorCode, RemoteError};
use ora_utils::fs::{ExclusiveFileLock, ExclusiveLockError};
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
