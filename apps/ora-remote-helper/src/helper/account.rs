//! The account and system the helper runs in.

use crate::helper::error::remote_path;
use ora_remote_protocol::{ErrorCode, LogoutCleanup, RemoteError, ServerInfo};
use std::path::{Path, PathBuf};

/// Home directory of the account, where `~` led when Ora uploaded this program.
pub fn home() -> Result<PathBuf, RemoteError> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .ok_or_else(|| {
            RemoteError::new(
                ErrorCode::PrivateDirectoryUnusable,
                "the account has no home directory",
            )
        })
}

/// Collects what Ora shows about the server.
pub fn describe(home: &Path, private_directory: &Path) -> Result<ServerInfo, RemoteError> {
    let system = rustix::system::uname();
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| rustix::process::getuid().as_raw().to_string());
    let shell = std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|shell| shell.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/bin/sh"));
    Ok(ServerInfo {
        architecture: system.machine().to_string_lossy().into_owned(),
        kernel: system.release().to_string_lossy().into_owned(),
        user,
        home: remote_path(home)?,
        private_directory: remote_path(private_directory)?,
        shell: remote_path(&shell)?,
        logout_cleanup: LogoutCleanup::Unknown,
    })
}
