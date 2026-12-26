//! Wires the Desktop update engine to the Tauri updater and runs the checks that drive it.

use super::artifact_store::UpdateArtifactStore;
use super::engine::{CheckOutcome, OfferedPackage, UpdateEngine, UpdateHost};
use super::install_id::InstallId;
use super::platform::{InstallSupport, install_support};
use super::schedule::{CheckTimer, TICK_INTERVAL, TickDecision, random_unit};
use super::ticket::{DownloadReport, TicketAnswer, TicketClient, requires_ticket};
use super::verifier::UpdateVerifier;
use super::{DesktopUpdateStatus, UpdateError};
use ora_backend::{Backend, Settings, UpdateImpact, UpdateInstallAdmission};
use ora_logging::ora_error;
use ora_scheduler::{DelayHandle, Scheduler};
use ora_utils::http::{HostProxy, HostProxyError, is_proxy_auth_failure};
use semver::Version;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::time::SystemTime;
use tauri::{AppHandle, Emitter, Runtime};
use tauri_plugin_updater::{Update, UpdaterExt};
use url::Url;

const UPDATE_EVENT: &str = "desktop-update-status-changed";
/// The endpoint placeholder Ora fills in itself; the updater substitutes its own placeholders
/// (`{{target}}`, `{{arch}}`, `{{current_version}}`) afterwards.
const INSTALL_ID_PLACEHOLDER: &str = "{{install_id}}";
/// `Url` percent-encodes braces in a path, so a placeholder there has this spelling.
const ENCODED_INSTALL_ID_PLACEHOLDER: &str = "%7B%7Binstall_id%7D%7D";

/// Selects whether the Desktop composition root should register release update work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopUpdateMode {
    /// Run the staggered, roughly hourly release update checks.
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
    _ticks: Mutex<Option<DelayHandle>>,
    timer: Mutex<CheckTimer>,
    confirmation: Mutex<Option<ConfirmedWork>>,
    installation: Mutex<Option<UpdateInstallAdmission>>,
}

struct ConfirmedWork {
    version: String,
    generation: u64,
    token: String,
    impact: UpdateImpact,
}

/// The impact shown to a user and an opaque, process-local confirmation reference.
#[derive(serde::Serialize)]
pub struct UpdateConfirmation {
    impact: UpdateImpact,
    token: Option<String>,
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
                engine: UpdateEngine::new(
                    TauriUpdateHost {
                        app,
                        settings,
                        install_id: InstallId::new(home_directory),
                    },
                    artifacts,
                    verifier,
                ),
                _scheduler: scheduler.clone(),
                _ticks: Mutex::new(None),
                timer: Mutex::new(CheckTimer::starting_at(SystemTime::now(), random_unit())),
                confirmation: Mutex::new(None),
                installation: Mutex::new(None),
            }),
        };

        if matches!(mode, DesktopUpdateMode::Enabled) {
            // The loop holds the service weakly, so it ends with the service instead of keeping
            // it alive. Its phase is this process's start time, which differs on every client.
            let ticking = Arc::downgrade(&service.inner);
            let ticks = scheduler
                .schedule_after(TICK_INTERVAL, tick_loop(ticking))
                .map_err(UpdateError::Scheduler)?;
            *service
                .inner
                ._ticks
                .lock()
                .expect("update tick handle mutex is not poisoned") = Some(ticks);
        }
        Ok(service)
    }

    /// Starts the periodic check when the timer says it is due.
    async fn tick(&self) {
        let run = {
            let mut timer = self.lock_timer();
            match timer.tick(SystemTime::now(), random_unit()) {
                TickDecision::Check => Some(CheckRun::begin(&self.inner.timer, &mut timer)),
                TickDecision::Wait => None,
            }
        };
        if let Some(run) = run {
            self.run_check(run).await;
        }
    }

    /// Runs one check that `run` has already marked on the timer, and hands its outcome to the
    /// timer: a queued check is retried at the server's time by the same tick loop, so it shares
    /// the operation lock with every other check and no periodic check pre-empts it.
    async fn run_check(&self, mut run: CheckRun<'_>) {
        run.outcome = self.inner.engine.check_and_download().await;
    }

    /// Locks the timer that decides when the next periodic check runs.
    fn lock_timer(&self) -> std::sync::MutexGuard<'_, CheckTimer> {
        self.inner
            .timer
            .lock()
            .expect("update timer mutex is not poisoned")
    }

    /// Returns the latest status snapshot for a command or a freshly mounted frontend.
    pub fn status(&self) -> DesktopUpdateStatus {
        self.inner.engine.status()
    }

    /// Checks for a release and downloads it, keeping a still-verified ready package on failure.
    ///
    /// A manual check restarts the periodic interval like any other, so the next scheduled check
    /// does not follow right after it.
    pub async fn check_and_download(&self) {
        let run = CheckRun::begin(&self.inner.timer, &mut self.lock_timer());
        self.run_check(run).await;
    }

    /// Establishes a version-bound work confirmation without acquiring installation admission.
    pub fn prepare_confirmation(
        &self,
        version: &str,
        backend: &Backend,
    ) -> Result<UpdateConfirmation, UpdateError> {
        let generation = self.inner.engine.confirmation_generation(version)?;
        let impact = backend.update_impact();
        let mut confirmation = self
            .inner
            .confirmation
            .lock()
            .expect("update confirmation mutex is not poisoned");
        if matches!(impact, UpdateImpact::Unknown) {
            *confirmation = None;
            return Ok(UpdateConfirmation {
                impact,
                token: None,
            });
        }
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| UpdateError::ImpactChanged)?;
        let token = format!("{:032x}", u128::from_le_bytes(bytes));
        *confirmation = Some(ConfirmedWork {
            version: version.to_owned(),
            generation,
            token: token.clone(),
            impact: impact.clone(),
        });
        Ok(UpdateConfirmation {
            impact,
            token: Some(token),
        })
    }

    /// Installs the confirmed release, then restarts where the platform installer does not.
    pub async fn install(
        &self,
        version: &str,
        token: &str,
        backend: &Backend,
    ) -> Result<(), UpdateError> {
        let permit = self
            .inner
            .engine
            .install_with_admission(version, || {
                let mut confirmation = self
                    .inner
                    .confirmation
                    .lock()
                    .expect("update confirmation mutex is not poisoned");
                if !confirmation.as_ref().is_some_and(|item| {
                    item.version == version
                        && item.token == token
                        && item.generation == self.inner.engine.current_offer_generation()
                }) {
                    return Err(UpdateError::ImpactChanged);
                }
                let stored = confirmation.take().ok_or(UpdateError::ImpactChanged)?;
                backend
                    .try_install_update(&stored.impact)
                    .ok_or(UpdateError::ImpactChanged)
            })
            .await?;
        // Installation succeeded; keep the permit until the platform actually exits this process.
        *self
            .inner
            .installation
            .lock()
            .expect("update installation mutex is not poisoned") = Some(permit);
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

/// Compares the clock with the next due check once per tick until the service is gone.
async fn tick_loop(service: Weak<UpdateServiceInner>) {
    loop {
        let Some(inner) = service.upgrade() else {
            return;
        };
        UpdateService { inner }.tick().await;
        tokio::time::sleep(TICK_INTERVAL).await;
    }
}

/// Marks one check as running on the timer, and chooses the next check when it ends.
///
/// Ending on drop keeps the timer counting correctly even if the check's future is dropped
/// before it completes, which would otherwise hold every later tick back; such a check counts as
/// settled.
struct CheckRun<'a> {
    timer: &'a Mutex<CheckTimer>,
    outcome: CheckOutcome,
}

impl<'a> CheckRun<'a> {
    /// Records the start under the caller's lock on the same timer.
    fn begin(timer: &'a Mutex<CheckTimer>, locked: &mut CheckTimer) -> Self {
        locked.begin();
        Self {
            timer,
            outcome: CheckOutcome::Settled,
        }
    }
}

impl Drop for CheckRun<'_> {
    fn drop(&mut self) {
        self.timer
            .lock()
            .expect("update timer mutex is not poisoned")
            .finish(SystemTime::now(), random_unit(), self.outcome);
    }
}

/// The Tauri updater plugin, the packaged version, and the webview event bridge.
struct TauriUpdateHost {
    app: AppHandle,
    settings: Settings,
    install_id: InstallId,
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
        check_routed_update(&self.app, policy, &self.install_id).await
    }

    fn publish(&self, status: DesktopUpdateStatus) {
        if let Err(error) = self.app.emit(UPDATE_EVENT, status) {
            ora_error!(message = "failed to publish Desktop update status", error = %error);
        }
    }
}

/// Checks the configured manifests and carries this check's routing policy into the package.
async fn check_routed_update<R: Runtime>(
    app: &AppHandle<R>,
    policy: HostProxy,
    install_id: &InstallId,
) -> Result<Option<RoutedUpdate>, UpdateError> {
    let config = updater_config(app)?;
    let ExpandedEndpoints {
        endpoints,
        install_id,
    } = expand_install_id(&config.endpoints, install_id)?;
    preflight_proxy_targets(&policy, &endpoints)?;
    // An internal build has exactly one endpoint, whose server also issues the tickets.
    let ticket_endpoint = endpoints.first().cloned();
    let route = policy.clone();
    let redirects = UpdateRedirects::default();
    let observed_redirects = redirects.clone();
    let updater = app
        .updater_builder()
        .endpoints(endpoints)
        .map_err(UpdateError::Updater)?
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
    let Some(update) = updater
        .check()
        .await
        .map_err(|error| redirects.request_error(error, None))?
    else {
        return Ok(None);
    };
    redirects.clear();
    let tickets = if requires_ticket(&update.raw_json) {
        // The id is sent only where the endpoint asked for it; a build that never asked cannot
        // take part in admission, which is a packaging mistake rather than a reason to send it.
        let install_id = install_id.ok_or_else(|| {
            UpdateError::TicketEndpoint("the update endpoint has no {{install_id}}".to_owned())
        })?;
        let endpoint = ticket_endpoint.ok_or(UpdateError::Updater(
            tauri_plugin_updater::Error::EmptyEndpoints,
        ))?;
        Some(TicketClient::new(&endpoint, install_id, &policy)?)
    } else {
        None
    };
    Ok(Some(RoutedUpdate {
        update,
        policy,
        redirects,
        tickets,
    }))
}

/// Fills this installation's id into endpoints that ask for it.
///
/// The id is read, and created on first use, only when an endpoint carries the placeholder, so
/// builds that check the public manifest never create it.
fn expand_install_id(
    endpoints: &[Url],
    install_id: &InstallId,
) -> Result<ExpandedEndpoints, UpdateError> {
    let mut resolved: Option<String> = None;
    let endpoints = endpoints
        .iter()
        .map(|endpoint| {
            let text = endpoint.as_str();
            if !text.contains(INSTALL_ID_PLACEHOLDER)
                && !text.contains(ENCODED_INSTALL_ID_PLACEHOLDER)
            {
                return Ok(endpoint.clone());
            }
            let id = resolved.get_or_insert_with(|| install_id.get());
            text.replace(ENCODED_INSTALL_ID_PLACEHOLDER, id)
                .replace(INSTALL_ID_PLACEHOLDER, id)
                .parse()
                .map_err(|error: url::ParseError| UpdateError::Updater(error.into()))
        })
        .collect::<Result<_, _>>()?;
    Ok(ExpandedEndpoints {
        endpoints,
        install_id: resolved,
    })
}

/// The endpoints of one check, and the installation id they carry, if any asked for it.
#[derive(Debug, PartialEq, Eq)]
struct ExpandedEndpoints {
    endpoints: Vec<Url>,
    install_id: Option<String>,
}

/// Reads the release transport configuration from its Tauri source of truth.
fn updater_config<R: Runtime>(
    app: &AppHandle<R>,
) -> Result<tauri_plugin_updater::Config, UpdateError> {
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
    /// The offering server's ticket endpoints, present when its manifest requires a ticket.
    tickets: Option<TicketClient>,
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

    async fn request_ticket(&self) -> Result<TicketAnswer, UpdateError> {
        // The server names packages by OS and architecture (`windows-x86_64`), while the
        // updater's own `target` is the OS alone.
        let target = tauri_plugin_updater::target().unwrap_or_else(|| self.update.target.clone());
        self.ticket_client()?
            .request(&self.update.version, &target)
            .await
    }

    async fn report_ticket(
        &self,
        ticket: &str,
        report: &DownloadReport,
    ) -> Result<(), UpdateError> {
        self.ticket_client()?.report(ticket, report).await
    }
}

impl RoutedUpdate {
    /// The ticket endpoints, which a check sets up whenever the manifest requires a ticket.
    fn ticket_client(&self) -> Result<&TicketClient, UpdateError> {
        self.tickets.as_ref().ok_or_else(|| {
            UpdateError::TicketAnswer("no ticket endpoint for this release".to_owned())
        })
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
    use crate::update::FailedOperation;
    use crate::update::tests::{TestVerifier, open_store};
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use std::time::Duration;
    use tauri::test::{MockRuntime, mock_builder, mock_context, noop_assets};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    const PROXY_AUTH_CHALLENGE: &str = "HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Negotiate\r\nProxy-Authenticate: NTLM\r\nProxy-Authenticate: Basic realm=ora\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    /// A routable loopback manifest does not hide a later unroutable manifest.
    #[test]
    fn proxy_preflight_checks_later_manifest_targets() {
        let loopback = Url::parse("http://127.0.0.1/update.json").unwrap();
        let remote = Url::parse("https://manifest.example.test/update.json").unwrap();
        let policy = HostProxy::unavailable_system(HostProxyError::Automatic);

        preflight_proxy_targets(&policy, [&loopback]).unwrap();
        assert!(matches!(
            preflight_proxy_targets(&policy, [&loopback, &remote]),
            Err(UpdateError::Proxy(HostProxyError::Automatic))
        ));
    }

    /// Supplies a deterministic OS policy and records the actual engine publications.
    struct ProxyTestHost {
        app: AppHandle<MockRuntime>,
        policy: HostProxy,
        install_id: InstallId,
        published: Mutex<Vec<DesktopUpdateStatus>>,
    }

    impl UpdateHost for ProxyTestHost {
        type Release = RoutedUpdate;

        /// Keeps the locally served manifest newer than the running build.
        fn running_version(&self) -> Version {
            self.app.package_info().version.clone()
        }

        /// Reaches package download regardless of the platform running the tests.
        fn install_support(&self) -> InstallSupport {
            InstallSupport::SelfUpdating
        }

        /// Runs the production manifest transport with the fixture's proxy policy.
        async fn check(&self) -> Result<Option<RoutedUpdate>, UpdateError> {
            check_routed_update(&self.app, self.policy.clone(), &self.install_id).await
        }

        /// Captures the same status values the Desktop host forwards to its webview.
        fn publish(&self, status: DesktopUpdateStatus) {
            self.published.lock().unwrap().push(status);
        }
    }

    /// Runs a genuine Tauri manifest check and returns what the update engine published.
    async fn published_proxy_statuses(
        manifest_url: &str,
        policy: HostProxy,
    ) -> Vec<DesktopUpdateStatus> {
        let home = tempfile::tempdir().unwrap();
        published_statuses_in(home.path(), manifest_url, policy).await
    }

    /// Runs `published_proxy_statuses` with the Ora home at `home`.
    async fn published_statuses_in(
        home: &Path,
        manifest_url: &str,
        policy: HostProxy,
    ) -> Vec<DesktopUpdateStatus> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut context = mock_context(noop_assets());
        context.config_mut().plugins.0.insert(
            "updater".to_owned(),
            json!({
                "endpoints": [manifest_url],
                "pubkey": "",
                "dangerousInsecureTransportProtocol": true,
            }),
        );
        let app = mock_builder()
            .plugin(tauri_plugin_updater::Builder::new().build())
            .build(context)
            .unwrap();
        let engine = UpdateEngine::new(
            ProxyTestHost {
                app: app.handle().clone(),
                policy,
                install_id: InstallId::new(home),
                published: Mutex::default(),
            },
            open_store(home),
            TestVerifier,
        );
        engine.check_and_download().await;
        let published = std::mem::take(&mut *engine.host().published.lock().unwrap());
        assert_eq!(published.last(), Some(&engine.status()));
        published
    }

    /// Serves the updater a newer release with a package at the fixture's chosen URL.
    fn updater_manifest_response(package_url: &str) -> String {
        let body = json!({
            "version": "9.9.9",
            "url": package_url,
            "signature": "fixture",
        })
        .to_string();
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    /// The manifest request carries the persisted installation id in place of its placeholder,
    /// next to the updater's own placeholders.
    #[tokio::test]
    async fn manifest_request_carries_the_installation_id() {
        let manifest = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/latest?install={{{{install_id}}}}&current={{{{current_version}}}}",
            manifest.local_addr().unwrap()
        );
        let request = tokio::spawn(proxy_exchange(
            manifest,
            "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_owned(),
        ));
        let home = tempfile::tempdir().unwrap();
        let published = published_statuses_in(home.path(), &url, HostProxy::direct()).await;
        let id = std::fs::read_to_string(home.path().join("install-id")).unwrap();
        let request_line = request.await.unwrap().lines().next().unwrap().to_owned();
        assert_eq!(
            (published, request_line),
            (
                vec![DesktopUpdateStatus::Checking, DesktopUpdateStatus::Current],
                format!("GET /latest?install={id}&current=0.1.0 HTTP/1.1"),
            )
        );
    }

    /// Endpoints without the placeholder are left alone and never create the id.
    #[test]
    fn endpoints_without_the_placeholder_do_not_create_an_id() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = Url::parse("https://updates.example.com/latest.json").unwrap();
        let expanded = expand_install_id(
            std::slice::from_ref(&endpoint),
            &InstallId::new(home.path()),
        );
        assert_eq!(
            (expanded.unwrap(), home.path().join("install-id").exists()),
            (
                ExpandedEndpoints {
                    endpoints: vec![endpoint],
                    install_id: None,
                },
                false
            )
        );
    }

    /// An encoded placeholder in a path is filled in like a query placeholder.
    #[test]
    fn a_path_placeholder_is_filled_in() {
        let home = tempfile::tempdir().unwrap();
        let install_id = InstallId::new(home.path());
        let endpoint = Url::parse("https://updates.example.com/{{install_id}}/latest").unwrap();
        let expanded = expand_install_id(&[endpoint], &install_id).unwrap();
        let id = install_id.get();
        assert_eq!(
            expanded,
            ExpandedEndpoints {
                endpoints: vec![
                    Url::parse(&format!("https://updates.example.com/{id}/latest")).unwrap()
                ],
                install_id: Some(id),
            }
        );
    }

    /// A manifest that requires a ticket from an endpoint without `{{install_id}}` fails the
    /// check as a configuration error, without creating or sending an id.
    #[tokio::test]
    async fn a_ticket_without_an_install_id_placeholder_fails_without_creating_one() {
        let manifest = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", manifest.local_addr().unwrap());
        let body = json!({
            "version": "9.9.9",
            "url": format!("{origin}/package.bin"),
            "signature": "fixture",
            "download": { "ticket": true },
        })
        .to_string();
        let request = tokio::spawn(proxy_exchange(
            manifest,
            http_response("200 OK", "application/json", &body),
        ));
        let home = tempfile::tempdir().unwrap();
        let published = published_statuses_in(
            home.path(),
            &format!("{origin}/api/v2/desktop-updates/latest"),
            HostProxy::direct(),
        )
        .await;
        request.await.unwrap();
        assert_eq!(
            (published, home.path().join("install-id").exists()),
            (
                vec![
                    DesktopUpdateStatus::Checking,
                    DesktopUpdateStatus::Failed {
                        operation: FailedOperation::Check,
                        message: "the update endpoint cannot request download tickets: the update endpoint has no {{install_id}}".to_owned(),
                    },
                ],
                false,
            )
        );
    }

    /// Reads one request with its body, answers it, and returns the request line and body.
    async fn exchange_with_body(listener: &TcpListener, response: String) -> (String, String) {
        let (socket, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(socket);
        let head = read_request(&mut reader).await;
        let length = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())?
            })
            .unwrap_or(0);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await.unwrap();
        reader
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .unwrap();
        (
            head.lines().next().unwrap().to_owned(),
            String::from_utf8(body).unwrap(),
        )
    }

    /// Frames a body as a complete HTTP response that closes its connection.
    fn http_response(status: &str, content_type: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    /// Against a real updater, a manifest that requires a ticket makes Desktop ask the endpoint's
    /// server for one before downloading, then report the download it admitted. The package URL
    /// points at the server, which redirects to the stored package as an update server does after
    /// checking the ticket. The fixture's package fails the updater's signature check, which the
    /// report names as such.
    #[tokio::test]
    async fn a_ticket_is_requested_before_the_download_and_reported_after_it() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let endpoint = format!("{origin}/api/v2/desktop-updates/latest?install={{{{install_id}}}}");
        let manifest = json!({
            "version": "9.9.9",
            "url": format!("{origin}/api/v2/desktop-updates/download?version=9.9.9"),
            "signature": "fixture",
            "download": { "ticket": true },
        })
        .to_string();
        let package = "x".repeat(2048);
        let serve = tokio::spawn(async move {
            let mut requests = Vec::new();
            for response in [
                http_response("200 OK", "application/json", &manifest),
                http_response(
                    "200 OK",
                    "application/json",
                    r#"{"status":"granted","ticket":"t_1","expiresAt":"2026-12-26T10:10:00Z"}"#,
                ),
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: {origin}/package.bin\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                ),
                http_response("200 OK", "application/octet-stream", &package),
                "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_owned(),
            ] {
                requests.push(exchange_with_body(&server, response).await);
            }
            requests
        });
        let home = tempfile::tempdir().unwrap();
        let published = tokio::time::timeout(
            Duration::from_secs(10),
            published_statuses_in(home.path(), &endpoint, HostProxy::direct()),
        )
        .await
        .unwrap();
        let requests = serve.await.unwrap();
        let id = std::fs::read_to_string(home.path().join("install-id")).unwrap();
        let target = tauri_plugin_updater::target().unwrap();
        let report: Value = serde_json::from_str(&requests[4].1).unwrap();

        assert_eq!(
            (
                requests[..4].to_vec(),
                requests[4].0.clone(),
                report["result"].clone(),
                report["bytes"].clone(),
                report["error"].clone(),
                matches!(published.last(), Some(DesktopUpdateStatus::Failed { .. })),
            ),
            (
                vec![
                    (
                        format!("GET /api/v2/desktop-updates/latest?install={id} HTTP/1.1"),
                        String::new(),
                    ),
                    (
                        "POST /api/v2/desktop-updates/tickets HTTP/1.1".to_owned(),
                        json!({ "install": id, "version": "9.9.9", "target": target }).to_string(),
                    ),
                    (
                        "GET /api/v2/desktop-updates/download?version=9.9.9 HTTP/1.1".to_owned(),
                        String::new(),
                    ),
                    ("GET /package.bin HTTP/1.1".to_owned(), String::new()),
                ],
                "POST /api/v2/desktop-updates/tickets/t_1/report HTTP/1.1".to_owned(),
                json!("failed"),
                json!(2048),
                json!("signature"),
                true,
            )
        );
    }

    /// An unroutable manifest publishes the specific cause without announcing a download.
    #[tokio::test]
    async fn manifest_proxy_preflight_publishes_failure() {
        let published = published_proxy_statuses(
            "https://manifest.example.test/update.json",
            HostProxy::unavailable_system(HostProxyError::Automatic),
        )
        .await;
        assert_eq!(
            published,
            vec![
                DesktopUpdateStatus::Checking,
                DesktopUpdateStatus::Failed {
                    operation: FailedOperation::Check,
                    message: "automatic system proxy configuration (PAC/WPAD) is unsupported"
                        .to_owned(),
                },
            ]
        );
    }

    /// A loopback manifest succeeds, but its unroutable package publishes the package failure.
    #[tokio::test]
    async fn package_proxy_preflight_publishes_failure_after_manifest() {
        let manifest = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/update.json", manifest.local_addr().unwrap());
        let response = updater_manifest_response("https://package.example.test/update.zip");
        let request = tokio::spawn(proxy_exchange(manifest, response));
        let published = tokio::time::timeout(
            Duration::from_secs(5),
            published_proxy_statuses(
                &url,
                HostProxy::unavailable_system(HostProxyError::SystemRead),
            ),
        )
        .await
        .unwrap();
        assert_eq!(
            published,
            vec![
                DesktopUpdateStatus::Checking,
                DesktopUpdateStatus::Downloading {
                    version: "9.9.9".to_owned(),
                    downloaded: 0,
                    total: None,
                },
                DesktopUpdateStatus::Failed {
                    operation: FailedOperation::Check,
                    message: "could not read the system proxy settings".to_owned(),
                },
            ]
        );
        let request = tokio::time::timeout(Duration::from_secs(5), request)
            .await
            .unwrap()
            .unwrap();
        assert!(request.starts_with("GET /update.json "));
    }

    /// The real package download sends Basic once and publishes a redacted failure.
    #[tokio::test]
    async fn package_407_publishes_an_authentication_failure() {
        assert_package_stops_after_407(ProxyCredentials::Basic).await;
    }

    /// The actual updater check publishes the redirected manifest target without URL secrets.
    #[tokio::test]
    async fn manifest_redirect_failure_is_published_with_a_sanitized_target() {
        let manifest = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let manifest_url = format!("http://{}/update.json", manifest.local_addr().unwrap());
        let (published, manifest_request) =
            tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(
                    published_proxy_statuses(&manifest_url, HostProxy::direct()),
                    proxy_exchange(manifest, String::from(
                        "HTTP/1.1 302 Found\r\nLocation: https://test-user:test-password@manifest.example.test/update.json?token=test-token#test-fragment\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )),
                )
            })
            .await
            .unwrap();
        assert!(manifest_request.starts_with("GET /update.json "));
        let [
            DesktopUpdateStatus::Checking,
            DesktopUpdateStatus::Failed { operation, message },
        ] = published.as_slice()
        else {
            panic!("the credential-bearing redirect did not fail: {published:?}");
        };
        assert_eq!(*operation, FailedOperation::Check);
        assert!(
            message.starts_with(
                "update request failed at https://manifest.example.test/update.json: "
            ),
            "{message}"
        );
        assert!(message.contains("unsafe HTTP redirect"), "{message}");
        for secret in ["test-user", "test-password", "test-token", "test-fragment"] {
            assert!(!message.contains(secret), "{message}");
        }
    }

    /// The actual package download reports the final target when a redirected body is truncated.
    #[tokio::test]
    async fn package_redirect_body_failure_is_published_with_a_sanitized_target() {
        let manifest = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let package = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let destination = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let manifest_url = format!("http://{}/update.json", manifest.local_addr().unwrap());
        let package_url = format!("http://{}/initial.zip", package.local_addr().unwrap());
        let download_address = destination.local_addr().unwrap();
        let (published, manifest_request, package_request, download_request) =
            tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(
                    published_proxy_statuses(&manifest_url, HostProxy::direct()),
                    proxy_exchange(manifest, updater_manifest_response(&package_url)),
                    proxy_exchange(package, format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{download_address}/actual.zip?token=test-token#test-fragment\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )),
                    proxy_exchange(destination, String::from(
                        "HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nshort",
                    )),
                )
            })
            .await
            .unwrap();
        assert!(manifest_request.starts_with("GET /update.json "));
        assert!(package_request.starts_with("GET /initial.zip "));
        assert!(download_request.starts_with("GET /actual.zip?"));
        assert!(matches!(
            published.first(),
            Some(DesktopUpdateStatus::Checking)
        ));
        assert!(matches!(
            published.get(1),
            Some(DesktopUpdateStatus::Downloading { .. })
        ));
        let Some(DesktopUpdateStatus::Failed { operation, message }) = published.last() else {
            panic!("the truncated download did not fail: {published:?}");
        };
        assert_eq!(*operation, FailedOperation::Check);
        assert!(
            message.starts_with(&format!(
                "update request failed at http://{download_address}/actual.zip: "
            )),
            "{message}"
        );
        assert!(!message.contains("test-token"), "{message}");
        assert!(!message.contains("test-fragment"), "{message}");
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
        let direct = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = direct.local_addr().unwrap();
        let _ = tokio::try_join!(tokio::net::TcpStream::connect(address), direct.accept()).unwrap();
        let host = "manifest.example.test";
        let authority = format!("{host}:{}", address.port());
        let (userinfo, expected_auth_headers) = ProxyCredentials::Basic.fixture();
        let policy = HostProxy::manual(
            format!("http://{userinfo}{}", proxy.local_addr().unwrap())
                .parse()
                .unwrap(),
        );
        let redirects = UpdateRedirects::default();
        redirects.record(
            &Url::parse("https://previous.example.test/update.json").unwrap(),
            &Url::parse("https://unrelated.example.test/bundle.zip").unwrap(),
        );
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client =
            crate::network_proxy::configure_client(updater_http::Client::builder(), &policy)
                .resolve(host, address)
                .timeout(Duration::from_secs(3))
                .build()
                .unwrap();
        let (request, result) = tokio::time::timeout(Duration::from_secs(5), async {
            let (check_finished, check_done) = tokio::sync::oneshot::channel();
            tokio::join!(observe_proxy_407(&proxy, &direct, check_done), async {
                let result = client
                    .get(format!("https://{authority}/latest.json?token=secret"))
                    .send()
                    .await;
                check_finished.send(()).unwrap();
                result
            },)
        })
        .await
        .unwrap();
        assert!(request.starts_with(&format!("CONNECT {authority} ")));
        assert_eq!(
            proxy_auth_headers(&request).as_slice(),
            expected_auth_headers
        );
        assert_eq!(
            ora_utils::error::error_chain(
                &redirects.request_error(result.unwrap_err().into(), None)
            ),
            format!(
                "update request failed at https://{authority}/latest.json: proxy authentication failed (HTTP 407)"
            ),
        );
    }

    /// Checks the production manifest entry and its published failure in both credential modes.
    #[tokio::test]
    async fn manifest_407_publishes_an_authentication_failure() {
        for credentials in [ProxyCredentials::Basic, ProxyCredentials::Absent] {
            let origin = observable_non_loopback_origin().await;
            let address = origin.local_addr().unwrap();
            let manifest_url = format!("https://{address}/latest.json");
            let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (userinfo, expected_auth_headers) = credentials.fixture();
            let policy = HostProxy::manual(
                format!("http://{userinfo}{}", proxy.local_addr().unwrap())
                    .parse()
                    .unwrap(),
            );
            let (request, published) = tokio::time::timeout(Duration::from_secs(5), async {
                let (check_finished, check_done) = tokio::sync::oneshot::channel();
                tokio::join!(observe_proxy_407(&proxy, &origin, check_done), async {
                    let statuses = published_proxy_statuses(
                        &format!("{manifest_url}?token=fixture-token"),
                        policy,
                    )
                    .await;
                    check_finished.send(()).unwrap();
                    statuses
                })
            })
            .await
            .unwrap();
            assert!(request.starts_with(&format!("CONNECT {address} ")));
            assert_eq!(
                proxy_auth_headers(&request).as_slice(),
                expected_auth_headers
            );
            assert_eq!(
                published,
                vec![
                    DesktopUpdateStatus::Checking,
                    DesktopUpdateStatus::Failed {
                        operation: FailedOperation::Check,
                        message: format!(
                            "update request failed at {manifest_url}: proxy authentication failed (HTTP 407)"
                        ),
                    },
                ],
            );
        }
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
        let (socket, _) = listener.accept().await.unwrap();
        reply_to_request(socket, &response).await
    }

    /// Responds on an accepted connection while leaving listener ownership with the fixture.
    async fn reply_to_request(socket: tokio::net::TcpStream, response: &str) -> String {
        let mut reader = BufReader::new(socket);
        let request = read_request(&mut reader).await;
        reader
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .unwrap();
        request
    }

    /// Leaves buffered bytes available so fixtures can observe requests on a persistent tunnel.
    async fn read_request(reader: &mut BufReader<tokio::net::TcpStream>) -> String {
        let mut request = String::new();
        reader.read_line(&mut request).await.unwrap();
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).await.unwrap() == 0 || header == "\r\n" {
                break;
            }
            request.push_str(&header);
        }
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

    /// The package download stops at a multi-scheme 407 without authenticating or going direct.
    #[tokio::test]
    async fn updater_package_407_never_contacts_direct_origin() {
        assert_package_stops_after_407(ProxyCredentials::Absent).await;
    }

    /// Selects what the first package CONNECT should send to the proxy.
    enum ProxyCredentials {
        Absent,
        Basic,
    }

    impl ProxyCredentials {
        /// Supplies the proxy URL userinfo and independently expected wire header.
        fn fixture(self) -> (&'static str, &'static [&'static str]) {
            match self {
                Self::Absent => ("", &[]),
                Self::Basic => (
                    "fixture-user:fixture-password@",
                    &["Basic Zml4dHVyZS11c2VyOmZpeHR1cmUtcGFzc3dvcmQ="],
                ),
            }
        }
    }

    /// Checks every possible retry or fallback path until the operation has settled.
    async fn observe_proxy_407(
        proxy: &TcpListener,
        origin: &TcpListener,
        operation_done: tokio::sync::oneshot::Receiver<()>,
    ) -> String {
        let (socket, _) = proxy.accept().await.unwrap();
        let mut reader = BufReader::new(socket);
        let request = read_request(&mut reader).await;
        // HTTP/1.1 keeps this connection open unless the client closes it.
        let challenge = PROXY_AUTH_CHALLENGE.replace("Connection: close\r\n", "");
        reader
            .get_mut()
            .write_all(challenge.as_bytes())
            .await
            .unwrap();
        tokio::select! {
            // Check for traffic before accepting an elapsed observation window.
            biased;
            _ = async {
                if reader.fill_buf().await.unwrap().is_empty() {
                    std::future::pending::<()>().await;
                }
            } => panic!("the proxy received more bytes on the original connection after 407"),
            _ = proxy.accept() => panic!("the proxy received another connection after 407"),
            _ = origin.accept() => panic!("the origin was contacted directly after 407"),
            _ = async {
                operation_done.await.unwrap();
                tokio::time::sleep(Duration::from_millis(150)).await;
            } => {},
        }
        request
    }

    /// Collects all proxy authorization values to catch repeated headers.
    fn proxy_auth_headers(request: &str) -> Vec<&str> {
        request
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(':'))
            .filter(|(name, _)| name.eq_ignore_ascii_case("Proxy-Authorization"))
            .map(|(_, value)| value.trim())
            .collect()
    }

    /// Binds a reachable local origin eligible for proxy selection.
    async fn observable_non_loopback_origin() -> TcpListener {
        let route = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        route.connect("192.0.2.1:9").unwrap();
        let ip = route.local_addr().unwrap().ip();
        assert!(!ip.is_loopback());
        let origin = TcpListener::bind((ip, 0)).await.unwrap();
        let address = origin.local_addr().unwrap();
        let _ = tokio::try_join!(tokio::net::TcpStream::connect(address), origin.accept()).unwrap();
        origin
    }

    /// Exercises the real updater and observes every connection after a multi-scheme 407.
    async fn assert_package_stops_after_407(credentials: ProxyCredentials) {
        let origin = observable_non_loopback_origin().await;
        let address = origin.local_addr().unwrap();
        let manifest = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let manifest_url = format!("http://{}/update.json", manifest.local_addr().unwrap());
        let package_url = format!("https://{address}/update.zip");
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (userinfo, expected_auth_headers) = credentials.fixture();
        let policy = HostProxy::manual(
            format!("http://{userinfo}{}", proxy.local_addr().unwrap())
                .parse()
                .unwrap(),
        );
        let (manifest_request, proxy_request, published) =
            tokio::time::timeout(Duration::from_secs(5), async {
                let (download_finished, download_done) = tokio::sync::oneshot::channel();
                tokio::join!(
                    proxy_exchange(
                        manifest,
                        updater_manifest_response(&format!("{package_url}?token=fixture-token")),
                    ),
                    observe_proxy_407(&proxy, &origin, download_done),
                    async {
                        let statuses = published_proxy_statuses(&manifest_url, policy).await;
                        download_finished.send(()).unwrap();
                        statuses
                    },
                )
            })
            .await
            .unwrap();
        assert!(manifest_request.starts_with("GET /update.json "));
        assert!(proxy_request.starts_with(&format!("CONNECT {address} ")));
        assert_eq!(
            proxy_auth_headers(&proxy_request).as_slice(),
            expected_auth_headers
        );
        assert_eq!(
            published,
            vec![
                DesktopUpdateStatus::Checking,
                DesktopUpdateStatus::Downloading {
                    version: "9.9.9".to_owned(),
                    downloaded: 0,
                    total: None,
                },
                DesktopUpdateStatus::Failed {
                    operation: FailedOperation::Check,
                    message: format!(
                        "update request failed at {package_url}: proxy authentication failed (HTTP 407)"
                    ),
                },
            ],
        );
    }
}
