//! Endpoint declarations for projects on servers.

use crate::frontend::{FrontendEndpoint, FrontendResponseMode};

const NAMESPACE: &str = "remoteProject";

pub(super) const ENDPOINTS: &[FrontendEndpoint] = &[
    FrontendEndpoint {
        operation_name: "createRemoteProject",
        namespace: NAMESPACE,
        member_name: "create",
        request_type: "CreateRemoteProjectRequest",
        response_type: "CreateProjectResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "listRemoteDirectories",
        namespace: NAMESPACE,
        member_name: "listDirectories",
        request_type: "ListRemoteDirectoriesRequest",
        response_type: "ListRemoteDirectoriesResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "findRemoteProjects",
        namespace: NAMESPACE,
        member_name: "find",
        request_type: "FindRemoteProjectsRequest",
        response_type: "FindRemoteProjectsResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "openRemoteWorkspace",
        namespace: NAMESPACE,
        member_name: "openWorkspace",
        request_type: "OpenRemoteWorkspaceRequest",
        response_type: "OpenRemoteWorkspaceResponse",
        response_mode: FrontendResponseMode::Unary,
    },
];
