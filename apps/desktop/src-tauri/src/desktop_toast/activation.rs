//! What a toast click does, in the order the desktop notification ADR (D5) requires.

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// Event the main webview receives when a toast with callbacks is clicked.
pub(crate) const TOAST_ACTIVATED_EVENT: &str = "ora-desktop-toast-activated";

/// The fact and target a clicked toast was shown for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ToastActivation {
    pub(crate) key: String,
    pub(crate) target: String,
}

/// Where a click lands: the main webview's navigation and the main window itself.
///
/// Separate from Tauri so the ordering contract is testable without a window.
pub(crate) trait ActivationSink: Send + Sync + 'static {
    /// Tells the main webview which target to open.
    fn navigate(&self, activation: &ToastActivation);
    /// Restores, shows and focuses the main window.
    fn bring_forward(&self);
}

/// Handles one click: navigation first, then focus.
///
/// The webview marks the target's pending entry as navigating when it receives the event; were
/// the window focused first, the focus event could flush that entry into a redundant in-app
/// toast before the navigation arrived.
pub(crate) fn activate(sink: &impl ActivationSink, activation: &ToastActivation) {
    sink.navigate(activation);
    sink.bring_forward();
}

/// The production sink: the `main` webview and window.
pub(crate) struct MainWindowSink<R: Runtime> {
    app: AppHandle<R>,
}

impl<R: Runtime> MainWindowSink<R> {
    pub(crate) fn new(app: AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: Runtime> ActivationSink for MainWindowSink<R> {
    /// Addressed to the main webview only: plugin webviews have no navigation to perform.
    fn navigate(&self, activation: &ToastActivation) {
        if let Err(error) = self.app.emit_to("main", TOAST_ACTIVATED_EVENT, activation) {
            ora_logging::ora_warn!(message = "failed to emit toast activation", error = %error);
        }
    }

    /// Same steps as a second-instance launch, so a minimized or hidden window comes back.
    fn bring_forward(&self) {
        if let Some(window) = self.app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::sync::Mutex;

    #[derive(Debug, PartialEq, Eq)]
    enum Step {
        Navigate(ToastActivation),
        BringForward,
    }

    #[derive(Default)]
    struct Recording(Mutex<Vec<Step>>);

    impl ActivationSink for Recording {
        fn navigate(&self, activation: &ToastActivation) {
            self.0
                .lock()
                .unwrap()
                .push(Step::Navigate(activation.clone()));
        }

        fn bring_forward(&self) {
            self.0.lock().unwrap().push(Step::BringForward);
        }
    }

    #[test]
    fn a_click_sends_the_navigation_before_focusing_the_window() {
        let sink = Recording::default();
        let activation = ToastActivation {
            key: "session:s1:7".to_owned(),
            target: "session:s1".to_owned(),
        };

        activate(&sink, &activation);

        assert_eq!(
            sink.0.into_inner().unwrap(),
            vec![Step::Navigate(activation), Step::BringForward]
        );
    }
}
