//! Desktop bindings for projects on servers.

use super::{Binding, Permission};

pub(super) const BINDINGS: &[Binding] = &[
    Binding::Unary {
        operation: "createRemoteProject",
        handler: "commands::remote_project::create_remote_project",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "listRemoteDirectories",
        handler: "commands::remote_project::list_remote_directories",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "findRemoteProjects",
        handler: "commands::remote_project::find_remote_projects",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "openRemoteWorkspace",
        handler: "commands::remote_project::open_remote_workspace",
        permission: Permission::MainWebview,
    },
];
