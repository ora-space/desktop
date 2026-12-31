//! Reclaims session-history artifacts left behind by an interrupted branch creation.

use crate::error::HistoryError;
use crate::path::{
    HISTORY_SUFFIX, PENDING_HISTORY_SUFFIX, SHARD_WIDTH, TEMP_HISTORY_SUFFIX, history_path,
    is_valid_identifier_component, pending_history_path, temp_history_path,
};
use crate::writer::remove_file_if_present;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Counts the interrupted snapshot artifacts removed during startup reconciliation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistoryCleanupReport {
    /// Uncommitted `.jsonl` snapshots paired with a pending marker whose session had no visible row.
    pub removed_snapshots: usize,
    /// Staging `.jsonl.tmp` files left by an interrupted atomic write.
    pub removed_temp_files: usize,
    /// `.jsonl.pending` markers left by an interrupted or already-committed branch creation.
    pub removed_pending_markers: usize,
}

/// Removes branch-creation artifacts that were never committed to a session row.
///
/// Branch creation creates a `<session-id>.jsonl.pending` marker before it stages the snapshot as
/// `.jsonl.tmp`, renames it into place, and commits the child session row; the marker is cleared
/// once the row exists. Startup removes leftover `.jsonl.tmp` staging files unconditionally, and
/// removes a `.jsonl` snapshot only when its pending marker is still present and its session id is
/// absent from `committed_session_ids`. A `.jsonl` without a pending marker is never deleted, so a
/// missing or restored older database cannot destroy committed histories.
///
/// Only paths matching the exact derived [`history_path`] layout are considered. Other
/// directories under the sessions root (such as workflow baselines or handoff files) and
/// unrelated files are untouched. A missing root is treated as already clean. A failed removal is
/// recorded and the scan continues with the remaining files; the first failure is returned after
/// the scan.
pub fn remove_uncommitted_history_files(
    root: &Path,
    committed_session_ids: &BTreeSet<String>,
) -> Result<HistoryCleanupReport, HistoryError> {
    let mut report = HistoryCleanupReport::default();
    let mut first_error = None;
    let top = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(report),
        Err(source) => {
            return Err(HistoryError::Read {
                path: root.to_path_buf(),
                source,
            });
        }
    };
    for first in top.flatten() {
        let Ok(file_type) = first.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let first_name = first.file_name();
        let Some(first_name) = first_name.to_str() else {
            continue;
        };
        if !is_shard_component(first_name) {
            continue;
        }
        let first_directory = first.path();
        scan_shard_directory(
            root,
            &first_directory,
            committed_session_ids,
            &mut report,
            &mut first_error,
        );
        let Ok(entries) = fs::read_dir(&first_directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_dir() {
                continue;
            }
            let second_name = entry.file_name();
            let Some(second_name) = second_name.to_str() else {
                continue;
            };
            if !is_shard_component(second_name) {
                continue;
            }
            scan_shard_directory(
                root,
                &entry.path(),
                committed_session_ids,
                &mut report,
                &mut first_error,
            );
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    Ok(report)
}

/// Checks whether a directory name can be one of the two leading identifier shards.
fn is_shard_component(name: &str) -> bool {
    name.len() <= SHARD_WIDTH && is_valid_identifier_component(name)
}

/// Classifies the regular files directly inside one shard directory and reclaims only pending
/// branch snapshots and staging files.
fn scan_shard_directory(
    root: &Path,
    directory: &Path,
    committed_session_ids: &BTreeSet<String>,
    report: &mut HistoryCleanupReport,
    first_error: &mut Option<HistoryError>,
) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut markers: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut snapshots: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut temps: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if let Some(identifier) = file_name.strip_suffix(PENDING_HISTORY_SUFFIX) {
            let Ok(expected) = pending_history_path(root, identifier) else {
                continue;
            };
            if expected == path {
                markers.insert(identifier.to_string(), path);
            }
        } else if let Some(identifier) = file_name.strip_suffix(TEMP_HISTORY_SUFFIX) {
            let Ok(expected) = temp_history_path(root, identifier) else {
                continue;
            };
            if expected == path {
                temps.push(path);
            }
        } else if let Some(identifier) = file_name.strip_suffix(HISTORY_SUFFIX) {
            let Ok(expected) = history_path(root, identifier) else {
                continue;
            };
            if expected == path {
                snapshots.insert(identifier.to_string(), path);
            }
        }
    }
    for temp in temps {
        match remove_file_if_present(&temp) {
            Ok(true) => report.removed_temp_files += 1,
            Ok(false) => {}
            Err(error) => record_failure(first_error, error),
        }
    }
    for (identifier, marker) in markers {
        if committed_session_ids.contains(&identifier) {
            // The row is already visible, so only the stale marker is left behind.
            match remove_file_if_present(&marker) {
                Ok(true) => report.removed_pending_markers += 1,
                Ok(false) => {}
                Err(error) => record_failure(first_error, error),
            }
            continue;
        }
        if let Some(snapshot) = snapshots.get(&identifier) {
            match remove_file_if_present(snapshot) {
                Ok(true) => report.removed_snapshots += 1,
                Ok(false) => {}
                Err(error) => {
                    // Keep the marker so the next startup retries reclaiming this snapshot.
                    record_failure(first_error, error);
                    continue;
                }
            }
        }
        match remove_file_if_present(&marker) {
            Ok(true) => report.removed_pending_markers += 1,
            Ok(false) => {}
            Err(error) => record_failure(first_error, error),
        }
    }
}

/// Records the first removal failure while allowing the remaining scan to continue.
fn record_failure(first_error: &mut Option<HistoryError>, error: HistoryError) {
    if first_error.is_none() {
        *first_error = Some(error);
    }
}
