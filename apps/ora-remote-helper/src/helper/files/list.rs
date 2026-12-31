//! Looking up paths and listing directories.

use crate::helper::error::{invalid, io_failure};
use crate::helper::fault;
use crate::helper::files::{Opened, open};
use ora_remote_protocol::{
    DirectoryEntry, DirectoryListing, EntryFilter, EntryKind, FileMetadata, FileStatus, LinkTarget,
    ListDirectory, NodeKind, RemoteError, StatPaths, StatReply,
};
use rustix::fs::{Access, access};
use std::fs::{self, DirEntry};
use std::path::Path;

/// Paths one request may look up.
const MAX_PATHS: usize = 1000;
/// Entries one listing returns at most; what it leaves out is counted.
const MAX_ENTRIES: usize = 10_000;

/// Looks up each path on its own.
pub fn stat(request: &StatPaths) -> Result<StatReply, RemoteError> {
    if request.paths.len() > MAX_PATHS {
        return Err(invalid(format!("at most {MAX_PATHS} paths at once")));
    }
    let status = |path| {
        let opened = open(path, request.within.as_ref())?;
        Ok(FileMetadata {
            real_path: opened.remote_path()?,
            kind: match () {
                () if opened.metadata.is_file() => NodeKind::File,
                () if opened.metadata.is_dir() => NodeKind::Directory,
                () => NodeKind::Other,
            },
            size: opened.metadata.len(),
            modified_at_ms: opened.modified_at_ms(),
        })
    };
    let statuses = request
        .paths
        .iter()
        .map(|path| status(path).map_or_else(FileStatus::Failed, FileStatus::Found))
        .collect();
    fault::point("paths-looked-up");
    Ok(StatReply { statuses })
}

/// Lists one directory. Entries that vanish meanwhile are not reported.
pub fn list(request: &ListDirectory) -> Result<DirectoryListing, RemoteError> {
    let opened = open(&request.path, request.within.as_ref())?;
    let within = request
        .within
        .as_ref()
        .map(|within| fs::canonicalize(within.as_str()).map_err(|error| io_failure(within, &error)))
        .transpose()?;
    let mut unreadable_names = 0;
    let mut found = Vec::new();
    for entry in fs::read_dir(opened.directory()?).map_err(|error| opened.failure(&error))? {
        let entry = entry.map_err(|error| opened.failure(&error))?;
        match entry.file_name().into_string() {
            Ok(name) if name.starts_with(&request.name_prefix) => found.push((name, entry)),
            Ok(_) => {}
            Err(_) => unreadable_names += 1,
        }
    }
    found.sort_by(|(left, _), (right, _)| left.cmp(right));

    let limit = (request.limit as usize).min(MAX_ENTRIES);
    let mut entries = Vec::new();
    let mut beyond_limit = 0;
    for (name, entry) in found {
        let Some((kind, is_directory)) = describe(&opened, &entry, within.as_deref()) else {
            continue;
        };
        if request.filter == EntryFilter::Directories && !is_directory {
            continue;
        }
        if entries.len() < limit {
            entries.push(DirectoryEntry { name, kind });
        } else {
            beyond_limit += 1;
        }
    }
    Ok(DirectoryListing {
        real_path: opened.remote_path()?,
        entries,
        beyond_limit,
        unreadable_names,
    })
}

/// Says what an entry is, and whether it is or leads to a directory. `None` when it is gone.
fn describe(
    directory: &Opened,
    entry: &DirEntry,
    within: Option<&Path>,
) -> Option<(EntryKind, bool)> {
    let file_type = entry.file_type().ok()?;
    if file_type.is_symlink() {
        // The real location matters here, so the entry is named by its real directory.
        let path = directory.real_path.join(entry.file_name());
        let target = fs::canonicalize(&path)
            .and_then(|real| fs::metadata(&real).map(|metadata| (real, metadata)));
        let Ok((real, metadata)) = target else {
            return Some((EntryKind::Link(LinkTarget::Broken), false));
        };
        let target = match () {
            () if within.is_some_and(|within| !real.starts_with(within)) => LinkTarget::Outside,
            () if metadata.is_file() => LinkTarget::File,
            () if metadata.is_dir() => LinkTarget::Directory,
            () => LinkTarget::Other,
        };
        return Some((EntryKind::Link(target), metadata.is_dir()));
    }
    if file_type.is_dir() {
        let accessible = access(entry.path(), Access::READ_OK | Access::EXEC_OK).is_ok();
        return Some((EntryKind::Directory { accessible }, true));
    }
    if file_type.is_file() {
        let size = entry.metadata().ok()?.len();
        return Some((EntryKind::File { size }, false));
    }
    Some((EntryKind::Other, false))
}
