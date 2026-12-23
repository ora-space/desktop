//! Endpoint declarations for the SSH connection namespace.

use crate::frontend::{FrontendEndpoint, FrontendResponseMode};

const NAMESPACE: &str = "remoteConnection";

pub(super) const ENDPOINTS: &[FrontendEndpoint] = &[
    FrontendEndpoint {
        operation_name: "listRemoteConnections",
        namespace: NAMESPACE,
        member_name: "list",
        request_type: "ListRemoteConnectionsRequest",
        response_type: "ListRemoteConnectionsResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "createRemoteConnection",
        namespace: NAMESPACE,
        member_name: "create",
        request_type: "CreateRemoteConnectionRequest",
        response_type: "RemoteConnection",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "renameRemoteConnection",
        namespace: NAMESPACE,
        member_name: "rename",
        request_type: "RenameRemoteConnectionRequest",
        response_type: "RemoteConnectionAccepted",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "setRemoteLogin",
        namespace: NAMESPACE,
        member_name: "setLogin",
        request_type: "SetRemoteLoginRequest",
        response_type: "SetRemoteLoginResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "changeRemoteAddress",
        namespace: NAMESPACE,
        member_name: "changeAddress",
        request_type: "ChangeRemoteAddressRequest",
        response_type: "ChangeRemoteAddressResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "connectRemote",
        namespace: NAMESPACE,
        member_name: "connect",
        request_type: "RemoteConnectionRequest",
        response_type: "RemoteConnectionAccepted",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "testRemoteConnection",
        namespace: NAMESPACE,
        member_name: "test",
        request_type: "RemoteConnectionRequest",
        response_type: "TestRemoteConnectionResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "disconnectRemote",
        namespace: NAMESPACE,
        member_name: "disconnect",
        request_type: "RemoteConnectionRequest",
        response_type: "RemoteConnectionAccepted",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "forgetRemoteCredential",
        namespace: NAMESPACE,
        member_name: "forgetCredential",
        request_type: "RemoteConnectionRequest",
        response_type: "ForgetRemoteCredentialResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "listRemoteConnectionDependents",
        namespace: NAMESPACE,
        member_name: "dependents",
        request_type: "RemoteConnectionRequest",
        response_type: "ListRemoteConnectionDependentsResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "deleteRemoteConnection",
        namespace: NAMESPACE,
        member_name: "delete",
        request_type: "DeleteRemoteConnectionRequest",
        response_type: "DeleteRemoteConnectionResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "answerRemotePrompt",
        namespace: NAMESPACE,
        member_name: "answerPrompt",
        request_type: "AnswerRemotePromptRequest",
        response_type: "RemoteConnectionAccepted",
        response_mode: FrontendResponseMode::Unary,
    },
];
