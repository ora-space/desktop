//! Navigation, new-window, and download hook factories shared by both adapters.
//!
//! `WebviewBuilder` and `WebviewWindowBuilder` expose identical hook methods without a common
//! trait, so `SurfaceBuilder` is the minimal local glue that lets one `SurfaceHooks::attach`
//! serve both paths and guarantees the two mount targets enforce the same policy.

use crate::open_external::open_external_url_blocking;
use crate::surface::spec::SurfaceWebviewSpec;
use crate::surface::web_data::ResolvedWebData;
use ora_logging::{ora_info, ora_warn};
use ora_surface::{NavigationPolicy, WebviewLabel};
use ora_utils::http::redacted_for_log;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::webview::{DownloadEvent, NewWindowFeatures, NewWindowResponse};
use tauri::{Manager, Runtime, Url, Webview, WebviewWindowBuilder};

/// Opens a popup URL outside every Ora webview.
///
/// A popup that passes the allow list is still handed to the system browser rather than given a
/// webview of its own: Tauri's default `Allow` creates a window with no navigation, download, or
/// registry hooks, so the page could redirect anywhere afterwards and outlive the surface that
/// spawned it. Implementations only receive URLs the surface policy already accepted.
pub trait PopupOpener: Send + Sync + 'static {
    /// Opens `url` in the host's default browser; failures are reported, never retried.
    fn open(&self, url: &Url) -> Result<(), PopupOpenError>;
}

/// Reports that the host browser could not be launched for a popup URL.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct PopupOpenError(String);

/// The production opener: the same OS launch path as the `open_external_url` command.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemBrowserOpener;

impl PopupOpener for SystemBrowserOpener {
    fn open(&self, url: &Url) -> Result<(), PopupOpenError> {
        open_external_url_blocking(url.as_str()).map_err(|error| PopupOpenError(error.to_string()))
    }
}

/// Decides one `window.open` request from a surface page.
///
/// The answer is always `Deny` for the webview: an allowed URL leaves the Ora trust boundary via
/// the system browser, everything else is dropped and logged. A workbench page never needs a
/// second window: its only allowed URLs are its own assets, and opening them outside the page
/// would show a page without its bridge.
pub fn handle_popup<R: Runtime, P: PopupOpener>(
    policy: &NavigationPolicy,
    opener: &P,
    label: &WebviewLabel,
    url: &Url,
) -> NewWindowResponse<R> {
    let allowed = match policy {
        NavigationPolicy::RemoteSite { .. } => policy.allows(url),
        NavigationPolicy::WorkbenchAssets { .. } => false,
    };
    if allowed {
        if let Err(error) = opener.open(url) {
            ora_warn!(message = "surface popup could not open in the browser", label = %label, url = %redacted_for_log(url), error = %error);
        }
    } else {
        ora_info!(message = "surface popup denied", label = %label, url = %redacted_for_log(url));
    }
    NewWindowResponse::Deny
}

/// Receives download events from a surface webview and decides whether they proceed.
///
/// Implementations resolve the label through the registry (never trusting it as authority),
/// reserve destinations, and dispatch completions; the hook only forwards.
pub trait DownloadSink<R: Runtime>: Send + Sync + 'static {
    /// Handles one download event for the webview `label`; `page_url` is the page that
    /// triggered it when the runtime can report one.
    fn handle(&self, label: &WebviewLabel, page_url: Option<Url>, event: DownloadEvent<'_>)
    -> bool;
}

/// The builder methods both Tauri builders share, abstracted for static dispatch.
pub trait SurfaceBuilder<R: Runtime>: Sized {
    fn on_navigation<F: Fn(&Url) -> bool + Send + 'static>(self, handler: F) -> Self;
    fn on_new_window<F: Fn(Url, NewWindowFeatures) -> NewWindowResponse<R> + Send + 'static>(
        self,
        handler: F,
    ) -> Self;
    fn on_download<F: Fn(Webview<R>, DownloadEvent<'_>) -> bool + Send + Sync + 'static>(
        self,
        handler: F,
    ) -> Self;
    fn data_directory(self, directory: PathBuf) -> Self;
    fn initialization_script(self, script: &str) -> Self;
}

/// `WebviewBuilder` is only public with Tauri's `unstable` feature.
#[cfg(feature = "embedded-surfaces")]
impl<R: Runtime> SurfaceBuilder<R> for tauri::webview::WebviewBuilder<R> {
    fn on_navigation<F: Fn(&Url) -> bool + Send + 'static>(self, handler: F) -> Self {
        tauri::webview::WebviewBuilder::on_navigation(self, handler)
    }

    fn on_new_window<F: Fn(Url, NewWindowFeatures) -> NewWindowResponse<R> + Send + 'static>(
        self,
        handler: F,
    ) -> Self {
        tauri::webview::WebviewBuilder::on_new_window(self, handler)
    }

    fn on_download<F: Fn(Webview<R>, DownloadEvent<'_>) -> bool + Send + Sync + 'static>(
        self,
        handler: F,
    ) -> Self {
        tauri::webview::WebviewBuilder::on_download(self, handler)
    }

    fn data_directory(self, directory: PathBuf) -> Self {
        tauri::webview::WebviewBuilder::data_directory(self, directory)
    }

    fn initialization_script(self, script: &str) -> Self {
        tauri::webview::WebviewBuilder::initialization_script(self, script)
    }
}

impl<R: Runtime, M: Manager<R>> SurfaceBuilder<R> for WebviewWindowBuilder<'_, R, M> {
    fn on_navigation<F: Fn(&Url) -> bool + Send + 'static>(self, handler: F) -> Self {
        WebviewWindowBuilder::on_navigation(self, handler)
    }

    fn on_new_window<F: Fn(Url, NewWindowFeatures) -> NewWindowResponse<R> + Send + 'static>(
        self,
        handler: F,
    ) -> Self {
        WebviewWindowBuilder::on_new_window(self, handler)
    }

    fn on_download<F: Fn(Webview<R>, DownloadEvent<'_>) -> bool + Send + Sync + 'static>(
        self,
        handler: F,
    ) -> Self {
        WebviewWindowBuilder::on_download(self, handler)
    }

    fn data_directory(self, directory: PathBuf) -> Self {
        WebviewWindowBuilder::data_directory(self, directory)
    }

    fn initialization_script(self, script: &str) -> Self {
        WebviewWindowBuilder::initialization_script(self, script)
    }
}

/// The policy closures attached to one surface webview.
pub struct SurfaceHooks<D, P> {
    label: WebviewLabel,
    navigation: NavigationPolicy,
    downloads: Arc<D>,
    popups: Arc<P>,
}

impl<D, P> SurfaceHooks<D, P> {
    /// Bundles the label, navigation policy, download sink, and popup opener of one instance.
    pub fn new(
        label: WebviewLabel,
        navigation: NavigationPolicy,
        downloads: Arc<D>,
        popups: Arc<P>,
    ) -> Self {
        Self {
            label,
            navigation,
            downloads,
            popups,
        }
    }

    /// Installs the hooks on a builder of either kind. Popups inside the allow list are handed
    /// to the system browser; no popup ever becomes an Ora-hosted webview (see `handle_popup`).
    pub fn attach<R: Runtime, B: SurfaceBuilder<R>>(self, builder: B) -> B
    where
        D: DownloadSink<R>,
        P: PopupOpener,
    {
        let navigation = self.navigation.clone();
        let popups = self.navigation;
        let opener = self.popups;
        let downloads = self.downloads;
        let label = self.label;
        let navigation_label = label.clone();
        let popup_label = label.clone();
        builder
            .on_navigation(move |url| {
                let allowed = navigation.allows(url);
                // Denials are the only navigation outcome worth recording: a remote site that
                // silently stops working is otherwise impossible to diagnose from the logs.
                if !allowed {
                    ora_info!(message = "surface navigation denied", label = %navigation_label, url = %redacted_for_log(url));
                }
                allowed
            })
            .on_new_window(move |url, _features| {
                handle_popup(&popups, opener.as_ref(), &popup_label, &url)
            })
            .on_download(move |webview, event| {
                // The page URL decides the download disposition; a runtime that cannot report
                // it degrades to `None`, and the sink refuses such downloads.
                downloads.handle(&label, webview.url().ok(), event)
            })
    }
}

/// Applies the spec's web data mechanism and optional injected script to a builder of either
/// kind, so both mount targets configure the page identically.
pub fn apply_spec<R: Runtime, B: SurfaceBuilder<R>>(builder: B, spec: &SurfaceWebviewSpec) -> B {
    let builder = match &spec.web_data {
        ResolvedWebData::Directory(directory) => builder.data_directory(directory.clone()),
        ResolvedWebData::SharedDefault => builder,
    };
    match spec.initialization_script {
        Some(script) => builder.initialization_script(script),
        None => builder,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DownloadSink, NewWindowFeatures, NewWindowResponse, PopupOpenError, PopupOpener,
        SurfaceBuilder, SurfaceHooks, handle_popup,
    };
    use ora_logging::capture_trace_logging;
    use ora_plugin_manifest::Origin;
    use ora_surface::{NavigationPolicy, SurfaceInstanceId, WebviewLabel};
    use pretty_assertions::assert_eq;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use tauri::test::MockRuntime;
    use tauri::webview::DownloadEvent;
    use tauri::{Url, Webview};

    /// Records every URL handed to the browser instead of launching one.
    #[derive(Default)]
    struct RecordingOpener(Mutex<Vec<String>>);

    impl PopupOpener for RecordingOpener {
        fn open(&self, url: &Url) -> Result<(), PopupOpenError> {
            self.0.lock().expect("opener lock").push(url.to_string());
            Ok(())
        }
    }

    /// Builds a remote-site policy that trusts exactly `https://site.example`.
    fn policy() -> NavigationPolicy {
        NavigationPolicy::remote_site(vec![
            Origin::parse("https://site.example").expect("valid origin"),
        ])
    }

    fn label() -> WebviewLabel {
        WebviewLabel::remote(SurfaceInstanceId::new(1))
    }

    /// Verifies popups never become Ora webviews: an allowed URL goes to the browser and is
    /// denied, a disallowed URL is neither opened nor allowed.
    #[test]
    fn popups_are_denied_and_only_allowed_urls_reach_the_browser() {
        let opener = RecordingOpener::default();
        let allowed = Url::parse("https://site.example/skills/1").expect("url");
        let denied = Url::parse("https://evil.example/").expect("url");

        let responses = [&allowed, &denied]
            .into_iter()
            .map(|url| {
                matches!(
                    handle_popup::<MockRuntime, _>(&policy(), &opener, &label(), url),
                    NewWindowResponse::Deny
                )
            })
            .collect::<Vec<_>>();

        assert_eq!(
            (responses, opener.0.into_inner().expect("opener lock")),
            (
                vec![true, true],
                vec!["https://site.example/skills/1".to_owned()],
            ),
        );
    }

    /// Verifies a workbench page never opens a popup, even for its own allowed asset URLs.
    #[test]
    fn workbench_pages_never_open_popups() {
        let base = Url::parse("ora-plugin://localhost/7/").expect("url");
        let policy = NavigationPolicy::workbench_assets(base.clone());
        let opener = RecordingOpener::default();

        let denied = matches!(
            handle_popup::<MockRuntime, _>(&policy, &opener, &label(), &base),
            NewWindowResponse::Deny
        );

        assert_eq!(
            (denied, opener.0.into_inner().expect("opener lock")),
            (true, Vec::new())
        );
    }

    /// Fails to open every URL, so the warning path that formats the URL runs too.
    struct FailingOpener;

    impl PopupOpener for FailingOpener {
        fn open(&self, _url: &Url) -> Result<(), PopupOpenError> {
            Err(PopupOpenError("no browser".to_owned()))
        }
    }

    /// A popup URL's userinfo, query and fragment can carry one-time codes or signatures, and the
    /// denied and open-failed log lines are exported as-is, so neither may contain them. The
    /// allowed URL has no userinfo because the policy rejects one, which is what lets the
    /// open-failed line run at all.
    #[test]
    fn popup_log_lines_never_contain_userinfo_query_or_fragment() {
        let allowed = Url::parse("https://site.example/cb?code=ONE-TIME#sig-secret").expect("url");
        let denied = Url::parse("https://bob:pw-secret@evil.example/cb?code=ONE-TIME#sig-secret")
            .expect("url");

        let (_, logged) = capture_trace_logging(|| {
            handle_popup::<MockRuntime, _>(&policy(), &FailingOpener, &label(), &allowed);
            handle_popup::<MockRuntime, _>(
                &policy(),
                &RecordingOpener::default(),
                &label(),
                &denied,
            );
        });

        assert_eq!(
            ["bob", "pw-secret", "ONE-TIME", "sig-secret"]
                .into_iter()
                .filter(|secret| logged.contains(secret))
                .collect::<Vec<_>>(),
            Vec::<&str>::new(),
            "{logged}"
        );
        assert!(
            logged.contains("surface popup could not open in the browser"),
            "{logged}"
        );
        assert!(logged.contains("surface popup denied"), "{logged}");
        assert!(logged.contains("https://site.example/cb"), "{logged}");
        assert!(logged.contains("https://evil.example/cb"), "{logged}");
    }

    /// A builder with no webview behind it that keeps the navigation hook `attach` installs, so
    /// the closure can be called the way the runtime would.
    #[derive(Default)]
    struct HookCapture {
        navigation: Option<Box<dyn Fn(&Url) -> bool + Send>>,
    }

    impl SurfaceBuilder<MockRuntime> for HookCapture {
        fn on_navigation<F: Fn(&Url) -> bool + Send + 'static>(mut self, handler: F) -> Self {
            self.navigation = Some(Box::new(handler));
            self
        }

        fn on_new_window<
            F: Fn(Url, NewWindowFeatures) -> NewWindowResponse<MockRuntime> + Send + 'static,
        >(
            self,
            _handler: F,
        ) -> Self {
            self
        }

        fn on_download<
            F: Fn(Webview<MockRuntime>, DownloadEvent<'_>) -> bool + Send + Sync + 'static,
        >(
            self,
            _handler: F,
        ) -> Self {
            self
        }

        fn data_directory(self, _directory: PathBuf) -> Self {
            self
        }

        fn initialization_script(self, _script: &str) -> Self {
            self
        }
    }

    /// Refuses every download; the navigation hook never reaches it.
    struct RefusingSink;

    impl DownloadSink<MockRuntime> for RefusingSink {
        fn handle(
            &self,
            _label: &super::WebviewLabel,
            _page_url: Option<Url>,
            _event: DownloadEvent<'_>,
        ) -> bool {
            false
        }
    }

    /// A denied navigation is logged without the URL's userinfo, query or fragment, an allowed one
    /// is not logged at all, and the hook installed by `attach` returns the policy's answer.
    #[test]
    fn navigation_log_lines_never_contain_userinfo_query_or_fragment() {
        let hooks = SurfaceHooks::new(
            label(),
            policy(),
            Arc::new(RefusingSink),
            Arc::new(RecordingOpener::default()),
        );
        let navigation = hooks
            .attach::<MockRuntime, _>(HookCapture::default())
            .navigation
            .expect("attach installs the navigation hook");
        let allowed = Url::parse("https://site.example/next?code=ALLOWED-CODE").expect("url");
        let denied = Url::parse("https://bob:pw-secret@evil.example/cb?code=ONE-TIME#sig-secret")
            .expect("url");

        let (allowed_answer, allowed_logged) = capture_trace_logging(|| navigation(&allowed));
        let (denied_answer, logged) = capture_trace_logging(|| navigation(&denied));

        assert_eq!((allowed_answer, denied_answer), (true, false));
        // An allowed navigation is not recorded at all, so its query string cannot reach the log.
        assert_eq!(allowed_logged, "");
        assert_eq!(
            ["bob", "pw-secret", "ONE-TIME", "sig-secret"]
                .into_iter()
                .filter(|secret| logged.contains(secret))
                .collect::<Vec<_>>(),
            Vec::<&str>::new(),
            "{logged}"
        );
        assert!(logged.contains("surface navigation denied"), "{logged}");
        assert!(logged.contains("https://evil.example/cb"), "{logged}");
    }
}
