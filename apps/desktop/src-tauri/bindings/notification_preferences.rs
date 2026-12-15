//! Desktop bindings for the chat and workflow reminder preferences.

use super::{Binding, Permission};

pub(super) const BINDINGS: &[Binding] = &[
    Binding::Unary {
        operation: "getNotificationPreferences",
        handler: "commands::settings::get_notification_preferences",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "setNotificationPreferences",
        handler: "commands::settings::set_notification_preferences",
        permission: Permission::MainWebview,
    },
];
