//! Desktop native-session operations: read-only views of agent-owned conversations.

use crate::{error::CommandError, state::DesktopState};
use ora_contracts::*;

async_backend_command!(
    list_native_sessions,
    ListNativeSessionsRequest,
    ListNativeSessionsResponse,
    native_sessions.list,
    "Lists agent-native sessions across every discovered store."
);
async_backend_command!(
    get_native_transcript,
    GetNativeTranscriptRequest,
    GetNativeTranscriptResponse,
    native_sessions.get_transcript,
    "Reads one page of an agent-native transcript."
);

/// Renders the resume command synchronously: it is a pure string function with no I/O.
#[tauri::command]
pub fn get_native_resume_command(
    state: tauri::State<'_, DesktopState>,
    request: GetNativeResumeCommandRequest,
) -> Result<GetNativeResumeCommandResponse, CommandError> {
    state
        .backend
        .native_sessions()
        .resume_command(request)
        .map_err(CommandError::from_backend)
}
