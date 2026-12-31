//! A common FIFO order for independently capacity-limited stdin lanes.

use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::mpsc;

pub(crate) type WriteOrder = Arc<Mutex<u64>>;

pub(crate) struct OrderedFrame<T> {
    pub(crate) position: u64,
    pub(crate) message: T,
}

pub(crate) struct OrderedSender<T> {
    sender: mpsc::Sender<OrderedFrame<T>>,
    order: WriteOrder,
}

impl<T> Clone for OrderedSender<T> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
            order: self.order.clone(),
        }
    }
}

impl<T> OrderedSender<T> {
    pub(crate) fn channel(
        capacity: usize,
        order: WriteOrder,
    ) -> (Self, mpsc::Receiver<OrderedFrame<T>>) {
        let (sender, receiver) = mpsc::channel(capacity);
        (Self { sender, order }, receiver)
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.sender.is_closed()
    }

    pub(crate) async fn send(&self, message: T) -> Result<(), mpsc::error::SendError<T>> {
        let Ok(permit) = self.sender.reserve().await else {
            return Err(mpsc::error::SendError(message));
        };
        self.publish(permit, message);
        Ok(())
    }

    pub(crate) fn try_send(&self, message: T) -> Result<(), mpsc::error::TrySendError<T>> {
        let permit = match self.sender.try_reserve() {
            Ok(permit) => permit,
            Err(mpsc::error::TrySendError::Closed(())) => {
                return Err(mpsc::error::TrySendError::Closed(message));
            }
            Err(mpsc::error::TrySendError::Full(())) => {
                return Err(mpsc::error::TrySendError::Full(message));
            }
        };
        self.publish(permit, message);
        Ok(())
    }

    /// Sequences only admitted frames, and publishes before another sender can get a sequence.
    fn publish(&self, permit: mpsc::Permit<'_, OrderedFrame<T>>, message: T) {
        let mut order = self.order.lock().unwrap_or_else(PoisonError::into_inner);
        let position = *order;
        permit.send(OrderedFrame { position, message });
        *order += 1;
    }
}
