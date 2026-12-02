//! Desktop bindings for nativeSession.

use super::{Binding, Permission};

pub(super) const BINDINGS: &[Binding] = &[
    Binding::Unary {
        operation: "listNativeSessions",
        handler: "commands::native_session::list_native_sessions",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "getNativeTranscript",
        handler: "commands::native_session::get_native_transcript",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "getNativeResumeCommand",
        handler: "commands::native_session::get_native_resume_command",
        permission: Permission::MainWebview,
    },
];
