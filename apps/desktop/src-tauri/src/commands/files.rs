//! Desktop files operations.

use super::{run_async_backend, run_backend};
use crate::workspace_files::{WorkspaceFileApi, workspace_file_backend_error};
use crate::{error::CommandError, state::DesktopState};
use ora_backend::{BackendError, WorkspaceApi};
use ora_contracts::*;
use std::path::Path;
use tauri::State;

/// Resolves a task-owned checkout before creating the native watcher at the filesystem seam.
pub(super) async fn start_workspace_watch(
    state: State<'_, DesktopState>,
    request: WatchWorkspaceRequest,
    context: super::stream::StreamStart,
) -> Result<(), CommandError> {
    let backend = state.backend.workspaces();
    let files = state.workspace_files.clone();
    context
        .watch(async move {
            tauri::async_runtime::spawn_blocking(move || {
                let root = backend.resolve_task_cwd(&request.task_id)?;
                files.watch(&root).map_err(workspace_file_backend_error)
            })
            .await
            .map_err(|error| {
                BackendError::internal("Desktop workspace watcher setup failed", error)
            })?
        })
        .await
}

/// Resolves a project-owned checkout while the shared context handles transport teardown.
pub(super) async fn start_project_watch(
    state: State<'_, DesktopState>,
    request: WatchProjectRequest,
    context: super::stream::StreamStart,
) -> Result<(), CommandError> {
    let backend = state.backend.workspaces();
    let files = state.workspace_files.clone();
    context
        .watch(async move {
            tauri::async_runtime::spawn_blocking(move || {
                let root = backend.resolve_project_cwd(&request.project_id)?;
                files.watch(&root).map_err(workspace_file_backend_error)
            })
            .await
            .map_err(|error| {
                BackendError::internal("Desktop project watcher setup failed", error)
            })?
        })
        .await
}

/// Lists one immediate directory in the selected task workspace.
#[tauri::command]
pub async fn list_workspace_directory(
    state: State<'_, DesktopState>,
    request: ListWorkspaceDirectoryRequest,
) -> Result<ListWorkspaceDirectoryResponse, CommandError> {
    run_backend(
        "list_workspace_directory",
        (state.backend.workspaces(), state.workspace_files.clone()),
        request,
        |(backend, files), request| list_workspace_directory_backend(backend, files, request),
    )
    .await
}

/// Reads one bounded UTF-8 file in the selected task workspace.
#[tauri::command]
pub async fn read_workspace_file(
    state: State<'_, DesktopState>,
    request: ReadWorkspaceFileRequest,
) -> Result<ReadWorkspaceFileResponse, CommandError> {
    run_backend(
        "read_workspace_file",
        (state.backend.workspaces(), state.workspace_files.clone()),
        request,
        |(backend, files), request| read_workspace_file_backend(backend, files, request),
    )
    .await
}

/// Searches the selected task workspace with bounded ripgrep output.
#[tauri::command]
pub async fn search_workspace(
    state: State<'_, DesktopState>,
    request: SearchWorkspaceRequest,
) -> Result<SearchWorkspaceResponse, CommandError> {
    let backend = state.backend.workspaces();
    let workspace_files = state.workspace_files.clone();
    let task_id = request.task_id;
    let query = request.query;
    let kind = request.kind;
    run_async_backend(
        "search_workspace",
        Box::pin(async move {
            let root =
                tauri::async_runtime::spawn_blocking(move || backend.resolve_task_cwd(&task_id))
                    .await
                    .map_err(|source| {
                        BackendError::internal("Desktop workspace root resolution failed", source)
                    })??;
            workspace_files
                .search(&root, &query, kind)
                .await
                .map_err(workspace_file_backend_error)
        }),
    )
    .await
}

/// Resolves a task workspace and lists the requested relative directory.
fn list_workspace_directory_backend(
    backend: &WorkspaceApi,
    workspace_files: &WorkspaceFileApi,
    request: ListWorkspaceDirectoryRequest,
) -> Result<ListWorkspaceDirectoryResponse, BackendError> {
    let root = backend.resolve_task_cwd(&request.task_id)?;
    let path = request
        .path
        .as_deref()
        .map(Path::new)
        .unwrap_or_else(|| Path::new(""));
    workspace_files
        .list_directory(&root, path)
        .map_err(workspace_file_backend_error)
}

/// Resolves a task workspace and reads the requested relative file.
fn read_workspace_file_backend(
    backend: &WorkspaceApi,
    workspace_files: &WorkspaceFileApi,
    request: ReadWorkspaceFileRequest,
) -> Result<ReadWorkspaceFileResponse, BackendError> {
    let root = backend.resolve_task_cwd(&request.task_id)?;
    workspace_files
        .read_file(&root, Path::new(&request.path))
        .map_err(workspace_file_backend_error)
}

/// Lists one immediate directory of the selected project, on this computer or on its server.
#[tauri::command]
pub async fn list_project_directory(
    state: State<'_, DesktopState>,
    request: ListProjectDirectoryRequest,
) -> Result<ListWorkspaceDirectoryResponse, CommandError> {
    let remote = state.remote_projects.clone();
    let local = (state.backend.workspaces(), state.workspace_files.clone());
    run_async_backend(
        "list_project_directory",
        Box::pin(async move {
            if let Some(workspace) = remote.project_workspace(&request.project_id).await? {
                let path = request.path.unwrap_or_default();
                return remote.list_directory(&workspace, &path).await;
            }
            run_blocking(move || list_project_directory_backend(&local.0, &local.1, request)).await
        }),
    )
    .await
}

/// Reads one bounded UTF-8 file of the selected project, on this computer or on its server.
#[tauri::command]
pub async fn read_project_file(
    state: State<'_, DesktopState>,
    request: ReadProjectFileRequest,
) -> Result<ReadWorkspaceFileResponse, CommandError> {
    let remote = state.remote_projects.clone();
    let local = (state.backend.workspaces(), state.workspace_files.clone());
    run_async_backend(
        "read_project_file",
        Box::pin(async move {
            if let Some(workspace) = remote.project_workspace(&request.project_id).await? {
                return remote.read_file(&workspace, &request.path).await;
            }
            run_blocking(move || read_project_file_backend(&local.0, &local.1, request)).await
        }),
    )
    .await
}

/// Searches the selected project with bounded output, on this computer or on its server.
#[tauri::command]
pub async fn search_project(
    state: State<'_, DesktopState>,
    request: SearchProjectRequest,
) -> Result<SearchWorkspaceResponse, CommandError> {
    let remote = state.remote_projects.clone();
    let backend = state.backend.workspaces();
    let workspace_files = state.workspace_files.clone();
    let SearchProjectRequest {
        project_id,
        query,
        kind,
    } = request;
    run_async_backend(
        "search_project",
        Box::pin(async move {
            if let Some(workspace) = remote.project_workspace(&project_id).await? {
                return remote.search(&workspace, &query, kind).await;
            }
            let root = run_blocking(move || backend.resolve_project_cwd(&project_id)).await?;
            workspace_files
                .search(&root, &query, kind)
                .await
                .map_err(workspace_file_backend_error)
        }),
    )
    .await
}

/// Runs local file work away from the async workers, which it would otherwise block.
async fn run_blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, BackendError> + Send + 'static,
) -> Result<T, BackendError> {
    // The span carries the request id, which does not follow work to another thread by itself.
    let span = tracing::Span::current();
    tauri::async_runtime::spawn_blocking(move || span.in_scope(work))
        .await
        .map_err(|source| BackendError::internal("Desktop file operation did not finish", source))?
}

/// Resolves a project checkout and lists the requested relative directory.
fn list_project_directory_backend(
    backend: &WorkspaceApi,
    workspace_files: &WorkspaceFileApi,
    request: ListProjectDirectoryRequest,
) -> Result<ListWorkspaceDirectoryResponse, BackendError> {
    let root = backend.resolve_project_cwd(&request.project_id)?;
    let path = request
        .path
        .as_deref()
        .map(Path::new)
        .unwrap_or_else(|| Path::new(""));
    workspace_files
        .list_directory(&root, path)
        .map_err(workspace_file_backend_error)
}

/// Resolves a project checkout and reads the requested relative file.
fn read_project_file_backend(
    backend: &WorkspaceApi,
    workspace_files: &WorkspaceFileApi,
    request: ReadProjectFileRequest,
) -> Result<ReadWorkspaceFileResponse, BackendError> {
    let root = backend.resolve_project_cwd(&request.project_id)?;
    workspace_files
        .read_file(&root, Path::new(&request.path))
        .map_err(workspace_file_backend_error)
}

/// Creates one empty file or directory in the selected task workspace.
#[tauri::command]
pub async fn create_workspace_entry(
    state: State<'_, DesktopState>,
    request: CreateWorkspaceEntryRequest,
) -> Result<WorkspaceEntry, CommandError> {
    run_backend(
        "create_workspace_entry",
        (state.backend.workspaces(), state.workspace_files.clone()),
        request,
        |(backend, files), request| create_workspace_entry_backend(backend, files, request),
    )
    .await
}

/// Creates one empty file or directory in the selected project checkout root.
#[tauri::command]
pub async fn create_project_entry(
    state: State<'_, DesktopState>,
    request: CreateProjectEntryRequest,
) -> Result<WorkspaceEntry, CommandError> {
    run_backend(
        "create_project_entry",
        (state.backend.workspaces(), state.workspace_files.clone()),
        request,
        |(backend, files), request| create_project_entry_backend(backend, files, request),
    )
    .await
}

/// Resolves a task workspace and creates the requested relative file or directory.
fn create_workspace_entry_backend(
    backend: &WorkspaceApi,
    workspace_files: &WorkspaceFileApi,
    request: CreateWorkspaceEntryRequest,
) -> Result<WorkspaceEntry, BackendError> {
    let root = backend.resolve_task_cwd(&request.task_id)?;
    workspace_files.create_entry(
        backend,
        &request.task_id,
        &root,
        Path::new(&request.path),
        request.kind,
    )
}

/// Resolves a project checkout and creates the requested relative file or directory.
fn create_project_entry_backend(
    backend: &WorkspaceApi,
    workspace_files: &WorkspaceFileApi,
    request: CreateProjectEntryRequest,
) -> Result<WorkspaceEntry, BackendError> {
    let root = backend.resolve_project_cwd(&request.project_id)?;
    workspace_files.create_entry(
        backend,
        &request.project_id,
        &root,
        Path::new(&request.path),
        request.kind,
    )
}

/// Copies one empty-or-existing path onto a missing destination in the selected task workspace.
#[tauri::command]
pub async fn copy_workspace_entry(
    state: State<'_, DesktopState>,
    request: CopyWorkspaceEntryRequest,
) -> Result<WorkspaceEntry, CommandError> {
    run_backend(
        "copy_workspace_entry",
        (state.backend.workspaces(), state.workspace_files.clone()),
        request,
        |(backend, files), request| copy_workspace_entry_backend(backend, files, request),
    )
    .await
}

/// Copies one path onto a missing destination in the selected project checkout root.
#[tauri::command]
pub async fn copy_project_entry(
    state: State<'_, DesktopState>,
    request: CopyProjectEntryRequest,
) -> Result<WorkspaceEntry, CommandError> {
    run_backend(
        "copy_project_entry",
        (state.backend.workspaces(), state.workspace_files.clone()),
        request,
        |(backend, files), request| copy_project_entry_backend(backend, files, request),
    )
    .await
}

/// Moves or renames one path in the selected task workspace.
#[tauri::command]
pub async fn move_workspace_entry(
    state: State<'_, DesktopState>,
    request: MoveWorkspaceEntryRequest,
) -> Result<WorkspaceEntry, CommandError> {
    run_backend(
        "move_workspace_entry",
        (state.backend.workspaces(), state.workspace_files.clone()),
        request,
        |(backend, files), request| move_workspace_entry_backend(backend, files, request),
    )
    .await
}

/// Moves or renames one path in the selected project checkout root.
#[tauri::command]
pub async fn move_project_entry(
    state: State<'_, DesktopState>,
    request: MoveProjectEntryRequest,
) -> Result<WorkspaceEntry, CommandError> {
    run_backend(
        "move_project_entry",
        (state.backend.workspaces(), state.workspace_files.clone()),
        request,
        |(backend, files), request| move_project_entry_backend(backend, files, request),
    )
    .await
}

/// Resolves a task workspace and copies the requested relative path.
fn copy_workspace_entry_backend(
    backend: &WorkspaceApi,
    workspace_files: &WorkspaceFileApi,
    request: CopyWorkspaceEntryRequest,
) -> Result<WorkspaceEntry, BackendError> {
    let root = backend.resolve_task_cwd(&request.task_id)?;
    workspace_files.copy_entry(
        backend,
        &request.task_id,
        &root,
        Path::new(&request.from),
        Path::new(&request.path),
    )
}

/// Resolves a project checkout and copies the requested relative path.
fn copy_project_entry_backend(
    backend: &WorkspaceApi,
    workspace_files: &WorkspaceFileApi,
    request: CopyProjectEntryRequest,
) -> Result<WorkspaceEntry, BackendError> {
    let root = backend.resolve_project_cwd(&request.project_id)?;
    workspace_files.copy_entry(
        backend,
        &request.project_id,
        &root,
        Path::new(&request.from),
        Path::new(&request.path),
    )
}

/// Resolves a task workspace and moves or renames the requested relative path.
fn move_workspace_entry_backend(
    backend: &WorkspaceApi,
    workspace_files: &WorkspaceFileApi,
    request: MoveWorkspaceEntryRequest,
) -> Result<WorkspaceEntry, BackendError> {
    let root = backend.resolve_task_cwd(&request.task_id)?;
    workspace_files.move_entry(
        backend,
        &request.task_id,
        &root,
        Path::new(&request.from),
        Path::new(&request.path),
    )
}

/// Resolves a project checkout and moves or renames the requested relative path.
fn move_project_entry_backend(
    backend: &WorkspaceApi,
    workspace_files: &WorkspaceFileApi,
    request: MoveProjectEntryRequest,
) -> Result<WorkspaceEntry, BackendError> {
    let root = backend.resolve_project_cwd(&request.project_id)?;
    workspace_files.move_entry(
        backend,
        &request.project_id,
        &root,
        Path::new(&request.from),
        Path::new(&request.path),
    )
}

/// Deletes one path in the selected task workspace.
#[tauri::command]
pub async fn delete_workspace_entry(
    state: State<'_, DesktopState>,
    request: DeleteWorkspaceEntryRequest,
) -> Result<DeleteFileSystemEntryResponse, CommandError> {
    run_backend(
        "delete_workspace_entry",
        (state.backend.workspaces(), state.workspace_files.clone()),
        request,
        |(backend, files), request| delete_workspace_entry_backend(backend, files, request),
    )
    .await
}

/// Deletes one path in the selected project checkout root.
#[tauri::command]
pub async fn delete_project_entry(
    state: State<'_, DesktopState>,
    request: DeleteProjectEntryRequest,
) -> Result<DeleteFileSystemEntryResponse, CommandError> {
    run_backend(
        "delete_project_entry",
        (state.backend.workspaces(), state.workspace_files.clone()),
        request,
        |(backend, files), request| delete_project_entry_backend(backend, files, request),
    )
    .await
}

/// Resolves a task workspace and deletes the requested relative path.
fn delete_workspace_entry_backend(
    backend: &WorkspaceApi,
    workspace_files: &WorkspaceFileApi,
    request: DeleteWorkspaceEntryRequest,
) -> Result<DeleteFileSystemEntryResponse, BackendError> {
    let root = backend.resolve_task_cwd(&request.task_id)?;
    workspace_files.delete_entry(backend, &request.task_id, &root, Path::new(&request.path))?;
    Ok(DeleteFileSystemEntryResponse {})
}

/// Resolves a project checkout and deletes the requested relative path.
fn delete_project_entry_backend(
    backend: &WorkspaceApi,
    workspace_files: &WorkspaceFileApi,
    request: DeleteProjectEntryRequest,
) -> Result<DeleteFileSystemEntryResponse, BackendError> {
    let root = backend.resolve_project_cwd(&request.project_id)?;
    workspace_files.delete_entry(
        backend,
        &request.project_id,
        &root,
        Path::new(&request.path),
    )?;
    Ok(DeleteFileSystemEntryResponse {})
}
