//! Owns stream registrations from startup through forwarding and application shutdown.

use ora_backend::{BackendError, ErrorClassification};
use ora_contracts::{EmptyErrorParams, PublicError};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;

/// Initial per-stream credit window (in events) granted before the frontend sends its first ack.
pub(crate) const INITIAL_STREAM_CREDITS: usize = 512;

/// Upper bound on accumulated credits so a misbehaving caller cannot grow permits without bound.
const MAX_STREAM_CREDITS: usize = 2048;

/// Shares cancellation with the command, its startup work, and the eventual forwarding task.
#[derive(Clone, Default)]
pub(crate) struct StreamRegistry {
    inner: Arc<RegistryState>,
}

type CleanupReceipt = watch::Receiver<Option<Result<(), BackendError>>>;

struct RegistrationEntry {
    cancellation: CancellationToken,
    completion: CleanupReceipt,
    credits: Arc<Semaphore>,
}

#[derive(Default)]
struct RegistryState {
    registrations: Mutex<HashMap<String, RegistrationEntry>>,
    shutdown: CancellationToken,
    document: Mutex<Arc<CancellationToken>>,
}

/// Holds exclusive ownership of a stream id until startup or forwarding releases it.
pub(crate) struct StreamRegistration {
    cancellation: CancellationToken,
    document: Arc<CancellationToken>,
    completion: watch::Sender<Option<Result<(), BackendError>>>,
    credits: Arc<Semaphore>,
}

impl StreamRegistry {
    #[cfg(test)]
    pub(crate) fn register(&self, id: String) -> Result<StreamRegistration, BackendError> {
        self.register_for_document(id, &self.capture_document())
            .map(|registration| registration.expect("test document replaced during registration"))
    }

    /// Captures the document at IPC ingress, before Tauri schedules asynchronous startup.
    pub(crate) fn capture_document(&self) -> Arc<CancellationToken> {
        self.inner
            .document
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Claims an id only if its originating document is still current.
    pub(crate) fn register_for_document(
        &self,
        id: String,
        document: &Arc<CancellationToken>,
    ) -> Result<Option<StreamRegistration>, BackendError> {
        let current = self
            .inner
            .document
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !Arc::ptr_eq(&current, document) {
            return Ok(None);
        }
        let mut registrations = self.inner.registrations.lock().map_err(|_poisoned| {
            BackendError::internal(
                "stream registry is unavailable",
                std::io::Error::other("registry lock poisoned"),
            )
        })?;
        if self.inner.shutdown.is_cancelled() {
            return Err(BackendError::new(
                ErrorClassification::InvalidRequest,
                PublicError::InvalidRequest(EmptyErrorParams {}),
                "Desktop streams are shutting down",
            ));
        }
        if registrations
            .get(&id)
            .is_some_and(|entry| entry.completion.borrow().is_none())
        {
            // The id names a live registration, so the caller must retry under a fresh one; the
            // public code has to say that rather than claim the request itself was malformed.
            return Err(BackendError::new(
                ErrorClassification::Conflict,
                PublicError::ResourceInUse(EmptyErrorParams {}),
                "stream call id is already registered",
            ));
        }
        let cancellation = self.inner.shutdown.child_token();
        // Keep a bounded receipt cache. Evicted and unknown ids cannot claim cleanup success.
        if registrations.len() >= 256 {
            registrations.retain(|_, entry| entry.completion.borrow().is_none());
        }
        let (completion, result) = watch::channel(None);
        let credits = Arc::new(Semaphore::new(INITIAL_STREAM_CREDITS));
        registrations.insert(
            id.clone(),
            RegistrationEntry {
                cancellation: cancellation.clone(),
                completion: result,
                credits: credits.clone(),
            },
        );
        Ok(Some(StreamRegistration {
            cancellation,
            document: document.clone(),
            completion,
            credits,
        }))
    }

    /// Detaches the outgoing main document without cancelling its active prompt turns.
    pub(crate) fn replace_document(&self) {
        let mut current = self
            .inner
            .document
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::take(&mut *current).cancel();
    }

    /// Replenishes consumer credits for a live stream so forwarding can resume sending events.
    pub(crate) fn grant_credits(&self, id: &str, credits: u32) -> Result<(), BackendError> {
        if credits == 0 {
            return Ok(());
        }
        let registrations = self.inner.registrations.lock().map_err(|_poisoned| {
            BackendError::internal(
                "stream registry is unavailable",
                std::io::Error::other("registry lock poisoned"),
            )
        })?;
        // A late credit ack racing with natural stream completion or cancellation is harmless.
        let Some(entry) = registrations.get(id) else {
            return Ok(());
        };
        if entry.completion.borrow().is_some() {
            return Ok(());
        }
        let available = entry.credits.available_permits();
        let headroom = MAX_STREAM_CREDITS.saturating_sub(available);
        let grant = (credits as usize).min(headroom);
        if grant > 0 {
            entry.credits.add_permits(grant);
        }
        Ok(())
    }

    /// Signals cancellation without releasing the id while older startup or forwarding still owns it.
    #[cfg(test)]
    pub(crate) fn cancel(&self, id: &str) -> Result<(), BackendError> {
        let registrations = self.inner.registrations.lock().map_err(|_poisoned| {
            BackendError::internal(
                "stream registry is unavailable",
                std::io::Error::other("registry lock poisoned"),
            )
        })?;
        if let Some(entry) = registrations.get(id) {
            entry.cancellation.cancel();
        }
        Ok(())
    }

    /// Waits at most thirty seconds for the same registration's explicit cleanup receipt.
    /// Timeout stops only this waiter; cleanup and other waiters remain active.
    pub(crate) async fn cancel_and_wait(&self, id: &str) -> Result<(), BackendError> {
        let mut completion = {
            let registrations = self.inner.registrations.lock().map_err(|_| {
                BackendError::internal(
                    "stream registry unavailable",
                    std::io::Error::other("poisoned"),
                )
            })?;
            let entry = registrations.get(id).ok_or_else(|| {
                BackendError::internal(
                    "stream cleanup cannot be confirmed",
                    std::io::Error::other("unknown or expired stream id"),
                )
            })?;
            entry.cancellation.cancel();
            entry.completion.clone()
        };
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                if let Some(result) = completion.borrow().clone() {
                    return result;
                }
                completion.changed().await.map_err(|error| {
                    BackendError::internal("stream cleanup owner disappeared", error)
                })?;
            }
        })
        .await
        .map_err(|error| {
            BackendError::internal(
                "stream cleanup wait timed out; cleanup remains active",
                error,
            )
        })?
    }

    /// Cancels both starting and running streams and rejects every later registration.
    pub(crate) fn shutdown(&self) {
        self.inner.shutdown.cancel();
    }
}

impl StreamRegistration {
    /// Records the owner's result only after its resources and restoration have settled.
    pub(crate) fn finish(self, result: Result<(), BackendError>) {
        self.completion.send_replace(Some(result));
    }

    /// Lets startup and forwarding observe the same cancellation, including application shutdown.
    pub(crate) fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }

    /// Signals that the subscribing document was replaced by a navigation.
    pub(crate) fn document(&self) -> &CancellationToken {
        &self.document
    }

    /// Shares the per-stream credit semaphore between forwarding and frontend credit acks.
    pub(crate) fn credits(&self) -> Arc<Semaphore> {
        self.credits.clone()
    }
}

impl Drop for StreamRegistration {
    /// Releases only this owner's id; cancellation deliberately cannot make it reusable earlier.
    fn drop(&mut self) {
        self.cancellation.cancel();
        if self.completion.borrow().is_none() {
            self.completion
                .send_replace(Some(Err(BackendError::internal(
                    "stream cleanup owner exited without confirmation",
                    std::io::Error::other("cleanup was not acknowledged"),
                ))));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::StreamRegistry;
    use ora_backend::ErrorClassification;
    use ora_logging::with_trace_logging;
    use pretty_assertions::assert_eq;

    /// Pauses an old invoke after ingress, then lets it reach registration after navigation.
    #[test]
    fn invocation_delayed_across_reload_cannot_claim_the_new_document() {
        let registry = StreamRegistry::default();
        let already_running = registry.register("running".to_owned()).unwrap();
        let at_ingress = registry.capture_document();

        registry.replace_document();

        assert!(at_ingress.is_cancelled());
        let register_delayed = || registry.register_for_document("late".to_owned(), &at_ingress);
        assert!(register_delayed().unwrap().is_none());
        let fresh = registry.register("late".to_owned()).unwrap();
        assert!(register_delayed().unwrap().is_none());
        assert!(!fresh.document().is_cancelled());
        assert!(already_running.document().is_cancelled());
        assert!(!already_running.cancellation().is_cancelled());
    }

    /// A duplicate id is contended state, so its classification and public code must agree.
    #[test]
    fn duplicate_registration_reports_a_conflicting_resource() {
        with_trace_logging(|| {
            let registry = StreamRegistry::default();
            let _registration = registry
                .register("fixture".to_string())
                .expect("register stream");

            let Err(error) = registry.register("fixture".to_string()) else {
                panic!("duplicate id must be rejected");
            };

            assert_eq!(
                (error.classification(), error.public_error().code()),
                (ErrorClassification::Conflict, "resource_in_use")
            );
        });
    }

    /// A cancelled creator retains its id until its resources have actually been released.
    #[test]
    fn cancellation_during_startup_cannot_release_another_generation() {
        with_trace_logging(|| {
            let registry = StreamRegistry::default();
            let registration = registry
                .register("fixture".to_string())
                .expect("register stream");
            assert!(registry.register("fixture".to_string()).is_err());
            registry.cancel("fixture").expect("cancel during startup");
            assert!(registration.cancellation().is_cancelled());
            assert!(registry.register("fixture".to_string()).is_err());
            drop(registration);
            let replacement = registry
                .register("fixture".to_string())
                .expect("reuse released id");
            assert!(!replacement.cancellation().is_cancelled());
        });
    }

    /// Shutdown reaches every phase and a cancelled runtime cannot accept fresh subscriptions.
    #[test]
    fn shutdown_cancels_all_registrations_and_prevents_reopening() {
        with_trace_logging(|| {
            let registry = StreamRegistry::default();
            let starting = registry
                .register("starting".to_string())
                .expect("starting stream");
            let running = registry
                .register("running".to_string())
                .expect("running stream");
            registry.shutdown();
            assert!(starting.cancellation().is_cancelled());
            assert!(running.cancellation().is_cancelled());
            assert!(registry.register("later".to_string()).is_err());
            registry
                .cancel("already-finished")
                .expect("late cancellation is idempotent");
        });
    }
    /// Concurrent and repeated cancellation wait for the owner's receipt, including failures.
    #[tokio::test]
    async fn cancellation_receipt_waits_and_repeats() {
        for succeeds in [true, false] {
            let registry = StreamRegistry::default();
            let registration = registry.register("receipt".to_string()).expect("register");
            let first = registry.cancel_and_wait("receipt");
            let second = registry.cancel_and_wait("receipt");
            tokio::pin!(first, second);
            tokio::select! { biased; _ = &mut first => panic!("premature receipt"), () = std::future::ready(()) => {} }
            tokio::select! { biased; _ = &mut second => panic!("premature repeated receipt"), () = std::future::ready(()) => {} }
            assert!(registration.cancellation().is_cancelled());
            registration.finish(if succeeds {
                Ok(())
            } else {
                Err(ora_backend::BackendError::internal(
                    "cleanup failed",
                    std::io::Error::other("fixture"),
                ))
            });
            assert_eq!(
                (
                    first.await.is_ok(),
                    second.await.is_ok(),
                    registry.cancel_and_wait("receipt").await.is_ok()
                ),
                (succeeds, succeeds, succeeds)
            );
        }
    }

    /// Unwinding the owner or querying an unknown id cannot synthesize cleanup success.
    #[tokio::test]
    async fn missing_confirmation_is_an_error() {
        let registry = StreamRegistry::default();
        let registration = registry.register("lost".to_string()).expect("register");
        drop(registration);
        assert!(registry.cancel_and_wait("lost").await.is_err());
        assert!(registry.cancel_and_wait("unknown").await.is_err());
    }
    /// A deadline reports failure while keeping the registration and its eventual receipt alive.
    #[tokio::test(start_paused = true)]
    async fn timeout_does_not_abort_cleanup_or_release_the_id() {
        let registry = StreamRegistry::default();
        let registration = registry.register("blocked".to_string()).expect("register");
        let error = registry
            .cancel_and_wait("blocked")
            .await
            .expect_err("deadline expires");
        assert!(error.to_string().contains("timed out"));
        assert!(registration.cancellation().is_cancelled());
        assert!(registry.register("blocked".to_string()).is_err());
        registration.finish(Ok(()));
        registry
            .cancel_and_wait("blocked")
            .await
            .expect("later confirmation");
    }
}
