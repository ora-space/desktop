//! Endpoint declarations for the nativeSession generated-client namespace.

use crate::frontend::{FrontendEndpoint, FrontendResponseMode};

const NAMESPACE: &str = "nativeSession";

pub(super) const ENDPOINTS: &[FrontendEndpoint] = &[
    FrontendEndpoint {
        operation_name: "listNativeSessions",
        namespace: NAMESPACE,
        member_name: "list",
        request_type: "ListNativeSessionsRequest",
        response_type: "ListNativeSessionsResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "getNativeTranscript",
        namespace: NAMESPACE,
        member_name: "getTranscript",
        request_type: "GetNativeTranscriptRequest",
        response_type: "GetNativeTranscriptResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "getNativeResumeCommand",
        namespace: NAMESPACE,
        member_name: "getResumeCommand",
        request_type: "GetNativeResumeCommandRequest",
        response_type: "GetNativeResumeCommandResponse",
        response_mode: FrontendResponseMode::Unary,
    },
];
