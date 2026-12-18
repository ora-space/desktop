//! Desktop workflow operations.

use crate::state::DesktopState;
use ora_contracts::*;
use ora_utils::fs::PathWriteLocks;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::State;

backend_command!(
    analyze_workflow,
    AnalyzeWorkflowRequest,
    AnalyzeWorkflowResponse,
    workflows.analyze,
    "Analyzes execution membership without preparing a run or changing its document."
);

/// Carries a user-selected destination and serialized workflow definition for export.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteWorkflowExportRequest {
    path: PathBuf,
    content: String,
}

/// Writes a workflow export after the desktop save dialog has selected its exact destination.
#[tauri::command]
pub async fn write_workflow_export(
    state: State<'_, DesktopState>,
    request: WriteWorkflowExportRequest,
) -> Result<(), String> {
    write_workflow_export_to(&state.export_write_locks, request.path, request.content).await
}

/// Writes serialized workflow JSON to `path` while rejecting overlapping writes to that path.
async fn write_workflow_export_to(
    write_locks: &PathWriteLocks,
    path: PathBuf,
    content: String,
) -> Result<(), String> {
    write_workflow_export_with(write_locks, path, content, |path, content| {
        std::fs::write(path, content)
    })
    .await
}

/// Runs the workflow write under the destination lock on the blocking pool.
async fn write_workflow_export_with(
    write_locks: &PathWriteLocks,
    path: PathBuf,
    content: String,
    write: impl FnOnce(&Path, &str) -> std::io::Result<()> + Send + 'static,
) -> Result<(), String> {
    let write_locks = write_locks.clone();
    tauri::async_runtime::spawn_blocking(move || {
        write_locks
            .with_lock(&path, || write(&path, &content))
            .map_err(|error| format!("workflow export write failed: {error}"))?
            .map_err(|error| format!("workflow export write failed: {error}"))
    })
    .await
    .map_err(|error| format!("workflow export task failed: {error}"))?
}

/// Carries a user-dropped filesystem path for the import picker.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadWorkflowImportRequest {
    path: PathBuf,
}

/// Returns the dropped file's name and UTF-8 contents for the import preview.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadWorkflowImportResponse {
    name: String,
    size: u64,
    content: String,
}

/// Matches the editor's import size gate so a huge drop is rejected before reading.
const MAX_WORKFLOW_IMPORT_BYTES: u64 = 5 * 1024 * 1024;

/// Reads a dropped workflow file after the OS drag-drop event supplied its path.
///
/// WebView2 does not populate HTML5 `dataTransfer.files` for Explorer drops, so the
/// desktop host must load the path from Tauri's native drag-drop event instead.
#[tauri::command]
pub async fn read_workflow_import(
    request: ReadWorkflowImportRequest,
) -> Result<ReadWorkflowImportResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let metadata = std::fs::metadata(&request.path)
            .map_err(|error| format!("workflow import read failed: {error}"))?;
        if !metadata.is_file() {
            return Err("workflow import path is not a file".to_string());
        }
        let size = metadata.len();
        if size > MAX_WORKFLOW_IMPORT_BYTES {
            return Err("workflow import file is too large".to_string());
        }
        let name = request
            .path
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(|| "workflow import file name is not utf-8".to_string())?
            .to_string();
        let content = std::fs::read_to_string(&request.path)
            .map_err(|error| format!("workflow import read failed: {error}"))?;
        Ok(ReadWorkflowImportResponse {
            name,
            size,
            content,
        })
    })
    .await
    .map_err(|error| format!("workflow import task failed: {error}"))?
}

backend_command!(
    create_workflow,
    CreateWorkflowRequest,
    CreateWorkflowResponse,
    workflows.create,
    "Creates one workflow through the shared Backend."
);
backend_command!(
    get_workflow,
    GetWorkflowRequest,
    GetWorkflowResponse,
    workflows.get,
    "Gets one workflow through the shared Backend."
);
backend_command!(
    list_workflows,
    ListWorkflowsRequest,
    ListWorkflowsResponse,
    workflows.list,
    "Lists workflows through the shared Backend."
);
backend_command!(
    update_workflow,
    UpdateWorkflowRequest,
    UpdateWorkflowResponse,
    workflows.update,
    "Updates one workflow through the shared Backend."
);
backend_command!(
    delete_workflow,
    DeleteWorkflowRequest,
    DeleteWorkflowResponse,
    workflows.delete,
    "Deletes one workflow through the shared Backend."
);
backend_command!(
    get_workflow_draft,
    GetDraftRequest,
    GetDraftResponse,
    workflows.get_draft,
    "Gets one workflow's draft snapshot through the shared Backend."
);
backend_command!(
    update_workflow_draft,
    UpdateDraftRequest,
    UpdateDraftResponse,
    workflows.update_draft,
    "Updates one workflow's draft graph through the shared Backend."
);
backend_command!(
    publish_workflow,
    PublishWorkflowRequest,
    PublishWorkflowResponse,
    workflows.publish,
    "Publishes one workflow draft through the shared Backend."
);
backend_command!(
    rollback_workflow,
    RollbackWorkflowRequest,
    RollbackWorkflowResponse,
    workflows.rollback,
    "Rolls back one workflow draft through the shared Backend."
);
backend_command!(
    activate_workflow,
    ActivateWorkflowRequest,
    ActivateWorkflowResponse,
    workflows.activate,
    "Activates one workflow version through the shared Backend."
);
backend_command!(
    list_workflow_versions,
    ListVersionsRequest,
    ListVersionsResponse,
    workflows.list_versions,
    "Lists one workflow's published versions through the shared Backend."
);
backend_command!(
    get_workflow_version,
    GetVersionRequest,
    GetVersionResponse,
    workflows.get_version,
    "Gets one workflow version snapshot through the shared Backend."
);
backend_command!(
    delete_workflow_snapshot,
    DeleteSnapshotRequest,
    DeleteSnapshotResponse,
    workflows.delete_snapshot,
    "Deletes one workflow snapshot through the shared Backend."
);
backend_command!(
    get_workflow_snapshot,
    GetWorkflowSnapshotRequest,
    GetWorkflowSnapshotResponse,
    workflows.get_snapshot,
    "Gets one snapshot by id through the shared Backend."
);
backend_command!(
    rewrite_workflow_skill_references,
    RewriteWorkflowSkillReferencesRequest,
    RewriteWorkflowSkillReferencesResponse,
    workflows.rewrite_skill_references,
    "Atomically rewrites matching workflow skill references in the draft and publishes a new version."
);

#[cfg(test)]
mod tests {
    use super::{write_workflow_export_to, write_workflow_export_with};
    use crate::diagnostic_logs::copy_plugin_log;
    use ora_utils::fs::{PathWriteLockError, PathWriteLocks};
    use pretty_assertions::assert_eq;
    use tempfile::TempDir;

    /// Competing writers are refused from inside the workflow write itself.
    #[tokio::test]
    async fn holds_destination_lock_during_workflow_write() {
        let temp = TempDir::new().unwrap();
        let destination = temp.path().join("workflow.json");
        let locks = PathWriteLocks::new();
        let competing_locks = locks.clone();

        write_workflow_export_with(
            &locks,
            destination.clone(),
            "{}".to_owned(),
            move |path, content| {
                assert!(matches!(
                    competing_locks.try_acquire(path),
                    Err(PathWriteLockError::Busy { .. })
                ));
                std::fs::write(path, content)
            },
        )
        .await
        .unwrap();

        assert_eq!(std::fs::read_to_string(&destination).unwrap(), "{}");
        assert!(locks.try_acquire(&destination).is_ok());
    }

    /// Refuses an overlapping workflow export to a locked destination while allowing concurrent
    /// exports to distinct paths, and succeeds once the lock is released.
    #[tokio::test]
    async fn rejects_overlapping_workflow_export_and_allows_distinct_destinations() {
        let temp = TempDir::new().expect("temp dir");
        let shared_destination = temp.path().join("workflow.json");
        let other_destination = temp.path().join("workflow-other.json");
        std::fs::write(&shared_destination, "{\"existing\":true}").expect("seed destination");

        let locks = PathWriteLocks::new();
        let active_guard = locks
            .try_acquire(&shared_destination)
            .expect("hold destination lock");

        let (conflict, parallel_other) = tokio::join!(
            write_workflow_export_to(
                &locks,
                shared_destination.clone(),
                "{\"second\":true}".to_owned(),
            ),
            write_workflow_export_to(
                &locks,
                other_destination.clone(),
                "{\"other\":true}".to_owned(),
            ),
        );

        assert!(conflict.is_err());
        assert_eq!(parallel_other, Ok(()));
        assert_eq!(
            std::fs::read_to_string(&shared_destination).expect("read shared destination"),
            "{\"existing\":true}"
        );
        assert_eq!(
            std::fs::read_to_string(&other_destination).expect("read other destination"),
            "{\"other\":true}"
        );

        drop(active_guard);

        assert_eq!(
            write_workflow_export_to(
                &locks,
                shared_destination.clone(),
                "{\"updated\":true}".to_owned(),
            )
            .await,
            Ok(())
        );
        assert_eq!(
            std::fs::read_to_string(&shared_destination).expect("read updated destination"),
            "{\"updated\":true}"
        );
    }

    /// Rejects cross-command overlap when a workflow export and a plugin log download target the
    /// same destination through the shared lock table, and releases the lock after write failure.
    #[tokio::test]
    async fn shares_destination_exclusion_across_export_commands_and_releases_on_error() {
        let temp = TempDir::new().expect("temp dir");
        let shared_destination = temp.path().join("shared-target.txt");
        let plugin_log_source = temp.path().join("plugin.log");
        std::fs::write(&plugin_log_source, "log-bytes").expect("write plugin log");

        let locks = PathWriteLocks::new();
        let guard = locks
            .try_acquire(&shared_destination)
            .expect("hold shared destination");
        let (workflow_err, log_err) = tokio::join!(
            write_workflow_export_to(&locks, shared_destination.clone(), "{}".to_owned()),
            copy_plugin_log(&locks, plugin_log_source, shared_destination.clone()),
        );
        assert_eq!((workflow_err.is_err(), log_err.is_err()), (true, true));
        drop(guard);

        // A failed write into a missing directory must not leak the destination lock.
        let missing_dir = temp.path().join("missing-dir");
        let retry_destination = missing_dir.join("workflow.json");
        let failure =
            write_workflow_export_to(&locks, retry_destination.clone(), "{}".to_owned()).await;
        assert!(failure.is_err());

        std::fs::create_dir_all(&missing_dir).expect("create missing dir");
        assert_eq!(
            write_workflow_export_to(&locks, retry_destination.clone(), "{\"ok\":1}".to_owned())
                .await,
            Ok(())
        );
        assert_eq!(
            std::fs::read_to_string(&retry_destination).expect("read retried workflow"),
            "{\"ok\":1}"
        );
    }
}
