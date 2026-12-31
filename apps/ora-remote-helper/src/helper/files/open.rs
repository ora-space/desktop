//! Opening what a path leads to without acting on it before its kind and place are known.

use crate::helper::error::{io_failure, remote_path};
use ora_remote_protocol::{ErrorCode, RemoteError, RemotePath};
use rustix::fs::{Mode, OFlags};
use std::fs::{self, File, Metadata};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// An existing object, pinned: later changes to the path do not affect it.
pub struct Opened {
    /// Names the object without being readable itself, so that opening has no side effect on
    /// devices and pipes and works without read permission.
    pin: File,
    pub real_path: PathBuf,
    pub metadata: Metadata,
}

/// Resolves a path, following symbolic links, and refuses a place outside `within`.
pub fn open(path: &RemotePath, within: Option<&RemotePath>) -> Result<Opened, RemoteError> {
    let failed = |error: std::io::Error| io_failure(path, &error);
    let pin = rustix::fs::open(path.as_str(), OFlags::PATH | OFlags::CLOEXEC, Mode::empty())
        .map(File::from)
        .map_err(|error| failed(error.into()))?;
    let metadata = pin.metadata().map_err(failed)?;
    let real_path = fs::read_link(descriptor_path(&pin)).map_err(failed)?;
    if metadata.nlink() == 0 {
        // The kernel appends " (deleted)" to the name of such an object.
        return Err(RemoteError::new(
            ErrorCode::NotFound,
            format!("{path}: removed while it was opened"),
        ));
    }
    if let Some(within) = within {
        let boundary =
            fs::canonicalize(within.as_str()).map_err(|error| io_failure(within, &error))?;
        if !real_path.starts_with(&boundary) {
            return Err(RemoteError::new(
                ErrorCode::OutsideDirectory,
                format!("{path} leads to {}, outside {within}", real_path.display()),
            ));
        }
    }
    Ok(Opened {
        pin,
        real_path,
        metadata,
    })
}

impl Opened {
    /// Opens the pinned object for reading if it is a regular file.
    pub fn read_file(&self) -> Result<File, RemoteError> {
        if self.metadata.is_dir() {
            return Err(self.refuse(ErrorCode::NotAFile, "is a directory"));
        }
        if !self.metadata.is_file() {
            return Err(self.refuse(ErrorCode::NotAFile, "is not a regular file"));
        }
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(OFlags::NONBLOCK.bits() as i32)
            .open(descriptor_path(&self.pin))
            .map_err(|error| self.failure(&error))
    }

    /// Path that lists the pinned directory even if it is moved meanwhile.
    pub fn directory(&self) -> Result<PathBuf, RemoteError> {
        if self.metadata.is_dir() {
            Ok(descriptor_path(&self.pin))
        } else {
            Err(self.refuse(ErrorCode::NotADirectory, "is not a directory"))
        }
    }

    pub fn remote_path(&self) -> Result<RemotePath, RemoteError> {
        remote_path(&self.real_path)
    }

    pub fn modified_at_ms(&self) -> u64 {
        self.metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |elapsed| elapsed.as_millis() as u64)
    }

    /// Explains a refusal by naming the object.
    pub fn refuse(&self, code: ErrorCode, reason: impl std::fmt::Display) -> RemoteError {
        RemoteError::new(code, format!("{} {reason}", self.real_path.display()))
    }

    pub fn failure(&self, error: &std::io::Error) -> RemoteError {
        io_failure(self.real_path.display(), error)
    }
}

/// The name under which the kernel offers an open descriptor for opening again.
fn descriptor_path(file: &File) -> PathBuf {
    Path::new("/proc/self/fd").join(file.as_raw_fd().to_string())
}
