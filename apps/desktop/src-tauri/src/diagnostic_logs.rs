use ora_utils::fs::PathWriteLocks;
use serde::Deserialize;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use tauri::State;

use crate::state::DesktopState;

/// Carries one installed plugin id and the destination its active log should be copied to.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadPluginLogRequest {
    plugin_id: String,
    destination: PathBuf,
}

/// Stable outcomes for the save UI. Never send host paths or raw OS messages to the webview.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PluginLogError {
    NoLogs,
    ReadFailed,
    DestinationBusy,
    SaveFailed,
}

/// Copies one plugin's host-owned active log to a user-selected destination.
///
/// The log stays private to the host: the frontend names only the plugin, and the file is
/// copied rather than opened in place so the export cannot become a path into the data root.
#[tauri::command]
pub async fn download_plugin_log(
    state: State<'_, DesktopState>,
    request: DownloadPluginLogRequest,
) -> Result<(), PluginLogError> {
    let source = state
        .backend
        .plugins()
        .log_file_path(&request.plugin_id)
        .map_err(|_| PluginLogError::ReadFailed)?;
    copy_plugin_log(&state.export_write_locks, source, request.destination).await
}

/// Copies `source` to `destination` while rejecting overlapping writes to the same destination.
pub(crate) async fn copy_plugin_log(
    write_locks: &PathWriteLocks,
    source: PathBuf,
    destination: PathBuf,
) -> Result<(), PluginLogError> {
    copy_plugin_log_with(write_locks, source, destination, save_snapshot).await
}

/// Pin one generation and limit the copy to its initial size, even while the plugin appends.
/// Publish only a complete snapshot so a failed export cannot truncate an existing download.
fn save_snapshot(source: &Path, destination: &Path) -> Result<(), PluginLogError> {
    use PluginLogError::{NoLogs, ReadFailed, SaveFailed};

    let input = ora_utils::fs::refuse_final_link(fs::OpenOptions::new().read(true))
        .open(source)
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => NoLogs,
            _ => ReadFailed,
        })?;
    let metadata = input.metadata().map_err(|_| ReadFailed)?;
    if !metadata.is_file() {
        return Err(ReadFailed);
    }
    let size = metadata.len();
    if size == 0 {
        return Err(NoLogs);
    }
    if destination.exists()
        && source.canonicalize().map_err(|_| ReadFailed)?
            == destination.canonicalize().map_err(|_| SaveFailed)?
    {
        return Err(SaveFailed);
    }
    let parent = destination.parent().ok_or(SaveFailed)?;
    let mut output = tempfile::NamedTempFile::new_in(parent).map_err(|_| SaveFailed)?;
    copy_records(input, size, output.as_file_mut())?;
    output.persist(destination).map_err(|_| SaveFailed)?;
    Ok(())
}

/// Copy exactly the observed bytes and distinguish a truncated source from a failed write.
fn copy_records(
    mut input: impl Read,
    mut remaining: u64,
    mut output: impl Write,
) -> Result<(), PluginLogError> {
    let mut buffer = vec![0; 64 * 1024];
    while remaining > 0 {
        let count = remaining.min(buffer.len() as u64) as usize;
        let chunk = &mut buffer[..count];
        input
            .read_exact(chunk)
            .map_err(|_| PluginLogError::ReadFailed)?;
        output
            .write_all(chunk)
            .map_err(|_| PluginLogError::SaveFailed)?;
        remaining -= count as u64;
    }
    Ok(())
}

/// Runs the log copy under the destination lock on the blocking pool.
async fn copy_plugin_log_with(
    write_locks: &PathWriteLocks,
    source: PathBuf,
    destination: PathBuf,
    copy: impl FnOnce(&Path, &Path) -> Result<(), PluginLogError> + Send + 'static,
) -> Result<(), PluginLogError> {
    let write_locks = write_locks.clone();
    tauri::async_runtime::spawn_blocking(move || {
        write_locks
            .with_lock(&destination, || copy(&source, &destination))
            .map_err(|error| match error {
                ora_utils::fs::PathWriteLockError::Busy { .. } => PluginLogError::DestinationBusy,
                _ => PluginLogError::SaveFailed,
            })?
    })
    .await
    .map_err(|_| PluginLogError::SaveFailed)?
}

#[cfg(test)]
mod tests {
    use super::{PluginLogError, copy_plugin_log, copy_plugin_log_with, save_snapshot};
    use ora_utils::fs::{PathWriteLockError, PathWriteLocks};
    use pretty_assertions::assert_eq;
    use tempfile::TempDir;

    /// Appends after opening stay out of the snapshot. Short reads and writes require different fixes.
    #[test]
    fn bounds_snapshot_and_classifies_mid_copy_failures() {
        use super::copy_records;
        let mut bytes = Vec::new();
        copy_records(&b"firstlater"[..], 5, &mut bytes).unwrap();
        assert_eq!(bytes.as_slice(), b"first");
        assert_eq!(
            copy_records(&b"short"[..], 6, std::io::sink()),
            Err(PluginLogError::ReadFailed)
        );
        assert_eq!(
            copy_records(&b"full"[..], 4, &mut [0_u8; 2][..]),
            Err(PluginLogError::SaveFailed)
        );
    }

    /// Competing writers are refused from inside the copy itself.
    #[tokio::test]
    async fn holds_destination_lock_during_plugin_log_copy() {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("source.log");
        let destination = temp.path().join("download.log");
        std::fs::write(&source, b"plugin log").unwrap();
        let locks = PathWriteLocks::new();
        let competing_locks = locks.clone();

        copy_plugin_log_with(&locks, source, destination.clone(), move |source, path| {
            assert!(matches!(
                competing_locks.try_acquire(path),
                Err(PathWriteLockError::Busy { .. })
            ));
            save_snapshot(source, path)
        })
        .await
        .unwrap();

        assert_eq!(
            std::fs::read(&destination).unwrap().as_slice(),
            b"plugin log"
        );
        assert!(locks.try_acquire(&destination).is_ok());
    }

    /// Refuses a plugin log download while another writer holds the same destination, allows a
    /// concurrent download to a different path, and succeeds once the lock is released.
    #[tokio::test]
    async fn rejects_overlapping_destination_writes_and_allows_distinct_destinations() {
        let temp = TempDir::new().expect("temp dir");
        let source_a = temp.path().join("plugin-a.log");
        let source_b = temp.path().join("plugin-b.log");
        let shared_destination = temp.path().join("exported.log");
        let other_destination = temp.path().join("exported-other.log");
        std::fs::write(&source_a, "plugin-a-content").expect("write source a");
        std::fs::write(&source_b, "plugin-b-content").expect("write source b");
        std::fs::write(&shared_destination, "in-flight-content").expect("seed destination");

        let locks = PathWriteLocks::new();
        let active_guard = locks
            .try_acquire(&shared_destination)
            .expect("hold destination lock");

        let (conflict, parallel_other) = tokio::join!(
            copy_plugin_log(&locks, source_a.clone(), shared_destination.clone()),
            copy_plugin_log(&locks, source_b.clone(), other_destination.clone()),
        );

        assert_eq!(conflict, Err(PluginLogError::DestinationBusy));
        assert_eq!(parallel_other, Ok(()));
        assert_eq!(
            std::fs::read_to_string(&shared_destination).expect("read shared destination"),
            "in-flight-content"
        );
        assert_eq!(
            std::fs::read_to_string(&other_destination).expect("read other destination"),
            "plugin-b-content"
        );

        drop(active_guard);

        assert_eq!(
            copy_plugin_log(&locks, source_a, shared_destination.clone()).await,
            Ok(())
        );
        assert_eq!(
            std::fs::read_to_string(&shared_destination).expect("read overwritten destination"),
            "plugin-a-content"
        );
    }

    /// Releases the destination lock when copying fails so a retry to the same path can succeed.
    #[tokio::test]
    async fn releases_destination_lock_after_copy_failure() {
        let temp = TempDir::new().expect("temp dir");
        let missing_source = temp.path().join("missing.log");
        let valid_source = temp.path().join("valid.log");
        let destination = temp.path().join("retry.log");
        std::fs::write(&valid_source, "recovered-log").expect("write valid source");

        let locks = PathWriteLocks::new();
        let failure = copy_plugin_log(&locks, missing_source, destination.clone()).await;
        assert_eq!(failure, Err(PluginLogError::NoLogs));

        assert_eq!(
            copy_plugin_log(&locks, valid_source, destination.clone()).await,
            Ok(())
        );
        assert_eq!(
            std::fs::read_to_string(&destination).expect("read destination"),
            "recovered-log"
        );
    }

    /// Missing and empty logs leave an earlier export intact. A later first record is downloadable.
    #[tokio::test]
    async fn waits_for_actual_records_without_overwriting_the_destination() {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("plugin.log");
        let destination = temp.path().join("日志.log");
        let locks = PathWriteLocks::new();
        std::fs::write(&destination, "previous").unwrap();
        for contents in [None, Some("")] {
            if let Some(contents) = contents {
                std::fs::write(&source, contents).unwrap();
            }
            assert_eq!(
                copy_plugin_log(&locks, source.clone(), destination.clone()).await,
                Err(PluginLogError::NoLogs)
            );
            assert_eq!(std::fs::read_to_string(&destination).unwrap(), "previous");
        }
        let bytes = vec![0xff; 1024 * 1024 + 1];
        std::fs::write(&source, &bytes).unwrap();
        let _writer = std::fs::OpenOptions::new()
            .append(true)
            .open(&source)
            .unwrap();
        copy_plugin_log(&locks, source, destination.clone())
            .await
            .unwrap();
        assert_eq!(std::fs::read(destination).unwrap(), bytes);
    }

    /// A missing destination directory is a save failure, while an invalid source is a read failure.
    #[tokio::test]
    async fn separates_invalid_paths_and_preserves_the_active_log() {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("plugin.log");
        let directory = temp.path().join("directory");
        let locks = PathWriteLocks::new();
        std::fs::write(&source, "active").unwrap();
        for destination in [source.clone(), directory.join("saved.log")] {
            assert_eq!(
                copy_plugin_log(&locks, source.clone(), destination).await,
                Err(PluginLogError::SaveFailed)
            );
        }
        std::fs::create_dir(&directory).unwrap();
        assert_eq!(
            copy_plugin_log(&locks, directory.clone(), source.clone()).await,
            Err(PluginLogError::ReadFailed)
        );
        assert_eq!(
            copy_plugin_log(&locks, source.clone(), directory).await,
            Err(PluginLogError::SaveFailed)
        );
        assert_eq!(std::fs::read_to_string(source).unwrap(), "active");
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 2);
    }
}
