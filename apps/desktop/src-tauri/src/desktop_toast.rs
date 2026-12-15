//! System notifications the host shows itself so a click can open its target (desktop
//! notification ADR D5).
//!
//! On Windows the host builds WinRT toasts directly: the plugin path gives no click callback and
//! no `Tag`/`Group`, so it can neither navigate nor replace an older toast for the same target.
//! Elsewhere the plugin still shows a plain notification (ADR D6).

// Click callbacks exist only on Windows (ADR D6). The click bookkeeping is still compiled and
// tested on every platform, so it is only unused, not absent, elsewhere.
#[cfg_attr(not(windows), allow(dead_code))]
mod activation;
#[cfg(not(windows))]
mod plugin_toast;
#[cfg_attr(not(windows), allow(dead_code))]
mod registry;
#[cfg(windows)]
mod windows_toast;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use registry::CallbackRegistry;

#[cfg(not(windows))]
use plugin_toast as platform;
#[cfg(windows)]
use windows_toast as platform;

/// Which kind of fact a toast announces; Windows groups and replaces toasts per group and tag.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToastGroup {
    Chat,
    Workflow,
    ScheduledTask,
}

impl ToastGroup {
    fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Workflow => "workflow",
            Self::ScheduledTask => "scheduled_task",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowDesktopToastRequest {
    /// The fact's key, echoed back on click. Only the Windows toast reads it: elsewhere a
    /// notification has no click to echo it to (ADR D6).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub key: String,
    /// The target's identity; toasts for the same target replace each other. Only the Windows
    /// toast reads it, as its tag.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub target: String,
    pub group: ToastGroup,
    pub title: String,
    pub body: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowDesktopToastResponse {
    /// False when the system refused the toast; the reminder's pending entry still covers it.
    pub shown: bool,
}

/// Callback slots shared between the command and the toasts' event handlers.
type SharedRegistry = Arc<Mutex<CallbackRegistry<platform::Handle>>>;

/// Host state for toasts that are still waiting for a click.
#[derive(Default)]
pub struct DesktopToasts {
    registry: SharedRegistry,
}

/// Locks the registry; a panic in another handler leaves only bookkeeping behind, never a
/// half-written slot, so the poisoned value is still usable.
#[cfg_attr(not(windows), allow(dead_code))]
fn lock(registry: &SharedRegistry) -> MutexGuard<'_, CallbackRegistry<platform::Handle>> {
    registry.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A stable toast tag for `target`. Windows limits tag length, so the target's digest is used
/// rather than the raw ids it is built from.
#[cfg_attr(not(windows), allow(dead_code))]
fn toast_tag(target: &str) -> String {
    let mut digest = ora_utils::hash::sha256_hex(target.as_bytes());
    digest.truncate(32);
    digest
}

/// Shows one system notification for a fact that needs the user.
///
/// Failure is logged and reported as `shown: false`; it never changes the fact, and nothing is
/// retried (ADR D5).
#[tauri::command]
pub async fn show_desktop_toast(
    app: AppHandle,
    toasts: State<'_, DesktopToasts>,
    request: ShowDesktopToastRequest,
) -> Result<ShowDesktopToastResponse, crate::error::CommandError> {
    let shown = match platform::show(&app, &toasts.registry, &request) {
        Ok(()) => true,
        Err(error) => {
            ora_logging::ora_warn!(
                message = "desktop toast was not shown",
                group = request.group.as_str(),
                error = %error
            );
            false
        }
    };
    Ok(ShowDesktopToastResponse { shown })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// The names the frontend sends. A group the host does not know rejects the whole request, so
    /// those reminders would never appear as a notification.
    #[test]
    fn a_request_accepts_every_group_the_frontend_sends() {
        let groups = ["chat", "workflow", "scheduled_task"].map(|group| {
            serde_json::from_value::<ShowDesktopToastRequest>(serde_json::json!({
                "key": "key",
                "target": "target",
                "group": group,
                "title": "title",
                "body": "body",
            }))
            .map(|request| request.group)
            .map_err(|error| error.to_string())
        });

        assert_eq!(
            groups,
            [
                Ok(ToastGroup::Chat),
                Ok(ToastGroup::Workflow),
                Ok(ToastGroup::ScheduledTask)
            ]
        );
    }

    #[test]
    fn a_target_maps_to_one_short_tag() {
        let tag = toast_tag("node:run-1:review");

        assert_eq!(
            (
                tag.len(),
                tag == toast_tag("node:run-1:review"),
                tag == toast_tag("node:run-1:other")
            ),
            (32, true, false)
        );
    }
}
