//! Desktop adapters for what agents do on servers; the rules live in `ora_backend::RemoteAgents`.

use ora_contracts::{
    ContinueRemoteSessionRequest, ContinueRemoteSessionResponse, ListRemoteOperationsRequest,
    ListRemoteOperationsResponse, ListRunningRemoteOperationsRequest,
    ListRunningRemoteOperationsResponse, ReadRemoteOutputRequest, ReadRemoteOutputResponse,
    StopRemoteOperationRequest, StopRemoteOperationResponse,
};
use tauri::State;

use super::run_async_backend;
use crate::error::CommandError;
use crate::state::DesktopState;

/// Lists the writes and commands of a session.
#[tauri::command]
pub async fn list_remote_operations(
    state: State<'_, DesktopState>,
    request: ListRemoteOperationsRequest,
) -> Result<ListRemoteOperationsResponse, CommandError> {
    let agents = state.remote_agents.clone();
    run_async_backend(
        "list_remote_operations",
        Box::pin(async move { agents.operations(request).await }),
    )
    .await
}

/// Lets an agent go on that has results to get.
#[tauri::command]
pub async fn continue_remote_session(
    state: State<'_, DesktopState>,
    request: ContinueRemoteSessionRequest,
) -> Result<ContinueRemoteSessionResponse, CommandError> {
    let agents = state.remote_agents.clone();
    run_async_backend(
        "continue_remote_session",
        Box::pin(async move { agents.go_on(request).await }),
    )
    .await
}

/// Reads the end of what a command has printed.
#[tauri::command]
pub async fn read_remote_output(
    state: State<'_, DesktopState>,
    request: ReadRemoteOutputRequest,
) -> Result<ReadRemoteOutputResponse, CommandError> {
    let agents = state.remote_agents.clone();
    run_async_backend(
        "read_remote_output",
        Box::pin(async move { agents.output(request).await }),
    )
    .await
}

/// Ends a command or what it left behind.
#[tauri::command]
pub async fn stop_remote_operation(
    state: State<'_, DesktopState>,
    request: StopRemoteOperationRequest,
) -> Result<StopRemoteOperationResponse, CommandError> {
    let agents = state.remote_agents.clone();
    run_async_backend(
        "stop_remote_operation",
        Box::pin(async move { agents.stop_operation(request).await }),
    )
    .await
}

/// Lists what a deletion would end.
#[tauri::command]
pub async fn list_running_remote_operations(
    state: State<'_, DesktopState>,
    request: ListRunningRemoteOperationsRequest,
) -> Result<ListRunningRemoteOperationsResponse, CommandError> {
    let agents = state.remote_agents.clone();
    run_async_backend(
        "list_running_remote_operations",
        Box::pin(async move { agents.running(request).await }),
    )
    .await
}
