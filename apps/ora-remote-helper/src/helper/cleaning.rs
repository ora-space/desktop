//! Removing what no connection of the account needs any more.

mod versions;

pub use versions::{Leaving, remove_unused_versions};

use crate::helper::clock::Moment;
use crate::helper::connection::{
    CONNECTIONS, LAST_ONLINE, LOCK, ONLINE_LOCK, OPERATIONS, REMOVED_PREFIX, set_aside,
};
use crate::helper::durable::read_json;
use crate::helper::error::io_failure;
use crate::helper::fault;
use crate::helper::limits::Limits;
use crate::helper::locks::{is_held, wait_for};
use crate::helper::operations::has_running;
use ora_remote_protocol::{ErrorCode, RemoteError};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Directories of all connections of the account.
fn connections(private_directory: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for computer in entries(&private_directory.join(CONNECTIONS))? {
        if !is_removed(&computer) {
            found.extend(entries(&computer)?);
        }
    }
    Ok(found)
}

/// Paths in a directory; none when it does not exist.
fn entries(directory: &Path) -> io::Result<Vec<PathBuf>> {
    match fs::read_dir(directory) {
        Ok(entries) => entries.map(|entry| Ok(entry?.path())).collect(),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

fn is_removed(directory: &Path) -> bool {
    let name = directory.file_name().unwrap_or_default().to_string_lossy();
    name.starts_with(REMOVED_PREFIX)
}

/// Whether a command of any connection may still run. What cannot be read counts.
pub fn has_running_commands(private_directory: &Path) -> bool {
    connections(private_directory).map_or(true, |connections| {
        connections
            .iter()
            .any(|connection| has_running(&connection.join(OPERATIONS)))
    })
}

/// Removes connections other than `own` that nobody used for a long time.
pub fn remove_unused_connections(private_directory: &Path, own: &Path) -> Result<(), RemoteError> {
    let clients = private_directory.join(CONNECTIONS);
    let failed = |error: io::Error| io_failure(clients.display(), &error);
    for connection in connections(private_directory).map_err(failed)? {
        if connection != own {
            // One that cannot be judged stays, and does not keep others from being removed.
            let _ = remove_if_unused(&connection);
        }
    }
    for directory in entries(&clients).map_err(failed)? {
        let _ = if is_removed(&directory) {
            // An earlier removal was interrupted.
            fs::remove_dir_all(&directory)
        } else {
            // This only works for a computer without connections.
            fs::remove_dir(&directory)
        };
    }
    Ok(())
}

fn remove_if_unused(connection: &Path) -> Result<(), RemoteError> {
    if !is_unused(connection)? {
        return Ok(());
    }
    fault::point("connection-unused");
    let failed = |error: io::Error| io_failure(connection.display(), &error);
    // A login that has the lock is about to use the connection.
    let lock = match wait_for(&connection.join(LOCK), Duration::ZERO) {
        Err(error) if error.code == ErrorCode::LockBusy => return Ok(()),
        lock => lock?,
    };
    // It may have been used, or removed, before the lock was taken.
    if !lock.is_in_place().map_err(failed)? || !is_unused(connection)? {
        return Ok(());
    }
    let removed = set_aside(connection).map_err(failed)?;
    drop(lock);
    fault::point("connection-set-aside");
    fs::remove_dir_all(removed).map_err(failed)
}

/// Whether nobody logged in for the allowed time and nothing of the connection runs.
fn is_unused(connection: &Path) -> Result<bool, RemoteError> {
    let failed = |error: io::Error| io_failure(connection.display(), &error);
    let last_online: Option<Moment> = read_json(&connection.join(LAST_ONLINE)).unwrap_or_default();
    let age = match last_online {
        Some(last_online) => last_online.age(),
        // The first login was interrupted before it could be used.
        None => fs::metadata(connection)
            .and_then(|metadata| metadata.modified())
            .map(|modified| modified.elapsed().unwrap_or_default()),
    };
    Ok(age.map_err(failed)? >= Limits::get().unused_connection()
        && !is_held(&connection.join(ONLINE_LOCK))?
        && !has_running(&connection.join(OPERATIONS)))
}
