//! The failure line a marketplace download writes must not carry the package URL's secrets.

use super::marketplace::map_install_error;
use crate::request_lifecycle::{RequestLifecycle, UuidRequestIdGenerator};
use ora_logging::capture_trace_logging;
use ora_plugin_manager::InstallError;
use ora_utils::http::DownloadError;
use pretty_assertions::assert_eq;
use url::Url;

/// A signed marketplace link: userinfo, a signature in the query and a fragment all count as
/// secrets, and none may reach `request completed`'s message or error chain, which are exported
/// as-is.
fn signed_url() -> Url {
    Url::parse("https://alice:pw-secret@cdn.example.com/pkg/a.orax?X-Sig=abc123#frag-secret")
        .expect("url")
}

/// Runs the failure through the same mapping and completion path an install uses, and returns
/// everything logged.
fn failure_log(error: DownloadError) -> String {
    let mapped = map_install_error("install marketplace plugin", InstallError::from(error));
    let lifecycle = RequestLifecycle::start("install_plugin", &UuidRequestIdGenerator);
    let ((), logged) = capture_trace_logging(|| lifecycle.complete_failure(&mapped));
    logged
}

#[test]
fn download_failures_log_the_package_url_without_userinfo_query_or_fragment() {
    let url = signed_url();
    let failures = [
        DownloadError::HttpStatus {
            url: url.clone(),
            status: 403,
        },
        DownloadError::Network {
            url: url.clone(),
            source: std::io::Error::other("connection reset"),
        },
        DownloadError::TooLarge {
            url: url.clone(),
            limit: 5,
        },
        DownloadError::ChecksumMismatch {
            url,
            expected: vec![1],
            actual: vec![2],
        },
    ];

    for error in failures {
        let label = format!("{error:?}");
        let logged = failure_log(error);

        assert_eq!(
            ["alice", "pw-secret", "X-Sig", "abc123", "frag-secret"]
                .into_iter()
                .filter(|secret| logged.contains(secret))
                .collect::<Vec<_>>(),
            Vec::<&str>::new(),
            "{label}: {logged}"
        );
        assert!(logged.contains("request completed"), "{label}: {logged}");
    }
}

/// The URL is still useful for diagnosis: the redacted form names the resource that failed.
#[test]
fn a_failed_status_keeps_the_redacted_url_in_the_chain() {
    let logged = failure_log(DownloadError::HttpStatus {
        url: signed_url(),
        status: 403,
    });

    assert!(
        logged.contains("https://cdn.example.com/pkg/a.orax"),
        "{logged}"
    );
}
