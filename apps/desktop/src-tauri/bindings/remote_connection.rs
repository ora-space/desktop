//! Desktop bindings for SSH connections. Only the trusted main Webview may manage them or answer the
//! questions of a login.

use super::{Binding, Permission};

pub(super) const BINDINGS: &[Binding] = &[
    Binding::Unary {
        operation: "listRemoteConnections",
        handler: "commands::remote_connection::list_remote_connections",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "draftRemoteConnection",
        handler: "commands::remote_connection::draft_remote_connection",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "keepRemoteConnectionDraft",
        handler: "commands::remote_connection::keep_remote_connection_draft",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "discardRemoteConnectionDraft",
        handler: "commands::remote_connection::discard_remote_connection_draft",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "renameRemoteConnection",
        handler: "commands::remote_connection::rename_remote_connection",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "setRemoteLogin",
        handler: "commands::remote_connection::set_remote_login",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "changeRemoteAddress",
        handler: "commands::remote_connection::change_remote_address",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "connectRemote",
        handler: "commands::remote_connection::connect_remote",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "testRemoteConnection",
        handler: "commands::remote_connection::test_remote_connection",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "disconnectRemote",
        handler: "commands::remote_connection::disconnect_remote",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "forgetRemoteCredential",
        handler: "commands::remote_connection::forget_remote_credential",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "listRemoteConnectionDependents",
        handler: "commands::remote_connection::list_remote_connection_dependents",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "deleteRemoteConnection",
        handler: "commands::remote_connection::delete_remote_connection",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "answerRemotePrompt",
        handler: "commands::remote_connection::answer_remote_prompt",
        permission: Permission::MainWebview,
    },
];
