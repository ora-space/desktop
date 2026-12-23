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
];
