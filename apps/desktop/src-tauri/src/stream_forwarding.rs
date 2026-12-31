//! Bridges backend event streams onto Tauri IPC Channels.
//!
//! Every stream started at the command seam is deferred: the command returns before any event
//! exists, so the forwarding task owns the request's `RequestLifecycle` and is solely responsible
//! for emitting its single completion event. Each way a stream can end — caller cancellation, a
//! terminal backend error, natural exhaustion, or the frontend Channel disappearing — must claim
//! that completion, otherwise the request leaves no closing record in the logs.
//!
//! Terminal frames claim their completion from the backend outcome *before* being sent, so a
//! Channel that dies while the last frame is in flight keeps the real backend result in the log
//! rather than rewriting it as a cancellation. The recorded outcome therefore describes how the
//! backend stream ended, not whether the webview observed its final frame.

use crate::stream_registry::StreamRegistration;
use crate::workspace_files::workspace_file_backend_error;
use ora_backend::{BackendError, RequestLifecycle};
use ora_contracts::{WorkspaceFileChange, WorkspaceFileEventBatch};
use serde::Serialize;
use std::time::Duration;
use tauri::ipc::Channel;

mod prompt_delivery;
use prompt_delivery::{DeliveryError, PromptDelivery};

/// Maximum number of ready events coalesced into one IPC batch frame.
const MAX_BATCH_EVENTS: usize = 64;

/// Maximum serialized JSON byte budget for one multi-event IPC batch frame (256 KiB).
/// Keeps large tool outputs or diffs from combining into multi-megabyte WebView IPC payloads.
const MAX_BATCH_BYTES: usize = 256 * 1024;

/// Counts serialized JSON bytes without allocating an intermediate string buffer.
struct JsonByteCounter(usize);

impl std::io::Write for JsonByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Computes the serialized JSON byte length of one event without heap allocation.
fn serialized_json_bytes<T: Serialize>(value: &T) -> usize {
    let mut counter = JsonByteCounter(0);
    if serde_json::to_writer(&mut counter, value).is_ok() {
        counter.0
    } else {
        MAX_BATCH_BYTES
    }
}

/// Abstracts an ordered backend event stream so forwarding can be tested in isolation.
trait ContractEventSource<Event>: Send {
    /// Receives the next ordered event or terminal error.
    fn recv(
        &mut self,
    ) -> impl std::future::Future<Output = Option<Result<Event, BackendError>>> + Send;

    /// Returns an already-buffered event without awaiting.
    fn try_recv(&mut self) -> Option<Result<Event, BackendError>>;

    /// Cancels the underlying source and waits for cleanup confirmation.
    fn cancel_and_wait(
        &mut self,
    ) -> impl std::future::Future<Output = Result<(), BackendError>> + Send;
}

impl<Event: Send + 'static> ContractEventSource<Event> for ora_backend::SessionEventStream<Event> {
    fn recv(
        &mut self,
    ) -> impl std::future::Future<Output = Option<Result<Event, BackendError>>> + Send {
        ora_backend::SessionEventStream::recv(self)
    }

    fn try_recv(&mut self) -> Option<Result<Event, BackendError>> {
        ora_backend::SessionEventStream::try_recv(self)
    }

    fn cancel_and_wait(
        &mut self,
    ) -> impl std::future::Future<Output = Result<(), BackendError>> + Send {
        ora_backend::SessionEventStream::cancel_and_wait(self)
    }
}

/// How forwarding reacts to credit starvation and an outgoing WebView document.
#[derive(Clone, Copy)]
pub(crate) enum EventFlow {
    DocumentCredited,
    BufferedPrompt,
}

/// Forwards ordered data, batch, and terminal frames using the producer's flow policy.
pub(crate) async fn forward_contract_stream<Event>(
    stream: ora_backend::SessionEventStream<Event>,
    registration: StreamRegistration,
    on_event: Channel<serde_json::Value>,
    lifecycle: RequestLifecycle,
    flow: EventFlow,
) where
    Event: Serialize + Send + 'static,
{
    forward_event_source(stream, registration, on_event, lifecycle, flow).await;
}

/// Drives credit-gated batch forwarding for any ordered contract event source.
async fn forward_event_source<Event, Source>(
    mut stream: Source,
    registration: StreamRegistration,
    on_event: Channel<serde_json::Value>,
    lifecycle: RequestLifecycle,
    flow: EventFlow,
) where
    Event: Serialize + Send + 'static,
    Source: ContractEventSource<Event>,
{
    let cancellation = registration.cancellation().clone();
    let credits = registration.credits();
    let (outcome, cleanup) = match flow {
        EventFlow::DocumentCredited => {
            let outcome = tokio::select! {
                biased;
                // Interrupt both credit starvation and backend reads. The normal cleanup below
                // joins the cancelled subscription before publishing its receipt.
                () = registration.document().cancelled() => StreamEnd::Cancelled,
                outcome = collect_frames(
                    &mut stream,
                    &cancellation,
                    Some(&credits),
                    &on_event,
                    /*delivery*/ None,
                    Some(registration.document()),
                ) => outcome,
            };
            (outcome, stream.cancel_and_wait().await)
        }
        EventFlow::BufferedPrompt => {
            let delivery = PromptDelivery::new(
                on_event.clone(),
                credits,
                cancellation.clone(),
                registration.document().clone(),
            );
            let (produced, delivered) = tokio::join!(
                async {
                    let outcome = collect_frames(
                        &mut stream,
                        &cancellation,
                        None,
                        &on_event,
                        Some(&delivery),
                        /*document*/ None,
                    )
                    .await;
                    let cleanup = stream.cancel_and_wait().await;
                    delivery.finish().await;
                    (outcome, cleanup)
                },
                async {
                    let result = delivery.drain().await;
                    if result.is_err() {
                        cancellation.cancel();
                    }
                    delivery.dispose().await;
                    result
                },
            );
            match delivered {
                Ok(()) => produced,
                Err(error) => (error.into(), produced.1),
            }
        }
    };
    let terminal_channel = (!registration.document().is_cancelled()).then_some(on_event);
    finish_contract_stream(outcome, cleanup, registration, terminal_channel, lifecycle);
}

/// Batches runtime frames; prompt delivery can queue without stalling the actor on credits.
async fn collect_frames<Event, Source>(
    stream: &mut Source,
    cancellation: &tokio_util::sync::CancellationToken,
    credits: Option<&std::sync::Arc<tokio::sync::Semaphore>>,
    on_event: &Channel<serde_json::Value>,
    delivery: Option<&PromptDelivery>,
    document: Option<&tokio_util::sync::CancellationToken>,
) -> StreamEnd
where
    Event: Serialize + Send + 'static,
    Source: ContractEventSource<Event>,
{
    // An event pulled during greedy drain whose size would exceed `MAX_BATCH_BYTES` stays here
    // with its credit already accounted for, so the next outer iteration sends it immediately.
    let mut deferred: Option<(Event, usize)> = None;
    loop {
        if cancellation.is_cancelled() {
            break StreamEnd::Cancelled;
        }
        if delivery.is_some_and(PromptDelivery::is_detached) {
            drop(deferred.take());
            // The actor still owns this turn and persists its history. Keep its output queue
            // moving without serializing or retaining frames for the outgoing document.
            break drain_detached(stream, cancellation).await;
        }
        let (first_data, mut batch_bytes) = if let Some(item) = deferred.take() {
            item
        } else {
            // Wait for at least one consumer credit before pulling from the backend stream so
            // backpressure propagates naturally into bounded Rust channels and replay workers.
            let first_permit = if let Some(credits) = credits {
                Some(tokio::select! {
                    () = cancellation.cancelled() => break StreamEnd::Cancelled,
                    permit = credits.clone().acquire_owned() => match permit {
                        Ok(permit) => permit,
                        Err(_) => break StreamEnd::Cancelled,
                    }
                })
            } else {
                None
            };
            let first_event = tokio::select! {
                () = cancellation.cancelled() => break StreamEnd::Cancelled,
                event = stream.recv() => event,
            };
            match first_event {
                Some(Ok(data)) => {
                    if let Some(permit) = first_permit {
                        permit.forget();
                    }
                    let bytes = serialized_json_bytes(&data);
                    (data, bytes)
                }
                Some(Err(error)) => {
                    drop(first_permit);
                    break StreamEnd::Failed(error);
                }
                None => {
                    drop(first_permit);
                    break StreamEnd::Finished;
                }
            }
        };
        let mut batch = vec![first_data];
        // Greedily drain already-buffered events without adding latency to low-rate streams,
        // staying within both the remaining credit window and the per-frame byte budget.
        let mut terminal = None;
        while batch.len() < MAX_BATCH_EVENTS && batch_bytes < MAX_BATCH_BYTES {
            let permit = if let Some(credits) = credits {
                let Ok(permit) = credits.clone().try_acquire_owned() else {
                    break;
                };
                Some(permit)
            } else {
                None
            };
            match stream.try_recv() {
                Some(Ok(data)) => {
                    if let Some(permit) = permit {
                        permit.forget();
                    }
                    let item_bytes = serialized_json_bytes(&data);
                    let overhead = r#"{"type":"batch","items":[]}"#.len() + batch.len();
                    if batch_bytes
                        .saturating_add(item_bytes)
                        .saturating_add(overhead)
                        > MAX_BATCH_BYTES
                    {
                        deferred = Some((data, item_bytes));
                        break;
                    }
                    batch_bytes += item_bytes;
                    batch.push(data);
                }
                Some(Err(error)) => {
                    drop(permit);
                    terminal = Some(StreamEnd::Failed(error));
                    break;
                }
                None => {
                    drop(permit);
                    break;
                }
            }
        }
        let events = batch.len();
        let frame = if events == 1 {
            let data = batch.pop().expect("single-item batch");
            serde_json::json!({ "type": "data", "data": data })
        } else {
            serde_json::json!({ "type": "batch", "items": batch })
        };
        // A hot stream can send multiple ready batches in one poll, so check the page at send time.
        if let Some(delivery) = delivery {
            match delivery.send(frame, events as u32).await {
                Ok(()) => {}
                Err(DeliveryError::Capacity(error)) => {
                    drop(deferred.take());
                    delivery.detach_after_capacity_failure().await;
                    // Returning an IPC error now would make the frontend cancel this same
                    // registration. Keep it available for an actual user stop until EOF.
                    let outcome = match terminal {
                        Some(outcome) => outcome,
                        None => drain_detached(stream, cancellation).await,
                    };
                    break match outcome {
                        StreamEnd::Finished => StreamEnd::Failed(error),
                        outcome => outcome,
                    };
                }
                Err(error) => break error.into(),
            }
        } else if document.is_some_and(|document| document.is_cancelled())
            || on_event.send(frame).is_err()
        {
            break StreamEnd::Cancelled;
        }
        if let Some(end) = terminal {
            break end;
        }
    }
}

/// Reads remaining provider events without retaining them, while preserving explicit cancellation.
async fn drain_detached<Event, Source>(
    stream: &mut Source,
    cancellation: &tokio_util::sync::CancellationToken,
) -> StreamEnd
where
    Source: ContractEventSource<Event>,
{
    loop {
        tokio::select! {
            biased;
            () = cancellation.cancelled() => return StreamEnd::Cancelled,
            event = stream.recv() => match event {
                Some(Ok(_)) => {}
                Some(Err(error)) => return StreamEnd::Failed(error),
                None => return StreamEnd::Finished,
            },
        }
    }
}

/// Settles the business outcome and the independent cleanup receipt at the transport boundary.
fn finish_contract_stream(
    outcome: StreamEnd,
    cleanup: Result<(), BackendError>,
    registration: StreamRegistration,
    on_event: Option<Channel<serde_json::Value>>,
    lifecycle: RequestLifecycle,
) {
    let outcome = match (outcome, &cleanup) {
        (StreamEnd::Failed(error), _) => StreamEnd::Failed(error),
        (outcome, Ok(())) => outcome,
        (StreamEnd::Cancelled | StreamEnd::Finished, Err(error)) => {
            StreamEnd::Failed(error.clone())
        }
    };
    match outcome {
        StreamEnd::Cancelled => lifecycle.complete_cancellation(),
        StreamEnd::Finished => {
            lifecycle.complete_success();
            if let Some(on_event) = on_event {
                let _ = on_event.send(serde_json::json!({ "type": "end" }));
            }
        }
        StreamEnd::Failed(error) => {
            lifecycle.complete_failure(&error);
            if let Some(on_event) = on_event {
                let _ = on_event.send(serde_json::json!({ "type": "error", "error": error.contract_error(lifecycle.request_id()) }));
            }
        }
    }
    registration.finish(cleanup);
}

/// Defers lifecycle completion until owner cleanup has also settled.
enum StreamEnd {
    Cancelled,
    Finished,
    Failed(BackendError),
}

impl From<DeliveryError> for StreamEnd {
    /// Translates private delivery errors into the existing stream lifecycle outcomes.
    fn from(error: DeliveryError) -> Self {
        match error {
            DeliveryError::Closed => Self::Cancelled,
            DeliveryError::Capacity(error) | DeliveryError::Buffer(error) => Self::Failed(error),
        }
    }
}

/// Forwards debounced native file changes until cancellation or document replacement.
pub(crate) async fn forward_workspace_watch(
    watcher: ora_fs::WorkspaceWatcher,
    registration: StreamRegistration,
    on_event: Channel<serde_json::Value>,
    lifecycle: RequestLifecycle,
) {
    let cancellation = registration.cancellation().clone();
    let document = registration.document().clone();
    let terminal_channel = on_event.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let stopped = || cancellation.is_cancelled() || document.is_cancelled();
        // Return the native owner on errors and closed channels too, so every exit awaits close.
        let outcome = (|| {
            while !stopped() {
                match watcher.receive_batch(Duration::from_millis(100)) {
                    Ok(Some(changes)) if !changes.is_empty() => {
                        let data = WorkspaceFileEventBatch {
                            changes: changes.into_iter().map(to_contract_change).collect(),
                        };
                        let frame = serde_json::json!({ "type": "data", "data": data });
                        // A native read may have overlapped navigation.
                        if stopped() {
                            break;
                        }
                        if on_event.send(frame).is_err() {
                            return Err(WatchStop::ChannelClosed);
                        }
                    }
                    Ok(Some(_)) | Ok(None) => {}
                    Err(error) => return Err(WatchStop::Watcher(error)),
                }
            }
            Ok(())
        })();
        (watcher, outcome)
    })
    .await;

    let (result, cleanup) = match result {
        Ok((watcher, result)) => (
            Ok(result),
            watcher.close().await.map_err(workspace_file_backend_error),
        ),
        Err(error) => {
            let cleanup = BackendError::internal(
                "workspace watcher cleanup was not confirmed",
                std::io::Error::other(error.to_string()),
            );
            (Err(error), Err(cleanup))
        }
    };
    let outcome = match result {
        Ok(Ok(())) => StreamEnd::Cancelled,
        Ok(Err(WatchStop::ChannelClosed)) => StreamEnd::Cancelled,
        Ok(Err(WatchStop::Watcher(error))) => {
            StreamEnd::Failed(workspace_file_backend_error(error))
        }
        Err(error) => StreamEnd::Failed(BackendError::internal(
            "Desktop workspace watcher failed",
            error,
        )),
    };
    let terminal_channel = (!registration.document().is_cancelled()).then_some(terminal_channel);
    finish_contract_stream(outcome, cleanup, registration, terminal_channel, lifecycle);
}

/// Distinguishes the two reasons the blocking watch loop stops before cancellation.
enum WatchStop {
    ChannelClosed,
    Watcher(ora_fs::WorkspaceFileSystemError),
}

/// Converts native watcher events to the shared file-change contract.
fn to_contract_change(change: ora_fs::WorkspaceChange) -> WorkspaceFileChange {
    match change.kind {
        ora_fs::WorkspaceChangeKind::Created => WorkspaceFileChange::Created { path: change.path },
        ora_fs::WorkspaceChangeKind::Modified => {
            WorkspaceFileChange::Modified { path: change.path }
        }
        ora_fs::WorkspaceChangeKind::Removed => WorkspaceFileChange::Removed { path: change.path },
        ora_fs::WorkspaceChangeKind::Renamed { from } => WorkspaceFileChange::Renamed {
            from,
            path: change.path,
        },
        ora_fs::WorkspaceChangeKind::RescanRequired => WorkspaceFileChange::RescanRequired,
    }
}

#[cfg(test)]
mod tests {
    use super::{EventFlow, forward_contract_stream, forward_workspace_watch};
    use crate::stream_registry::StreamRegistry;
    use ora_backend::{AppEventHub, RequestLifecycle, UuidRequestIdGenerator};
    use ora_logging::with_recorded_trace_logging;
    use pretty_assertions::assert_eq;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tauri::ipc::Channel;
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, Layer};

    const STREAM_CALL_ID: &str = "test-stream-call-id";

    /// Bounds the wait for a native filesystem event so a silent platform fails instead of hanging.
    const NATIVE_EVENT_TIMEOUT: Duration = Duration::from_secs(30);

    /// A stream whose frontend Channel disconnects must still record one completion event.
    ///
    /// The disconnect happens on a non-terminal data frame, which is the case that previously
    /// broke out of the forwarding loop without claiming the lifecycle at all.
    #[test]
    fn channel_disconnect_on_a_data_frame_completes_the_request_as_cancelled() {
        let recorder = OutcomeRecorder::default();
        let registry = StreamRegistry::default();
        let registration = registry
            .register(STREAM_CALL_ID.to_string())
            .expect("register stream");
        let send_attempts = Arc::new(AtomicUsize::new(0));

        with_recorded_trace_logging(recorder.layer(), || {
            runtime().block_on(async {
                // `subscribe` seeds the stream with `AppEvent::Ready`, so the first frame the
                // loop forwards is a non-terminal data frame.
                let stream = AppEventHub::new().subscribe();
                forward_contract_stream(
                    stream,
                    registration,
                    disconnected_channel(send_attempts.clone()),
                    RequestLifecycle::start("test_stream", &UuidRequestIdGenerator),
                    EventFlow::DocumentCredited,
                )
                .await;
            });
        });

        assert_eq!(send_attempts.load(Ordering::SeqCst), 1);
        assert_eq!(recorder.outcomes(), vec!["cancelled".to_string()]);
        assert!(registry.register(STREAM_CALL_ID.to_string()).is_ok());
    }

    /// Cancelling a live stream records exactly one cancellation and releases its registration.
    ///
    /// The Channel here stays connected, so the loop leaves through the cancellation branch
    /// rather than the disconnect branch even when `select!` forwards the seeded event first.
    #[test]
    fn cancellation_completes_the_request_once_and_releases_the_registration() {
        let recorder = OutcomeRecorder::default();
        let registry = StreamRegistry::default();
        let registration = registry
            .register(STREAM_CALL_ID.to_string())
            .expect("register stream");
        registry.cancel(STREAM_CALL_ID).expect("cancel stream");

        with_recorded_trace_logging(recorder.layer(), || {
            runtime().block_on(async {
                let stream = AppEventHub::new().subscribe();
                forward_contract_stream(
                    stream,
                    registration,
                    connected_channel(),
                    RequestLifecycle::start("test_stream", &UuidRequestIdGenerator),
                    EventFlow::DocumentCredited,
                )
                .await;
            });
        });

        assert_eq!(recorder.outcomes(), vec!["cancelled".to_string()]);
        assert!(registry.register(STREAM_CALL_ID.to_string()).is_ok());
    }

    /// Navigation releases a real app event subscription even when no new invalidation arrives.
    #[test]
    fn reload_cleans_up_an_idle_application_event_subscription() {
        ora_logging::with_trace_logging(|| {
            runtime().block_on(async {
                let registry = StreamRegistry::default();
                let registration = registry.register("app-event-page".to_owned()).unwrap();
                let hub = AppEventHub::new();
                let (sender, mut frames) = tokio::sync::mpsc::unbounded_channel();
                let channel = Channel::new(move |body| {
                    sender
                        .send(body.deserialize::<serde_json::Value>().unwrap())
                        .unwrap();
                    Ok(())
                });
                let mut task = tokio::spawn(forward_contract_stream(
                    hub.subscribe(),
                    registration,
                    channel,
                    RequestLifecycle::start("app_events_reload", &UuidRequestIdGenerator),
                    EventFlow::DocumentCredited,
                ));
                assert_eq!(
                    tokio::time::timeout(Duration::from_secs(2), frames.recv())
                        .await
                        .unwrap()
                        .unwrap(),
                    serde_json::json!({"type":"data", "data":{"type":"ready"}}),
                );
                registry.replace_document();
                let result = tokio::time::timeout(Duration::from_secs(2), &mut task).await;
                registry.cancel_and_wait("app-event-page").await.unwrap();
                result
                    .expect("reload must stop an idle application subscription")
                    .unwrap();
                assert!(frames.recv().await.is_none());
            });
        });
    }

    /// A native watch must close on navigation even while no filesystem changes arrive.
    #[test]
    fn reload_closes_an_idle_native_watch_and_confirms_cleanup() {
        ora_logging::with_trace_logging(|| {
            runtime().block_on(async {
                let root = tempfile::tempdir().unwrap();
                let registry = StreamRegistry::default();
                let registration = registry.register("file-watch-page".to_owned()).unwrap();
                let watcher = ora_fs::WorkspaceWatcher::start(root.path()).unwrap();
                let mut task = tokio::spawn(forward_workspace_watch(
                    watcher,
                    registration,
                    connected_channel(),
                    RequestLifecycle::start("native_watch_reload", &UuidRequestIdGenerator),
                ));
                tokio::task::yield_now().await;
                assert!(!task.is_finished());
                registry.replace_document();
                let result = tokio::time::timeout(NATIVE_EVENT_TIMEOUT, &mut task).await;
                registry.cancel_and_wait("file-watch-page").await.unwrap();
                result
                    .expect("reload must close a live native watch")
                    .unwrap();
            });
        });
    }

    /// A watch stream whose frontend Channel disconnects completes as cancelled, not success.
    ///
    /// The blocking watch loop returns `Ok(())` on both a clean stop and a dead Channel, so this
    /// pins the outcome that distinguishes them and would silently regress to `success` if the
    /// disconnect were ever folded back into the normal exit.
    #[test]
    fn watch_channel_disconnect_completes_the_request_as_cancelled() {
        let recorder = OutcomeRecorder::default();
        let registry = StreamRegistry::default();
        let registration = registry
            .register(STREAM_CALL_ID.to_string())
            .expect("register stream");
        let workspace = tempfile::TempDir::new().unwrap();
        let watcher = ora_fs::WorkspaceWatcher::start(workspace.path()).unwrap();
        // The watcher is already running, so this change is queued before forwarding starts and
        // the loop's first batch is the data frame whose send must fail.
        std::fs::write(workspace.path().join("watched.txt"), "changed").unwrap();
        let send_attempts = Arc::new(AtomicUsize::new(0));
        let timeout_guard = registration.cancellation().clone();
        std::thread::spawn(move || {
            std::thread::sleep(NATIVE_EVENT_TIMEOUT);
            timeout_guard.cancel();
        });

        with_recorded_trace_logging(recorder.layer(), || {
            runtime().block_on(forward_workspace_watch(
                watcher,
                registration,
                disconnected_channel(send_attempts.clone()),
                RequestLifecycle::start("test_watch_stream", &UuidRequestIdGenerator),
            ));
        });

        // A zero count means the safety net cancelled the stream before any native event arrived,
        // which would make the expected outcome pass for the wrong reason.
        assert_eq!(send_attempts.load(Ordering::SeqCst), 1);
        assert_eq!(recorder.outcomes(), vec!["cancelled".to_string()]);
        assert!(registry.register(STREAM_CALL_ID.to_string()).is_ok());
    }

    /// A running stream cannot confirm cancellation while notify still owns a blocked callback.
    #[test]
    fn running_watch_cancellation_waits_for_native_release() {
        ora_logging::with_trace_logging(|| {
            runtime().block_on(async {
                let workspace = tempfile::TempDir::new().unwrap();
                let (watcher, gate) =
                    ora_fs::watch_test_support::blocked_watcher(workspace.path()).unwrap();
                std::fs::write(workspace.path().join("trigger"), "event").unwrap();
                gate.wait_until_entered().unwrap();
                let registry = StreamRegistry::default();
                let registration = registry.register("blocked-native-run".to_string()).unwrap();
                registration.cancellation().cancel();
                let forwarding = forward_workspace_watch(
                    watcher,
                    registration,
                    connected_channel(),
                    RequestLifecycle::start("blocked_native_run", &UuidRequestIdGenerator),
                );
                tokio::pin!(forwarding);
                let early = tokio::time::timeout(Duration::from_millis(100), &mut forwarding).await;
                assert!(
                    early.is_err(),
                    "running cancellation confirmed while native callback was blocked"
                );
                assert!(
                    tokio::time::timeout(
                        std::time::Duration::from_millis(100),
                        registry.cancel_and_wait("blocked-native-run")
                    )
                    .await
                    .is_err()
                );
                gate.release();
                tokio::time::timeout(NATIVE_EVENT_TIMEOUT, &mut forwarding)
                    .await
                    .unwrap();
                registry
                    .cancel_and_wait("blocked-native-run")
                    .await
                    .unwrap();
            })
        });
    }

    /// Cleanup failures belong to the cancellation receipt and must not overwrite a domain failure.
    #[test]
    fn business_failure_survives_a_simultaneous_cleanup_failure() {
        ora_logging::with_trace_logging(|| {
            runtime().block_on(async {
            let registry = StreamRegistry::default();
            let registration = registry.register("both-failed".to_string()).unwrap();
            let frames = Arc::new(Mutex::new(Vec::new()));
            let captured = frames.clone();
            let channel = Channel::new(move |body| {
                if let tauri::ipc::InvokeResponseBody::Json(json) = body {
                    captured.lock().unwrap().push(serde_json::from_str::<serde_json::Value>(&json).unwrap());
                }
                Ok(())
            });
            let lifecycle = RequestLifecycle::start("both_failed", &UuidRequestIdGenerator);
            let request_id = lifecycle.request_id().clone();
            let failure = ora_backend::BackendError::new(ora_backend::ErrorClassification::Conflict, ora_contracts::PublicError::SessionHistoryDegraded(ora_contracts::EmptyErrorParams {}), "history is degraded");
            let cleanup = ora_backend::BackendError::new(ora_backend::ErrorClassification::Internal, ora_contracts::PublicError::AgentRuntimeUnavailable(ora_contracts::EmptyErrorParams {}), "cleanup unconfirmed");
            super::finish_contract_stream(super::StreamEnd::Failed(failure), Err(cleanup), registration, Some(channel), lifecycle);
            assert_eq!(*frames.lock().unwrap(), vec![serde_json::json!({"type":"error", "error":{"code":"session_history_degraded", "params":{}, "requestId":request_id}})]);
            assert_eq!(registry.cancel_and_wait("both-failed").await.unwrap_err().public_error(), &ora_contracts::PublicError::AgentRuntimeUnavailable(ora_contracts::EmptyErrorParams {}));
        })
        });
    }

    /// Channel-backed event source for testing credit backpressure and high-concurrency forwarding.
    struct TestEventSource<Event> {
        receiver: tokio::sync::mpsc::Receiver<Result<Event, ora_backend::BackendError>>,
        producer: Option<tokio::task::JoinHandle<()>>,
    }

    /// Models the upstream budget held by a live follower until its owner confirms cleanup.
    struct BudgetedFollower {
        source: TestEventSource<u32>,
        pending: Option<tokio::sync::OwnedSemaphorePermit>,
    }

    impl Drop for BudgetedFollower {
        /// Distinguishes confirmed cleanup from an implicit refund when the forwarding task exits.
        fn drop(&mut self) {
            if !std::thread::panicking() {
                assert!(
                    self.pending.is_none(),
                    "follower dropped without cleanup confirmation"
                );
            }
        }
    }

    impl super::ContractEventSource<u32> for BudgetedFollower {
        async fn recv(&mut self) -> Option<Result<u32, ora_backend::BackendError>> {
            self.source.recv().await
        }

        fn try_recv(&mut self) -> Option<Result<u32, ora_backend::BackendError>> {
            self.source.try_recv()
        }

        async fn cancel_and_wait(&mut self) -> Result<(), ora_backend::BackendError> {
            self.source.cancel_and_wait().await?;
            drop(self.pending.take());
            Ok(())
        }
    }

    /// Credit starvation cannot retain a stale follower until the turn or new view finishes.
    #[tokio::test]
    async fn reload_releases_the_old_follower_budget_while_the_turn_is_running() {
        let registry = StreamRegistry::default();
        let old = registry.register("old-view".to_owned()).unwrap();
        old.credits()
            .try_acquire_many(crate::stream_registry::INITIAL_STREAM_CREDITS as u32)
            .unwrap()
            .forget();
        let budget = Arc::new(tokio::sync::Semaphore::new(1));
        let (old_sender, receiver) = tokio::sync::mpsc::channel(1);
        old_sender.send(Ok(1)).await.unwrap();
        let old_source = BudgetedFollower {
            source: TestEventSource {
                receiver,
                producer: None,
            },
            pending: Some(budget.clone().try_acquire_owned().unwrap()),
        };
        let channel = Channel::new(|_| panic!("the old document has no credits"));
        let old_stream = tokio::spawn(super::forward_event_source(
            old_source,
            old,
            channel,
            RequestLifecycle::start("old_load", &UuidRequestIdGenerator),
            EventFlow::DocumentCredited,
        ));
        tokio::task::yield_now().await;
        assert!(!old_stream.is_finished());
        assert_eq!(budget.available_permits(), 0);

        registry.replace_document();
        let new = registry.register("new-view".to_owned()).unwrap();
        assert!(!new.document().is_cancelled());
        tokio::time::timeout(Duration::from_secs(2), old_stream)
            .await
            .expect("navigation must clean up an old zero-credit follower")
            .unwrap();
        assert!(old_sender.is_closed());
        registry.cancel_and_wait("old-view").await.unwrap();

        // The stale upstream sender is still in scope while its replacement reuses the budget.
        let pending = budget.clone().try_acquire_owned().unwrap();
        let (new_sender, receiver) = tokio::sync::mpsc::channel(1);
        let (frames, mut observed) = tokio::sync::mpsc::unbounded_channel();
        let channel = Channel::new(move |body| {
            frames
                .send(body.deserialize::<serde_json::Value>().unwrap())
                .unwrap();
            Ok(())
        });
        let new_stream = tokio::spawn(super::forward_event_source(
            BudgetedFollower {
                source: TestEventSource {
                    receiver,
                    producer: None,
                },
                pending: Some(pending),
            },
            new,
            channel,
            RequestLifecycle::start("new_load", &UuidRequestIdGenerator),
            EventFlow::DocumentCredited,
        ));
        new_sender.send(Ok(2)).await.unwrap();
        assert_eq!(
            observed.recv().await.unwrap(),
            serde_json::json!({"type": "data", "data": 2})
        );
        assert!(!new_stream.is_finished());
        drop(new_sender);
        new_stream.await.unwrap();
        assert_eq!(budget.available_permits(), 1);
    }

    /// Stops a second ready batch even when the old view still has delivery credits.
    #[tokio::test]
    async fn reload_stops_ready_batches_for_old_followers_with_remaining_credits() {
        let registry = StreamRegistry::default();
        let registration = registry.register("old-ready-view".to_owned()).unwrap();
        let (sender, receiver) = tokio::sync::mpsc::channel(super::MAX_BATCH_EVENTS + 1);
        for index in 0..=super::MAX_BATCH_EVENTS {
            sender.try_send(Ok(index)).unwrap();
        }
        drop(sender);
        let (observed, mut frames) = tokio::sync::mpsc::unbounded_channel();
        let channel = Channel::new(move |body| {
            observed
                .send(body.deserialize::<serde_json::Value>().unwrap())
                .unwrap();
            registry.replace_document();
            Ok(())
        });

        super::forward_event_source(
            TestEventSource {
                receiver,
                producer: None,
            },
            registration,
            channel,
            RequestLifecycle::start("old_ready_load", &UuidRequestIdGenerator),
            EventFlow::DocumentCredited,
        )
        .await;
        assert_eq!(
            frames.try_recv().unwrap(),
            serde_json::json!({"type":"batch", "items": (0..super::MAX_BATCH_EVENTS).collect::<Vec<_>>()})
        );
        assert!(matches!(
            frames.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)
        ));
    }

    impl<Event: Send + 'static> super::ContractEventSource<Event> for TestEventSource<Event> {
        async fn recv(&mut self) -> Option<Result<Event, ora_backend::BackendError>> {
            self.receiver.recv().await
        }

        fn try_recv(&mut self) -> Option<Result<Event, ora_backend::BackendError>> {
            self.receiver.try_recv().ok()
        }

        async fn cancel_and_wait(&mut self) -> Result<(), ora_backend::BackendError> {
            self.receiver.close();
            if let Some(handle) = self.producer.take() {
                let _ = handle.await;
            }
            Ok(())
        }
    }

    /// A capacity failure leaves the source readable and cancellable without browser credits.
    #[test]
    fn buffered_prompt_keeps_draining_after_capacity_failure_without_credits() {
        assert_prompt_after_capacity_failure(/*cancel_after_exhaustion*/ false);
    }

    /// A user can obtain a cleanup receipt after exhaustion while the source is still active.
    #[test]
    fn buffered_prompt_can_be_explicitly_cancelled_after_capacity_failure() {
        assert_prompt_after_capacity_failure(/*cancel_after_exhaustion*/ true);
    }

    /// Holds a source open with zero credit and checks how its owner settles after exhaustion.
    fn assert_prompt_after_capacity_failure(cancel_after_exhaustion: bool) {
        ora_logging::with_trace_logging(|| {
            runtime().block_on(async {
                let registry = StreamRegistry::default();
                let id = "prompt-capacity";
                let registration = registry.register(id.to_owned()).unwrap();
                let credits = registration.credits();
                credits
                    .try_acquire_many(crate::stream_registry::INITIAL_STREAM_CREDITS as u32)
                    .unwrap()
                    .forget();
                let (tx, receiver) = tokio::sync::mpsc::channel(2);
                tx.try_send(Ok("retained".to_owned())).unwrap();
                tx.try_send(Ok("x".repeat(16 * 1024 * 1024))).unwrap();
                let stream = TestEventSource {
                    receiver,
                    producer: None,
                };
                let (send, mut receive) = tokio::sync::mpsc::unbounded_channel();
                let channel = Channel::new(move |body| {
                    send.send(body.deserialize::<serde_json::Value>().unwrap())
                        .unwrap();
                    Ok(())
                });
                let forwarding = super::forward_event_source(
                    stream,
                    registration,
                    channel,
                    RequestLifecycle::start("prompt_capacity", &UuidRequestIdGenerator),
                    EventFlow::BufferedPrompt,
                );
                let consumer = async {
                    tx.send(Ok("tail".to_owned())).await.unwrap();
                    let empty = tx
                        .reserve_many(2)
                        .await
                        .expect("tail drained without credits");
                    assert!(receive.try_recv().is_err());
                    drop(empty);
                    assert!(
                        !tx.is_closed(),
                        "the source is still active before settlement"
                    );
                    if cancel_after_exhaustion {
                        registry.cancel_and_wait(id).await.unwrap();
                        assert!(tx.is_closed(), "the cleanup receipt follows source closure");
                        assert!(
                            receive.try_recv().is_err(),
                            "explicit cancel takes precedence"
                        );
                    } else {
                        drop(tx);
                        let terminal = receive.recv().await.unwrap();
                        assert_eq!(terminal["type"], "error");
                        assert_eq!(terminal["error"]["code"], "internal_error");
                    }
                };
                tokio::time::timeout(Duration::from_secs(10), async {
                    tokio::join!(forwarding, consumer);
                })
                .await
                .unwrap();
            });
        });
    }

    /// Replacing the document releases the old forwarding path while runtime output keeps moving.
    #[tokio::test]
    async fn reloaded_document_keeps_draining_an_active_prompt_without_sending_frames() {
        let registry = StreamRegistry::default();
        let registration = registry.register("old".to_owned()).unwrap();
        registration
            .credits()
            .try_acquire_many(crate::stream_registry::INITIAL_STREAM_CREDITS as u32)
            .unwrap()
            .forget();
        let (tx, receiver) = tokio::sync::mpsc::channel(1);
        tx.send(Ok("retained".to_owned())).await.unwrap();
        let stream = TestEventSource {
            receiver,
            producer: None,
        };
        let (send, mut receive) = tokio::sync::mpsc::unbounded_channel();
        let channel = Channel::new(move |body| {
            send.send(body.deserialize::<serde_json::Value>().unwrap())
                .unwrap();
            Ok(())
        });
        let forwarding = super::forward_event_source(
            stream,
            registration,
            channel,
            RequestLifecycle::start("prompt_reload", &UuidRequestIdGenerator),
            EventFlow::BufferedPrompt,
        );
        let reload = async {
            // One slot guarantees the original frame was read before the document is replaced.
            let next = tx.reserve().await.unwrap();
            assert!(receive.try_recv().is_err());
            registry.replace_document();
            let replacement = registry.register("new".to_owned()).unwrap();
            assert!(!replacement.document().is_cancelled());
            let payload = "x".repeat(16 * 1024 * 1024);
            next.send(Ok(payload));
            tx.send(Ok("continued after reload".to_owned()))
                .await
                .unwrap();
            // A third send can succeed only after the old owner has consumed the continuation.
            tx.send(Ok("last update".to_owned())).await.unwrap();
            drop(tx);
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(forwarding, reload);
        })
        .await
        .unwrap();
        assert!(matches!(
            receive.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)
        ));
    }

    /// Detaching releases both the delivery queue and the batcher's separately held event.
    #[tokio::test]
    async fn reload_releases_the_deferred_batch_event_before_the_prompt_ends() {
        #[derive(serde::Serialize)]
        struct Event {
            text: String,
            #[serde(skip)]
            dropped: Option<tokio::sync::oneshot::Sender<()>>,
        }

        impl Drop for Event {
            fn drop(&mut self) {
                if let Some(dropped) = self.dropped.take() {
                    let _ = dropped.send(());
                }
            }
        }

        let registry = StreamRegistry::default();
        let registration = registry.register("deferred".to_owned()).unwrap();
        let (sender, receiver) = tokio::sync::mpsc::channel(2);
        let (dropped, released) = tokio::sync::oneshot::channel();
        for dropped in [None, Some(dropped)] {
            sender
                .send(Ok(Event {
                    text: "x".repeat(super::MAX_BATCH_BYTES * 3 / 4),
                    dropped,
                }))
                .await
                .unwrap();
        }
        let channel = Channel::new(move |_| {
            // Sending the first frame means the second event is already held by the batcher.
            registry.replace_document();
            Ok(())
        });
        let stream = TestEventSource {
            receiver,
            producer: None,
        };
        let forwarding = tokio::spawn(super::forward_event_source(
            stream,
            registration,
            channel,
            RequestLifecycle::start("deferred_reload", &UuidRequestIdGenerator),
            EventFlow::BufferedPrompt,
        ));
        tokio::time::timeout(Duration::from_secs(2), released)
            .await
            .expect("reload did not release the deferred event while the prompt was open")
            .unwrap();
        assert!(!forwarding.is_finished());
        drop(sender);
        forwarding.await.unwrap();
    }

    /// Forwarding must pause strictly at the credit window, resume on grant, and batch ready items.
    #[test]
    fn credit_backpressure_pauses_at_window_and_resumes_on_grant() {
        ora_logging::with_trace_logging(|| {
            runtime().block_on(async {
                let registry = StreamRegistry::default();
                let id = "credit-window".to_string();
                let registration = registry.register(id.clone()).unwrap();
                let total_events = crate::stream_registry::INITIAL_STREAM_CREDITS + 300;
                let (tx, rx) = tokio::sync::mpsc::channel(64);
                let producer = tokio::spawn(async move {
                    for index in 0..total_events {
                        if tx.send(Ok(index)).await.is_err() {
                            return;
                        }
                    }
                });
                let stream = TestEventSource {
                    receiver: rx,
                    producer: Some(producer),
                };
                let received = Arc::new(Mutex::new(Vec::<usize>::new()));
                let frame_count = Arc::new(AtomicUsize::new(0));
                let ended = Arc::new(AtomicUsize::new(0));
                let received_cb = received.clone();
                let frames_cb = frame_count.clone();
                let ended_cb = ended.clone();
                let channel = Channel::new(move |body| {
                    if let tauri::ipc::InvokeResponseBody::Json(json) = body {
                        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
                        frames_cb.fetch_add(1, Ordering::SeqCst);
                        match value.get("type").and_then(serde_json::Value::as_str) {
                            Some("data") => {
                                let item = value["data"].as_u64().unwrap() as usize;
                                received_cb.lock().unwrap().push(item);
                            }
                            Some("batch") => {
                                for item in value["items"].as_array().unwrap() {
                                    received_cb
                                        .lock()
                                        .unwrap()
                                        .push(item.as_u64().unwrap() as usize);
                                }
                            }
                            Some("end") => {
                                ended_cb.fetch_add(1, Ordering::SeqCst);
                            }
                            other => panic!("unexpected frame type: {other:?}"),
                        }
                    }
                    Ok(())
                });

                let forwarding = tokio::spawn(super::forward_event_source(
                    stream,
                    registration,
                    channel,
                    RequestLifecycle::start("credit_window", &UuidRequestIdGenerator),
                    EventFlow::DocumentCredited,
                ));

                // Wait until the initial credit window is exhausted; forwarding must pause cleanly.
                tokio::time::timeout(Duration::from_secs(5), async {
                    while received.lock().unwrap().len()
                        < crate::stream_registry::INITIAL_STREAM_CREDITS
                    {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("initial window delivered");
                tokio::time::sleep(Duration::from_millis(20)).await;
                assert_eq!(
                    received.lock().unwrap().len(),
                    crate::stream_registry::INITIAL_STREAM_CREDITS
                );
                assert_eq!(ended.load(Ordering::SeqCst), 0);

                // Replenish credits so the remaining events and terminal end frame drain completely.
                registry.grant_credits(&id, 512).unwrap();
                tokio::time::timeout(Duration::from_secs(5), forwarding)
                    .await
                    .expect("forwarding completes after credit grant")
                    .unwrap();

                let expected: Vec<usize> = (0..total_events).collect();
                assert_eq!(*received.lock().unwrap(), expected);
                assert_eq!(ended.load(Ordering::SeqCst), 1);
                assert!(
                    frame_count.load(Ordering::SeqCst) < total_events,
                    "batching should emit fewer IPC frames than individual events"
                );
            })
        });
    }

    /// Cancelling a stream paused at zero credits must unwind immediately without deadlocking.
    #[test]
    fn zero_credit_wait_cancels_immediately_without_deadlock() {
        ora_logging::with_trace_logging(|| {
            runtime().block_on(async {
                let registry = StreamRegistry::default();
                let id = "zero-credit-cancel".to_string();
                let registration = registry.register(id.clone()).unwrap();
                let (tx, rx) = tokio::sync::mpsc::channel(64);
                let producer = tokio::spawn(async move {
                    for index in 0..(crate::stream_registry::INITIAL_STREAM_CREDITS + 100) {
                        if tx.send(Ok(index)).await.is_err() {
                            return;
                        }
                    }
                });
                let stream = TestEventSource {
                    receiver: rx,
                    producer: Some(producer),
                };
                let delivered = Arc::new(AtomicUsize::new(0));
                let delivered_cb = delivered.clone();
                let channel = Channel::new(move |body| {
                    if let tauri::ipc::InvokeResponseBody::Json(json) = body {
                        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
                        match value.get("type").and_then(serde_json::Value::as_str) {
                            Some("data") => {
                                delivered_cb.fetch_add(1, Ordering::SeqCst);
                            }
                            Some("batch") => {
                                delivered_cb.fetch_add(
                                    value["items"].as_array().unwrap().len(),
                                    Ordering::SeqCst,
                                );
                            }
                            _ => {}
                        }
                    }
                    Ok(())
                });
                let forwarding = tokio::spawn(super::forward_event_source(
                    stream,
                    registration,
                    channel,
                    RequestLifecycle::start("zero_credit_cancel", &UuidRequestIdGenerator),
                    EventFlow::DocumentCredited,
                ));
                tokio::time::timeout(Duration::from_secs(5), async {
                    while delivered.load(Ordering::SeqCst)
                        < crate::stream_registry::INITIAL_STREAM_CREDITS
                    {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("reached zero credits");

                tokio::time::timeout(Duration::from_secs(2), registry.cancel_and_wait(&id))
                    .await
                    .expect("cancel must not deadlock at zero credits")
                    .unwrap();
                tokio::time::timeout(Duration::from_secs(2), forwarding)
                    .await
                    .expect("forwarding task exits promptly")
                    .unwrap();
            })
        });
    }

    /// High-concurrency stress test: 50 concurrent streams x 1,000 events with credit flow control.
    #[test]
    fn stress_fifty_concurrent_high_throughput_streams_preserve_order_and_backpressure() {
        ora_logging::with_trace_logging(|| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(4)
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                const STREAM_COUNT: usize = 50;
                const EVENTS_PER_STREAM: usize = 1_000;
                let registry = StreamRegistry::default();
                let mut handles = Vec::with_capacity(STREAM_COUNT);

                for stream_idx in 0..STREAM_COUNT {
                    let registry = registry.clone();
                    handles.push(tokio::spawn(async move {
                        let id = format!("stress-stream-{stream_idx}");
                        let registration = registry.register(id.clone()).unwrap();
                        let (tx, rx) = tokio::sync::mpsc::channel(64);
                        let producer = tokio::spawn(async move {
                            for seq in 0..EVENTS_PER_STREAM {
                                if tx.send(Ok(seq)).await.is_err() {
                                    return;
                                }
                            }
                        });
                        let stream = TestEventSource {
                            receiver: rx,
                            producer: Some(producer),
                        };
                        let received = Arc::new(Mutex::new(Vec::with_capacity(EVENTS_PER_STREAM)));
                        let frames = Arc::new(AtomicUsize::new(0));
                        let ended = Arc::new(AtomicUsize::new(0));
                        let received_cb = received.clone();
                        let frames_cb = frames.clone();
                        let ended_cb = ended.clone();
                        let ack_registry = registry.clone();
                        let ack_id = id.clone();
                        let unacked = Arc::new(AtomicUsize::new(0));
                        let channel = Channel::new(move |body| {
                            if let tauri::ipc::InvokeResponseBody::Json(json) = body {
                                let value: serde_json::Value = serde_json::from_str(&json).unwrap();
                                frames_cb.fetch_add(1, Ordering::SeqCst);
                                let mut count = 0usize;
                                match value.get("type").and_then(serde_json::Value::as_str) {
                                    Some("data") => {
                                        received_cb
                                            .lock()
                                            .unwrap()
                                            .push(value["data"].as_u64().unwrap() as usize);
                                        count = 1;
                                    }
                                    Some("batch") => {
                                        let items = value["items"].as_array().unwrap();
                                        let mut guard = received_cb.lock().unwrap();
                                        for item in items {
                                            guard.push(item.as_u64().unwrap() as usize);
                                        }
                                        count = items.len();
                                    }
                                    Some("end") => {
                                        ended_cb.fetch_add(1, Ordering::SeqCst);
                                    }
                                    other => panic!("unexpected frame: {other:?}"),
                                }
                                if count > 0 {
                                    let total_unacked =
                                        unacked.fetch_add(count, Ordering::SeqCst) + count;
                                    if total_unacked >= 128 {
                                        let grant = unacked.swap(0, Ordering::SeqCst);
                                        if grant > 0 {
                                            ack_registry
                                                .grant_credits(&ack_id, grant as u32)
                                                .unwrap();
                                        }
                                    }
                                }
                            }
                            Ok(())
                        });

                        super::forward_event_source(
                            stream,
                            registration,
                            channel,
                            RequestLifecycle::start(
                                format!("stress_{stream_idx}"),
                                &UuidRequestIdGenerator,
                            ),
                            EventFlow::DocumentCredited,
                        )
                        .await;

                        let expected: Vec<usize> = (0..EVENTS_PER_STREAM).collect();
                        assert_eq!(*received.lock().unwrap(), expected);
                        assert_eq!(ended.load(Ordering::SeqCst), 1);
                        frames.load(Ordering::SeqCst)
                    }));
                }

                let mut total_frames = 0usize;
                for handle in handles {
                    total_frames += tokio::time::timeout(Duration::from_secs(15), handle)
                        .await
                        .expect("concurrent stress stream completed in time")
                        .unwrap();
                }
                // 50,000 events should be compressed substantially by batching.
                assert!(
                    total_frames < STREAM_COUNT * EVENTS_PER_STREAM / 2,
                    "expected significant IPC frame batching, got {total_frames} frames"
                );
            });
        });
    }

    /// Large payloads must respect the per-frame byte budget without dropping or reordering items.
    #[test]
    fn byte_budget_splits_large_payload_batches_without_dropping_or_reordering() {
        ora_logging::with_trace_logging(|| {
            runtime().block_on(async {
                let registry = StreamRegistry::default();
                let registration = registry.register("byte-budget".to_string()).unwrap();
                let (tx, rx) = tokio::sync::mpsc::channel(16);
                let payloads = vec![
                    format!("0:{}", "a".repeat(128 * 1024 - 4)),
                    format!("1:{}", "b".repeat(128 * 1024 - 4)),
                    format!("2:{}", "c".repeat(120 * 1024)),
                    format!("3:{}", "d".repeat(300 * 1024)),
                    format!("4:{}", "e".repeat(120 * 1024)),
                ];
                let expected = payloads.clone();
                for payload in payloads {
                    tx.send(Ok(payload)).await.unwrap();
                }
                drop(tx);
                let stream = TestEventSource {
                    receiver: rx,
                    producer: None,
                };
                let received = Arc::new(Mutex::new(Vec::<String>::new()));
                let multi_item_frame_bytes = Arc::new(Mutex::new(Vec::<usize>::new()));
                let received_cb = received.clone();
                let frame_bytes_cb = multi_item_frame_bytes.clone();
                let channel = Channel::new(move |body| {
                    if let tauri::ipc::InvokeResponseBody::Json(json) = body {
                        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
                        match value.get("type").and_then(serde_json::Value::as_str) {
                            Some("data") => {
                                received_cb
                                    .lock()
                                    .unwrap()
                                    .push(value["data"].as_str().unwrap().to_string());
                            }
                            Some("batch") => {
                                frame_bytes_cb.lock().unwrap().push(json.len());
                                for item in value["items"].as_array().unwrap() {
                                    received_cb
                                        .lock()
                                        .unwrap()
                                        .push(item.as_str().unwrap().to_string());
                                }
                            }
                            Some("end") => {}
                            other => panic!("unexpected frame type: {other:?}"),
                        }
                    }
                    Ok(())
                });

                super::forward_event_source(
                    stream,
                    registration,
                    channel,
                    RequestLifecycle::start("byte_budget", &UuidRequestIdGenerator),
                    EventFlow::DocumentCredited,
                )
                .await;

                assert_eq!(*received.lock().unwrap(), expected);
                // The byte limit includes the entire multi-event frame.
                for frame_len in multi_item_frame_bytes.lock().unwrap().iter() {
                    assert!(
                        *frame_len <= super::MAX_BATCH_BYTES,
                        "multi-item batch frame exceeded byte budget: {frame_len}"
                    );
                }
            })
        });
    }

    /// Builds the current-thread runtime that keeps the scoped subscriber on the test thread.
    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    /// Builds a Channel that behaves like a webview whose listener has already gone away.
    fn disconnected_channel(send_attempts: Arc<AtomicUsize>) -> Channel<serde_json::Value> {
        Channel::new(move |_body| {
            send_attempts.fetch_add(1, Ordering::SeqCst);
            Err(std::io::Error::other("channel closed").into())
        })
    }

    /// Builds a Channel that accepts every frame, like a webview still listening.
    fn connected_channel() -> Channel<serde_json::Value> {
        Channel::new(|_body| Ok(()))
    }

    /// Captures the `outcome` field of lifecycle completion events without global subscriber state.
    #[derive(Clone, Debug, Default)]
    struct OutcomeRecorder {
        outcomes: Arc<Mutex<Vec<String>>>,
    }

    impl OutcomeRecorder {
        /// Builds the scoped subscriber layer used by one test.
        fn layer(&self) -> OutcomeRecordingLayer {
            OutcomeRecordingLayer {
                outcomes: self.outcomes.clone(),
            }
        }

        /// Returns captured completion outcomes in emission order.
        fn outcomes(&self) -> Vec<String> {
            self.outcomes.lock().unwrap().clone()
        }
    }

    /// Records completion outcomes while leaving production formatting untouched.
    #[derive(Clone, Debug)]
    struct OutcomeRecordingLayer {
        outcomes: Arc<Mutex<Vec<String>>>,
    }

    impl<S> Layer<S> for OutcomeRecordingLayer
    where
        S: tracing::Subscriber,
    {
        /// Collects the `outcome` field, which only lifecycle completion events carry.
        fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
            let mut visitor = OutcomeVisitor { outcome: None };
            event.record(&mut visitor);
            if let Some(outcome) = visitor.outcome {
                self.outcomes.lock().unwrap().push(outcome);
            }
        }
    }

    /// Extracts the single `outcome` field from one recorded event.
    struct OutcomeVisitor {
        outcome: Option<String>,
    }

    impl Visit for OutcomeVisitor {
        fn record_str(&mut self, field: &Field, value: &str) {
            if field.name() == "outcome" {
                self.outcome = Some(value.to_string());
            }
        }

        fn record_debug(&mut self, _field: &Field, _value: &dyn std::fmt::Debug) {}
    }
}
