//! Wires the Desktop update engine to the Tauri updater and registers the checks that drive it.

use super::artifact_store::UpdateArtifactStore;
use super::engine::{OfferedPackage, UpdateEngine, UpdateHost};
use super::job::UpdateJob;
use super::platform::{InstallSupport, install_support};
use super::verifier::UpdateVerifier;
use super::{DesktopUpdateStatus, UpdateError};
use ora_backend::Settings;
use ora_logging::ora_error;
use ora_scheduler::{CronHandle, DelayHandle, Scheduler};
use ora_utils::http::{HostProxy, HostProxyError, is_proxy_auth_failure};
use semver::Version;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tauri_plugin_updater::{Update, UpdaterExt};
use url::Url;

const UPDATE_EVENT: &str = "desktop-update-status-changed";
const INITIAL_CHECK_DELAY: Duration = Duration::from_secs(60);

/// Selects whether the Desktop composition root should register release update work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopUpdateMode {
    /// Register the delayed and recurring release update checks.
    Enabled,
    /// Keep commands available but do not perform network work in development builds.
    Disabled,
}

/// Drives update checks, downloads, recovery, and installation for the Desktop application.
#[derive(Clone)]
pub struct UpdateService {
    inner: Arc<UpdateServiceInner>,
}

struct UpdateServiceInner {
    engine: UpdateEngine<TauriUpdateHost, UpdateVerifier>,
    _scheduler: Scheduler,
    _initial_check: Mutex<Option<DelayHandle>>,
    _cron: Mutex<Option<CronHandle>>,
}

impl UpdateService {
    /// Creates the service, opens the recoverable artifact store, and registers update checks.
    pub fn start(
        app: AppHandle,
        settings: Settings,
        home_directory: &Path,
        timezone: chrono_tz::Tz,
        mode: DesktopUpdateMode,
    ) -> Result<Self, UpdateError> {
        let current =
            Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or_else(|_| Version::new(0, 0, 0));
        let artifacts = UpdateArtifactStore::open(home_directory, &current)?;
        let verifier = UpdateVerifier::from_app(&app)?;
        let scheduler = Scheduler::new(timezone);
        let service = Self {
            inner: Arc::new(UpdateServiceInner {
                engine: UpdateEngine::new(TauriUpdateHost { app, settings }, artifacts, verifier),
                _scheduler: scheduler.clone(),
                _initial_check: Mutex::new(None),
                _cron: Mutex::new(None),
            }),
        };

        if matches!(mode, DesktopUpdateMode::Enabled) {
            let delayed_service = service.clone();
            let initial = scheduler
                .schedule_after(INITIAL_CHECK_DELAY, async move {
                    delayed_service.check_and_download().await;
                })
                .map_err(UpdateError::Scheduler)?;
            let cron = scheduler
                .schedule_cron(UpdateJob::new(service.clone()))
                .map_err(UpdateError::Scheduler)?;
            *service
                .inner
                ._initial_check
                .lock()
                .expect("update initial handle mutex is not poisoned") = Some(initial);
            *service
                .inner
                ._cron
                .lock()
                .expect("update cron handle mutex is not poisoned") = Some(cron);
        }
        Ok(service)
    }

    /// Returns the latest status snapshot for a command or a freshly mounted frontend.
    pub fn status(&self) -> DesktopUpdateStatus {
        self.inner.engine.status()
    }

    /// Checks for a release and downloads it, keeping a still-verified ready package on failure.
    pub async fn check_and_download(&self) {
        self.inner.engine.check_and_download().await;
    }

    /// Installs the confirmed release, then restarts where the platform installer does not.
    pub async fn install(&self, version: &str) -> Result<(), UpdateError> {
        self.inner.engine.install(version).await?;
        // Windows hands control to the NSIS updater, which terminates this process itself; Linux
        // replaces the AppImage in place and has to be restarted here.
        #[cfg(target_os = "windows")]
        {
            Ok(())
        }
        #[cfg(target_os = "linux")]
        {
            self.inner.engine.host().app.restart()
        }
    }
}

/// The Tauri updater plugin, the packaged version, and the webview event bridge.
struct TauriUpdateHost {
    app: AppHandle,
    settings: Settings,
}

impl UpdateHost for TauriUpdateHost {
    type Release = RoutedUpdate;

    fn running_version(&self) -> Version {
        self.app.package_info().version.clone()
    }

    fn install_support(&self) -> InstallSupport {
        install_support()
    }

    async fn check(&self) -> Result<Option<RoutedUpdate>, UpdateError> {
        let policy = self
            .settings
            .network_proxy_policy()
            .await
            .map_err(|error| UpdateError::ProxySettings(error.to_string()))?;
        let config = updater_config(&self.app)?;
        preflight_proxy_targets(&policy, &config.endpoints)?;
        let route = policy.clone();
        let redirects = UpdateRedirects::default();
        let observed_redirects = redirects.clone();
        let updater = self
            .app
            .updater_builder()
            .no_proxy()
            .configure_client(move |builder| {
                let observed_redirects = observed_redirects.clone();
                crate::network_proxy::configure_client_with_redirects(
                    builder,
                    &route,
                    move |initial, target| observed_redirects.record(initial, target),
                )
            })
            .build()
            .map_err(UpdateError::Updater)?;
        updater
            .check()
            .await
            .map_err(|error| redirects.request_error(error, None))
            .map(|update| {
                update.map(|update| {
                    redirects.clear();
                    RoutedUpdate {
                        update,
                        policy,
                        redirects,
                    }
                })
            })
    }

    fn publish(&self, status: DesktopUpdateStatus) {
        if let Err(error) = self.app.emit(UPDATE_EVENT, status) {
            ora_error!(message = "failed to publish Desktop update status", error = %error);
        }
    }
}

/// Reads the release transport configuration from its Tauri source of truth.
fn updater_config(app: &AppHandle) -> Result<tauri_plugin_updater::Config, UpdateError> {
    let config = app
        .config()
        .plugins
        .0
        .get("updater")
        .ok_or(UpdateError::Updater(
            tauri_plugin_updater::Error::EmptyEndpoints,
        ))?;
    serde_json::from_value(config.clone()).map_err(|error| UpdateError::Updater(error.into()))
}

/// Tauri builds a client per fallback URL and reuses the client configuration for the package.
/// Keep hops by initial URL so an error retained from an earlier fallback is attributed correctly.
#[derive(Clone, Default)]
struct UpdateRedirects(Arc<Mutex<HashMap<Url, Url>>>);

impl UpdateRedirects {
    /// Remembers the newest attempted hop for this initial request.
    fn record(&self, initial: &Url, target: &Url) {
        self.0
            .lock()
            .expect("redirect records lock")
            .insert(initial.clone(), target.clone());
    }

    /// Discards observations after the transfer that produced them.
    fn clear(&self) {
        self.0.lock().expect("redirect records lock").clear();
    }

    /// Reqwest attaches the initial URL to connection errors from subsequent hops.
    fn request_error(
        &self,
        error: tauri_plugin_updater::Error,
        download_url: Option<&Url>,
    ) -> UpdateError {
        let redirects = std::mem::take(&mut *self.0.lock().expect("redirect records lock"));
        let tauri_plugin_updater::Error::Reqwest(error) = error else {
            return network_update_error(error);
        };
        // Tauri streams the package body through Reqwest, whose decoding errors can omit the URL.
        let initial = error
            .url()
            .or_else(|| download_url.filter(|_| error.is_decode()));
        let target = initial.map(|initial| {
            let mut initial = initial.clone();
            // The HTTP redirect policy receives the request URI, which excludes the fragment.
            initial.set_fragment(None);
            redirects.get(&initial).cloned().unwrap_or(initial)
        });
        let cause = network_update_error(error.without_url().into());
        match target {
            Some(mut target) => {
                let _ = target.set_username("");
                let _ = target.set_password(None);
                target.set_query(None);
                target.set_fragment(None);
                UpdateError::Request {
                    target: target.to_string(),
                    cause: Box::new(cause),
                }
            }
            None => cause,
        }
    }
}

/// Keeps the manifest's routing snapshot with the package that it offered.
#[derive(Clone)]
struct RoutedUpdate {
    update: Update,
    policy: HostProxy,
    redirects: UpdateRedirects,
}

impl OfferedPackage for RoutedUpdate {
    fn version(&self) -> &str {
        &self.update.version
    }

    fn target(&self) -> &str {
        &self.update.target
    }

    fn download_url(&self) -> &Url {
        &self.update.download_url
    }

    fn signature(&self) -> &str {
        &self.update.signature
    }

    fn raw_json(&self) -> &Value {
        &self.update.raw_json
    }

    async fn download(
        &self,
        on_chunk: impl FnMut(usize, Option<u64>) + Send,
    ) -> Result<Vec<u8>, UpdateError> {
        preflight_proxy_targets(&self.policy, [&self.update.download_url])?;
        self.update
            .download(on_chunk, || self.redirects.clear())
            .await
            .map_err(|error| {
                self.redirects
                    .request_error(error, Some(&self.update.download_url))
            })
    }

    fn install(&self, bytes: Vec<u8>) -> Result<(), UpdateError> {
        self.update.install(bytes).map_err(UpdateError::Updater)
    }
}

/// Rejects an unroutable manifest or package before the updater transport can connect.
fn preflight_proxy_targets<'a>(
    policy: &HostProxy,
    targets: impl IntoIterator<Item = &'a Url>,
) -> Result<(), UpdateError> {
    for url in targets {
        policy.route(url)?;
    }
    Ok(())
}

/// Reports proxy authentication failures without using a credential-bearing error URL.
fn network_update_error(error: tauri_plugin_updater::Error) -> UpdateError {
    if is_proxy_auth_failure(&error)
        || matches!(&error, tauri_plugin_updater::Error::Network(message)
        if message.starts_with("Download request failed with status: 407"))
    {
        return UpdateError::Proxy(HostProxyError::Authentication);
    }
    UpdateError::Updater(error)
}

#[cfg(test)]
mod proxy_tests {
    use super::*;
    use crate::update::{FailedOperation, state::RuntimeUpdateState};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    /// The updater status keeps the route failures produced by manifest and package preflight.
    #[test]
    fn updater_preflight_reasons_survive_in_the_failure_status() {
        let loopback = Url::parse("http://127.0.0.1/manifest").unwrap();
        let manifest = Url::parse("https://manifest.example.test/update.json").unwrap();
        let package = Url::parse("https://package.example.test/update.zip").unwrap();
        let manifest_policy = HostProxy::unavailable_system(HostProxyError::Automatic);
        let package_policy = HostProxy::unavailable_system(HostProxyError::SystemRead);
        for (result, expected) in [
            (
                preflight_proxy_targets(&manifest_policy, [&loopback, &manifest]),
                "automatic system proxy configuration (PAC/WPAD) is unsupported",
            ),
            (
                preflight_proxy_targets(&package_policy, [&package]),
                "could not read the system proxy settings",
            ),
        ] {
            let error = result.unwrap_err();
            let status = RuntimeUpdateState::<()>::after_failed_check(None, &error).status();
            assert!(matches!(
                status,
                DesktopUpdateStatus::Failed {
                    operation: FailedOperation::Check,
                    message,
                } if message == expected
            ));
        }
    }

    /// Mirrors the updater's ring initialization before building a test transport.
    fn client_for(policy: &HostProxy) -> updater_http::Client {
        let _ = rustls::crypto::ring::default_provider().install_default();
        crate::network_proxy::configure_client(updater_http::Client::builder(), policy)
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap()
    }

    /// Preserves the failing target across a real rejected CONNECT and excludes URL secrets.
    #[tokio::test]
    async fn updater_reports_the_failed_redirect_target() {
        let manifest = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let initial = format!(
            "http://{}/latest.json?initial=secret#fragment-secret",
            manifest.local_addr().unwrap()
        );
        let policy = HostProxy::manual(
            format!("http://{}", proxy.local_addr().unwrap())
                .parse()
                .unwrap(),
        );
        let redirects = UpdateRedirects::default();
        let observations = redirects.clone();
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = crate::network_proxy::configure_client_with_redirects(
            updater_http::Client::builder(),
            &policy,
            move |source, target| observations.record(source, target),
        )
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
        let (manifest_request, proxy_request, result) = tokio::time::timeout(
            Duration::from_secs(5),
            async {
                tokio::join!(
                    proxy_exchange(
                        manifest,
                        "HTTP/1.1 302 Found\r\nLocation: https://assets.example.test/update.zip?target=secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                    ),
                    proxy_exchange(
                        proxy,
                        "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                    ),
                    client.get(initial).send(),
                )
            },
        )
        .await
        .unwrap();
        assert!(manifest_request.starts_with("GET /latest.json?"));
        assert!(proxy_request.starts_with("CONNECT assets.example.test:443 "));
        let error = redirects.request_error(result.unwrap_err().into(), None);
        let diagnostic = ora_utils::error::error_chain(&error);
        assert!(
            diagnostic.contains("update request failed at https://assets.example.test/update.zip"),
            "{diagnostic}"
        );
        assert!(!diagnostic.contains("latest.json"), "{diagnostic}");
        assert!(!diagnostic.contains("secret"), "{diagnostic}");
    }

    /// A failure without a redirect reports its own origin and preserves proxy authentication.
    #[tokio::test]
    async fn updater_reports_the_initial_target_for_a_first_hop_failure() {
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let policy = HostProxy::manual(
            format!("http://{}", proxy.local_addr().unwrap())
                .parse()
                .unwrap(),
        );
        let redirects = UpdateRedirects::default();
        redirects.record(
            &Url::parse("https://previous.example.test/update.json").unwrap(),
            &Url::parse("https://unrelated.example.test/bundle.zip").unwrap(),
        );
        let client = client_for(&policy);
        let (request, result) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                proxy_exchange(
                    proxy,
                    "HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=ora\r\nContent-Length: 0\r\n\r\n".to_owned(),
                ),
                client
                    .get("https://manifest.example.test/latest.json?token=secret")
                    .send(),
            )
        })
        .await
        .unwrap();
        assert!(request.starts_with("CONNECT manifest.example.test:443 "));
        assert_eq!(
            ora_utils::error::error_chain(
                &redirects.request_error(result.unwrap_err().into(), None)
            ),
            "update request failed at https://manifest.example.test/latest.json: proxy authentication failed (HTTP 407)",
        );
    }

    /// Reports the redirected package even when the body error carries no URL.
    #[tokio::test]
    async fn updater_reports_the_target_of_an_interrupted_package_download() {
        let initial = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let destination = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url: Url = format!("http://{}/initial.zip", initial.local_addr().unwrap())
            .parse()
            .unwrap();
        let destination_url = format!(
            "http://{}/actual.zip?token=secret",
            destination.local_addr().unwrap()
        );
        let redirects = UpdateRedirects::default();
        let observations = redirects.clone();
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = crate::network_proxy::configure_client_with_redirects(
            updater_http::Client::builder(),
            &HostProxy::direct(),
            move |source, target| observations.record(source, target),
        )
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
        let (initial_request, destination_request, body_error) = tokio::time::timeout(
            Duration::from_secs(5),
            async {
                tokio::join!(
                    proxy_exchange(initial, format!(
                        "HTTP/1.1 302 Found\r\nLocation: {destination_url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )),
                    proxy_exchange(destination,
                        "HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nshort".to_owned(),
                    ),
                    async {
                        let mut response = client.get(url.clone()).send().await.unwrap();
                        assert_eq!(response.status(), 200);
                        loop {
                            match response.chunk().await {
                                Ok(Some(_)) => {}
                                Ok(None) => panic!("the fixture unexpectedly delivered the entire package"),
                                Err(error) => break error,
                            }
                        }
                    },
                )
            },
        )
        .await
        .unwrap();
        assert!(initial_request.starts_with("GET /initial.zip "));
        assert!(destination_request.starts_with("GET /actual.zip?"));
        assert!(body_error.is_decode() && body_error.url().is_none());
        let diagnostic =
            ora_utils::error::error_chain(&redirects.request_error(body_error.into(), Some(&url)));
        assert!(diagnostic.contains("/actual.zip:"), "{diagnostic}");
        assert!(!diagnostic.contains("secret"), "{diagnostic}");
    }

    /// Captures a request at the configured proxy and returns a controlled HTTP response.
    async fn proxy_exchange(listener: TcpListener, response: String) -> String {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(&mut socket);
        let mut request = String::new();
        reader.read_line(&mut request).await.unwrap();
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).await.unwrap() == 0 || header == "\r\n" {
                break;
            }
        }
        socket.write_all(response.as_bytes()).await.unwrap();
        request
    }

    /// The manifest hop reaches the proxy, then HTTPS to loopback starts TLS directly.
    #[tokio::test]
    async fn updater_client_reroutes_redirect_to_loopback() {
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let direct = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let policy = HostProxy::manual(
            format!("http://{}", proxy.local_addr().unwrap())
                .parse()
                .unwrap(),
        );
        let target = direct.local_addr().unwrap();
        let response = format!(
            "HTTP/1.1 302 Found\r\nLocation: https://{target}/package\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let client = client_for(&policy);
        let accept_direct = async {
            let (mut socket, _) = direct.accept().await.unwrap();
            assert_eq!(socket.read_u8().await.unwrap(), 0x16, "TLS handshake");
        };
        let (request, _, client_result) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                proxy_exchange(proxy, response),
                accept_direct,
                client
                    .get("http://manifest.example.test/update.json")
                    .send()
            )
        })
        .await
        .unwrap();
        assert!(request.starts_with("GET http://manifest.example.test/update.json "));
        assert!(
            client_result.is_err(),
            "fixture closes the socket during TLS"
        );
    }

    /// A direct listener stays untouched when either a package URL or a redirect cannot be routed.
    #[tokio::test]
    async fn updater_client_blocks_download_and_redirect_when_system_read_fails() {
        let direct = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let redirect = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = "package.example.test";
        let direct_address = direct.local_addr().unwrap();
        let package = format!("http://{host}:{}/package", direct_address.port());
        let manifest = format!("http://{}/update.json", redirect.local_addr().unwrap());
        let policy = HostProxy::unavailable_system(HostProxyError::SystemRead);
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client =
            crate::network_proxy::configure_client(updater_http::Client::builder(), &policy)
                .resolve(host, direct_address)
                .timeout(Duration::from_secs(3))
                .build()
                .unwrap();

        assert!(client.get(&package).send().await.unwrap_err().is_connect());
        let (request, response) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                proxy_exchange(
                    redirect,
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: {package}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    ),
                ),
                client.get(manifest).send(),
            )
        })
        .await
        .unwrap();
        assert!(request.starts_with("GET /update.json "));
        let error = response.unwrap_err();
        assert!(error.is_redirect());
        assert!(
            ora_utils::error::error_chain(&error)
                .contains("could not read the system proxy settings")
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), direct.accept())
                .await
                .is_err(),
            "the package origin must not receive a direct connection",
        );
    }

    /// The same updater transport reports an actual CONNECT 407 as a proxy auth failure.
    #[tokio::test]
    async fn updater_client_classifies_connect_407() {
        for version in ["HTTP/1.0", "HTTP/1.1"] {
            let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let policy = HostProxy::manual(
                format!("http://{}", proxy.local_addr().unwrap())
                    .parse()
                    .unwrap(),
            );
            let response = format!(
                "{version} 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=ora\r\nContent-Length: 0\r\n\r\n"
            );
            let client = client_for(&policy);
            let (request, result) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(
                    proxy_exchange(proxy, response),
                    client
                        .get("https://manifest.example.test/update.json")
                        .send()
                )
            })
            .await
            .unwrap();
            assert!(request.starts_with("CONNECT manifest.example.test:443 "));
            assert!(matches!(
                network_update_error(result.unwrap_err().into()),
                UpdateError::Proxy(HostProxyError::Authentication)
            ));
        }
        assert!(matches!(
            network_update_error(tauri_plugin_updater::Error::Network(
                "Download request failed with status: 407 Proxy Authentication Required".to_owned()
            )),
            UpdateError::Proxy(HostProxyError::Authentication)
        ));
    }
}
