//! Ora's directory below the account's home.

use ora_remote_protocol::{ErrorCode, PRIVATE_DIRECTORY, RemoteError};
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Creates the directory if needed and keeps other accounts out of it: it holds command output
/// and copies of the user's files.
pub fn prepare(home: &Path) -> Result<PathBuf, RemoteError> {
    let directory = home.join(PRIVATE_DIRECTORY);
    create(&directory)
        .and_then(|()| {
            let permissions = fs::metadata(&directory)?.permissions();
            if permissions.mode() & 0o077 != 0 {
                fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
            }
            Ok(())
        })
        .map_err(|error| {
            RemoteError::new(
                ErrorCode::PrivateDirectoryUnusable,
                format!("{}: {error}", directory.display()),
            )
        })?;
    Ok(directory)
}

/// Creates a directory and its parents so that only this account can enter them.
pub fn create(directory: &Path) -> std::io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)
}
