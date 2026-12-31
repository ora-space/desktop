//! The open stream to a helper: many callers share it, each request gets its own reply, and
//! everybody learns when it is gone.

#[cfg(feature = "test-support")]
mod over;

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use ora_remote_protocol::{
    CancelRequest, FrameError, HelperMessage, Method, Notification, Ping, Ready, RemoteError,
    Request, RequestId, Response, Shutdown, encode_frame, read_frame_async,
};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt as _, ReadBuf};
use tokio::sync::{Notify, broadcast, mpsc, oneshot, watch};
use tokio::time::MissedTickBehavior;

use crate::login::lock;
use crate::prepare::HELLO_ID;

/// Messages waiting to be written before callers have to wait as well.
const WAITING_MESSAGES: usize = 16;
/// Announcements a slow listener may fall behind; whatever it misses it can still query.
const WAITING_NOTIFICATIONS: usize = 256;
/// Written at once, so that a large message counts as activity while it is on its way.
const WRITE_PIECE: usize = 64 * 1024;
/// How long the helper may take to leave when the connection is closed.
const FAREWELL: Duration = Duration::from_secs(2);

/// Why a request has no reply.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum CallError {
    #[error(transparent)]
    Remote(#[from] RemoteError),
    /// The request never left this computer, so it cannot have had any effect.
    #[error("the request was not sent: {0}")]
    NotSent(String),
    /// The connection ended first. The helper may or may not have acted on the request.
    #[error("the connection ended before the reply")]
    Lost,
    #[error("the reply could not be read: {0}")]
    UnreadableReply(String),
}

/// A connected helper. Clones share one stream, which ends with the connection and not with the
/// last clone.
#[derive(Clone)]
pub struct HelperLink(Arc<Shared>);

struct Shared {
    ready: Ready,
    login_output: String,
    next_id: AtomicU64,
    /// Requests without a reply; `None` once the stream is gone.
    open: Mutex<Option<HashMap<RequestId, oneshot::Sender<Response>>>>,
    outgoing: mpsc::Sender<Vec<u8>>,
    notifications: broadcast::Sender<Notification>,
    lost: watch::Sender<Option<String>>,
    farewell: Notify,
}

impl std::fmt::Debug for HelperLink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HelperLink")
            .field("epoch", &self.0.ready.epoch)
            .finish_non_exhaustive()
    }
}

/// Two links are the same when they are the same stream.
impl PartialEq for HelperLink {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for HelperLink {}

/// The rest of a stream after the handshake.
pub(crate) struct Stream<R, W> {
    pub(crate) output: R,
    pub(crate) input: W,
    pub(crate) activity: Activity,
}

/// Forgets a request whose caller stopped waiting and tells the helper, which gives up reads,
/// searches and waits. Writes and commands are not affected.
struct Waiting<'a> {
    link: &'a HelperLink,
    id: RequestId,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let abandoned = lock(&self.link.0.open)
            .as_mut()
            .is_some_and(|open| open.remove(&self.id).is_some());
        if abandoned {
            let cancel = CancelRequest { request: self.id };
            if let Ok(frame) = self.link.frame(self.link.next_id(), &cancel) {
                // Only saves work on the server, so it may be left out when the line is busy.
                let _ = self.link.0.outgoing.try_send(frame);
            }
        }
    }
}

impl HelperLink {
    /// Takes over a stream whose handshake is done. The returned future moves the data and has to
    /// be driven; it resolves when the stream is gone.
    pub(crate) fn new<R, W>(
        ready: Ready,
        login_output: String,
        stream: Stream<R, W>,
        heartbeat: Heartbeat,
    ) -> (Self, impl Future<Output = ()> + Send)
    where
        R: AsyncRead + Unpin + Send,
        W: AsyncWrite + Unpin + Send,
    {
        let (outgoing, messages) = mpsc::channel(WAITING_MESSAGES);
        let link = Self(Arc::new(Shared {
            ready,
            login_output,
            next_id: AtomicU64::new(HELLO_ID.0 + 1),
            open: Mutex::new(Some(HashMap::new())),
            outgoing,
            notifications: broadcast::Sender::new(WAITING_NOTIFICATIONS),
            lost: watch::Sender::new(None),
            farewell: Notify::new(),
        }));
        let driver = link.clone().drive(stream, messages, heartbeat);
        (link, driver)
    }

    /// What the helper reported about itself and the server.
    pub fn ready(&self) -> &Ready {
        &self.0.ready
    }

    /// What the account's login scripts printed, for diagnosis.
    pub fn login_output(&self) -> &str {
        &self.0.login_output
    }

    /// Sends one request and waits for its reply. The caller sets its own time limit; giving up
    /// tells the helper.
    pub async fn call<M: Method>(&self, parameters: &M) -> Result<M::Reply, CallError> {
        let id = self.next_id();
        let frame = self
            .frame(id, parameters)
            .map_err(|error| CallError::NotSent(error.to_string()))?;
        let gone = || CallError::NotSent("the connection has ended".to_owned());
        // The place in the queue comes first: until then nothing has been sent.
        let place = self.0.outgoing.reserve().await.map_err(|_| gone())?;
        let (reply, answer) = oneshot::channel();
        match lock(&self.0.open).as_mut() {
            Some(open) => open.insert(id, reply),
            None => return Err(gone()),
        };
        let waiting = Waiting { link: self, id };
        place.send(frame);
        let response = answer.await.map_err(|_| CallError::Lost)?;
        drop(waiting);
        response
            .decode::<M>()
            .map_err(|error| CallError::UnreadableReply(error.to_string()))?
            .map_err(CallError::Remote)
    }

    /// Announcements from now on.
    pub fn notifications(&self) -> broadcast::Receiver<Notification> {
        self.0.notifications.subscribe()
    }

    /// Resolves with the reason once the stream is gone.
    pub async fn lost(&self) -> String {
        let mut lost = self.0.lost.subscribe();
        match lost.wait_for(Option::is_some).await {
            Ok(reason) => reason.clone().unwrap_or_default(),
            Err(_) => String::new(),
        }
    }

    /// Lets the helper leave in an orderly way and waits until the stream is gone.
    pub(crate) async fn close(&self) {
        self.0.farewell.notify_one();
        self.lost().await;
    }

    fn next_id(&self) -> RequestId {
        RequestId(self.0.next_id.fetch_add(1, Ordering::Relaxed))
    }

    fn frame<M: Method>(&self, id: RequestId, parameters: &M) -> Result<Vec<u8>, FrameError> {
        encode_frame(&Request::new(id, parameters).map_err(FrameError::Encode)?)
    }

    /// Moves data in both directions until the stream ends or stands still.
    async fn drive<R, W>(
        self,
        stream: Stream<R, W>,
        messages: mpsc::Receiver<Vec<u8>>,
        heartbeat: Heartbeat,
    ) where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let Stream {
            mut output,
            mut input,
            activity,
        } = stream;
        let reason = {
            let reading = self.read(&mut output);
            tokio::pin!(reading);
            let reason = tokio::select! {
                reason = &mut reading => Some(reason),
                reason = write(&mut input, messages, &activity) => Some(reason),
                reason = self.watch_over(&activity, heartbeat) => Some(reason),
                () = self.0.farewell.notified() => None,
            };
            match reason {
                Some(reason) => reason,
                None => {
                    // Its reply does not matter, only that the stream ends.
                    let _ = tokio::time::timeout(FAREWELL, async {
                        if let Ok(frame) = self.frame(self.next_id(), &Shutdown {}) {
                            let _ = input.write_all(&frame).await;
                            let _ = input.flush().await;
                        }
                        reading.await
                    })
                    .await;
                    "closed".to_owned()
                }
            }
        };
        // Waiting callers learn it from their dropped channel, later ones from the missing map.
        lock(&self.0.open).take();
        self.0.lost.send_replace(Some(reason));
    }

    /// Hands every reply to its caller.
    async fn read(&self, output: &mut (impl AsyncRead + Unpin)) -> String {
        loop {
            match read_frame_async::<HelperMessage>(output).await {
                Ok(Some(HelperMessage::Response(response))) => {
                    let caller = lock(&self.0.open)
                        .as_mut()
                        .and_then(|open| open.remove(&response.id));
                    if let Some(caller) = caller {
                        let _ = caller.send(response);
                    }
                }
                Ok(Some(HelperMessage::Notification(notification))) => {
                    let _ = self.0.notifications.send(notification);
                }
                Ok(None) => return "the connection was closed".to_owned(),
                Err(error) => return error.to_string(),
            }
        }
    }

    /// Asks for a sign of life at a steady pace. Intervals are counted, not the time on the clock,
    /// so waking up from sleep gives the line a chance to answer first.
    async fn watch_over(&self, activity: &Activity, heartbeat: Heartbeat) -> String {
        let mut ticks = tokio::time::interval(heartbeat.interval);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        ticks.tick().await;
        let (mut seen, mut silent) = (activity.count(), 0);
        loop {
            if let Ok(frame) = self.frame(self.next_id(), &Ping {}) {
                // A full queue is traffic of its own.
                let _ = self.0.outgoing.try_send(frame);
            }
            ticks.tick().await;
            let now = activity.count();
            silent = if now == seen { silent + 1 } else { 0 };
            seen = now;
            if silent >= heartbeat.tolerated {
                return "the server stopped responding".to_owned();
            }
        }
    }
}

/// When a silent line counts as broken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Heartbeat {
    pub(crate) interval: Duration,
    /// Intervals in a row without anything moving.
    pub(crate) tolerated: u32,
}

async fn write(
    input: &mut (impl AsyncWrite + Unpin),
    mut messages: mpsc::Receiver<Vec<u8>>,
    activity: &Activity,
) -> String {
    while let Some(message) = messages.recv().await {
        // Small messages only fill a buffer on this side and prove nothing about the line.
        let large = message.len() > WRITE_PIECE;
        for piece in message.chunks(WRITE_PIECE) {
            if let Err(error) = input.write_all(piece).await {
                return error.to_string();
            }
            if large {
                activity.note();
            }
        }
        if let Err(error) = input.flush().await {
            return error.to_string();
        }
    }
    std::future::pending().await
}

/// Counts whatever moves on the stream.
#[derive(Debug, Clone, Default)]
pub(crate) struct Activity(Arc<AtomicU64>);

impl Activity {
    fn note(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    fn count(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// A reader that notes every arrival, so half a large message already counts as a sign of life.
pub(crate) struct Watched<R> {
    pub(crate) inner: R,
    pub(crate) activity: Activity,
}

impl<R: AsyncRead + Unpin> AsyncRead for Watched<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buffer.filled().len();
        let polled = Pin::new(&mut self.inner).poll_read(context, buffer);
        if buffer.filled().len() > before {
            self.activity.note();
        }
        polled
    }
}

#[cfg(test)]
#[path = "link_tests.rs"]
mod tests;
