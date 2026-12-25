//! Endpoint declarations for what agents do on servers.

use crate::frontend::{FrontendEndpoint, FrontendResponseMode};

const NAMESPACE: &str = "remoteOperation";

pub(super) const ENDPOINTS: &[FrontendEndpoint] = &[
    FrontendEndpoint {
        operation_name: "listRemoteOperations",
        namespace: NAMESPACE,
        member_name: "list",
        request_type: "ListRemoteOperationsRequest",
        response_type: "ListRemoteOperationsResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "continueRemoteSession",
        namespace: NAMESPACE,
        member_name: "continue",
        request_type: "ContinueRemoteSessionRequest",
        response_type: "ContinueRemoteSessionResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "readRemoteOutput",
        namespace: NAMESPACE,
        member_name: "output",
        request_type: "ReadRemoteOutputRequest",
        response_type: "ReadRemoteOutputResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "stopRemoteOperation",
        namespace: NAMESPACE,
        member_name: "stop",
        request_type: "StopRemoteOperationRequest",
        response_type: "StopRemoteOperationResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "listRunningRemoteOperations",
        namespace: NAMESPACE,
        member_name: "running",
        request_type: "ListRunningRemoteOperationsRequest",
        response_type: "ListRunningRemoteOperationsResponse",
        response_mode: FrontendResponseMode::Unary,
    },
];
