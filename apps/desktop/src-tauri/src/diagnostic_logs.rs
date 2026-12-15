use ora_utils::fs::PathWriteLocks;
use serde::Deserialize;
use std::fs;
use std::path::PathBuf;
use tauri::State;

use crate::state::DesktopState;

/// Carries one installed plugin id and the destination its active log should be copied to.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadPluginLogRequest {
    plugin_id: String,
    destination: PathBuf,
}

/// Copies one plugin's host-owned active log to a user-selected destination.
///
/// The log stays private to the host: the frontend names only the plugin, and the file is
/// copied rather than opened in place so the export cannot become a path into the data root.
#[tauri::command]
pub async fn download_plugin_log(
    state: State<'_, DesktopState>,
    request: DownloadPluginLogRequest,
) -> Result<(), String> {
    let source = state
        .backend
        .plugins()
        .log_file_path(&request.plugin_id)
        .map_err(|error| format!("failed to resolve the plugin log: {error}"))?;
    copy_plugin_log(&state.export_write_locks, source, request.destination).await
}

/// Copies `source` to `destination` while rejecting overlapping writes to the same destination.
pub(crate) async fn copy_plugin_log(
    write_locks: &PathWriteLocks,
    source: PathBuf,
    destination: PathBuf,
) -> Result<(), String> {
    let write_locks = write_locks.clone();
    tauri::async_runtime::spawn_blocking(move || {
        write_locks
            .with_lock(&destination, || fs::copy(&source, &destination).map(|_| ()))
            .map_err(|error| format!("plugin log download failed: {error}"))?
            .map_err(|error| format!("plugin log download failed: {error}"))
    })
    .await
    .map_err(|error| format!("plugin log download task failed: {error}"))?
}

#[cfg(test)]
mod tests {
    use super::copy_plugin_log;
    use ora_utils::fs::PathWriteLocks;
    use pretty_assertions::assert_eq;
    use tempfile::TempDir;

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

        assert!(conflict.is_err());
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
        assert!(failure.is_err());

        assert_eq!(
            copy_plugin_log(&locks, valid_source, destination.clone()).await,
            Ok(())
        );
        assert_eq!(
            std::fs::read_to_string(&destination).expect("read destination"),
            "recovered-log"
        );
    }
}
