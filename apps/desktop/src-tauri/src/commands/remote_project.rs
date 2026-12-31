//! Desktop adapters for projects on servers; the rules live in `ora_backend::RemoteProjects`.

use ora_contracts::{
    CreateProjectResponse, CreateRemoteProjectRequest, FindRemoteProjectsRequest,
    FindRemoteProjectsResponse, ListRemoteDirectoriesRequest, ListRemoteDirectoriesResponse,
    OpenRemoteWorkspaceRequest, OpenRemoteWorkspaceResponse,
};
use tauri::State;

use super::run_async_backend;
use crate::error::CommandError;
use crate::state::DesktopState;

/// Confirms a server directory over the open connection and creates a project for it.
#[tauri::command]
pub async fn create_remote_project(
    state: State<'_, DesktopState>,
    request: CreateRemoteProjectRequest,
) -> Result<CreateProjectResponse, CommandError> {
    let projects = state.remote_projects.clone();
    run_async_backend(
        "create_remote_project",
        Box::pin(async move { projects.create(request).await }),
    )
    .await
}

/// Lists directories of a server while a person chooses one.
#[tauri::command]
pub async fn list_remote_directories(
    state: State<'_, DesktopState>,
    request: ListRemoteDirectoriesRequest,
) -> Result<ListRemoteDirectoriesResponse, CommandError> {
    let projects = state.remote_projects.clone();
    run_async_backend(
        "list_remote_directories",
        Box::pin(async move { projects.list_directories(request).await }),
    )
    .await
}

/// Looks for projects in the usual places of a server.
#[tauri::command]
pub async fn find_remote_projects(
    state: State<'_, DesktopState>,
    request: FindRemoteProjectsRequest,
) -> Result<FindRemoteProjectsResponse, CommandError> {
    let projects = state.remote_projects.clone();
    run_async_backend(
        "find_remote_projects",
        Box::pin(async move { projects.find_projects(request).await }),
    )
    .await
}

/// Connects because a project was opened, as long as nobody has to enter anything.
#[tauri::command]
pub async fn open_remote_workspace(
    state: State<'_, DesktopState>,
    request: OpenRemoteWorkspaceRequest,
) -> Result<OpenRemoteWorkspaceResponse, CommandError> {
    let projects = state.remote_projects.clone();
    run_async_backend(
        "open_remote_workspace",
        Box::pin(async move { projects.open_workspace(request).await }),
    )
    .await
}
