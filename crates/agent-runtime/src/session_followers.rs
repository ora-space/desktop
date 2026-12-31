use super::replay::replay_prefix;
use super::support::{session_event_overflow, session_history_unreadable};
use crate::RuntimeError;
use agent_client_protocol_schema::v1::{SessionUpdate, StopReason};
use ora_contracts::{LoadSessionEvent, ToolCallTiming};
use ora_history::{AssembledRecord, read_session_history_up_to};
use ora_logging::ora_warn;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc};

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
    queue: Arc<FollowerQueue>,
    budget: Arc<Semaphore>,
    worker: tokio::task::JoinHandle<()>,
}

/// The per-view and process budgets cover live updates until the contract queue reserves a slot.
const FOLLOWER_BYTES: usize = 16 * 1024 * 1024;
const ALL_FOLLOWERS_BYTES: usize = 64 * 1024 * 1024;
static SHARED_BUDGET: OnceLock<Arc<Semaphore>> = OnceLock::new();

struct PendingUpdate {
    event: Arc<LoadSessionEvent>,
    charges: (OwnedSemaphorePermit, OwnedSemaphorePermit),
}

enum FollowerEvent {
    Update(Arc<LoadSessionEvent>),
    End(FollowerEnd),
}

enum FollowerEnd {
    Turn(StopReason, Box<Result<LoadSessionEvent, RuntimeError>>),
    Overflow,
    Closed,
}

/// Shares pending output and its terminal state between the actor and the single relay.
#[derive(Default)]
struct FollowerQueue {
    state: Mutex<FollowerQueueState>,
    ready: Notify,
}

#[derive(Default)]
struct FollowerQueueState {
    pending: VecDeque<PendingUpdate>,
    end: Option<FollowerEnd>,
}

impl FollowerQueue {
    /// Keeps all queue transitions short and free of async work.
    fn state(&self) -> MutexGuard<'_, FollowerQueueState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Appends a charged update unless the follower has already stopped.
    fn push(&self, update: PendingUpdate) -> bool {
        let mut state = self.state();
        if state.end.is_some() {
            return false;
        }
        state.pending.push_back(update);
        self.ready.notify_one();
        true
    }

    /// Seals the queue while preserving all previously accepted updates.
    fn finish(&self, stop: StopReason, result: Result<LoadSessionEvent, RuntimeError>) {
        let mut state = self.state();
        if state.end.is_none() {
            state.end = Some(FollowerEnd::Turn(stop, Box::new(result)));
            self.ready.notify_one();
        }
    }

    /// Discards the live backlog and returns its charges synchronously before notifying the relay.
    fn discard(&self, end: FollowerEnd) {
        let discarded = {
            let mut state = self.state();
            state.end = Some(end);
            std::mem::take(&mut state.pending)
        };
        drop(discarded);
        self.ready.notify_one();
    }

    /// Transfers an update after downstream reserves space, or observes the sealed terminal.
    async fn next(&self) -> FollowerEvent {
        loop {
            {
                let mut state = self.state();
                if let Some(PendingUpdate { event, charges }) = state.pending.pop_front() {
                    drop(charges);
                    if state.pending.is_empty() {
                        state.pending = VecDeque::new();
                    }
                    return FollowerEvent::Update(event);
                }
                if let Some(end) = state.end.take() {
                    state.end = Some(FollowerEnd::Closed);
                    return FollowerEvent::End(end);
                }
            }
            // There is a single relay, so notify_one retains a permit if it has yet to wait.
            self.ready.notified().await;
        }
    }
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
        let queue = Arc::new(FollowerQueue::default());
        let relay_queue = queue.clone();
        let worker = tokio::spawn(async move {
            if send_replay_prefix(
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
            {
                send_live_events(&contract_sender, &relay_queue).await;
            }
            relay_queue.discard(FollowerEnd::Closed);
            let _ = completion.send(Ok(()));
        });
        self.followers.insert(
            operation_id,
            SessionFollower {
                queue,
                budget: Arc::new(Semaphore::new(FOLLOWER_BYTES)),
                worker,
            },
        );
    }

    /// Detaches a closed view without affecting the prompt that owns the turn.
    #[cfg(test)]
    pub(super) fn remove(&mut self, operation_id: u64) -> bool {
        let Some(follower) = self.followers.remove(&operation_id) else {
            return false;
        };
        follower.queue.discard(FollowerEnd::Closed);
        true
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
        let worker = self.followers.remove(&operation_id).map(|follower| {
            follower.queue.discard(FollowerEnd::Closed);
            follower.worker
        });
        async move {
            if let Some(worker) = worker {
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
        self.send_event(LoadSessionEvent::SessionUpdate {
            update: update.clone(),
            recorded_at: None,
            tool_timing: timing,
            seq: None,
        });
    }

    pub(super) fn send_event(&mut self, event: LoadSessionEvent) {
        if self.followers.is_empty() {
            return;
        }
        let event = Arc::new(event);
        let mut size = UpdateSize(
            std::mem::size_of::<PendingUpdate>() + std::mem::size_of::<LoadSessionEvent>(),
        );
        let charge = serde_json::to_writer(&mut size, event.as_ref())
            .ok()
            .and_then(|()| u32::try_from(size.0).ok());
        self.followers.retain(|_, follower| {
            if follower.worker.is_finished() {
                return false;
            }
            if let Some(charge) = charge
                && let Ok(view) = follower.budget.clone().try_acquire_many_owned(charge)
                && let Ok(shared) = self.shared_budget.clone().try_acquire_many_owned(charge)
            {
                return follower.queue.push(PendingUpdate {
                    event: event.clone(),
                    charges: (view, shared),
                });
            }
            follower.queue.discard(FollowerEnd::Overflow);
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
            follower.queue.finish(stop_reason, result.clone());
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

/// Reserves downstream capacity before taking an item so evicted bytes remain reclaimable.
async fn send_live_events(
    output: &mpsc::Sender<Result<LoadSessionEvent, RuntimeError>>,
    queue: &FollowerQueue,
) {
    while let Ok(permit) = output.reserve().await {
        let event = tokio::select! {
            () = output.closed() => return,
            event = queue.next() => event,
        };
        match event {
            FollowerEvent::Update(update) => {
                permit.send(Ok(Arc::unwrap_or_clone(update)));
            }
            FollowerEvent::End(FollowerEnd::Turn(stop, result)) => {
                permit.send(Ok(LoadSessionEvent::turn_ended(stop)));
                let _ = output.send(*result).await;
                return;
            }
            FollowerEvent::End(FollowerEnd::Overflow) => {
                permit.send(Err(session_event_overflow(
                    "session load follower fell behind the active prompt",
                )));
                return;
            }
            FollowerEvent::End(FollowerEnd::Closed) => return,
        }
    }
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

        let (other_output, mut other_receiver) = mpsc::channel(3);
        insert_idle(&mut other_turn, 2, other_output);
        other_turn.send_update(&update, None);
        assert!(
            other_turn.contains(2),
            "another view must reuse the budget before either relay runs"
        );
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

    /// Normal delivery returns both budgets while the turn and its follower are still active.
    #[tokio::test]
    async fn delivered_updates_return_both_budgets_before_turn_end() {
        let limit = 4096;
        let mut followers = SessionFollowers::new();
        followers.shared_budget = std::sync::Arc::new(tokio::sync::Semaphore::new(limit));
        let (output, mut receiver) = mpsc::channel(1);
        insert_idle(&mut followers, 1, output);
        let view = followers.followers[&1].budget.clone();
        let update = serde_json::from_value(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "handoff" }
        }))
        .unwrap();
        followers.send_update(&update, None);
        assert!(followers.shared_budget.available_permits() < limit);
        assert!(view.available_permits() < FOLLOWER_BYTES);
        assert_eq!(
            receiver.recv().await.unwrap().unwrap(),
            LoadSessionEvent::TurnStarted {
                turn_id: "turn-1".to_owned(),
            }
        );
        assert_eq!(
            receiver.recv().await.unwrap().unwrap(),
            LoadSessionEvent::session_update(update)
        );
        assert_eq!(
            (
                followers.shared_budget.available_permits(),
                view.available_permits()
            ),
            (limit, FOLLOWER_BYTES)
        );
        assert!(followers.contains(1));
        followers.finish(StopReason::EndTurn);
    }

    /// A relay blocked by a full contract queue must leave its pending charge reclaimable.
    #[tokio::test]
    async fn overflow_refunds_pending_delivery_at_a_full_contract_queue() {
        let limit = 4096;
        let mut followers = SessionFollowers::new();
        let shared = std::sync::Arc::new(tokio::sync::Semaphore::new(limit));
        followers.shared_budget = shared.clone();
        let (output, mut receiver) = mpsc::channel(1);
        insert_idle(&mut followers, 1, output);
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while receiver.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        let update = serde_json::from_value(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "blocked by the turn boundary" }
        }))
        .unwrap();
        followers.send_update(&update, None);
        tokio::task::yield_now().await;
        let charge = limit - shared.available_permits();
        assert!(charge > 0);
        let _held = shared
            .try_acquire_many(shared.available_permits() as u32)
            .unwrap();
        followers.send_update(&update, None);
        assert!(!followers.contains(1));
        assert_eq!(shared.available_permits(), charge);
        assert!(matches!(
            receiver.recv().await.unwrap().unwrap(),
            LoadSessionEvent::TurnStarted { .. }
        ));
        assert_eq!(
            receiver
                .recv()
                .await
                .unwrap()
                .unwrap_err()
                .public_error()
                .code(),
            "internal_error"
        );
        assert!(receiver.recv().await.is_none());
    }

    /// Parks the relay on an empty live queue, then retires its last producer with an overflow.
    #[tokio::test]
    async fn overflow_published_concurrently_with_live_eof_is_not_lost() {
        use std::future::{Future, poll_fn};
        use std::sync::Arc;
        use std::task::Poll;

        let producer = Arc::new(super::FollowerQueue::default());
        let relay_queue = producer.clone();
        let (output, mut stream) = mpsc::channel(1);
        {
            let mut relay = std::pin::pin!(super::send_live_events(&output, &relay_queue));
            assert!(
                poll_fn(|context| Poll::Ready(relay.as_mut().poll(context)))
                    .await
                    .is_pending()
            );
            producer.discard(super::FollowerEnd::Overflow);
            drop(producer);
            relay.await;
        }
        drop(output);
        let overflow = stream.recv().await.unwrap().unwrap_err();
        assert_eq!(
            overflow.to_string(),
            "session load follower fell behind the active prompt"
        );
        assert!(stream.recv().await.is_none());
    }
}
