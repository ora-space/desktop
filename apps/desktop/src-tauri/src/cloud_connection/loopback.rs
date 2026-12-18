//! The one-shot loopback listener that receives the browser's redirect (RFC 8252 §7.3).
//!
//! It binds `127.0.0.1` on a port the system picks, never a public interface, so no other machine
//! can reach it and Windows does not ask to open the firewall. Only `GET /callback` carrying this
//! sign-in's `state` ends it; anything else, such as a favicon request or a stale tab from an
//! earlier attempt, gets 404 and the listener keeps waiting. Dropping the waiting future closes the
//! socket, which is how cancel, timeout and shutdown release it.
//!
//! The browser is answered with a redirect to the Cloud's result page, never with a page that
//! still shows the code in the address bar. A cancelled or failed redirect is answered at once. A
//! redirect carrying a code is answered once the sign-in has settled. Every accepted connection is
//! served by its own detached task rather than one the listener owns, so cancelling the sign-in,
//! which drops the listener, never resets a browser that already sent its redirect: one whose code
//! was taken waits for the settled outcome, and one whose code arrives after the wait was dropped
//! is told at once that the sign-in did not complete.

use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use url::Url;

const CALLBACK_PATH: &str = "/callback";
/// Bounds the request head; a redirect is one short line plus a few headers.
const MAX_REQUEST_HEAD: usize = 8 * 1024;
/// How long one connection may take to send its request head. Browsers open idle speculative
/// connections; each is handled on its own task, so a silent one only holds itself.
const REQUEST_HEAD_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the browser waits for a sign-in that has a code to settle. It bounds only the browser's
/// wait, not the exchange, whose own request may take longer (as may a keyring unlock prompt);
/// past it the browser gets the fallback page and the outcome shows in Ora.
const SETTLE_WAIT: Duration = Duration::from_secs(10);

/// Shown when the sign-in has not settled in time, so it claims only that the approval arrived.
const RECEIVED_PAGE: &str = "<!doctype html><meta charset=\"utf-8\"><title>Ora</title>\
<p>已收到授权，结果请看 Ora。</p><p>Authorization received. See Ora for the result.</p>";

/// Why the redirect did not deliver a code.
#[derive(Debug, Error)]
pub(crate) enum LoopbackError {
    /// The redirect carried an error, or no code, for this sign-in.
    #[error("the browser returned no authorization code")]
    Denied,
    /// The listener itself failed.
    #[error("loopback listener failed")]
    Io(#[from] std::io::Error),
}

/// How a sign-in that received a code ended, as the browser is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Settled {
    /// The token is stored and applied.
    SignedIn,
    /// The exchange or the store failed, or the sign-in was abandoned meanwhile.
    Failed,
}

/// The `result` value of the Cloud result page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PageResult {
    SignedIn,
    Cancelled,
    Failed,
}

impl PageResult {
    fn as_str(self) -> &'static str {
        match self {
            Self::SignedIn => "signed-in",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }
}

/// The browser's pending answer for a redirect that delivered a code. Dropping it unanswered tells
/// the browser the sign-in failed.
pub(crate) struct BrowserReply {
    sender: oneshot::Sender<Settled>,
}

impl BrowserReply {
    /// Sends the browser to the result page for `settled`.
    pub(crate) fn settle(self, settled: Settled) {
        let _ = self.sender.send(settled);
    }
}

/// A code delivered by the browser, with the browser still waiting for the outcome.
pub(crate) struct Arrival {
    pub(crate) code: String,
    pub(crate) reply: BrowserReply,
}

/// A bound loopback listener waiting for one redirect.
pub(crate) struct LoopbackListener {
    listener: TcpListener,
    redirect_uri: String,
    settle_wait: Duration,
}

/// A redirect for this sign-in, reported by the task serving its connection.
enum Delivery {
    /// A code, with the sender for the browser's pending answer.
    Code(String, oneshot::Sender<Settled>),
    Denied,
}

impl LoopbackListener {
    /// Binds `127.0.0.1:0`; the redirect URI names the IP, never `localhost` (RFC 8252 §8.3).
    pub(crate) async fn bind() -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        Ok(Self {
            listener,
            redirect_uri: format!("http://127.0.0.1:{port}{CALLBACK_PATH}"),
            settle_wait: SETTLE_WAIT,
        })
    }

    /// Shortens the browser's wait for a settled sign-in, for tests.
    #[cfg(test)]
    pub(crate) fn with_settle_wait(mut self, wait: Duration) -> Self {
        self.settle_wait = wait;
        self
    }

    /// The exact redirect URI the server must send the browser back to.
    pub(crate) fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Waits for the redirect carrying `state` and returns its code with the browser's pending
    /// answer. `result_page` is the Cloud result page on the sign-in's own origin.
    pub(crate) async fn wait(
        self,
        state: String,
        result_page: String,
    ) -> Result<Arrival, LoopbackError> {
        let (deliveries, mut delivered) = mpsc::unbounded_channel();
        loop {
            tokio::select! {
                accepted = self.listener.accept() => {
                    let (stream, _) = accepted?;
                    // Detached: dropping this wait must not reset a browser mid-request.
                    tokio::spawn(serve(
                        stream,
                        state.clone(),
                        result_page.clone(),
                        self.settle_wait,
                        deliveries.clone(),
                    ));
                }
                Some(delivery) = delivered.recv() => {
                    return match delivery {
                        Delivery::Code(code, sender) => {
                            Ok(Arrival { code, reply: BrowserReply { sender } })
                        }
                        Delivery::Denied => Err(LoopbackError::Denied),
                    };
                }
            }
        }
    }
}

/// Reads one request head and answers it. A code is reported to the wait and answered once the
/// sign-in settles; if the wait is gone (cancelled, timed out, or another redirect ended it), the
/// browser is told at once that the sign-in did not complete.
async fn serve(
    mut stream: TcpStream,
    state: String,
    result_page: String,
    settle_wait: Duration,
    deliveries: mpsc::UnboundedSender<Delivery>,
) {
    let Ok(Some(target)) = tokio::time::timeout(REQUEST_HEAD_TIMEOUT, request_target(&mut stream))
        .await
        .unwrap_or(Ok(None))
    else {
        return;
    };
    match classify(&target, &state) {
        Classified::Ignored => respond(&mut stream, "404 Not Found", None, "").await,
        Classified::Code(code) => {
            let (sender, settled) = oneshot::channel();
            // A refused delivery drops the sender, which the answer reads as failed.
            let _ = deliveries.send(Delivery::Code(code, sender));
            answer_when_settled(stream, settled, result_page, settle_wait).await;
        }
        Classified::Denied(result) => {
            redirect(&mut stream, &result_page, result).await;
            let _ = deliveries.send(Delivery::Denied);
        }
    }
}

/// Answers the browser once the sign-in settles, or with the fallback page if that takes too long.
async fn answer_when_settled(
    mut stream: TcpStream,
    settled: oneshot::Receiver<Settled>,
    result_page: String,
    wait: Duration,
) {
    match tokio::time::timeout(wait, settled).await {
        Ok(Ok(Settled::SignedIn)) => {
            redirect(&mut stream, &result_page, PageResult::SignedIn).await
        }
        // An answer dropped unsent means the sign-in ended without settling a token.
        Ok(Ok(Settled::Failed) | Err(_)) => {
            redirect(&mut stream, &result_page, PageResult::Failed).await;
        }
        Err(_) => respond(&mut stream, "200 OK", None, RECEIVED_PAGE).await,
    }
}

/// Sends the browser to the result page; the URL carries nothing but the result.
async fn redirect(stream: &mut TcpStream, result_page: &str, result: PageResult) {
    let location = format!("{result_page}?result={}", result.as_str());
    respond(stream, "302 Found", Some(&location), "").await;
}

/// Writes one response and closes the connection. The outcome stands even if the browser has
/// already gone; the answer is a courtesy.
async fn respond(stream: &mut TcpStream, status: &str, location: Option<&str>, body: &str) {
    let location = location
        .map(|location| format!("Location: {location}\r\n"))
        .unwrap_or_default();
    let response = format!(
        "HTTP/1.1 {status}\r\n{location}Content-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// Returns the request target of a `GET`, or `None` for anything that is not one.
async fn request_target(stream: &mut TcpStream) -> std::io::Result<Option<String>> {
    let mut head = Vec::new();
    let mut buffer = [0_u8; 1024];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        if head.len() > MAX_REQUEST_HEAD {
            return Ok(None);
        }
        let read = stream.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        head.extend_from_slice(&buffer[..read]);
    }
    let text = String::from_utf8_lossy(&head);
    let mut parts = text.lines().next().unwrap_or_default().split(' ');
    Ok(match (parts.next(), parts.next()) {
        (Some("GET"), Some(target)) => Some(target.to_owned()),
        _ => None,
    })
}

/// What a request target means for the sign-in waiting on `state`.
#[derive(Debug, PartialEq, Eq)]
enum Classified {
    Ignored,
    Code(String),
    /// No code: cancelled on the approval page, or failed for any other reason.
    Denied(PageResult),
}

/// Decides what a request target means for the sign-in waiting on `state`.
fn classify(target: &str, state: &str) -> Classified {
    let Ok(url) = Url::parse(&format!("http://127.0.0.1{target}")) else {
        return Classified::Ignored;
    };
    if url.path() != CALLBACK_PATH {
        return Classified::Ignored;
    }
    let value = |name: &str| {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    // A redirect for another attempt must not end this one, whatever it carries.
    if value("state").as_deref() != Some(state) {
        return Classified::Ignored;
    }
    match (value("code"), value("error")) {
        (Some(code), None) if !code.is_empty() => Classified::Code(code),
        (_, Some(error)) if error == "access_denied" => Classified::Denied(PageResult::Cancelled),
        (Some(_), _) | (None, _) => Classified::Denied(PageResult::Failed),
    }
}

#[cfg(test)]
mod tests {
    use super::{Classified, LoopbackError, LoopbackListener, PageResult, Settled, classify};
    use pretty_assertions::assert_eq;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    const RESULT_PAGE: &str = "https://cloud.example/desktop/authorize/done";

    /// The status line and `Location` header of one response.
    #[derive(Debug, PartialEq, Eq)]
    struct Answer {
        status: String,
        location: Option<String>,
    }

    fn found(result: &str) -> Answer {
        Answer {
            status: "HTTP/1.1 302 Found".to_owned(),
            location: Some(format!("{RESULT_PAGE}?result={result}")),
        }
    }

    fn plain(status: &str) -> Answer {
        Answer {
            status: format!("HTTP/1.1 {status}"),
            location: None,
        }
    }

    /// Sends one GET to the listener the way a browser would and returns its answer.
    async fn browser_get(redirect_uri: &str, query: &str) -> Answer {
        let url = url::Url::parse(redirect_uri).expect("redirect uri");
        let address = format!("127.0.0.1:{}", url.port().expect("port"));
        get(&address, &format!("{}?{query}", url.path())).await
    }

    /// Sends a raw GET for `target` and returns the answer.
    async fn get(address: &str, target: &str) -> Answer {
        let mut stream = TcpStream::connect(address).await.expect("connect");
        stream
            .write_all(format!("GET {target} HTTP/1.1\r\nHost: {address}\r\n\r\n").as_bytes())
            .await
            .expect("send");
        let mut response = String::new();
        stream.read_to_string(&mut response).await.expect("read");
        let mut lines = response.lines();
        Answer {
            status: lines.next().unwrap_or_default().to_owned(),
            location: lines
                .take_while(|line| !line.is_empty())
                .find_map(|line| line.strip_prefix("Location: ").map(str::to_owned)),
        }
    }

    fn address_of(redirect: &str) -> String {
        redirect
            .trim_start_matches("http://")
            .trim_end_matches("/callback")
            .to_owned()
    }

    /// Only the matching redirect ends the wait; strays get 404 and are ignored. The browser that
    /// delivered the code is sent to the result page once the sign-in settles.
    #[tokio::test]
    async fn ignores_strays_and_answers_the_code_once_settled() {
        let listener = LoopbackListener::bind().await.expect("bind");
        let redirect = listener.redirect_uri().to_owned();
        assert!(redirect.starts_with("http://127.0.0.1:"));
        let waiting = tokio::spawn(listener.wait("good".to_owned(), RESULT_PAGE.to_owned()));
        let address = address_of(&redirect);
        assert_eq!(get(&address, "/favicon.ico").await, plain("404 Not Found"));
        assert_eq!(
            browser_get(&redirect, "code=stolen&state=other").await,
            plain("404 Not Found")
        );
        let browser = tokio::spawn({
            let redirect = redirect.clone();
            async move { browser_get(&redirect, "code=c1&state=good").await }
        });
        let arrival = waiting.await.expect("join").expect("code");
        assert_eq!(arrival.code, "c1");
        // The listener is closed once the wait is over, while the browser still waits.
        assert!(TcpStream::connect(&address).await.is_err());
        assert!(!browser.is_finished());
        arrival.reply.settle(Settled::SignedIn);
        assert_eq!(browser.await.expect("browser"), found("signed-in"));
    }

    /// A failed sign-in, or one whose answer was dropped (abandoned), reads as failed.
    #[tokio::test]
    async fn a_failed_or_dropped_answer_sends_failed() {
        for drop_it in [false, true] {
            let listener = LoopbackListener::bind().await.expect("bind");
            let redirect = listener.redirect_uri().to_owned();
            let waiting = tokio::spawn(listener.wait("good".to_owned(), RESULT_PAGE.to_owned()));
            let browser =
                tokio::spawn(async move { browser_get(&redirect, "code=c&state=good").await });
            let arrival = waiting.await.expect("join").expect("code");
            if drop_it {
                drop(arrival);
            } else {
                arrival.reply.settle(Settled::Failed);
            }
            assert_eq!(
                browser.await.expect("browser"),
                found("failed"),
                "dropped: {drop_it}"
            );
        }
    }

    /// A sign-in that does not settle in time gets the local page, which claims nothing.
    #[tokio::test]
    async fn an_unsettled_sign_in_gets_the_fallback_page() {
        let listener = LoopbackListener::bind()
            .await
            .expect("bind")
            .with_settle_wait(Duration::from_millis(50));
        let redirect = listener.redirect_uri().to_owned();
        let waiting = tokio::spawn(listener.wait("good".to_owned(), RESULT_PAGE.to_owned()));
        let browser =
            tokio::spawn(async move { browser_get(&redirect, "code=c&state=good").await });
        let _arrival = waiting.await.expect("join").expect("code");
        assert_eq!(browser.await.expect("browser"), plain("200 OK"));
    }

    /// Cancelling on the approval page and any other code-less redirect end the sign-in at once,
    /// with the matching result page.
    #[tokio::test]
    async fn redirects_without_a_code_are_answered_at_once() {
        for (query, result) in [
            ("error=access_denied&state=good", "cancelled"),
            ("error=server_error&state=good", "failed"),
            ("code=&state=good", "failed"),
            ("state=good", "failed"),
        ] {
            let listener = LoopbackListener::bind().await.expect("bind");
            let redirect = listener.redirect_uri().to_owned();
            let waiting = tokio::spawn(listener.wait("good".to_owned(), RESULT_PAGE.to_owned()));
            assert_eq!(
                browser_get(&redirect, query).await,
                found(result),
                "{query}"
            );
            assert!(
                matches!(waiting.await.expect("join"), Err(LoopbackError::Denied)),
                "{query}"
            );
        }
    }

    /// A browser already connected when the wait is dropped (cancel or timeout) still gets an
    /// answer for the code it then sends: failed, never a reset connection.
    #[tokio::test]
    async fn a_code_sent_after_the_wait_was_dropped_reads_as_failed() {
        let listener = LoopbackListener::bind().await.expect("bind");
        let redirect = listener.redirect_uri().to_owned();
        let address = address_of(&redirect);
        let waiting = tokio::spawn(listener.wait("good".to_owned(), RESULT_PAGE.to_owned()));
        let mut stream = TcpStream::connect(&address).await.expect("connect");
        // Connections are accepted in order, so once a second one has been answered the first
        // has been accepted too; only then does the wait go away.
        let mut probe = TcpStream::connect(&address).await.expect("connect probe");
        probe
            .write_all(format!("GET /favicon.ico HTTP/1.1\r\nHost: {address}\r\n\r\n").as_bytes())
            .await
            .expect("send probe");
        let mut answered = String::new();
        probe
            .read_to_string(&mut answered)
            .await
            .expect("read probe");
        assert!(answered.starts_with("HTTP/1.1 404"), "{answered}");
        waiting.abort();
        let _ = waiting.await;
        stream
            .write_all(
                format!("GET /callback?code=c&state=good HTTP/1.1\r\nHost: {address}\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .expect("send");
        let mut response = String::new();
        stream.read_to_string(&mut response).await.expect("read");
        assert!(
            response.starts_with("HTTP/1.1 302 Found\r\n")
                && response.contains(&format!("Location: {RESULT_PAGE}?result=failed\r\n")),
            "{response}"
        );
    }

    /// The decision table on its own.
    #[test]
    fn classifies_redirects() {
        assert_eq!(
            classify("/callback?code=c&state=s", "s"),
            Classified::Code("c".to_owned())
        );
        assert_eq!(
            classify("/callback?code=c&state=x", "s"),
            Classified::Ignored
        );
        assert_eq!(classify("/other?code=c&state=s", "s"), Classified::Ignored);
        assert_eq!(
            classify("/callback?code=c&error=access_denied&state=s", "s"),
            Classified::Denied(PageResult::Cancelled)
        );
        assert_eq!(
            classify("/callback?code=c&error=other&state=s", "s"),
            Classified::Denied(PageResult::Failed)
        );
    }
}
