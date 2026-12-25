//! Turning failures of the server into the codes Ora acts on.

use ora_remote_protocol::{ErrorCode, RemoteError, RemotePath};
use std::fmt::Display;
use std::io::{self, ErrorKind};
use std::path::Path;

/// Describes a failed file system call on `path`.
pub fn io_failure(path: impl Display, error: &io::Error) -> RemoteError {
    let code = match error.kind() {
        ErrorKind::NotFound => ErrorCode::NotFound,
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => ErrorCode::PermissionDenied,
        ErrorKind::AlreadyExists => ErrorCode::AlreadyExists,
        ErrorKind::IsADirectory => ErrorCode::NotAFile,
        ErrorKind::NotADirectory => ErrorCode::NotADirectory,
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => ErrorCode::InsufficientSpace,
        _ => ErrorCode::Io,
    };
    RemoteError::new(code, format!("{path}: {error}"))
}

/// Reports a request whose values are outside what the protocol allows.
pub fn invalid(message: impl Into<String>) -> RemoteError {
    RemoteError::new(ErrorCode::InvalidRequest, message)
}

/// Names a path found on the server. The protocol carries paths as text, so one that is not
/// UTF-8 cannot be used.
pub fn remote_path(path: &Path) -> Result<RemotePath, RemoteError> {
    path.to_str()
        .and_then(|text| RemotePath::new(text).ok())
        .ok_or_else(|| {
            invalid(format!(
                "{}: the path is too long or not UTF-8",
                path.display()
            ))
        })
}
