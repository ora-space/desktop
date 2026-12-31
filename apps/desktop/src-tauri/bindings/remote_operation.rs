//! Desktop bindings for what agents do on servers. Only the trusted main Webview may use them.

use super::{Binding, Permission};

pub(super) const BINDINGS: &[Binding] = &[
    Binding::Unary {
        operation: "listRemoteOperations",
        handler: "commands::remote_operation::list_remote_operations",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "continueRemoteSession",
        handler: "commands::remote_operation::continue_remote_session",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "readRemoteOutput",
        handler: "commands::remote_operation::read_remote_output",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "stopRemoteOperation",
        handler: "commands::remote_operation::stop_remote_operation",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "listRunningRemoteOperations",
        handler: "commands::remote_operation::list_running_remote_operations",
        permission: Permission::MainWebview,
    },
];
