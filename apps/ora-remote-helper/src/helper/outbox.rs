//! The one place that writes to the stream.

use ora_remote_protocol::{
    ErrorCode, FrameError, HelperMessage, Notification, RemoteError, RequestId, Response,
    encode_frame,
};
use serde_json::Value;
use std::io::{self, Write};
use std::sync::{Mutex, PoisonError};

/// Sends whole frames from any thread.
///
/// A write blocks while Ora does not read, so nobody may hold a lock another thread needs while
/// sending. A broken stream is not reported here: the reading side ends the helper.
#[derive(Default)]
pub struct Outbox(Mutex<()>);

impl Outbox {
    /// Answers one request.
    pub fn respond(&self, id: RequestId, result: Result<Value, RemoteError>) {
        let message = HelperMessage::Response(Response { id, result });
        if let Err(FrameError::InvalidLength { length }) = self.send(&message) {
            let error = RemoteError::new(
                ErrorCode::TooLarge,
                format!("the reply of {length} bytes does not fit one message"),
            );
            let _ = self.send(&HelperMessage::Response(Response {
                id,
                result: Err(error),
            }));
        }
    }

    pub fn notify(&self, notification: Notification) {
        let _ = self.send(&HelperMessage::Notification(notification));
    }

    fn send(&self, message: &HelperMessage) -> Result<(), FrameError> {
        let frame = encode_frame(message)?;
        let _turn = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut stdout = io::stdout().lock();
        stdout.write_all(&frame)?;
        stdout.flush()?;
        Ok(())
    }
}
