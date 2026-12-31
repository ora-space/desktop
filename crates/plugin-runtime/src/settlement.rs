//! Per-process queue for replies the host must write even during ordinary request backpressure.

use std::sync::{Arc, Mutex};

use ora_plugin_protocol::MAX_FRAME_LENGTH;
use serde_json::Value;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};

use crate::PluginRuntimeError;
use crate::outbound::{OrderedFrame, OrderedSender, WriteOrder};

/// Cover 192 backlogged replies or two maximum frames, including the active write.
pub(crate) const INITIAL_SETTLEMENT_SLOTS: usize = 256;
pub(crate) const INITIAL_SETTLEMENT_BYTES: usize = 2 * MAX_FRAME_LENGTH;

/// Reserves a slot through the actual write, including the item removed from the queue.
pub(crate) struct Settlement {
    pub(crate) payload: Vec<u8>,
    _slot: OwnedSemaphorePermit,
    _bytes: OwnedSemaphorePermit,
}

pub(crate) struct SettlementSender {
    tx: OrderedSender<Settlement>,
    admission: Mutex<()>,
    slots: Arc<Semaphore>,
    bytes: Arc<Semaphore>,
    saturated: watch::Sender<bool>,
}

impl SettlementSender {
    /// Shares the queue and its in-flight budget with the single stdin writer.
    pub(crate) fn new(
        slots: usize,
        bytes: usize,
        order: WriteOrder,
    ) -> (Self, mpsc::Receiver<OrderedFrame<Settlement>>) {
        let (tx, rx) = OrderedSender::channel(slots, order);
        let (saturated, _) = watch::channel(false);
        (
            Self {
                tx,
                admission: Mutex::new(()),
                slots: Arc::new(Semaphore::new(slots)),
                bytes: Arc::new(Semaphore::new(bytes)),
                saturated,
            },
            rx,
        )
    }

    /// Returns a closed lane for fixtures that construct a runtime without a writer.
    #[cfg(test)]
    pub(crate) fn disconnected() -> Self {
        Self::new(1, 1, WriteOrder::default()).0
    }

    /// Attempts admission immediately. Saturation is sticky for this process generation.
    pub(crate) fn send(&self, frame: Value) -> Result<(), PluginRuntimeError> {
        let _guard = self
            .admission
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.tx.is_closed() {
            return Err(PluginRuntimeError::RequestChannelClosed);
        }
        if *self.saturated.borrow() {
            return Err(PluginRuntimeError::SettlementQueueFull);
        }
        let slot = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| self.saturate())?;
        let payload = serde_json::to_vec(&frame)
            .map_err(|error| PluginRuntimeError::Unavailable(error.to_string()))?;
        let frame_len = payload
            .len()
            .checked_add(1)
            .filter(|&length| length <= MAX_FRAME_LENGTH)
            .and_then(|length| u32::try_from(length).ok())
            .ok_or_else(|| self.saturate())?;
        let bytes = self
            .bytes
            .clone()
            .try_acquire_many_owned(frame_len)
            .map_err(|_| self.saturate())?;
        self.tx
            .try_send(Settlement {
                payload,
                _slot: slot,
                _bytes: bytes,
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Closed(_) => PluginRuntimeError::RequestChannelClosed,
                mpsc::error::TrySendError::Full(_) => self.saturate(),
            })
    }

    /// Resolves after a required reply could not reserve a slot or byte budget.
    pub(crate) async fn wait_for_saturation(&self) {
        let mut saturation = self.saturated.subscribe();
        let _ = saturation.wait_for(|full| *full).await;
    }

    /// Publishes the failure even if a caller drops the response path on error.
    fn saturate(&self) -> PluginRuntimeError {
        self.saturated.send_replace(true);
        PluginRuntimeError::SettlementQueueFull
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A writer that has taken an item still owns its quota until the write settles.
    #[tokio::test]
    async fn stalled_write_counts_toward_the_terminal_queue_limit() {
        let (lane, mut queue) = SettlementSender::new(2, 1024, WriteOrder::default());
        lane.send(json!({"id": 1})).unwrap();
        let still_writing = queue.recv().await.unwrap();
        lane.send(json!({"id": 2})).unwrap();
        assert!(matches!(
            lane.send(json!({"id": 3})),
            Err(PluginRuntimeError::SettlementQueueFull)
        ));
        lane.wait_for_saturation().await;
        drop(still_writing);
        drop(queue);
        assert_eq!(lane.slots.available_permits(), 2);
        assert_eq!(lane.bytes.available_permits(), 1024);
        let (next, _next_queue) = SettlementSender::new(2, 1024, WriteOrder::default());
        next.send(json!({"id": 4})).unwrap();
    }

    /// The aggregate wire limit includes bytes already owned by the writer.
    #[tokio::test]
    async fn writing_payload_holds_its_byte_budget() {
        let frame = json!({"id": 1});
        let limit = serde_json::to_vec(&frame).unwrap().len() + 1;
        let (lane, mut queue) = SettlementSender::new(4, limit, WriteOrder::default());
        lane.send(frame.clone()).unwrap();
        let still_writing = queue.recv().await.unwrap();
        assert_eq!(
            lane.send(frame),
            Err(PluginRuntimeError::SettlementQueueFull)
        );
        drop(still_writing);
        assert_eq!(lane.bytes.available_permits(), limit);
        assert_eq!(lane.slots.available_permits(), 4);
    }

    /// Fill the default byte boundary with two real serialized maximum frames.
    #[tokio::test]
    async fn two_maximum_settlements_hold_the_entire_byte_budget() {
        let (lane, mut queue) = SettlementSender::new(
            INITIAL_SETTLEMENT_SLOTS,
            INITIAL_SETTLEMENT_BYTES,
            WriteOrder::default(),
        );
        let frame = || Value::String("x".repeat(MAX_FRAME_LENGTH - 3));
        lane.send(frame()).unwrap();
        let writing = queue.recv().await.unwrap();
        lane.send(frame()).unwrap();
        assert_eq!(lane.bytes.available_permits(), 0);
        assert_eq!(
            lane.send(json!(0)),
            Err(PluginRuntimeError::SettlementQueueFull)
        );
        drop((writing, queue));
        assert_eq!(lane.bytes.available_permits(), INITIAL_SETTLEMENT_BYTES);
    }

    /// The 192-reply baseline fits the measured limits before the writer consumes a frame.
    #[tokio::test]
    async fn settlement_lane_admits_the_measured_short_pause_batch() {
        use super::{INITIAL_SETTLEMENT_BYTES, INITIAL_SETTLEMENT_SLOTS};

        let (lane, mut queue) = SettlementSender::new(
            INITIAL_SETTLEMENT_SLOTS,
            INITIAL_SETTLEMENT_BYTES,
            WriteOrder::default(),
        );
        let mut wire_bytes = 0;
        for number in 0..192 {
            let frame = json!({
                "jsonrpc":"2.0", "method":"agent/acp", "params":{
                    "jsonrpc":"2.0", "id":format!("perm-{number:03}-{}", "i".repeat(896)),
                    "result":{"outcome":{"outcome":"cancelled"}},
                },
            });
            wire_bytes += serde_json::to_vec(&frame).unwrap().len() + 1;
            lane.send(frame).unwrap();
        }
        assert_eq!(
            INITIAL_SETTLEMENT_SLOTS - lane.slots.available_permits(),
            192
        );
        assert_eq!(
            INITIAL_SETTLEMENT_BYTES - lane.bytes.available_permits(),
            wire_bytes
        );
        println!(
            "settlements=192 wire_bytes={wire_bytes} free_slots={} free_wire_bytes={}",
            lane.slots.available_permits(),
            lane.bytes.available_permits()
        );
        for _ in 0..192 {
            drop(queue.recv().await.unwrap());
        }
        assert_eq!(lane.slots.available_permits(), INITIAL_SETTLEMENT_SLOTS);
        assert_eq!(lane.bytes.available_permits(), INITIAL_SETTLEMENT_BYTES);
    }
}
