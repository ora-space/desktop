//! Download admission against an update server that limits how many clients download at once.
//!
//! A manifest that asks for it (`"download": {"ticket": true}`) makes the client request a ticket
//! right before it downloads, and report how the download went afterwards. The server grants a
//! ticket while it has room, or tells the client to come back later; the reports let it learn
//! how many concurrent downloads the network carries. The public static manifest never asks for
//! a ticket, so public builds download exactly as before.

use super::UpdateError;
use super::schedule::random_unit;
use ora_utils::http::HostProxy;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, SystemTime};
use updater_http::StatusCode;
use url::Url;

/// The last path segment of the manifest endpoint, which the ticket resource sits beside.
const MANIFEST_SEGMENT: &str = "latest";
/// The ticket resource's segment, replacing `MANIFEST_SEGMENT`.
const TICKETS_SEGMENT: &str = "tickets";
/// Ticket calls are small; a server that does not answer within this time is treated as failed.
const TICKET_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// A queued download waits the server's `retryAfter` stretched by a random factor from this
/// range, so clients told the same delay come back apart.
const QUEUE_MIN_FACTOR: f64 = 0.9;
const QUEUE_FACTOR_SPREAD: f64 = 0.2;
/// The wait is kept within these bounds whatever the server answered.
const QUEUE_MIN_DELAY: Duration = Duration::from_secs(30);
const QUEUE_MAX_DELAY: Duration = Duration::from_secs(6 * 60 * 60);

/// Whether the manifest of this check requires a download ticket.
pub(super) fn requires_ticket(manifest: &Value) -> bool {
    manifest
        .pointer("/download/ticket")
        .and_then(Value::as_bool)
        == Some(true)
}

/// Turns the server's requested wait into this client's actual wait; `unit` is a uniform random
/// number in `[0, 1)`.
fn queue_delay(retry_after: Duration, unit: f64) -> Duration {
    retry_after
        .mul_f64(QUEUE_MIN_FACTOR + QUEUE_FACTOR_SPREAD * unit)
        .clamp(QUEUE_MIN_DELAY, QUEUE_MAX_DELAY)
}

/// The server's answer to a ticket request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TicketAnswer {
    /// The download may start; the ticket is reported back when it ends.
    Granted { ticket: String },
    /// No slot is free. The client checks again at `retry_at`, which already includes this
    /// client's random spread.
    Wait { retry_at: SystemTime },
}

/// How an admitted download ended, in the words the server's report endpoint accepts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DownloadReport {
    result: DownloadResult,
    bytes: u64,
    /// From the start of the download through signature verification, excluding writing to disk.
    duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum DownloadResult {
    Succeeded,
    Failed,
}

impl DownloadReport {
    /// Reports a download that delivered a package the updater accepted.
    pub(super) fn succeeded(bytes: u64, duration: Duration) -> Self {
        Self {
            result: DownloadResult::Succeeded,
            bytes,
            duration_ms: duration_ms(duration),
            error: None,
        }
    }

    /// Reports a download that failed, with the server's short word for the cause.
    pub(super) fn failed(bytes: u64, duration: Duration, error: &UpdateError) -> Self {
        Self {
            result: DownloadResult::Failed,
            bytes,
            duration_ms: duration_ms(duration),
            error: Some(failure_code(error)),
        }
    }
}

#[cfg(test)]
impl DownloadReport {
    /// Zeroes the measured duration, which tests cannot predict.
    pub(super) fn without_duration(self) -> Self {
        Self {
            duration_ms: 0,
            ..self
        }
    }
}

/// Saturates instead of wrapping for durations no download reaches.
fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Classifies a failed download as `timeout`, `network`, `http_<status>`, or `signature`.
///
/// A signature failure means the stored package was replaced, which the server highlights, so it
/// is told apart from transport trouble. Anything unrecognised counts as `network`.
fn failure_code(error: &UpdateError) -> String {
    match error {
        UpdateError::Request { cause, .. } => failure_code(cause),
        UpdateError::Updater(error) => match error {
            tauri_plugin_updater::Error::Reqwest(error) if error.is_timeout() => {
                "timeout".to_owned()
            }
            tauri_plugin_updater::Error::Reqwest(error) => error
                .status()
                .map_or_else(|| "network".to_owned(), http_status_code),
            // The updater reports a non-success download status only as text.
            tauri_plugin_updater::Error::Network(message) => message
                .strip_prefix("Download request failed with status: ")
                .and_then(|status| status.split_whitespace().next())
                .and_then(|code| code.parse::<u16>().ok())
                .and_then(|code| StatusCode::from_u16(code).ok())
                .map_or_else(|| "network".to_owned(), http_status_code),
            tauri_plugin_updater::Error::Minisign(_)
            | tauri_plugin_updater::Error::Base64(_)
            | tauri_plugin_updater::Error::SignatureUtf8(_) => "signature".to_owned(),
            _ => "network".to_owned(),
        },
        _ => "network".to_owned(),
    }
}

/// Spells a status as the server's `http_<status>` word.
fn http_status_code(status: StatusCode) -> String {
    format!("http_{}", status.as_u16())
}

/// The ticket endpoints of the server that served this check's manifest.
#[derive(Clone)]
pub(super) struct TicketClient {
    tickets: Url,
    install: String,
    client: updater_http::Client,
}

#[derive(Serialize)]
struct TicketRequest<'a> {
    install: &'a str,
    version: &'a str,
    target: &'a str,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum TicketResponse {
    Granted {
        ticket: String,
    },
    Wait {
        #[serde(rename = "retryAfter")]
        retry_after: u64,
    },
}

/// Places the ticket resource beside the manifest resource: `…/latest?…` becomes `…/tickets`.
///
/// Deriving it from the endpoint's path keeps tickets on the server and path the manifest came
/// from; the client names no path of its own. An endpoint whose path does not end in `/latest` has
/// no ticket resource the client can name, so the ticket step fails instead of guessing.
fn tickets_url(endpoint: &Url) -> Result<Url, UpdateError> {
    let mut tickets = endpoint.clone();
    tickets.set_query(None);
    tickets.set_fragment(None);
    let mut segments = tickets
        .path_segments_mut()
        .map_err(|()| no_ticket_resource())?;
    segments.pop_if_empty();
    drop(segments);
    if tickets
        .path_segments()
        .and_then(|mut path| path.next_back())
        != Some(MANIFEST_SEGMENT)
    {
        return Err(no_ticket_resource());
    }
    tickets
        .path_segments_mut()
        .map_err(|()| no_ticket_resource())?
        .pop()
        .push(TICKETS_SEGMENT);
    Ok(tickets)
}

/// The update endpoint gives no place for the ticket resource.
fn no_ticket_resource() -> UpdateError {
    UpdateError::TicketEndpoint("its path does not end with /latest".to_owned())
}

impl TicketClient {
    /// Binds ticket calls to the resource beside `endpoint`, routed like the manifest request
    /// was, through the same proxy policy.
    pub(super) fn new(
        endpoint: &Url,
        install: String,
        policy: &HostProxy,
    ) -> Result<Self, UpdateError> {
        let tickets = tickets_url(endpoint)?;
        let client = crate::network_proxy::configure_client(
            updater_http::Client::builder().timeout(TICKET_REQUEST_TIMEOUT),
            policy,
        )
        .build()
        .map_err(UpdateError::TicketTransport)?;
        Ok(Self {
            tickets,
            install,
            client,
        })
    }

    /// Asks for a ticket to download `version` for `target`.
    ///
    /// Any non-success answer fails the check, including a `409` for a release the server no
    /// longer offers: the next scheduled check learns the new one.
    pub(super) async fn request(
        &self,
        version: &str,
        target: &str,
    ) -> Result<TicketAnswer, UpdateError> {
        let body = serde_json::to_vec(&TicketRequest {
            install: &self.install,
            version,
            target,
        })
        .map_err(|error| UpdateError::TicketAnswer(error.to_string()))?;
        let response = self
            .client
            .post(self.tickets.clone())
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(|error| UpdateError::TicketTransport(error.without_url()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(UpdateError::TicketAnswer(format!("status {status}")));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|error| UpdateError::TicketTransport(error.without_url()))?;
        match serde_json::from_slice(&bytes) {
            Ok(TicketResponse::Granted { ticket }) => Ok(TicketAnswer::Granted { ticket }),
            Ok(TicketResponse::Wait { retry_after }) => Ok(TicketAnswer::Wait {
                retry_at: SystemTime::now()
                    + queue_delay(Duration::from_secs(retry_after), random_unit()),
            }),
            Err(error) => Err(UpdateError::TicketAnswer(format!("invalid body: {error}"))),
        }
    }

    /// Reports how the download admitted by `ticket` ended. A ticket the server no longer knows
    /// needs no report.
    pub(super) async fn report(
        &self,
        ticket: &str,
        report: &DownloadReport,
    ) -> Result<(), UpdateError> {
        let mut url = self.tickets.clone();
        url.path_segments_mut()
            .map_err(|()| UpdateError::TicketAnswer("ticket endpoint has no path".to_owned()))?
            .push(ticket)
            .push("report");
        let body = serde_json::to_vec(report)
            .map_err(|error| UpdateError::TicketAnswer(error.to_string()))?;
        let response = self
            .client
            .post(url)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(|error| UpdateError::TicketTransport(error.without_url()))?;
        let status = response.status();
        if status.is_success() || status == StatusCode::NOT_FOUND {
            return Ok(());
        }
        Err(UpdateError::TicketAnswer(format!("status {status}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    /// Only an explicit `true` asks for a ticket; the public manifest has no such field.
    #[test]
    fn only_an_explicit_flag_requires_a_ticket() {
        assert_eq!(
            [
                json!({ "download": { "ticket": true } }),
                json!({ "download": { "ticket": false } }),
                json!({ "download": { "ticket": "true" } }),
                json!({ "version": "1.0.0" }),
            ]
            .map(|manifest| requires_ticket(&manifest)),
            [true, false, false, false],
        );
    }

    /// The server's wait is stretched by 0.9 to 1.1 and kept within 30 seconds and 6 hours.
    #[test]
    fn queue_delay_is_jittered_and_bounded() {
        let minutes = |count: u64| Duration::from_secs(count * 60);
        assert_eq!(
            [
                queue_delay(minutes(10), 0.0),
                queue_delay(minutes(10), 0.5),
                queue_delay(minutes(10), 1.0),
                queue_delay(Duration::from_secs(5), 1.0),
                queue_delay(minutes(24 * 60), 0.0),
                queue_delay(minutes(10 * 60), 1.0),
            ],
            [
                minutes(9),
                minutes(10),
                minutes(11),
                Duration::from_secs(30),
                minutes(6 * 60),
                minutes(6 * 60),
            ],
        );
    }

    /// Reports carry the server's field names and leave out an absent error.
    #[test]
    fn reports_use_the_server_vocabulary() {
        let failed = DownloadReport::failed(
            1_048_576,
            Duration::from_secs(60),
            &UpdateError::Updater(tauri_plugin_updater::Error::Network(
                "Download request failed with status: 503 Service Unavailable".to_owned(),
            )),
        );
        assert_eq!(
            [
                serde_json::to_value(DownloadReport::succeeded(
                    46_137_344,
                    Duration::from_millis(9_620)
                ))
                .expect("report serializes"),
                serde_json::to_value(failed).expect("report serializes"),
            ],
            [
                json!({ "result": "succeeded", "bytes": 46_137_344, "durationMs": 9_620 }),
                json!({
                    "result": "failed",
                    "bytes": 1_048_576,
                    "durationMs": 60_000,
                    "error": "http_503",
                }),
            ],
        );
    }

    /// Signature failures are told apart from transport failures, through a request wrapper too.
    #[test]
    fn failure_codes_name_the_cause() {
        let wrapped = UpdateError::Request {
            target: "https://s3.example.com/ora.exe".to_owned(),
            cause: Box::new(UpdateError::Updater(tauri_plugin_updater::Error::Network(
                "Download request failed with status: 404 Not Found".to_owned(),
            ))),
        };
        let signature =
            UpdateError::Updater(tauri_plugin_updater::Error::SignatureUtf8("bad".to_owned()));
        let proxy = UpdateError::Proxy(ora_utils::http::HostProxyError::Authentication);
        assert_eq!(
            [&wrapped, &signature, &proxy].map(failure_code),
            ["http_404", "signature", "network"].map(str::to_owned),
        );
    }

    /// The ticket resource replaces the manifest's `latest` segment, with or without a path
    /// prefix; a path without it has no ticket resource.
    #[test]
    fn tickets_sit_beside_the_manifest_resource() {
        let tickets = |endpoint: &str| {
            tickets_url(&Url::parse(endpoint).expect("endpoint")).map(|url| url.to_string())
        };
        assert_eq!(
            [
                tickets("https://ora.example.com/latest?install={{install_id}}").ok(),
                tickets(
                    "https://ora.example.com/api/v2/desktop-updates/latest?target={{target}}&install={{install_id}}"
                )
                .ok(),
                tickets("https://example.com/ora/api/v2/desktop-updates/latest/").ok(),
                tickets("https://ora.example.com/releases/latest.json").ok(),
                tickets("https://ora.example.com/").ok(),
            ],
            [
                Some("https://ora.example.com/tickets".to_owned()),
                Some("https://ora.example.com/api/v2/desktop-updates/tickets".to_owned()),
                Some("https://example.com/ora/api/v2/desktop-updates/tickets".to_owned()),
                None,
                None,
            ],
        );
        assert!(
            TicketClient::new(
                &Url::parse("https://ora.example.com/latest.json").expect("endpoint"),
                "id".to_owned(),
                &HostProxy::direct(),
            )
            .is_err()
        );
    }

    /// A `409` for a release the server no longer offers fails the check rather than queueing it.
    #[tokio::test]
    async fn a_conflict_fails_the_ticket_request() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let endpoint = Url::parse(&format!(
            "http://{}/api/v2/desktop-updates/latest",
            listener.local_addr().expect("address")
        ))
        .expect("endpoint");
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut request = vec![0; 4096];
            let read = socket.read(&mut request).await.expect("read");
            let body = r#"{"code":"version_not_active","params":{}}"#;
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 409 Conflict\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .expect("write");
            String::from_utf8_lossy(&request[..read])
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned()
        });
        let client =
            TicketClient::new(&endpoint, "id".to_owned(), &HostProxy::direct()).expect("client");

        let answer = client.request("0.3.0", "windows-x86_64").await;

        assert_eq!(
            (
                answer.map_err(|error| error.to_string()),
                server.await.expect("server"),
            ),
            (
                Err(
                    "the update server refused the download ticket request: status 409 Conflict"
                        .to_owned()
                ),
                "POST /api/v2/desktop-updates/tickets HTTP/1.1".to_owned(),
            )
        );
    }
}
