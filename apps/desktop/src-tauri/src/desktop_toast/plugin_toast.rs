//! Non-Windows hosts: a plain plugin notification without click navigation (ADR D6).

use tauri::{AppHandle, Runtime};
use tauri_plugin_notification::NotificationExt;

use super::{SharedRegistry, ShowDesktopToastRequest};

/// Nothing is kept alive: plugin notifications carry no callbacks.
pub(super) type Handle = ();

/// Sends a title and a body to the desktop. The app does so through the notification plugin,
/// which reports success before the desktop has answered, so its result cannot tell a test that
/// anything was sent; tests implement this to see what was.
pub(super) trait PlainNotifier {
    /// Why the notification could not be handed over.
    type Error;

    /// Hands one notification over; it does not wait for the desktop to show it.
    fn notify(&self, title: &str, body: &str) -> Result<(), Self::Error>;
}

impl<R: Runtime> PlainNotifier for AppHandle<R> {
    type Error = tauri_plugin_notification::Error;

    fn notify(&self, title: &str, body: &str) -> Result<(), Self::Error> {
        self.notification().builder().title(title).body(body).show()
    }
}

/// Shows the notification; the user reaches the target through the pending in-app entry.
pub(super) fn show<N: PlainNotifier>(
    notifier: &N,
    _registry: &SharedRegistry,
    request: &ShowDesktopToastRequest,
) -> Result<(), N::Error> {
    notifier.notify(&request.title, &request.body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_toast::ToastGroup;
    use pretty_assertions::assert_eq;
    use std::cell::RefCell;

    /// Records what it is asked to send, and answers with `result`.
    struct RecordingNotifier {
        sent: RefCell<Vec<(String, String)>>,
        result: Result<(), &'static str>,
    }

    impl PlainNotifier for RecordingNotifier {
        type Error = &'static str;

        fn notify(&self, title: &str, body: &str) -> Result<(), Self::Error> {
            self.sent
                .borrow_mut()
                .push((title.to_owned(), body.to_owned()));
            self.result
        }
    }

    /// Each request sends its own title and body once, and a refusal reaches the caller, which
    /// reports the reminder as not shown.
    #[test]
    fn a_request_is_sent_once_and_its_result_is_passed_on() {
        let request = ShowDesktopToastRequest {
            key: "key".to_owned(),
            target: "target".to_owned(),
            group: ToastGroup::Chat,
            title: "ora-test".to_owned(),
            body: "Replied".to_owned(),
        };

        let outcomes = [Ok(()), Err("refused")].map(|result| {
            let notifier = RecordingNotifier {
                sent: RefCell::default(),
                result,
            };
            let outcome = show(&notifier, &SharedRegistry::default(), &request);
            (outcome, notifier.sent.into_inner())
        });

        let sent = vec![("ora-test".to_owned(), "Replied".to_owned())];
        assert_eq!(outcomes, [(Ok(()), sent.clone()), (Err("refused"), sent)]);
    }
}
