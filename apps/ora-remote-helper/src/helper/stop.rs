//! Giving up long work: Ora cancelled the request, or its time is over.

use ora_remote_protocol::{ErrorCode, RemoteError};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// Set when Ora no longer wants the reply of one request.
#[derive(Clone, Debug, Default)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Fails with the error a cancelled request is answered with.
    pub fn check(&self) -> Result<(), RemoteError> {
        if self.0.load(Ordering::Relaxed) {
            Err(RemoteError::new(ErrorCode::Cancelled, "cancelled by Ora"))
        } else {
            Ok(())
        }
    }
}

/// How long a search may go on.
pub struct Budget<'a> {
    pub cancellation: &'a Cancellation,
    pub deadline: Instant,
}

impl Budget<'_> {
    /// Whether the time is over; a cancelled request fails instead.
    pub fn is_spent(&self) -> Result<bool, RemoteError> {
        self.cancellation.check()?;
        Ok(Instant::now() >= self.deadline)
    }
}
