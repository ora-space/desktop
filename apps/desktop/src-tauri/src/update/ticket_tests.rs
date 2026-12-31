//! Tests for how the update engine admits a download through an update server's tickets: when it
//! asks, what a wait leaves behind, and what it reports.

use crate::update::engine::CheckOutcome;
use crate::update::engine_tests::{FakeRelease, engine, note};
use crate::update::tests::manifest;
use crate::update::ticket::{DownloadReport, TicketAnswer};
use crate::update::{DesktopUpdateStatus, FailedOperation, UpdateError};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

/// A manifest from an update server that admits downloads.
fn ticket_manifest() -> Value {
    json!({ "download": { "ticket": true } })
}

/// A release from that server whose ticket requests are answered with `answers`, in order.
fn admitted(version: &str, answers: Vec<Result<TicketAnswer, UpdateError>>) -> FakeRelease {
    let release = FakeRelease::new(version, ticket_manifest());
    *release.tickets.lock().expect("tickets") = answers.into();
    release
}

fn granted() -> Result<TicketAnswer, UpdateError> {
    Ok(TicketAnswer::Granted {
        ticket: "t_1".to_owned(),
    })
}

/// A fixed instant, so a queued status can be compared whole.
fn retry_at() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_millis(1_800_000_000_123)
}

fn ready(version: &str) -> DesktopUpdateStatus {
    DesktopUpdateStatus::Ready {
        version: version.to_owned(),
        notes: Vec::new(),
    }
}

/// A granted ticket admits the download, which is then reported with its size.
#[tokio::test]
async fn a_granted_ticket_admits_the_download_and_is_reported() {
    let home = TempDir::new().expect("temp home");
    let release = admitted("0.3.0", vec![granted()]);
    let reports = release.reports.clone();
    let engine = engine(home.path(), "0.2.0", vec![Ok(Some(release))]);

    let outcome = engine.check_and_download().await;

    assert_eq!(
        (
            outcome,
            engine.status(),
            reports.lock().expect("reports").clone()
        ),
        (
            CheckOutcome::Settled,
            ready("0.3.0"),
            vec![(
                "t_1".to_owned(),
                DownloadReport::succeeded("package 0.3.0".len() as u64, Duration::ZERO),
            )],
        )
    );
}

/// Asked to wait, the engine reports the release as queued rather than current, downloads
/// nothing, and hands the retry time to its caller.
#[tokio::test]
async fn a_wait_queues_the_release_instead_of_reporting_no_update() {
    let home = TempDir::new().expect("temp home");
    let release = admitted(
        "0.3.0",
        vec![Ok(TicketAnswer::Wait {
            retry_at: retry_at(),
        })],
    );
    let downloads = release.downloads.clone();
    let engine = engine(home.path(), "0.2.0", vec![Ok(Some(release))]);

    let outcome = engine.check_and_download().await;

    assert_eq!(
        (
            outcome,
            engine.host().take_published(),
            *downloads.lock().expect("downloads")
        ),
        (
            CheckOutcome::Queued {
                retry_at: retry_at(),
            },
            vec![
                DesktopUpdateStatus::Checking,
                DesktopUpdateStatus::Queued {
                    version: "0.3.0".to_owned(),
                    retry_at: 1_800_000_000_123,
                },
            ],
            0,
        )
    );
}

/// A package already ready stays ready and installable while a newer release waits for a slot;
/// the webview is not told anything changed.
#[tokio::test]
async fn a_wait_keeps_a_ready_package_installable() {
    let home = TempDir::new().expect("temp home");
    let engine = engine(
        home.path(),
        "0.2.0",
        vec![
            Ok(Some(FakeRelease::new("0.3.0", manifest()))),
            Ok(Some(admitted(
                "0.4.0",
                vec![Ok(TicketAnswer::Wait {
                    retry_at: retry_at(),
                })],
            ))),
        ],
    );
    engine.check_and_download().await;
    engine.host().take_published();

    let outcome = engine.check_and_download().await;
    let published = engine.host().take_published();
    let installed = engine.install("0.3.0").await;

    assert_eq!(
        (outcome, published, installed.is_ok(), engine.status()),
        (
            CheckOutcome::Queued {
                retry_at: retry_at(),
            },
            Vec::new(),
            true,
            DesktopUpdateStatus::Current,
        )
    );
}

/// A failed ticket request fails the check; the package is never downloaded around it.
#[tokio::test]
async fn a_failed_ticket_request_fails_the_check_without_downloading() {
    let home = TempDir::new().expect("temp home");
    let release = admitted(
        "0.3.0",
        vec![Err(UpdateError::TicketAnswer("status 500".to_owned()))],
    );
    let downloads = release.downloads.clone();
    let engine = engine(home.path(), "0.2.0", vec![Ok(Some(release))]);

    let outcome = engine.check_and_download().await;

    assert_eq!(
        (
            outcome,
            engine.status(),
            *downloads.lock().expect("downloads")
        ),
        (
            CheckOutcome::Settled,
            DesktopUpdateStatus::Failed {
                operation: FailedOperation::Check,
                message: "the update server refused the download ticket request: status 500"
                    .to_owned(),
            },
            0,
        )
    );
}

/// A download that fails after admission is reported as failed, with the bytes it received and
/// the server's word for the cause, so its slot frees at once.
#[tokio::test]
async fn a_failed_download_is_reported_with_its_cause() {
    let home = TempDir::new().expect("temp home");
    let failure = || {
        UpdateError::Updater(tauri_plugin_updater::Error::Network(
            "Download request failed with status: 503 Service Unavailable".to_owned(),
        ))
    };
    let mut release = admitted("0.3.0", vec![granted()]);
    release.download_failure = Some(failure);
    let reports = release.reports.clone();
    let engine = engine(home.path(), "0.2.0", vec![Ok(Some(release))]);

    engine.check_and_download().await;

    assert_eq!(
        (
            matches!(engine.status(), DesktopUpdateStatus::Failed { .. }),
            reports.lock().expect("reports").clone(),
        ),
        (
            true,
            vec![(
                "t_1".to_owned(),
                DownloadReport::failed(3, Duration::ZERO, &failure()),
            )],
        )
    );
}

/// A report is retried once; when that fails too it is dropped and the package stays ready.
#[tokio::test]
async fn a_report_is_retried_once_and_never_fails_the_update() {
    let attempts = |failing| async move {
        let home = TempDir::new().expect("temp home");
        let release = admitted("0.3.0", vec![granted()]);
        *release.failing_reports.lock().expect("failing") = failing;
        let reports = release.reports.clone();
        let engine = engine(home.path(), "0.2.0", vec![Ok(Some(release))]);
        engine.check_and_download().await;
        (reports.lock().expect("reports").len(), engine.status())
    };

    assert_eq!(
        [attempts(1).await, attempts(5).await],
        [(2, ready("0.3.0")), (2, ready("0.3.0"))]
    );
}

/// A package already downloaded is reused without asking for a ticket, and a manifest that does
/// not ask for tickets (the public one) never gets one requested.
#[tokio::test]
async fn reuse_and_public_manifests_need_no_ticket() {
    let home = TempDir::new().expect("temp home");
    // Neither release has a ticket answer scripted, so a request would panic.
    let public = FakeRelease::new("0.3.0", manifest());
    let first = engine(home.path(), "0.2.0", vec![Ok(Some(public))]);
    first.check_and_download().await;
    let first_status = first.status();
    drop(first);

    // The same package, now offered by a server that admits downloads, is found in the cache.
    let reopened = engine(
        home.path(),
        "0.2.0",
        vec![Ok(Some(FakeRelease::new("0.3.0", ticket_manifest())))],
    );
    let outcome = reopened.check_and_download().await;

    assert_eq!(
        (first_status, outcome, reopened.status()),
        (
            DesktopUpdateStatus::Ready {
                version: "0.3.0".to_owned(),
                notes: vec![note("0.3.0")],
            },
            CheckOutcome::Settled,
            ready("0.3.0"),
        )
    );
}
