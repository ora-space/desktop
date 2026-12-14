//! Endpoint declarations for the notificationPreferences client namespace.

use crate::frontend::{FrontendEndpoint, FrontendResponseMode};

const NAMESPACE: &str = "notificationPreferences";

pub(super) const ENDPOINTS: &[FrontendEndpoint] = &[
    FrontendEndpoint {
        operation_name: "getNotificationPreferences",
        namespace: NAMESPACE,
        member_name: "get",
        request_type: "GetNotificationPreferencesRequest",
        response_type: "NotificationPreferencesResponse",
        response_mode: FrontendResponseMode::Unary,
    },
    FrontendEndpoint {
        operation_name: "setNotificationPreferences",
        namespace: NAMESPACE,
        member_name: "set",
        request_type: "SetNotificationPreferencesRequest",
        response_type: "NotificationPreferencesResponse",
        response_mode: FrontendResponseMode::Unary,
    },
];
