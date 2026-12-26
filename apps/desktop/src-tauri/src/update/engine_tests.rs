//! Tests for how the update engine wires one check's manifest, the running version, retained
//! packages, and confirmed installations together.

use crate::update::engine::{OfferedPackage, UpdateEngine, UpdateHost};
use crate::update::platform::InstallSupport;
use crate::update::release_notes::ReleaseNote;
use crate::update::tests::{
    TestVerifier, digest, manifest, only_entry, open_store, release_note, store_root,
};
use crate::update::ticket::{DownloadReport, TicketAnswer};
use crate::update::{DesktopUpdateStatus, FailedOperation, UpdateError};
use pretty_assertions::assert_eq;
use semver::Version;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use url::Url;

/// A release offered by a scripted check, recording what was handed to its installer.
#[derive(Clone)]
pub(super) struct FakeRelease {
    version: String,
    raw_json: Value,
    bytes: Vec<u8>,
    download_url: Url,
    signature: String,
    pub(super) downloads: Arc<Mutex<usize>>,
    installed: Arc<Mutex<Vec<Vec<u8>>>>,
    /// Makes the platform installer refuse the package instead of accepting it.
    refuses: bool,
    /// Makes the download fail with this cause instead of delivering the package.
    pub(super) download_failure: Option<fn() -> UpdateError>,
    /// The server's answers to ticket requests, in order.
    pub(super) tickets: Arc<Mutex<VecDeque<Result<TicketAnswer, UpdateError>>>>,
    /// Every report attempt with its ticket, and whether the server accepted it.
    pub(super) reports: Arc<Mutex<Vec<(String, DownloadReport)>>>,
    /// How many report attempts the server fails before accepting one.
    pub(super) failing_reports: Arc<Mutex<usize>>,
}

impl FakeRelease {
    /// Offers `version` with the given manifest and a package signed by `TestVerifier`.
    pub(super) fn new(version: &str, raw_json: Value) -> Self {
        let bytes = format!("package {version}").into_bytes();
        Self {
            version: version.to_owned(),
            raw_json,
            signature: digest(&bytes),
            bytes,
            download_url: Url::parse("https://updates.example/ora.AppImage").expect("source URL"),
            downloads: Arc::default(),
            installed: Arc::default(),
            refuses: false,
            download_failure: None,
            tickets: Arc::default(),
            reports: Arc::default(),
            failing_reports: Arc::default(),
        }
    }

    /// Offers `version` like `new`, but its installer refuses every package.
    fn refused(version: &str, raw_json: Value) -> Self {
        Self {
            refuses: true,
            ..Self::new(version, raw_json)
        }
    }
}

impl OfferedPackage for FakeRelease {
    fn version(&self) -> &str {
        &self.version
    }

    fn target(&self) -> &str {
        "test-target"
    }

    fn download_url(&self) -> &Url {
        &self.download_url
    }

    fn signature(&self) -> &str {
        &self.signature
    }

    fn raw_json(&self) -> &Value {
        &self.raw_json
    }

    fn download(
        &self,
        mut on_chunk: impl FnMut(usize, Option<u64>) + Send,
    ) -> impl Future<Output = Result<Vec<u8>, UpdateError>> + Send {
        *self.downloads.lock().expect("download count") += 1;
        let result = match self.download_failure {
            Some(failure) => {
                on_chunk(3, Some(self.bytes.len() as u64));
                Err(failure())
            }
            None => {
                on_chunk(self.bytes.len(), Some(self.bytes.len() as u64));
                Ok(self.bytes.clone())
            }
        };
        async move { result }
    }

    fn install(&self, bytes: Vec<u8>) -> Result<(), UpdateError> {
        self.installed
            .lock()
            .expect("installed packages")
            .push(bytes);
        if self.refuses {
            return Err(UpdateError::Updater(
                tauri_plugin_updater::Error::PackageInstallFailed,
            ));
        }
        Ok(())
    }

    fn request_ticket(&self) -> impl Future<Output = Result<TicketAnswer, UpdateError>> + Send {
        let next = self
            .tickets
            .lock()
            .expect("scripted tickets")
            .pop_front()
            .expect("a ticket answer was scripted");
        async move { next }
    }

    fn report_ticket(
        &self,
        ticket: &str,
        report: &DownloadReport,
    ) -> impl Future<Output = Result<(), UpdateError>> + Send {
        self.reports
            .lock()
            .expect("reports")
            .push((ticket.to_owned(), report.clone().without_duration()));
        let mut failing = self.failing_reports.lock().expect("failing reports");
        let result = if *failing > 0 {
            *failing -= 1;
            Err(UpdateError::TicketAnswer("status 503".to_owned()))
        } else {
            Ok(())
        };
        async move { result }
    }
}

/// A host whose checks return scripted results in order, recording every status it publishes.
pub(super) struct FakeHost {
    running: Version,
    checks: Mutex<VecDeque<Result<Option<FakeRelease>, UpdateError>>>,
    published: Mutex<Vec<DesktopUpdateStatus>>,
}

impl FakeHost {
    /// Returns and forgets the statuses published since the last call.
    pub(super) fn take_published(&self) -> Vec<DesktopUpdateStatus> {
        std::mem::take(&mut *self.published.lock().expect("published statuses"))
    }
}

impl UpdateHost for FakeHost {
    type Release = FakeRelease;

    fn running_version(&self) -> Version {
        self.running.clone()
    }

    fn install_support(&self) -> InstallSupport {
        InstallSupport::SelfUpdating
    }

    fn check(&self) -> impl Future<Output = Result<Option<FakeRelease>, UpdateError>> + Send {
        let next = self
            .checks
            .lock()
            .expect("scripted checks")
            .pop_front()
            .expect("a check was scripted");
        async move { next }
    }

    fn publish(&self, status: DesktopUpdateStatus) {
        self.published
            .lock()
            .expect("published statuses")
            .push(status);
    }
}

/// Builds an engine over a fresh store in `home` that answers checks in order.
pub(super) fn engine(
    home: &Path,
    running: &str,
    checks: Vec<Result<Option<FakeRelease>, UpdateError>>,
) -> UpdateEngine<FakeHost, TestVerifier> {
    UpdateEngine::new(
        FakeHost {
            running: Version::parse(running).expect("running version"),
            checks: Mutex::new(checks.into()),
            published: Mutex::default(),
        },
        open_store(home),
        TestVerifier,
    )
}

/// Returns the shared test note relabelled as `version`'s.
pub(super) fn note(version: &str) -> ReleaseNote {
    ReleaseNote {
        version: version.to_owned(),
        ..release_note()
    }
}

/// Returns a manifest carrying exactly `notes`.
fn manifest_with(notes: &[ReleaseNote]) -> Value {
    json!({ "ora_release_notes": { "schema": 1, "versions": notes } })
}

/// Stands in for a failed manifest request.
fn unreachable() -> UpdateError {
    UpdateError::TrustConfiguration("endpoint unreachable".to_owned())
}

/// Overwrites the committed package so its digest no longer matches its record.
fn tamper_with_package(home: &Path) {
    let entry = only_entry(home);
    let payload = std::fs::read_dir(&entry)
        .expect("entry is readable")
        .map(|file| file.expect("entry file").path())
        .find(|path| path.file_name().is_some_and(|name| name != "record.json"))
        .expect("entry holds a payload");
    std::fs::write(payload, b"tampered").expect("payload is writable");
}

/// The running package's version, not the build's crate version, bounds the offered notes.
#[tokio::test]
async fn offered_notes_start_after_the_running_package_version() {
    let home = TempDir::new().expect("temp home");
    let engine = engine(
        home.path(),
        "0.3.0",
        vec![Ok(Some(FakeRelease::new("0.4.0", manifest())))],
    );

    engine.check_and_download().await;

    assert_eq!(
        engine.status(),
        DesktopUpdateStatus::Ready {
            version: "0.4.0".to_owned(),
            notes: vec![note("0.4.0")],
        }
    );
}

/// Every check offers the notes of its own manifest, even when an earlier one had others.
#[tokio::test]
async fn each_offer_carries_the_notes_of_its_own_check() {
    let home = TempDir::new().expect("temp home");
    let engine = engine(
        home.path(),
        "0.2.0",
        vec![
            Ok(Some(FakeRelease::new(
                "0.3.0",
                manifest_with(&[note("0.3.0")]),
            ))),
            Ok(Some(FakeRelease::new(
                "0.4.0",
                manifest_with(&[note("0.4.0"), note("0.3.0")]),
            ))),
        ],
    );

    engine.check_and_download().await;
    let first = engine.status();
    engine.check_and_download().await;

    assert_eq!(
        (first, engine.status()),
        (
            DesktopUpdateStatus::Ready {
                version: "0.3.0".to_owned(),
                notes: vec![note("0.3.0")],
            },
            DesktopUpdateStatus::Ready {
                version: "0.4.0".to_owned(),
                notes: vec![note("0.4.0"), note("0.3.0")],
            },
        )
    );
}

/// A failed check keeps the ready release only while its package still verifies on disk.
#[tokio::test]
async fn a_failed_check_keeps_a_ready_release_only_while_its_package_verifies() {
    let intact = TempDir::new().expect("temp home");
    let tampered = TempDir::new().expect("temp home");
    let offer = || {
        vec![
            Ok(Some(FakeRelease::new("0.3.0", manifest()))),
            Err(unreachable()),
        ]
    };
    let kept = engine(intact.path(), "0.2.0", offer());
    let discarded = engine(tampered.path(), "0.2.0", offer());

    kept.check_and_download().await;
    discarded.check_and_download().await;
    tamper_with_package(tampered.path());
    kept.check_and_download().await;
    discarded.check_and_download().await;

    assert_eq!(
        (kept.status(), discarded.status()),
        (
            DesktopUpdateStatus::Ready {
                version: "0.3.0".to_owned(),
                notes: vec![note("0.3.0")],
            },
            DesktopUpdateStatus::Failed {
                operation: FailedOperation::Check,
                message: "the updater trust configuration is invalid: endpoint unreachable"
                    .to_owned(),
            },
        )
    );
}

/// The webview hears every transition of a fresh download, and a later check that fails while a
/// package is ready never tells it the ready release went away, not even for a moment.
#[tokio::test]
async fn the_webview_is_told_each_transition_and_never_loses_a_ready_release() {
    let home = TempDir::new().expect("temp home");
    let engine = engine(
        home.path(),
        "0.2.0",
        vec![
            Ok(Some(FakeRelease::new("0.3.0", manifest()))),
            Err(unreachable()),
        ],
    );
    let ready = DesktopUpdateStatus::Ready {
        version: "0.3.0".to_owned(),
        notes: vec![note("0.3.0")],
    };
    let size = "package 0.3.0".len() as u64;

    engine.check_and_download().await;
    let downloaded = engine.host().take_published();
    engine.check_and_download().await;
    let failed_again = engine.host().take_published();

    assert_eq!(
        (downloaded, failed_again),
        (
            vec![
                DesktopUpdateStatus::Checking,
                DesktopUpdateStatus::Downloading {
                    version: "0.3.0".to_owned(),
                    downloaded: 0,
                    total: None,
                },
                DesktopUpdateStatus::Downloading {
                    version: "0.3.0".to_owned(),
                    downloaded: size,
                    total: Some(size),
                },
                ready.clone(),
            ],
            vec![ready],
        )
    );
}

/// Installation reaches the state only for the version the user confirmed.
#[tokio::test]
async fn installation_is_for_the_confirmed_version_only() {
    let home = TempDir::new().expect("temp home");
    let release = FakeRelease::new("0.3.0", manifest());
    let installed = release.installed.clone();
    let engine = engine(home.path(), "0.2.0", vec![Ok(Some(release))]);
    engine.check_and_download().await;

    let replaced = engine.install("0.2.9").await;
    let after_replaced = (engine.status(), installed.lock().expect("installed").len());
    engine.install("0.3.0").await.expect("installation starts");

    assert_eq!(
        (
            matches!(replaced, Err(UpdateError::ReleaseReplaced)),
            after_replaced,
            engine.status(),
            installed.lock().expect("installed").clone(),
        ),
        (
            true,
            (
                DesktopUpdateStatus::Ready {
                    version: "0.3.0".to_owned(),
                    notes: vec![note("0.3.0")],
                },
                0,
            ),
            DesktopUpdateStatus::Current,
            vec![b"package 0.3.0".to_vec()],
        )
    );
}

/// A confirmed package that no longer verifies is reported as an installation failure for it.
#[tokio::test]
async fn a_package_that_fails_its_last_verification_is_an_install_failure() {
    let home = TempDir::new().expect("temp home");
    let release = FakeRelease::new("0.3.0", manifest());
    let installed = release.installed.clone();
    let engine = engine(home.path(), "0.2.0", vec![Ok(Some(release))]);
    engine.check_and_download().await;
    tamper_with_package(home.path());

    let result = engine.install("0.3.0").await;

    assert_eq!(
        (
            matches!(result, Err(UpdateError::CachedArtifactChanged)),
            engine.status(),
            installed.lock().expect("installed").len(),
        ),
        (
            true,
            DesktopUpdateStatus::Failed {
                operation: FailedOperation::Install {
                    version: "0.3.0".to_owned(),
                },
                message: "cached update digest changed".to_owned(),
            },
            0,
        )
    );
}

#[tokio::test]
async fn changed_work_impact_does_not_mutate_the_ready_update_or_invoke_the_installer() {
    let home = TempDir::new().expect("temp home");
    let release = FakeRelease::new("0.3.0", manifest());
    let installed = release.installed.clone();
    let engine = engine(home.path(), "0.2.0", vec![Ok(Some(release))]);
    assert_eq!(engine.status(), DesktopUpdateStatus::Unchecked);
    engine.check_and_download().await;
    let ready = engine.status();
    engine.host().take_published();

    let rejected = engine
        .install_with_admission("0.3.0", || Err::<(), _>(UpdateError::ImpactChanged))
        .await;
    assert!(matches!(rejected, Err(UpdateError::ImpactChanged)));
    assert_eq!(engine.status(), ready);
    assert!(installed.lock().expect("installed").is_empty());
    assert!(engine.host().take_published().is_empty());
}

#[tokio::test]
async fn a_withdrawn_then_reoffered_version_invalidates_its_original_confirmation_generation() {
    let home = TempDir::new().expect("temp home");
    let release = FakeRelease::new("0.3.0", manifest());
    let engine = engine(
        home.path(),
        "0.2.0",
        vec![
            Ok(Some(release.clone())),
            Ok(Some(release.clone())),
            Ok(None),
            Ok(Some(release)),
        ],
    );
    engine.check_and_download().await;
    let original = engine.confirmation_generation("0.3.0").expect("ready");
    engine.check_and_download().await;
    assert_eq!(engine.confirmation_generation("0.3.0").unwrap(), original);
    engine.check_and_download().await;
    assert!(matches!(
        engine.confirmation_generation("0.3.0"),
        Err(UpdateError::NoPendingUpdate)
    ));
    engine.check_and_download().await;
    assert_ne!(engine.confirmation_generation("0.3.0").unwrap(), original);
}

#[tokio::test]
async fn installation_failure_drops_admission_and_success_retains_it_for_the_host() {
    let home = TempDir::new().expect("temp home");
    let blocked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    struct Permit(Arc<std::sync::atomic::AtomicBool>);
    impl Drop for Permit {
        fn drop(&mut self) {
            self.0.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let admit = || {
        blocked.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(Permit(blocked.clone()))
    };
    let refused = engine(
        home.path(),
        "0.2.0",
        vec![Ok(Some(FakeRelease::refused("0.3.0", manifest())))],
    );
    refused.check_and_download().await;
    assert!(
        refused
            .install_with_admission("0.3.0", admit)
            .await
            .is_err()
    );
    assert!(!blocked.load(std::sync::atomic::Ordering::SeqCst));
    drop(refused);
    let success = engine(
        home.path(),
        "0.2.0",
        vec![Ok(Some(FakeRelease::new("0.3.0", manifest())))],
    );
    success.check_and_download().await;
    let permit = success
        .install_with_admission("0.3.0", admit)
        .await
        .expect("permit reaches host");
    assert!(blocked.load(std::sync::atomic::Ordering::SeqCst));
    drop(permit);
    assert!(!blocked.load(std::sync::atomic::Ordering::SeqCst));
}

/// A package the platform installer refuses stays ready with its bytes, so the user can retry.
#[tokio::test]
async fn a_refused_installation_leaves_the_release_ready_to_retry() {
    let home = TempDir::new().expect("temp home");
    let release = FakeRelease::refused("0.3.0", manifest());
    let installed = release.installed.clone();
    let engine = engine(home.path(), "0.2.0", vec![Ok(Some(release))]);
    engine.check_and_download().await;
    engine.host().take_published();

    let first = engine.install("0.3.0").await;
    let published = engine.host().take_published();
    let retry = engine.install("0.3.0").await;

    let ready = DesktopUpdateStatus::Ready {
        version: "0.3.0".to_owned(),
        notes: vec![note("0.3.0")],
    };
    let installing = DesktopUpdateStatus::Installing {
        version: "0.3.0".to_owned(),
    };
    assert_eq!(
        (
            matches!(first, Err(UpdateError::Updater(_))),
            published,
            matches!(retry, Err(UpdateError::Updater(_))),
            engine.status(),
            installed.lock().expect("installed").clone(),
        ),
        (
            true,
            vec![installing, ready.clone()],
            true,
            ready,
            vec![b"package 0.3.0".to_vec(), b"package 0.3.0".to_vec()],
        )
    );
}

/// Notes live only in memory: the store keeps none, and a later process shows the new manifest's.
#[tokio::test]
async fn manifest_notes_are_never_persisted() {
    let home = TempDir::new().expect("temp home");
    let first = engine(
        home.path(),
        "0.2.0",
        vec![Ok(Some(FakeRelease::new("0.3.0", manifest())))],
    );
    first.check_and_download().await;
    let stored = stored_text(&store_root(home.path()));
    drop(first);

    let recovered = FakeRelease::new("0.3.0", manifest_with(&[]));
    let downloads = recovered.downloads.clone();
    let second = engine(home.path(), "0.2.0", vec![Ok(Some(recovered))]);
    second.check_and_download().await;

    assert_eq!(
        (
            stored.contains("修复") || stored.contains("Fixed"),
            second.status(),
            *downloads.lock().expect("download count"),
        ),
        (
            false,
            DesktopUpdateStatus::Ready {
                version: "0.3.0".to_owned(),
                notes: Vec::new(),
            },
            0,
        )
    );
}

/// Concatenates every file below `root`, lossily decoded, so a test can search what was written.
fn stored_text(root: &Path) -> String {
    let mut text = String::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory).expect("store is readable") {
            let path = entry.expect("store entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                text.push_str(&String::from_utf8_lossy(
                    &std::fs::read(path).expect("store file is readable"),
                ));
            }
        }
    }
    text
}
