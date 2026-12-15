//! Non-Windows hosts: a plain plugin notification without click navigation (ADR D6).

use tauri::{AppHandle, Runtime};
use tauri_plugin_notification::NotificationExt;

use super::{SharedRegistry, ShowDesktopToastRequest};

/// Nothing is kept alive: plugin notifications carry no callbacks.
pub(super) type Handle = ();

/// Shows the notification; the user reaches the target through the pending in-app entry.
pub(super) fn show<R: Runtime>(
    app: &AppHandle<R>,
    _registry: &SharedRegistry,
    request: &ShowDesktopToastRequest,
) -> Result<(), tauri_plugin_notification::Error> {
    app.notification()
        .builder()
        .title(&request.title)
        .body(&request.body)
        .show()
}
