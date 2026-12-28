//! Keeps prompt intake independent of acknowledged WebView delivery.

use ora_backend::BackendError;
use serde_json::Value;
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, OnceLock};
use tauri::ipc::Channel;
use tokio::sync::{Mutex, Notify, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

const MIB: usize = 1024 * 1024;
const STREAM_BYTES: usize = 16 * MIB;
const GLOBAL_BYTES: usize = 64 * MIB;
static MEMORY_BUDGET: OnceLock<Arc<Semaphore>> = OnceLock::new();
const FRAME_OVERHEAD: usize = std::mem::size_of::<PendingFrame>();

struct PendingFrame {
    bytes: Box<[u8]>,
    events: u32,
    _memory: OwnedSemaphorePermit,
}

#[derive(Default)]
struct State {
    pending: VecDeque<PendingFrame>,
    bytes: usize,
    finished: bool,
}

pub(super) enum DeliveryError {
    Closed,
    Capacity(BackendError),
    Buffer(BackendError),
}

/// Keeps a bounded FIFO between eager prompt intake and credit-gated channel delivery.
pub(super) struct PromptDelivery {
    channel: Channel<Value>,
    credits: Arc<Semaphore>,
    cancellation: CancellationToken,
    document: CancellationToken,
    exhausted: CancellationToken,
    state: Mutex<State>,
    changed: Notify,
    memory_budget: Arc<Semaphore>,
}

impl PromptDelivery {
    /// Shares process capacity without reserving space until a frame needs to queue.
    pub(super) fn new(
        channel: Channel<Value>,
        credits: Arc<Semaphore>,
        cancellation: CancellationToken,
        document: CancellationToken,
    ) -> Self {
        Self {
            channel,
            credits,
            cancellation,
            document,
            exhausted: CancellationToken::new(),
            state: Mutex::default(),
            changed: Notify::new(),
            memory_budget: MEMORY_BUDGET
                .get_or_init(|| Arc::new(Semaphore::new(GLOBAL_BYTES)))
                .clone(),
        }
    }

    /// Stops browser delivery while the originating turn continues in the backend.
    pub(super) fn is_detached(&self) -> bool {
        self.document.is_cancelled() || self.exhausted.is_cancelled()
    }

    /// Sends immediately only if there is no earlier queued frame to overtake.
    pub(super) async fn send(&self, frame: Value, events: u32) -> Result<(), DeliveryError> {
        let mut state = self.state.lock().await;
        if self.cancellation.is_cancelled() {
            return Err(DeliveryError::Closed);
        }
        if self.is_detached() {
            return Ok(());
        }
        if state.pending.is_empty()
            && let Ok(permit) = self.credits.clone().try_acquire_many_owned(events)
        {
            self.channel
                .send(frame)
                .map_err(|_| DeliveryError::Closed)?;
            permit.forget();
            return Ok(());
        }

        // Keep compact serialized bytes in the backlog so the byte budget does
        // not depend on the heap layout of a JSON value tree.
        let length = super::serialized_json_bytes(&frame);
        let charge = length.saturating_add(FRAME_OVERHEAD);
        if charge > STREAM_BYTES - state.bytes {
            return Err(DeliveryError::Capacity(retention_error(
                "prompt stream buffer capacity exhausted",
            )));
        }
        let memory = self
            .memory_budget
            .clone()
            .try_acquire_many_owned(charge as u32)
            .map_err(|_| {
                DeliveryError::Capacity(retention_error("global prompt buffer capacity exhausted"))
            })?;
        let mut bytes = Vec::with_capacity(length);
        serde_json::to_writer(&mut bytes, &frame).map_err(|_| {
            DeliveryError::Buffer(retention_error("could not encode prompt stream frame"))
        })?;
        debug_assert_eq!(bytes.len(), length);
        state.pending.push_back(PendingFrame {
            bytes: bytes.into_boxed_slice(),
            events,
            _memory: memory,
        });
        state.bytes += charge;
        self.changed.notify_one();
        Ok(())
    }

    /// Lets the drain stop once all retained frames have been delivered.
    pub(super) async fn finish(&self) {
        self.state.lock().await.finished = true;
        self.changed.notify_one();
    }

    /// Releases pending frames and their budget before acknowledging cancellation.
    pub(super) async fn dispose(&self) {
        let mut state = self.state.lock().await;
        state.pending = VecDeque::new();
        state.bytes = 0;
    }

    /// Frees the backlog and wakes a drain that might never receive another credit.
    pub(super) async fn detach_after_capacity_failure(&self) {
        self.exhausted.cancel();
        self.dispose().await;
    }

    /// Sends queued frames in order while the producer may still be adding new ones.
    pub(super) async fn drain(&self) -> Result<(), DeliveryError> {
        tokio::select! {
            biased;
            () = self.document.cancelled() => Ok(()),
            () = self.exhausted.cancelled() => Ok(()),
            result = self.drain_queue() => result,
        }
    }

    /// Sends queued frames while the document is still present.
    async fn drain_queue(&self) -> Result<(), DeliveryError> {
        loop {
            let state = self.state.lock().await;
            let Some(events) = state.pending.front().map(|frame| frame.events) else {
                if state.finished {
                    return Ok(());
                }
                drop(state);
                tokio::select! {
                    () = self.cancellation.cancelled() => return Err(DeliveryError::Closed),
                    () = self.changed.notified() => {}
                }
                continue;
            };
            drop(state);

            let permit = tokio::select! {
                () = self.cancellation.cancelled() => return Err(DeliveryError::Closed),
                permit = self.credits.clone().acquire_many_owned(events) => permit.map_err(|_| DeliveryError::Closed)?,
            };
            let mut state = self.state.lock().await;
            if self.cancellation.is_cancelled() {
                return Err(DeliveryError::Closed);
            }
            if self.is_detached() {
                return Ok(());
            }
            let frame = state
                .pending
                .pop_front()
                .expect("the drain owns the queue head");
            state.bytes -= frame.bytes.len() + FRAME_OVERHEAD;
            if state.pending.is_empty() {
                state.pending = VecDeque::new();
            }
            let value = serde_json::from_slice::<Value>(&frame.bytes).map_err(|_| {
                DeliveryError::Buffer(retention_error(
                    "could not decode retained prompt stream frame",
                ))
            })?;
            self.channel
                .send(value)
                .map_err(|_| DeliveryError::Closed)?;
            permit.forget();
        }
    }
}

/// Reports a private delivery failure without including prompt contents in diagnostics.
fn retention_error(message: &'static str) -> BackendError {
    BackendError::internal(
        "could not retain prompt stream output",
        io::Error::other(message),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream_forwarding::{ContractEventSource, StreamEnd, collect_frames};
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use tokio::sync::mpsc;

    struct HeldSource(mpsc::Receiver<Result<&'static str, BackendError>>);

    impl ContractEventSource<&'static str> for HeldSource {
        /// Keeps the prompt alive until the fixture drops its sender.
        async fn recv(&mut self) -> Option<Result<&'static str, BackendError>> {
            self.0.recv().await
        }

        /// Lets forwarding batch events using the same queue as the awaited path.
        fn try_recv(&mut self) -> Option<Result<&'static str, BackendError>> {
            self.0.try_recv().ok()
        }

        /// Releases the fixture's receiver when the owner settles.
        async fn cancel_and_wait(&mut self) -> Result<(), BackendError> {
            self.0.close();
            Ok(())
        }
    }

    /// Another stream can reuse the exhausted delivery's budget while the owner awaits output.
    #[tokio::test]
    async fn capacity_failure_returns_budget_before_the_prompt_ends() {
        let (mut delivery, mut received) = fixture();
        let limit = FRAME_OVERHEAD + 8;
        let budget = Arc::new(Semaphore::new(limit));
        delivery.memory_budget = budget.clone();
        assert!(delivery.send(json!("hello"), 1).await.is_ok());
        assert_eq!(budget.available_permits(), 1);

        let (sender, receiver) = mpsc::channel(1);
        sender.try_send(Ok("reject this batch")).unwrap();
        let mut source = HeldSource(receiver);
        let forward = collect_frames(
            &mut source,
            &delivery.cancellation,
            /*credits*/ None,
            &delivery.channel,
            Some(&delivery),
            /*document*/ None,
        );
        tokio::pin!(forward);
        // Poll through the rejected frame. The provider still holds its sender open.
        tokio::select! {
            biased;
            _ = &mut forward => panic!("capacity failure stopped the active source"),
            () = std::future::ready(()) => {}
        }
        assert!(!sender.is_closed());
        assert!(!delivery.cancellation.is_cancelled());
        assert_eq!(budget.available_permits(), limit);
        assert!(received.try_recv().is_err());

        let (mut replacement, _) = fixture();
        replacement.memory_budget = budget;
        assert!(replacement.send(json!("hello"), 1).await.is_ok());

        drop(sender);
        assert!(matches!(forward.await, StreamEnd::Failed(_)));
    }

    /// Checks per-frame accounting under more than sixteen independently paused streams.
    #[tokio::test]
    async fn twenty_paused_streams_share_budget_by_actual_bytes() {
        let limit = 512 * 1024;
        let budget = Arc::new(Semaphore::new(limit));
        let mut streams = Vec::new();
        for _ in 0..20 {
            let (mut delivery, mut received) = fixture();
            delivery.memory_budget = budget.clone();
            delivery.credits.add_permits(512);
            for index in 0..600 {
                assert!(delivery.send(json!(index), 1).await.is_ok());
            }
            for index in 0..512 {
                assert_eq!(received.try_recv().unwrap(), json!(index));
            }
            assert!(received.try_recv().is_err());
            streams.push((delivery, received));
        }
        assert_eq!(
            budget.available_permits(),
            limit - 20 * 88 * (FRAME_OVERHEAD + 3)
        );
        for (delivery, mut received) in streams {
            delivery.finish().await;
            delivery.credits.add_permits(88);
            assert!(delivery.drain().await.is_ok());
            for index in 512..600 {
                assert_eq!(received.try_recv().unwrap(), json!(index));
            }
        }
        assert_eq!(budget.available_permits(), limit);
    }

    /// An acknowledgement must not let a fresh frame pass an older pending frame.
    #[tokio::test]
    async fn new_frame_does_not_overtake_backlog_during_resume() {
        let (delivery, mut received) = fixture();
        assert!(delivery.send(json!(1), 1).await.is_ok());
        delivery.credits.add_permits(2);
        // Send another frame after credit arrives and before the drain gets scheduled.
        assert!(delivery.send(json!(2), 1).await.is_ok());
        assert!(received.try_recv().is_err());
        delivery.finish().await;
        assert!(delivery.drain().await.is_ok());
        assert_eq!(received.try_recv().unwrap(), json!(1));
        assert_eq!(received.try_recv().unwrap(), json!(2));
    }

    /// Explicit cancellation releases retained bytes and does not deliver them.
    #[tokio::test]
    async fn cancellation_returns_budget_at_zero_credits() {
        let (mut delivery, mut received) = fixture();
        let limit = FRAME_OVERHEAD + 8;
        delivery.memory_budget = Arc::new(Semaphore::new(limit));
        assert!(delivery.send(json!("hello"), 1).await.is_ok());
        assert_eq!(delivery.memory_budget.available_permits(), 1);
        delivery.cancellation.cancel();
        assert!(matches!(delivery.drain().await, Err(DeliveryError::Closed)));
        delivery.dispose().await;
        assert_eq!(delivery.memory_budget.available_permits(), limit);
        assert!(received.try_recv().is_err());
    }

    /// The old queue returns its permits immediately, even if the prompt is still generating.
    #[tokio::test]
    async fn navigation_releases_shared_budget_without_cancelling_the_turn() {
        let (mut delivery, mut received) = fixture();
        let limit = FRAME_OVERHEAD + 8;
        delivery.memory_budget = Arc::new(Semaphore::new(limit));
        assert!(delivery.send(json!("hello"), 1).await.is_ok());
        assert_eq!(delivery.memory_budget.available_permits(), 1);

        delivery.document.cancel();
        assert!(delivery.drain().await.is_ok());
        delivery.dispose().await;
        assert!(!delivery.cancellation.is_cancelled());
        assert!(delivery.send(json!("later"), 1).await.is_ok());
        assert_eq!(delivery.memory_budget.available_permits(), limit);
        assert!(received.try_recv().is_err());
    }

    /// Creates a test delivery channel without initial credits.
    fn fixture() -> (PromptDelivery, tokio::sync::mpsc::UnboundedReceiver<Value>) {
        let (send, receive) = tokio::sync::mpsc::unbounded_channel();
        let channel = Channel::new(move |body| {
            send.send(body.deserialize::<Value>().unwrap()).unwrap();
            Ok(())
        });
        (
            PromptDelivery::new(
                channel,
                Arc::new(Semaphore::new(0)),
                CancellationToken::new(),
                CancellationToken::new(),
            ),
            receive,
        )
    }
}
