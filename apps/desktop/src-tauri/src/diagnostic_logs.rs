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
    tauri::async_runtime::spawn_blocking(move || fs::copy(source, &request.destination))
        .await
        .map_err(|error| format!("plugin log download task failed: {error}"))?
        .map(|_| ())
        .map_err(|error| format!("plugin log download failed: {error}"))
}
