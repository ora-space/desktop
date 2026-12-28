use super::replay::replay_prefix;
use super::support::{session_event_overflow, session_history_unreadable};
use crate::RuntimeError;
use agent_client_protocol_schema::v1::{SessionUpdate, StopReason};
use ora_contracts::{LoadSessionEvent, ToolCallTiming};
use ora_history::{AssembledRecord, read_session_history_up_to};
use ora_logging::ora_warn;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};

/// Extends a loaded session conversation with the updates from its active prompt.
///
/// The prompt keeps a single owner regardless of who started it. Loading the same session while
/// that prompt runs adds a follower which receives later events but cannot cancel or restart the
/// turn, matching the behavior of reopening any ordinary running conversation.
pub(super) struct SessionFollowers {
    followers: HashMap<u64, SessionFollower>,
    shared_budget: Arc<Semaphore>,
}

/// Keeps delivery and cleanup confirmation owned by the same relay task.
pub(super) struct FollowerOutput {
    pub(super) events: mpsc::Sender<Result<LoadSessionEvent, RuntimeError>>,
    pub(super) completion: tokio::sync::oneshot::Sender<Result<(), RuntimeError>>,
}

struct SessionFollower {
    events: mpsc::UnboundedSender<FollowerEvent>,
    budget: Arc<Semaphore>,
    overflow: Option<oneshot::Sender<()>>,
    worker: tokio::task::JoinHandle<()>,
}

/// The per-view and process budgets cover pending live updates, including one blocked send.
const FOLLOWER_BYTES: usize = 16 * 1024 * 1024;
const ALL_FOLLOWERS_BYTES: usize = 64 * 1024 * 1024;
static SHARED_BUDGET: OnceLock<Arc<Semaphore>> = OnceLock::new();

struct PendingUpdate {
    event: Arc<LoadSessionEvent>,
    _view: OwnedSemaphorePermit,
    _shared: OwnedSemaphorePermit,
}

enum FollowerEvent {
    Update(PendingUpdate),
    End(StopReason, Box<Result<LoadSessionEvent, RuntimeError>>),
}

/// Measures live payloads without allocating an encoded copy or round-tripping their values.
struct UpdateSize(usize);

impl io::Write for UpdateSize {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl SessionFollowers {
    /// Creates an empty follower set for one prompt operation.
    pub(super) fn new() -> Self {
        Self {
            followers: HashMap::new(),
            shared_budget: SHARED_BUDGET
                .get_or_init(|| Arc::new(Semaphore::new(ALL_FOLLOWERS_BYTES)))
                .clone(),
        }
    }

    /// Continues a loaded conversation after its recorded history and in-progress pending records
    /// are delivered.
    ///
    /// The relay is the only writer to the contract sender: it streams the replay prefix (durable
    /// history up to `cutoff`, merged with `pending` by position) before draining live events, so
    /// a load hands off from disk to live without a gap, a duplicate, or an ordering violation.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn insert(
        &mut self,
        operation_id: u64,
        active_turn_id: String,
        output: FollowerOutput,
        sessions_root: PathBuf,
        session_id: String,
        cutoff: u64,
        pending: Vec<AssembledRecord>,
    ) {
        let FollowerOutput {
            events: contract_sender,
            completion,
        } = output;
        let (events, event_receiver) = mpsc::unbounded_channel();
        // Overflow travels independently from the bounded event queue so a slow view receives an
        // explicit failure instead of an ambiguous end-of-stream after it falls behind.
        let (overflow, overflow_receiver) = oneshot::channel();
        let worker = tokio::spawn(async move {
            let overflow_signal = async {
                if overflow_receiver.await.is_err() {
                    // Finishing or closing the view drops its sender without reporting overflow.
                    std::future::pending::<()>().await;
                }
            };
            let replay = async {
                send_replay_prefix(
                    &contract_sender,
                    &sessions_root,
                    &session_id,
                    cutoff,
                    pending,
                )
                .await
                    && contract_sender
                        .send(Ok(LoadSessionEvent::TurnStarted {
                            turn_id: active_turn_id,
                        }))
                        .await
                        .is_ok()
            };
            tokio::pin!(replay, overflow_signal);
            tokio::select! {
                biased;
                () = &mut overflow_signal => {
                    // A stalled replay can keep running while already-abandoned live bytes
                    // go back to other views immediately.
                    drop(event_receiver);
                    if replay.await {
                        send_overflow(&contract_sender).await;
                    }
                }
                ready = &mut replay => {
                    if ready {
                        let overflowed = tokio::select! {
                            biased;
                            () = &mut overflow_signal => true,
                            () = send_live_events(&contract_sender, event_receiver) => false,
                        };
                        if overflowed {
                            send_overflow(&contract_sender).await;
                        }
                    }
                }
            }
            let _ = completion.send(Ok(()));
        });
        self.followers.insert(
            operation_id,
            SessionFollower {
                events,
                budget: Arc::new(Semaphore::new(FOLLOWER_BYTES)),
                overflow: Some(overflow),
                worker,
            },
        );
    }

    /// Detaches a closed view without affecting the prompt that owns the turn.
    #[cfg(test)]
    pub(super) fn remove(&mut self, operation_id: u64) -> bool {
        self.followers.remove(&operation_id).is_some()
    }

    /// Identifies a follower before transferring its worker into asynchronous cleanup.
    pub(super) fn contains(&self, operation_id: u64) -> bool {
        self.followers.contains_key(&operation_id)
    }

    /// Confirms relay termination after removing this view from the prompt's fan-out.
    pub(super) fn remove_and_wait(
        &mut self,
        operation_id: u64,
    ) -> impl std::future::Future<Output = Result<(), RuntimeError>> + Send + 'static {
        let follower = self.followers.remove(&operation_id);
        async move {
            if let Some(SessionFollower { events, worker, .. }) = follower {
                drop(events);
                worker.await.map_err(|error| {
                    RuntimeError::internal("load follower cleanup failed", error)
                })?;
            }
            Ok(())
        }
    }

    /// Mirrors one provider update to every view that still has the session open.
    pub(super) fn send_update(&mut self, update: &SessionUpdate, timing: Option<ToolCallTiming>) {
        if self.followers.is_empty() {
            return;
        }
        let event = Arc::new(LoadSessionEvent::SessionUpdate {
            update: update.clone(),
            recorded_at: None,
            tool_timing: timing,
            seq: None,
        });
        let mut size = UpdateSize(
            std::mem::size_of::<FollowerEvent>() + std::mem::size_of::<LoadSessionEvent>(),
        );
        let charge = serde_json::to_writer(&mut size, event.as_ref())
            .ok()
            .and_then(|()| u32::try_from(size.0).ok());
        self.followers.retain(|_, follower| {
            if follower.events.is_closed() {
                return false;
            }
            if let Some(charge) = charge
                && let Ok(view) = follower.budget.clone().try_acquire_many_owned(charge)
                && let Ok(shared) = self.shared_budget.clone().try_acquire_many_owned(charge)
            {
                return follower
                    .events
                    .send(FollowerEvent::Update(PendingUpdate {
                        event: event.clone(),
                        _view: view,
                        _shared: shared,
                    }))
                    .is_ok();
            }
            if let Some(overflow) = follower.overflow.take() {
                let _ = overflow.send(());
            }
            false
        });
    }

    /// Closes every loaded conversation stream with the active turn's recorded boundary.
    pub(super) fn finish(&mut self, stop_reason: StopReason) {
        self.finish_with_result(stop_reason, Ok(LoadSessionEvent::Completed));
    }

    /// Deliver a terminal reason after the recorded turn boundary, including to replaying views.
    pub(super) fn finish_with_result(
        &mut self,
        stop_reason: StopReason,
        result: Result<LoadSessionEvent, RuntimeError>,
    ) {
        for follower in std::mem::take(&mut self.followers).into_values() {
            // Reserve a single fixed terminal envelope per follower, independent of live budget.
            let _ = follower
                .events
                .send(FollowerEvent::End(stop_reason, Box::new(result.clone())));
        }
    }
}

impl Drop for SessionFollowers {
    /// An attempt that ends without handing its followers to the retry must still close them.
    ///
    /// The explicit `finish` calls remain the normal path; this guard covers every early return so
    /// a follower cannot silently observe EOF instead of a terminal boundary. A non-empty set at
    /// drop time means an explicit `finish` was missed, so warn instead of hiding that defect.
    fn drop(&mut self) {
        if self.followers.is_empty() {
            return;
        }
        ora_warn!(
            follower_count = self.followers.len(),
            "closing prompt followers without an explicit finish"
        );
        self.finish(StopReason::Cancelled);
    }
}

/// Transfers live updates through the normal contract queue, retaining each charge until handoff.
async fn send_live_events(
    output: &mpsc::Sender<Result<LoadSessionEvent, RuntimeError>>,
    mut events: mpsc::UnboundedReceiver<FollowerEvent>,
) {
    while let Some(event) = events.recv().await {
        match event {
            FollowerEvent::Update(update) => {
                let Ok(permit) = output.reserve().await else {
                    break;
                };
                let event = Arc::unwrap_or_clone(update.event);
                permit.send(Ok(event));
            }
            FollowerEvent::End(stop_reason, result) => {
                if output
                    .send(Ok(LoadSessionEvent::turn_ended(stop_reason)))
                    .await
                    .is_ok()
                {
                    let _ = output.send(*result).await;
                }
                break;
            }
        }
    }
}

/// Reports exhaustion in the affected view after the original replay prefix.
async fn send_overflow(output: &mpsc::Sender<Result<LoadSessionEvent, RuntimeError>>) {
    let _ = output
        .send(Err(session_event_overflow(
            "session load follower fell behind the active prompt",
        )))
        .await;
}

/// Streams the replay prefix — durable history up to `cutoff` merged with the in-progress pending
/// records — to the contract sender. Returns false when the consumer went away or the history
/// could not be read, so the caller stops without touching the live queue.
async fn send_replay_prefix(
    contract_sender: &mpsc::Sender<Result<LoadSessionEvent, RuntimeError>>,
    sessions_root: &Path,
    session_id: &str,
    cutoff: u64,
    pending: Vec<AssembledRecord>,
) -> bool {
    // The read is blocking filesystem I/O, so it runs off the relay's worker.
    let root = sessions_root.to_path_buf();
    let id = session_id.to_string();
    let history =
        match tokio::task::spawn_blocking(move || read_session_history_up_to(&root, &id, cutoff))
            .await
        {
            Ok(Ok(history)) => history,
            Ok(Err(_)) | Err(_) => {
                let _ = contract_sender
                    .send(Err(session_history_unreadable()))
                    .await;
                return false;
            }
        };
    for event in replay_prefix(history, pending) {
        if contract_sender.send(Ok(event)).await.is_err() {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{FOLLOWER_BYTES, SessionFollowers};
    use agent_client_protocol_schema::v1::{SessionUpdate, StopReason};
    use ora_contracts::LoadSessionEvent;
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use std::path::PathBuf;
    use tokio::sync::mpsc;

    /// Registers a follower with an empty replay prefix (no durable history or pending records),
    /// matching a load against a session that is not actively generating.
    fn insert_idle(
        followers: &mut SessionFollowers,
        operation_id: u64,
        sender: mpsc::Sender<Result<LoadSessionEvent, crate::RuntimeError>>,
    ) {
        followers.insert(
            operation_id,
            "turn-1".to_string(),
            super::FollowerOutput {
                events: sender,
                completion: tokio::sync::oneshot::channel().0,
            },
            PathBuf::new(),
            "session-1".to_string(),
            /*cutoff*/ 0,
            /*pending*/ Vec::new(),
        );
    }

    /// A dropped attempt still closes its followers with a terminal boundary.
    #[tokio::test]
    async fn dropping_unfinished_followers_ends_them_cancelled() {
        let (sender, mut receiver) = mpsc::channel(4);
        let mut followers = SessionFollowers::new();
        insert_idle(&mut followers, 1, sender);
        drop(followers);

        let turn_started = receiver
            .recv()
            .await
            .map(|result| result.map_err(|error| error.to_string()));
        let turn_ended = receiver
            .recv()
            .await
            .map(|result| result.map_err(|error| error.to_string()));
        let completed = receiver
            .recv()
            .await
            .map(|result| result.map_err(|error| error.to_string()));
        assert_eq!(
            [turn_started, turn_ended, completed],
            [
                Some(Ok(LoadSessionEvent::TurnStarted {
                    turn_id: "turn-1".to_string(),
                })),
                Some(Ok(LoadSessionEvent::turn_ended(StopReason::Cancelled))),
                Some(Ok(LoadSessionEvent::Completed)),
            ]
        );
    }

    /// The terminal pair needs no live budget and cannot be split by its exhaustion.
    #[tokio::test]
    async fn dropping_without_live_budget_delivers_the_complete_terminal() {
        let (sender, mut receiver) = mpsc::channel(2);
        let mut followers = SessionFollowers::new();
        insert_idle(&mut followers, 1, sender);
        let budget = followers.followers[&1].budget.clone();
        let _held = budget.try_acquire_many(FOLLOWER_BYTES as u32).unwrap();
        drop(followers);
        assert_eq!(
            receiver.recv().await.unwrap().unwrap(),
            LoadSessionEvent::TurnStarted {
                turn_id: "turn-1".to_string(),
            }
        );
        assert_eq!(
            receiver.recv().await.unwrap().unwrap(),
            LoadSessionEvent::turn_ended(StopReason::Cancelled)
        );
        assert_eq!(
            receiver.recv().await.unwrap().unwrap(),
            LoadSessionEvent::Completed
        );
        assert!(receiver.recv().await.is_none());
    }

    /// A loaded session receives live updates and the active turn's finite ending.
    #[tokio::test]
    async fn continues_a_loaded_session_through_prompt_completion() {
        let (sender, mut receiver) = mpsc::channel(4);
        let mut followers = SessionFollowers::new();
        insert_idle(&mut followers, 7, sender);
        let parsed: Result<SessionUpdate, _> = serde_json::from_value(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "hello" }
        }));
        let update = match parsed {
            Ok(update) => update,
            Err(error) => panic!("valid session update: {error}"),
        };

        followers.send_update(&update, None);
        followers.finish(StopReason::EndTurn);

        assert_eq!(
            [
                receiver
                    .recv()
                    .await
                    .map(|result| result.map_err(|error| error.to_string())),
                receiver
                    .recv()
                    .await
                    .map(|result| result.map_err(|error| error.to_string())),
                receiver
                    .recv()
                    .await
                    .map(|result| result.map_err(|error| error.to_string())),
                receiver
                    .recv()
                    .await
                    .map(|result| result.map_err(|error| error.to_string())),
            ],
            [
                Some(Ok(LoadSessionEvent::TurnStarted {
                    turn_id: "turn-1".to_string(),
                })),
                Some(Ok(LoadSessionEvent::session_update(update))),
                Some(Ok(LoadSessionEvent::turn_ended(StopReason::EndTurn))),
                Some(Ok(LoadSessionEvent::Completed)),
            ],
        );
    }

    /// Closing one view removes only that view's session stream.
    #[tokio::test]
    async fn removes_one_loaded_view_without_touching_others() {
        let (first, _first_receiver) = mpsc::channel(1);
        let (second, _second_receiver) = mpsc::channel(1);
        let mut followers = SessionFollowers::new();
        insert_idle(&mut followers, 1, first);
        insert_idle(&mut followers, 2, second);

        assert!(followers.remove(1));
        assert!(!followers.remove(1));
        assert!(followers.remove(2));
    }

    /// A view that cannot keep up gets a diagnostic terminal error without slowing the prompt.
    #[tokio::test]
    async fn reports_follower_queue_overflow_explicitly() {
        let (sender, mut receiver) = mpsc::channel(1);
        let (healthy_sender, mut healthy) = mpsc::channel(4);
        let mut followers = SessionFollowers::new();
        insert_idle(&mut followers, 1, sender);
        insert_idle(&mut followers, 2, healthy_sender);
        let budget = followers.followers[&1].budget.clone();
        let _held = budget.try_acquire_many(FOLLOWER_BYTES as u32).unwrap();
        let parsed: Result<SessionUpdate, _> = serde_json::from_value(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "hello" }
        }));
        let update = match parsed {
            Ok(update) => update,
            Err(error) => panic!("valid session update: {error}"),
        };

        followers.send_update(&update, None);
        assert!(followers.contains(2));
        assert_eq!(
            healthy.recv().await.unwrap().unwrap(),
            LoadSessionEvent::TurnStarted {
                turn_id: "turn-1".to_string(),
            }
        );
        assert_eq!(
            healthy.recv().await.unwrap().unwrap(),
            LoadSessionEvent::session_update(update)
        );
        followers.finish(StopReason::EndTurn);

        let terminal_error = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while let Some(event) = receiver.recv().await {
                if let Err(error) = event {
                    return Some(error.to_string());
                }
            }
            None
        })
        .await;

        assert_eq!(
            terminal_error,
            Ok(Some(
                "session load follower fell behind the active prompt".to_string()
            )),
        );
    }

    /// Exhaustion returns a blocked view's live bytes to a distinct turn before replay resumes.
    #[tokio::test]
    async fn overflow_releases_shared_budget_while_history_is_still_blocked() {
        let limit = 4096;
        let shared = std::sync::Arc::new(tokio::sync::Semaphore::new(limit));
        let mut slow = SessionFollowers::new();
        slow.shared_budget = shared.clone();
        let mut other_turn = SessionFollowers::new();
        other_turn.shared_budget = shared.clone();
        let (sender, mut receiver) = mpsc::channel(1);
        // Fill the contract output so the relay cannot even emit its turn boundary yet.
        sender.try_send(Ok(LoadSessionEvent::Completed)).unwrap();
        insert_idle(&mut slow, 1, sender);
        let update = serde_json::from_value(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "shared budget" }
        }))
        .unwrap();
        slow.send_update(&update, None);
        let charge = limit - shared.available_permits();
        assert!(charge > 0);
        let held = shared
            .try_acquire_many(shared.available_permits() as u32)
            .unwrap();
        slow.send_update(&update, None);
        assert!(!slow.contains(1));

        let released = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            shared.acquire_many(charge as u32),
        )
        .await
        .unwrap()
        .unwrap();
        drop(released);
        let (other_output, mut other_receiver) = mpsc::channel(3);
        insert_idle(&mut other_turn, 2, other_output);
        other_turn.send_update(&update, None);
        assert!(other_turn.contains(2));
        other_receiver.recv().await.unwrap().unwrap();
        assert_eq!(
            other_receiver.recv().await.unwrap().unwrap(),
            LoadSessionEvent::session_update(update)
        );
        drop(held);
        assert_eq!(
            receiver.recv().await.unwrap().unwrap(),
            LoadSessionEvent::Completed
        );
        assert!(matches!(
            receiver.recv().await.unwrap().unwrap(),
            LoadSessionEvent::TurnStarted { .. }
        ));
        assert!(receiver.recv().await.unwrap().is_err());
        assert!(receiver.recv().await.is_none());
        other_turn.finish(StopReason::EndTurn);
    }
}
