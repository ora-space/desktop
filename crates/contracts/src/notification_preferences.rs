use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Which chat and workflow reminders Desktop shows; scheduled-task notifications are separate.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "notification-preferences.ts")]
pub struct NotificationPreferences {
    /// Master switch; off silences every category without clearing them.
    pub chat_and_workflow: bool,
    /// Reminds when a chat turn settles and it is the user's turn.
    pub chat_turns: bool,
    /// Reminds when a workflow node parks waiting for the user.
    pub workflow_awaiting: bool,
    /// Reminds when a workflow run succeeds or finally fails.
    pub workflow_run_ended: bool,
}

/// Requests the reminder preferences without additional parameters.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "notification-preferences.ts")]
pub struct GetNotificationPreferencesRequest {}

/// Replaces the reminder preferences as a whole.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "notification-preferences.ts")]
pub struct SetNotificationPreferencesRequest {
    pub preferences: NotificationPreferences,
}

/// Returns the authoritative reminder preferences.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "notification-preferences.ts")]
pub struct NotificationPreferencesResponse {
    pub preferences: NotificationPreferences,
}

/// Exports the complete reminder-preference DTO family into one TypeScript module.
pub(crate) fn export(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    NotificationPreferences::export(config)?;
    GetNotificationPreferencesRequest::export(config)?;
    SetNotificationPreferencesRequest::export(config)?;
    NotificationPreferencesResponse::export(config)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::{
        GetNotificationPreferencesRequest, NotificationPreferences,
        NotificationPreferencesResponse, SetNotificationPreferencesRequest,
    };

    /// Pins the camelCase wire shape shared by the read and the whole-value write.
    #[test]
    fn serializes_notification_preference_contracts() {
        let preferences = NotificationPreferences {
            chat_and_workflow: true,
            chat_turns: false,
            workflow_awaiting: true,
            workflow_run_ended: false,
        };
        let wire = json!({
            "chatAndWorkflow": true,
            "chatTurns": false,
            "workflowAwaiting": true,
            "workflowRunEnded": false,
        });
        assert_eq!(
            (
                serde_json::to_value(GetNotificationPreferencesRequest::default()).unwrap(),
                serde_json::to_value(SetNotificationPreferencesRequest { preferences }).unwrap(),
                serde_json::to_value(NotificationPreferencesResponse { preferences }).unwrap(),
            ),
            (
                json!({}),
                json!({ "preferences": wire }),
                json!({ "preferences": wire }),
            )
        );
    }
}
