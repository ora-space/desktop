//! Removing helper versions that nothing uses.

use crate::helper::cleaning::{connections, entries};
use crate::helper::connection::{HOLDER, Holder};
use crate::helper::durable::read_json;
use crate::helper::limits::Limits;
use ora_remote_protocol::HELPER_VERSIONS_DIRECTORY;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Whether the running helper still counts as a user of its own version.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Leaving {
    Nobody,
    /// Its connection was just removed.
    This,
}

/// Removes every version that no connection used last and no process runs. A new version is
/// spared for a while, because it is uploaded before it is used.
///
/// Ora may choose a version at the very moment it is removed. It then fails to start and is
/// uploaded again with the next attempt.
pub fn remove_unused_versions(private_directory: &Path, leaving: Leaving) -> io::Result<()> {
    let own = std::env::current_exe()?;
    let mut used = running_programs(leaving)?;
    for connection in connections(private_directory)? {
        // An unreadable file ends the search: its version would look unused.
        let holder: Option<Holder> = read_json(&connection.join(HOLDER))?;
        used.extend(holder.map(|holder| holder.program));
    }
    // Programs are known by their real paths, and the home directory may be a link.
    let versions = fs::canonicalize(private_directory)?.join(HELPER_VERSIONS_DIRECTORY);
    for version in entries(&versions)? {
        let age = fs::metadata(&version)?.modified()?.elapsed();
        let is_new = age.unwrap_or_default() < Limits::get().unused_upload();
        let is_left = leaving == Leaving::This && own.starts_with(&version);
        if used.iter().any(|program| program.starts_with(&version)) || (is_new && !is_left) {
            continue;
        }
        fs::remove_dir_all(&version)?;
    }
    Ok(())
}

/// Programs of all processes this account may look at, which includes all of its own.
fn running_programs(leaving: Leaving) -> io::Result<Vec<PathBuf>> {
    let own = std::process::id();
    let names = fs::read_dir("/proc")?
        .flatten()
        .map(|entry| entry.file_name());
    Ok(names
        // Not only processes have a directory there; `self` is another name of this one.
        .filter_map(|name| name.to_str()?.parse::<u32>().ok())
        .filter(|process| leaving == Leaving::Nobody || *process != own)
        .filter_map(|process| fs::read_link(format!("/proc/{process}/exe")).ok())
        .collect())
}
