//! Desktop native-session operations: read-only views of agent-owned conversations.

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

async_backend_command!(
    get_native_resume_command,
    GetNativeResumeCommandRequest,
    GetNativeResumeCommandResponse,
    native_sessions.resume_command,
    "Renders the resume command after verifying the session does not belong to Ora."
);
