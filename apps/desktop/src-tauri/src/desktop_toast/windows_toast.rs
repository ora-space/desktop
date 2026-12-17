//! WinRT toasts with a tag, a group and click callbacks (ADR D5).

use std::path::Path;

use tauri::{AppHandle, Runtime};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{
    ToastDismissedEventArgs, ToastFailedEventArgs, ToastNotification, ToastNotificationManager,
};
use windows::core::{HSTRING, IInspectable};

use super::activation::{MainWindowSink, ToastActivation, activate};
use super::registry::Registration;
use super::{SharedRegistry, ShowDesktopToastRequest, lock, toast_tag};

/// The toast is kept with its slot so its callbacks stay attached until it is released.
pub(super) type Handle = ToastNotification;

/// Title and body are inserted as text nodes, never spliced into the XML, so names that contain
/// markup cannot change the toast.
const TEMPLATE: &str =
    r#"<toast><visual><binding template="ToastGeneric"><text/><text/></binding></visual></toast>"#;

/// Windows accepts toasts from an unregistered process only under an existing identity; this is
/// the one the plugin and `tauri-winrt-notification` use for development builds.
const POWERSHELL_APP_ID: &str =
    r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe";

/// Shows one toast. A toast that gets a callback slot navigates on click; one beyond the bound is
/// shown plain and behaves like a click from the notification centre.
pub(super) fn show<R: Runtime>(
    app: &AppHandle<R>,
    registry: &SharedRegistry,
    request: &ShowDesktopToastRequest,
) -> windows::core::Result<()> {
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(TEMPLATE))?;
    let texts = document.GetElementsByTagName(&HSTRING::from("text"))?;
    for (index, value) in [&request.title, &request.body].into_iter().enumerate() {
        let text = document.CreateTextNode(&HSTRING::from(value.as_str()))?;
        texts.Item(index as u32)?.AppendChild(&text)?;
    }
    let toast = ToastNotification::CreateToastNotification(&document)?;
    let tag = toast_tag(&request.target);
    toast.SetTag(&HSTRING::from(tag.as_str()))?;
    toast.SetGroup(&HSTRING::from(request.group.as_str()))?;

    // The notifier comes first, and a failed callback attach shares the withdrawal below with a
    // failed show: a slot held by a toast that never appeared gets no Dismissed event to free it.
    let notifier =
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id(app)))?;
    let registration = lock(registry).register(&tag, toast.clone());
    let shown = match registration {
        Some(registration) => attach_callbacks(app, registry, &toast, &tag, registration, request)
            .and_then(|()| notifier.Show(&toast)),
        None => notifier.Show(&toast),
    };
    // A replacement that never appeared leaves the toast it would have replaced on screen; that
    // one gets its slot back so a click on it still navigates.
    if let Some(registration) = registration {
        let mut slots = lock(registry);
        match &shown {
            Ok(()) => slots.confirm(&tag, registration),
            Err(_) => slots.withdraw(&tag, registration),
        }
    }
    shown
}

/// Click navigates and focuses; dismissal and failure only free the slot. A toast that timed
/// out into the notification centre is dismissed too: a click there no longer reaches this
/// process, so its slot is no longer useful.
fn attach_callbacks<R: Runtime>(
    app: &AppHandle<R>,
    registry: &SharedRegistry,
    toast: &ToastNotification,
    tag: &str,
    registration: Registration,
    request: &ShowDesktopToastRequest,
) -> windows::core::Result<()> {
    let sink = MainWindowSink::new(app.clone());
    let activation = ToastActivation {
        key: request.key.clone(),
        target: request.target.clone(),
    };
    let (clicked, clicked_tag) = (registry.clone(), tag.to_owned());
    toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
        move |_, _| {
            // Only the toast that still owns the slot navigates; a replaced one is gone from
            // the screen already.
            if lock(&clicked).release(&clicked_tag, registration) {
                activate(&sink, &activation);
            }
            Ok(())
        },
    ))?;
    let (dismissed, dismissed_tag) = (registry.clone(), tag.to_owned());
    toast.Dismissed(&TypedEventHandler::<
        ToastNotification,
        ToastDismissedEventArgs,
    >::new(move |_, _| {
        lock(&dismissed).release(&dismissed_tag, registration);
        Ok(())
    }))?;
    let (failed, failed_tag) = (registry.clone(), tag.to_owned());
    toast.Failed(
        &TypedEventHandler::<ToastNotification, ToastFailedEventArgs>::new(move |_, _| {
            lock(&failed).release(&failed_tag, registration);
            Ok(())
        }),
    )?;
    Ok(())
}

/// The installed identity (`space.ora.desktop`), or PowerShell's for a build run from `target`,
/// which has no registered identity and whose toasts Windows would otherwise drop.
fn app_id<R: Runtime>(app: &AppHandle<R>) -> String {
    let from_target = tauri::utils::platform::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .is_some_and(|dir| {
            dir.ends_with(Path::new("target").join("debug"))
                || dir.ends_with(Path::new("target").join("release"))
        });
    if from_target {
        POWERSHELL_APP_ID.to_owned()
    } else {
        app.config().identifier.clone()
    }
}
