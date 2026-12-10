//! Bringing the main window to the front when something outside Ora asks for it: a second launch
//! (including an `ora://` link the browser opened) or a Cloud sign-in that just completed.
//!
//! The operating system may refuse to move a background process to the front: Windows does unless
//! the foreground process handed its right over, which the single-instance plugin does for a second
//! launch, and Wayland compositors decide for themselves. When the window still is not focused
//! afterwards, it asks for the user's attention instead, which flashes the taskbar entry.

use tauri::{AppHandle, Manager, Runtime, UserAttentionType};

/// Restores, shows and focuses the main window, falling back to a taskbar flash.
pub(crate) fn raise<R: Runtime>(app: &AppHandle<R>) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
    if !window.is_focused().unwrap_or(false) {
        let _ = window.request_user_attention(Some(UserAttentionType::Informational));
    }
}
