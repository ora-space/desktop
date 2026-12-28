//! Desktop adapters for SSH connections; the rules live in `ora_backend::RemoteConnections`.

use ora_backend::{BackendError, RemoteConnections};
use ora_contracts::{
    AnswerRemotePromptRequest, ChangeRemoteAddressRequest, ChangeRemoteAddressResponse,
    DeleteRemoteConnectionRequest, DeleteRemoteConnectionResponse, DraftRemoteConnectionRequest,
    ForgetRemoteCredentialResponse, ListRemoteConnectionDependentsResponse,
    ListRemoteConnectionsRequest, ListRemoteConnectionsResponse, RemoteConnection,
    RemoteConnectionAccepted, RemoteConnectionRequest, RenameRemoteConnectionRequest,
    SetRemoteLoginRequest, SetRemoteLoginResponse, TestRemoteConnectionResponse,
};
use tauri::State;

use super::run_async_backend;
use crate::error::CommandError;
use crate::state::DesktopState;

/// Declares a command that hands its request to the connections.
macro_rules! remote_command {
    ($name:ident, $request:ty, $response:ty, $doc:literal, |$connections:ident, $input:ident| $call:expr) => {
        #[doc = $doc]
        #[tauri::command]
        pub async fn $name(
            state: State<'_, DesktopState>,
            request: $request,
        ) -> Result<$response, CommandError> {
            let $connections: RemoteConnections = state.remote_connections.clone();
            let $input = request;
            run_async_backend(stringify!($name), Box::pin(async move { $call })).await
        }
    };
}

/// Replaces an empty result by the reply every operation without content gives.
fn accepted(result: Result<(), BackendError>) -> Result<RemoteConnectionAccepted, BackendError> {
    result.map(|()| RemoteConnectionAccepted {})
}

remote_command!(
    list_remote_connections,
    ListRemoteConnectionsRequest,
    ListRemoteConnectionsResponse,
    "Lists the saved connections with their state and open question.",
    |connections, _request| connections.list().await
);

remote_command!(
    draft_remote_connection,
    DraftRemoteConnectionRequest,
    RemoteConnection,
    "Starts to add a server without contacting it.",
    |connections, request| connections.draft(request).await
);

remote_command!(
    keep_remote_connection_draft,
    RemoteConnectionRequest,
    RemoteConnection,
    "Adds the server a draft stands for.",
    |connections, request| connections.keep_draft(&request.id).await
);

remote_command!(
    discard_remote_connection_draft,
    RemoteConnectionRequest,
    RemoteConnectionAccepted,
    "Takes a draft away, also from its server.",
    |connections, request| accepted(connections.discard_draft(&request.id).await)
);

remote_command!(
    rename_remote_connection,
    RenameRemoteConnectionRequest,
    RemoteConnectionAccepted,
    "Changes the shown name of a connection.",
    |connections, request| accepted(connections.rename(&request.id, &request.name).await)
);

remote_command!(
    set_remote_login,
    SetRemoteLoginRequest,
    SetRemoteLoginResponse,
    "Changes how a connection logs in and starts a new login.",
    |connections, request| Ok(SetRemoteLoginResponse {
        credential_removed: connections.set_login(request).await?,
    })
);

remote_command!(
    change_remote_address,
    ChangeRemoteAddressRequest,
    ChangeRemoteAddressResponse,
    "Moves a connection to another address of the same machine.",
    |connections, request| connections.change_address(request).await
);

remote_command!(
    connect_remote,
    RemoteConnectionRequest,
    RemoteConnectionAccepted,
    "Starts a login the person asked for.",
    |connections, request| accepted(connections.connect(&request.id).await)
);

remote_command!(
    test_remote_connection,
    RemoteConnectionRequest,
    TestRemoteConnectionResponse,
    "Goes through a real connection and reports every step.",
    |connections, request| connections.test(&request.id).await
);

remote_command!(
    disconnect_remote,
    RemoteConnectionRequest,
    RemoteConnectionAccepted,
    "Ends a connection or a login in progress.",
    |connections, request| accepted(connections.disconnect(&request.id).await)
);

remote_command!(
    forget_remote_credential,
    RemoteConnectionRequest,
    ForgetRemoteCredentialResponse,
    "Forgets the remembered password or passphrase.",
    |connections, request| Ok(ForgetRemoteCredentialResponse {
        removed: connections.forget_credential(&request.id).await?,
    })
);

remote_command!(
    list_remote_connection_dependents,
    RemoteConnectionRequest,
    ListRemoteConnectionDependentsResponse,
    "Lists the projects and sessions that use a connection.",
    |connections, request| Ok(ListRemoteConnectionDependentsResponse {
        dependents: connections.dependents(&request.id).await?,
    })
);

remote_command!(
    delete_remote_connection,
    DeleteRemoteConnectionRequest,
    DeleteRemoteConnectionResponse,
    "Deletes a connection together with its credential; one in use only when told to.",
    |connections, request| connections.delete(request).await
);

remote_command!(
    answer_remote_prompt,
    AnswerRemotePromptRequest,
    RemoteConnectionAccepted,
    "Hands the person's answer to the login that waits for it.",
    |connections, request| {
        connections.answer(request);
        Ok(RemoteConnectionAccepted {})
    }
);
