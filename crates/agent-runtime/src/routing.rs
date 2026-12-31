use super::connection::RuntimeConnection;
use crate::RuntimeError;
use crate::config_changes::ConfigChanges;
use agent_client_protocol_schema::v1::{
    AvailableCommand, AvailableCommandsUpdate, SessionNotification, SessionUpdate,
};
use ora_acp::{PermissionRequest, ReadOrder, SessionResponse, SessionTraceRegistration};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use tokio::sync::Notify;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;

/// Arrival time and the charge held through the final session queue.
#[derive(Debug)]
pub(super) struct Arrival {
    at: tokio::time::Instant,
    credit: Option<ora_acp::FrameCredit>,
}

impl Arrival {
    /// Preserve the observation time across setup and route handoff.
    pub(super) fn new(credit: Option<ora_acp::FrameCredit>) -> Self {
        Self {
            at: tokio::time::Instant::now(),
            credit,
        }
    }
    /// A reattached session with the same provider ID must not inherit a stale frame.
    fn matches(&self, registration: Option<&crate::ingress::Registration>) -> bool {
        self.credit
            .as_ref()
            .is_none_or(|credit| registration.is_some_and(|r| r.key == credit.route))
    }
    /// Release the ingress charge as the actor takes this event.
    pub(super) fn take(self) -> tokio::time::Instant {
        self.at
    }
}
impl From<tokio::time::Instant> for Arrival {
    fn from(at: tokio::time::Instant) -> Self {
        Self { at, credit: None }
    }
}

/// Carries normal session traffic in the same order observed on the ACP connection.
#[derive(Debug)]
pub(super) enum SessionEvent {
    Update(SessionNotification, Arrival),
    Permission(PermissionRequest),
    Response(SessionResponse),
}

impl SessionEvent {
    /// Capture arrival before actor scheduling can delay progress past its deadline.
    #[cfg(test)]
    pub(super) fn update(update: SessionNotification) -> Self {
        Self::Update(update, Arrival::new(None))
    }

    /// Returns the provider session id used to select the destination route.
    fn session_id(&self) -> &str {
        match self {
            Self::Update(update, _) => &update.session_id.0,
            Self::Permission(permission) => &permission.request.session_id.0,
            Self::Response(response) => &response.session_id().0,
        }
    }
}

/// Carries failures that must remain observable when the normal event queue is full.
pub(super) enum SessionControl {
    ConnectionLost(RuntimeError),
    QueueOverflow,
}

/// Owns one session's generation-bound routes on the shared ACP connection.
pub(super) struct SessionChannel {
    pub connection: RuntimeConnection,
    pub events: mpsc::Receiver<SessionEvent>,
    pub pending_updates: VecDeque<SessionNotification>,
    /// What this provider session was asked to change and has not answered.
    pub(crate) config_changes: ConfigChanges,
    /// The slash-command catalog this provider session last reported; empty until it reports one.
    ///
    /// It lives with the channel because it describes exactly one attachment: dropping the channel
    /// is what makes the catalog stop being true.
    pub available_commands: Vec<AvailableCommand>,
    pub controls: mpsc::UnboundedReceiver<SessionControl>,
    /// The agent may use the host's tools as long as it is attached.
    pub(crate) tool_access: crate::host_tools::ToolAccess,
    pub(super) _trace_registration: SessionTraceRegistration,
    pub(super) _registration: RouteRegistration,
}

/// Pin the supervisor identity and generation without retaining a closed
/// registration's queues, trace subscription or client.
pub(super) struct ChannelIdentity {
    pub(super) registry: Arc<RouteRegistry>,
    pub(super) generation: u64,
}

impl SessionChannel {
    /// Preserve the actual route owner even if the host replaces the supervisor.
    pub(super) fn identity(&self) -> ChannelIdentity {
        ChannelIdentity {
            registry: Arc::clone(&self._registration.registry),
            generation: self.connection.generation,
        }
    }
    /// Add the current handshake to the view only. Never mutate provider options or history.
    pub(crate) fn view_options(
        &self,
        options: &[agent_client_protocol_schema::v1::SessionConfigOption],
    ) -> Vec<agent_client_protocol_schema::v1::SessionConfigOption> {
        Self::project_options(options, self.connection.image_prompt_supported)
    }

    fn project_options(
        options: &[agent_client_protocol_schema::v1::SessionConfigOption],
        supported: bool,
    ) -> Vec<agent_client_protocol_schema::v1::SessionConfigOption> {
        let mut result = options.to_vec();
        for option in &mut result {
            option.meta.get_or_insert_with(Default::default).insert(
                "space.ora/promptImage".into(),
                serde_json::Value::Bool(supported),
            );
        }
        result
    }

    /// Keeps the channel's command catalog level with what the provider last reported.
    pub(super) fn observe_commands(&mut self, update: &SessionUpdate) {
        if let SessionUpdate::AvailableCommandsUpdate(update) = update {
            // Each report replaces the full catalog, so an empty one is a real value.
            self.available_commands = update.available_commands.clone();
        }
    }

    /// Queues a command catalog that arrived with no prompt stream to carry it.
    ///
    /// Agents report their commands once, after answering setup, so a catalog dropped here is not
    /// reported again. Only the newest is kept: it replaces every earlier one, and a chatty idle
    /// provider must not grow the queue.
    pub(super) fn retain_commands(&mut self, notification: &SessionNotification) {
        if !matches!(
            notification.update,
            SessionUpdate::AvailableCommandsUpdate(_)
        ) {
            return;
        }
        self.observe_commands(&notification.update);
        self.pending_updates
            .retain(|pending| !matches!(pending.update, SessionUpdate::AvailableCommandsUpdate(_)));
        self.pending_updates.push_back(notification.clone());
    }

    /// Renders the reported command catalog for a client loading the attached session.
    ///
    /// A loading client starts from an empty catalog, so there is nothing to say until one exists.
    pub(super) fn reported_commands(&self) -> Option<SessionUpdate> {
        (!self.available_commands.is_empty()).then(|| {
            SessionUpdate::AvailableCommandsUpdate(AvailableCommandsUpdate::new(
                self.available_commands.clone(),
            ))
        })
    }
}

#[derive(Default)]
pub(super) struct RouteRegistry {
    entries: RwLock<HashMap<String, RouteEntry>>,
    next_token: AtomicU64,
    idle_counter: AtomicU64,
    setup_count: AtomicU64,
    pending_setup_updates: Mutex<VecDeque<(ReadOrder, SessionNotification, Arrival)>>,
    setup_activity: SetupActivity,
    /// Controls a test queues on a route the moment it is registered, before its actor can read it.
    #[cfg(test)]
    controls_on_register: Mutex<HashMap<String, SessionControl>>,
}

struct RouteEntry {
    idle: Option<u64>,
    parked: Arc<AtomicBool>,
    reservation: Option<crate::ingress::Registration>,
    generation: u64,
    token: u64,
    /// When the answer that set this session up with options was read, if it skipped the queue.
    answered: Option<ReadOrder>,
    events: mpsc::Sender<SessionEvent>,
    controls: mpsc::UnboundedSender<SessionControl>,
}

/// Keep dispatch and sealing out until the reserved route owns its setup prefix.
pub(super) struct Publication<'a> {
    pending: std::sync::MutexGuard<'a, VecDeque<(ReadOrder, SessionNotification, Arrival)>>,
    reservation: Option<crate::ingress::Registration>,
}

impl RouteRegistry {
    /// Readers may continue admitting frames during publication. Dispatch takes
    /// this same lock before looking up the route, including for a seal.
    pub(super) fn begin_publication(
        &self,
        budget: Option<&crate::ingress::Budget>,
        id: &str,
        creating: bool,
    ) -> Result<Publication<'_>, &'static str> {
        let pending = self
            .pending_setup_updates
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let reservation = budget
            .map(|budget| self.reserve(budget, id, creating))
            .transpose()?;
        Ok(Publication {
            pending,
            reservation,
        })
    }

    /// Reclaim only an actor waiting with empty queues. Leave its durable
    /// conversation intact so the next prompt follows the usual attach path.
    fn reserve(
        &self,
        budget: &crate::ingress::Budget,
        id: &str,
        creating: bool,
    ) -> Result<crate::ingress::Registration, &'static str> {
        let mut entries = self.write_entries();
        match budget.register(id, creating) {
            Err(crate::ingress::FULL) => {}
            result => return result,
        }
        let mut candidates = entries
            .iter()
            .filter_map(|(name, entry)| {
                if name == id || entry.events.capacity() != entry.events.max_capacity() {
                    return None;
                }
                Some((entry.idle?, name.clone()))
            })
            .collect::<Vec<_>>();
        candidates.sort_unstable();
        for (_, name) in candidates {
            let entry = &entries[&name];
            if entry
                .reservation
                .as_ref()
                .is_some_and(|reservation| reservation.park(budget))
            {
                entry.parked.store(true, Ordering::Release);
                entries.remove(&name);
                break;
            }
        }
        budget.register(id, creating)
    }

    /// Keeps unrouted notifications briefly while `session/new` reveals its provider id.
    pub(super) fn begin_session_setup(self: &Arc<Self>) -> SetupRegistration {
        self.setup_count.fetch_add(1, Ordering::AcqRel);
        SetupRegistration {
            budget: None,
            failure: None,
            registry: self.clone(),
        }
    }

    /// Installs a route token so a stale actor cannot unregister a newer generation.
    ///
    /// `answered` is when the answer that set the session up was read, for an answer carrying
    /// options that did not come through the session's queue: the options the session pushed before
    /// it are dropped, because that answer already replaced them.
    #[cfg(test)]
    pub(super) fn register(
        self: &Arc<Self>,
        session_id: &str,
        generation: u64,
        events: mpsc::Sender<SessionEvent>,
        controls: mpsc::UnboundedSender<SessionControl>,
        answered: Option<ReadOrder>,
    ) -> RouteRegistration {
        self.register_reserved(
            self.begin_publication(None, session_id, false).unwrap(),
            session_id,
            generation,
            events,
            controls,
            answered,
        )
    }

    /// Install a reserved route under the same lock as setup prefix transfer.
    pub(super) fn register_reserved(
        self: &Arc<Self>,
        publication: Publication<'_>,
        session_id: &str,
        generation: u64,
        events: mpsc::Sender<SessionEvent>,
        controls: mpsc::UnboundedSender<SessionControl>,
        answered: Option<ReadOrder>,
    ) -> RouteRegistration {
        let Publication {
            mut pending,
            reservation,
        } = publication;
        let token = self.next_token.fetch_add(1, Ordering::Relaxed) + 1;
        #[cfg(test)]
        if let Some(control) = self
            .controls_on_register
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(session_id)
        {
            let _ = controls.send(control);
        }
        let mut retained = VecDeque::new();
        while let Some((order, update, arrival)) = pending.pop_front() {
            if update.session_id.0.as_ref() != session_id {
                retained.push_back((order, update, arrival));
            } else if arrival.matches(reservation.as_ref())
                && !answered_since(answered, order, &update)
            {
                let _ = events.try_send(SessionEvent::Update(update, arrival));
            }
        }
        *pending = retained;
        let parked = Arc::new(AtomicBool::new(false));
        self.write_entries().insert(
            session_id.to_string(),
            RouteEntry {
                idle: None,
                parked: parked.clone(),
                reservation,
                generation,
                token,
                answered,
                events,
                controls,
            },
        );
        RouteRegistration {
            parked,
            session_id: session_id.to_string(),
            token,
            registry: self.clone(),
        }
    }

    /// Queues `control` on the route `session_id` gets when it is next registered, so a test can
    /// reach what an actor reads first on a route it just opened.
    #[cfg(test)]
    pub(super) fn control_on_register(&self, session_id: &str, control: SessionControl) {
        self.controls_on_register
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(session_id.to_string(), control);
    }

    /// Drops one route's control sender while its event sender stays registered: the half of a
    /// route teardown an actor may observe first, which tests cannot otherwise choose.
    #[cfg(test)]
    pub(super) fn close_controls(&self, session_id: &str) {
        if let Some(entry) = self.write_entries().get_mut(session_id) {
            entry.controls = mpsc::unbounded_channel().0;
        }
    }

    /// Routes an event built by a test, which no reader put in order.
    #[cfg(test)]
    pub(super) fn route_event(&self, event: SessionEvent) -> Result<(), Box<SessionEvent>> {
        self.route_read_event(event, ReadOrder::default())
    }

    /// Routes one ordered event without allowing a slow session to poison the connection.
    ///
    /// `order` is when the event's frame was read.
    pub(super) fn route_read_event(
        &self,
        event: SessionEvent,
        order: ReadOrder,
    ) -> Result<(), Box<SessionEvent>> {
        self.route_reserved(event, order, None)
    }

    /// A permission addressed to a replaced route must be settled as an orphan.
    pub(super) fn route_reserved(
        &self,
        event: SessionEvent,
        order: ReadOrder,
        expected: Option<u64>,
    ) -> Result<(), Box<SessionEvent>> {
        let mut pending = self
            .pending_setup_updates
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let session_id = event.session_id().to_string();
        let route = {
            let entries = self.read_entries();
            if let Some(entry) = entries.get(&session_id) {
                if expected
                    .is_some_and(|key| entry.reservation.as_ref().is_none_or(|r| r.key != key))
                {
                    return Err(Box::new(event));
                }
                // An old route cannot deliver into a replacement, and setup
                // options read before the answer must not replace its snapshot.
                if let SessionEvent::Update(update, arrival) = &event
                    && (!arrival.matches(entry.reservation.as_ref())
                        || answered_since(entry.answered, order, update))
                {
                    return Ok(());
                }
                Some((entry.token, entry.events.clone()))
            } else {
                None
            }
        };
        match route {
            Some((token, events)) => match events.try_send(event) {
                Err(TrySendError::Full(event)) => {
                    if let Some(entry) = self.remove_route(&session_id, token) {
                        let _ = entry.controls.send(SessionControl::QueueOverflow);
                    }
                    Err(Box::new(event))
                }
                Err(TrySendError::Closed(event)) => {
                    self.remove_route(&session_id, token);
                    Err(Box::new(event))
                }
                Ok(()) => Ok(()),
            },
            None if self.setup_count.load(Ordering::Acquire) > 0 => match event {
                SessionEvent::Update(update, arrival) => {
                    if arrival.credit.is_none() && pending.len() == super::CONTRACT_QUEUE_CAPACITY {
                        pending.pop_front();
                    }
                    pending.push_back((order, update, arrival));
                    // The agent emitted traffic while a create is still waiting for its session
                    // id, which is the only aliveness proof a `session/new` deadline can observe.
                    self.setup_activity.record();
                    Ok(())
                }
                SessionEvent::Permission(_) | SessionEvent::Response(_) => Err(Box::new(event)),
            },
            None => Err(Box::new(event)),
        }
    }

    /// Only the registration that failed admission may be sealed.
    pub(super) fn seal(&self, session: &str, route: u64) {
        self.pending_setup_updates
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(_, _, arrival)| {
                arrival
                    .credit
                    .as_ref()
                    .is_none_or(|credit| credit.route != route)
            });
        let token = self
            .read_entries()
            .get(session)
            .filter(|entry| entry.reservation.as_ref().is_some_and(|r| r.key == route))
            .map(|entry| entry.token);
        if let Some(token) = token
            && let Some(entry) = self.remove_route(session, token)
        {
            let _ = entry.controls.send(SessionControl::QueueOverflow);
        }
    }

    /// Invalidates every route owned by a failed connection generation.
    pub(super) fn fail_generation(&self, generation: u64, error: RuntimeError) {
        let failed = {
            let mut entries = self.write_entries();
            let all = std::mem::take(&mut *entries);
            let (failed, retained): (HashMap<_, _>, HashMap<_, _>) = all
                .into_iter()
                .partition(|(_, entry)| entry.generation == generation);
            *entries = retained;
            failed
        };
        for entry in failed.into_values() {
            let _ = entry
                .controls
                .send(SessionControl::ConnectionLost(error.clone()));
        }
    }

    /// Removes only the route observed by a delivery attempt, preserving a newer registration.
    fn remove_route(&self, session_id: &str, token: u64) -> Option<RouteEntry> {
        let mut entries = self.write_entries();
        if entries
            .get(session_id)
            .is_some_and(|entry| entry.token == token)
        {
            entries.remove(session_id)
        } else {
            None
        }
    }

    /// Recovers a poisoned read lock because route loss is safer than crashing the supervisor.
    fn read_entries(&self) -> std::sync::RwLockReadGuard<'_, HashMap<String, RouteEntry>> {
        self.entries.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Recovers a poisoned write lock so connection recovery can still invalidate stale routes.
    fn write_entries(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<String, RouteEntry>> {
        self.entries.write().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Whether a session's setup answer with options, read after this update, already replaced them.
///
/// Only options are replaced by that answer; everything else the session said before it still
/// holds.
fn answered_since(
    answered: Option<ReadOrder>,
    order: ReadOrder,
    update: &SessionNotification,
) -> bool {
    matches!(update.update, SessionUpdate::ConfigOptionUpdate(_))
        && answered.is_some_and(|answered| order < answered)
}

pub(super) struct RouteRegistration {
    parked: Arc<AtomicBool>,
    session_id: String,
    token: u64,
    registry: Arc<RouteRegistry>,
}

impl RouteRegistration {
    /// Commands pin the route before dispatch. Idle eviction holds the same lock.
    pub(super) fn idle(&self, waiting: bool) -> bool {
        if let Some(entry) = self.registry.write_entries().get_mut(&self.session_id)
            && entry.token == self.token
        {
            entry.idle =
                waiting.then(|| self.registry.idle_counter.fetch_add(1, Ordering::Relaxed));
        }
        self.parked.load(Ordering::Acquire)
    }
}

/// Bounds the lifetime in which an as-yet-unknown session id may emit setup updates.
pub(super) struct SetupRegistration {
    pub(super) failure: Option<tokio::sync::watch::Receiver<()>>,
    pub(super) budget: Option<crate::ingress::Budget>,
    registry: Arc<RouteRegistry>,
}

/// A late provider success can outlive the caller's setup registration.
pub(super) struct SetupCleanup {
    registry: Arc<RouteRegistry>,
    budget: crate::ingress::Budget,
}

impl SetupCleanup {
    /// Discard only this ID's unpublished prefix, without disturbing a live owner.
    pub(super) fn retire(&self, id: &str) -> bool {
        let mut pending = self
            .registry
            .pending_setup_updates
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Ok(key) = self.budget.retire_unclaimed(id) else {
            return false;
        };
        if let Some(key) = key {
            pending.retain(|(_, _, arrival)| {
                arrival
                    .credit
                    .as_ref()
                    .is_none_or(|credit| credit.route != key)
            });
        }
        true
    }
}

impl SetupRegistration {
    /// Capture cleanup independently of the lifetime of the waiting caller.
    pub(super) fn cleanup(&self) -> Option<SetupCleanup> {
        self.budget.clone().map(|budget| SetupCleanup {
            registry: self.registry.clone(),
            budget,
        })
    }

    /// The activity signal a `session/new` deadline waits on to distinguish a slow setup from a
    /// hung agent.
    ///
    /// The signal covers every in-flight create on the connection, not only the caller's: a
    /// provider session id is unknowable until its own response arrives, so setup traffic cannot
    /// be attributed to one create. Any observed setup activity proves the agent is alive, which
    /// is the fact an inactivity deadline needs.
    pub(super) fn activity(&self) -> &SetupActivity {
        &self.registry.setup_activity
    }
}

/// Wakes session-create inactivity deadlines when unrouted setup traffic is observed.
#[derive(Default)]
pub(super) struct SetupActivity {
    notify: Notify,
}

impl SetupActivity {
    /// Records one unrouted setup notification and wakes one waiting deadline.
    ///
    /// `notify_one` stores a permit when no deadline is waiting, so activity recorded while a
    /// deadline loop is between awaits still rearms it on the next poll instead of being lost;
    /// a burst collapses to one stored permit, which is enough because one rearm is enough.
    pub(super) fn record(&self) {
        self.notify.notify_one();
    }

    /// Resolves once setup activity has been observed; the caller rearms its deadline.
    pub(super) async fn wait(&self) {
        self.notify.notified().await;
    }
}

impl Drop for SetupRegistration {
    fn drop(&mut self) {
        if let Some(budget) = self.budget.take() {
            budget.end_setup();
            if self
                .failure
                .as_ref()
                .is_some_and(|signal| signal.has_changed().unwrap_or(true))
            {
                self.registry
                    .pending_setup_updates
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .retain(|(_, _, arrival)| {
                        arrival
                            .credit
                            .as_ref()
                            .is_none_or(|credit| budget.current(credit.route))
                    });
            }
        }
        if self.registry.setup_count.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.registry
                .pending_setup_updates
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
        }
    }
}

impl Drop for RouteRegistration {
    fn drop(&mut self) {
        self.registry.remove_route(&self.session_id, self.token);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{RouteRegistry, SessionControl, SessionEvent};
    use agent_client_protocol_schema::v1::ConfigOptionUpdate;
    use agent_client_protocol_schema::v1::RequestId;
    use agent_client_protocol_schema::v1::RequestPermissionRequest;
    use agent_client_protocol_schema::v1::SessionId;
    use agent_client_protocol_schema::v1::SessionNotification;
    use agent_client_protocol_schema::v1::{SessionInfoUpdate, SessionUpdate};
    use agent_client_protocol_schema::v1::{ToolCallUpdate, ToolCallUpdateFields};
    use ora_acp::{
        AcpError, AcpInboundEvent, AcpPeer, AcpTransport, PermissionRequest, ReadOrder,
        SessionResponse,
    };
    use pretty_assertions::assert_eq;
    use serde_json::{Value, json};
    use std::sync::Arc;
    use tokio::sync::mpsc;

    /// More than 128 conversations can share a generation over its lifetime.
    #[test]
    fn full_registry_parks_only_the_oldest_empty_idle_route() {
        let routes = Arc::new(RouteRegistry::default());
        let budget = crate::ingress::Budget::default();
        let mut held = Vec::new();
        for n in 0..crate::ingress::MAX_ROUTES {
            let id = n.to_string();
            let registration = routes.begin_publication(Some(&budget), &id, true).unwrap();
            let (tx, rx) = mpsc::channel(1);
            let (terminal, controls) = mpsc::unbounded_channel();
            let route = routes.register_reserved(registration, &id, 1, tx, terminal, None);
            held.push((route, rx, controls));
        }
        assert!(routes.reserve(&budget, "new", true).is_err());
        for index in [1, 2, 3] {
            assert!(!held[index].0.idle(true));
        }
        assert!(matches!(
            routes.reserve(&budget, "0", true),
            Err("agent session already registered")
        ));
        assert_eq!(routes.read_entries().len(), crate::ingress::MAX_ROUTES);
        let _pending = budget
            .admit(
                json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"1"}}),
                128,
            )
            .unwrap();
        let _new = routes.reserve(&budget, "new", true).unwrap();
        assert!(held[2].0.idle(false));
        assert!(!held[1].0.idle(false));
        let _reattached = routes.reserve(&budget, "2", false).unwrap();
        assert!(held[3].0.idle(false));
        assert!(!held[0].0.idle(false));
    }

    /// Seal the new lane while the route is unpublished and its first update
    /// is still in the setup buffer. Dispatch must wait for prefix transfer.
    #[test]
    fn seal_during_publication_preserves_setup_prefix_and_terminal() {
        let routes = Arc::new(RouteRegistry::default());
        let budget = crate::ingress::Budget::default();
        budget.limit_route(1, 256);
        let _setup = routes.begin_session_setup();
        let _watch = budget.begin_setup();
        let frame = json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"one"}});
        let Some(ora_acp::Incoming::Frame(_, credit)) = budget.admit(frame.clone(), 128) else {
            panic!("missing prefix")
        };
        let update = SessionNotification::new(
            "one",
            SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new()),
        );
        routes
            .route_event(SessionEvent::Update(
                update.clone(),
                super::Arrival::new(credit),
            ))
            .unwrap();
        let publication = routes
            .begin_publication(Some(&budget), "one", true)
            .unwrap();
        let Some(ora_acp::Incoming::Seal { session, route }) = budget.admit(frame, 128) else {
            panic!("missing seal")
        };
        assert!(routes.pending_setup_updates.try_lock().is_err());
        let (tx, mut rx) = mpsc::channel(1);
        let (terminal, mut controls) = mpsc::unbounded_channel();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| routes.seal(&session, route));
            let _live = routes.register_reserved(publication, "one", 1, tx, terminal, None);
            assert!(matches!(rx.try_recv(),Ok(SessionEvent::Update(seen,_)) if seen==update));
            worker.join().unwrap();
            assert!(matches!(
                controls.try_recv(),
                Ok(SessionControl::QueueOverflow)
            ));
            routes.fail_generation(1, crate::support::runtime_unavailable());
            assert!(controls.try_recv().is_err());
        });
    }

    /// A stale prefix cannot reach an identically named replacement, and a
    /// sealed registration cannot be failed again on generation teardown.
    #[test]
    fn old_credit_and_disconnect_cannot_cross_a_seal() {
        let routes = Arc::new(RouteRegistry::default());
        let budget = crate::ingress::Budget::default();
        let first = routes.reserve(&budget, "one", true).unwrap();
        let Some(ora_acp::Incoming::Frame(_, credit)) = budget.admit(
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"one"}}),
            128,
        ) else {
            panic!("missing credit")
        };
        drop(first);
        let next = routes
            .begin_publication(Some(&budget), "one", false)
            .unwrap();
        let key = next.reservation.as_ref().unwrap().key;
        let (tx, mut rx) = mpsc::channel(1);
        let (terminal, mut controls) = mpsc::unbounded_channel();
        let _live = routes.register_reserved(next, "one", 1, tx, terminal, None);
        let update = SessionNotification::new(
            "one",
            SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new()),
        );
        routes
            .route_event(SessionEvent::Update(update, super::Arrival::new(credit)))
            .unwrap();
        assert!(rx.try_recv().is_err());
        routes.seal("one", key);
        routes.fail_generation(1, crate::support::runtime_unavailable());
        assert!(matches!(
            controls.try_recv(),
            Ok(SessionControl::QueueOverflow)
        ));
        assert!(controls.try_recv().is_err());
    }

    #[test]
    fn view_projects_handshake_without_changing_provider_options() {
        let raw:Vec<agent_client_protocol_schema::v1::SessionConfigOption>=serde_json::from_value(json!([{"id":"mode","name":"Mode","type":"select","currentValue":"a","options":[{"value":"a","name":"A"}],"_meta":{"extra":1}}])).unwrap();
        for supported in [false, true] {
            let projected = super::SessionChannel::project_options(&raw, supported);
            let meta = projected[0].meta.as_ref().unwrap();
            assert_eq!(meta["space.ora/promptImage"], json!(supported));
            assert_eq!(meta["extra"], json!(1));
            assert!(
                !raw[0]
                    .meta
                    .as_ref()
                    .unwrap()
                    .contains_key("space.ora/promptImage")
            );
            assert!(super::SessionChannel::project_options(&[], supported).is_empty());
        }
    }

    /// Records what one connection wrote, standing in for the plugin transport these tests do not
    /// need to exercise.
    struct RecordingTransport {
        sent: mpsc::UnboundedSender<Value>,
    }

    impl AcpTransport for RecordingTransport {
        async fn send(&self, message: Value) -> Result<(), AcpError> {
            let _ = self.sent.send(message);
            Ok(())
        }
    }

    /// Produces one genuine terminating response for `session_id`.
    ///
    /// Routing has to be asserted on a real `SessionResponse`, which only the ACP peer can mint:
    /// it carries the correlation the peer established when the request went out, and no
    /// constructor exposes that from here.
    pub(crate) async fn session_response(session_id: &str) -> SessionResponse {
        let (inbound, messages) = mpsc::unbounded_channel();
        let (sent, mut outbound) = mpsc::unbounded_channel();
        let mut peer = AcpPeer::spawn(messages, RecordingTransport { sent });
        let session_id = SessionId::new(session_id);
        let _pending = peer
            .client
            .start_session_request::<_, Value>(
                session_id.clone(),
                "session/prompt",
                &json!({ "sessionId": session_id }),
            )
            .await
            .expect("start session request");
        let request = outbound.recv().await.expect("receive session request");
        inbound
            .send(Ok(json!({
                "jsonrpc": "2.0",
                "id": request["id"],
                "result": { "stopReason": "end_turn" },
            })))
            .expect("queue session response");
        match peer.next_event().await.expect("receive response event") {
            AcpInboundEvent::SessionResponse(response) => response,
            AcpInboundEvent::SessionUpdate(_)
            | AcpInboundEvent::ExtensionNotification(_)
            | AcpInboundEvent::PermissionRequest(_)
            | AcpInboundEvent::Sealed { .. }
            | AcpInboundEvent::Fatal(_) => panic!("expected session response"),
        }
    }

    /// Verifies central routing keeps concurrent session update streams isolated.
    #[tokio::test]
    async fn routes_updates_only_to_the_matching_session() {
        let routes = Arc::new(RouteRegistry::default());
        let (first_updates, mut first_receiver) = mpsc::channel(1);
        let (first_controls, _first_controls_receiver) = mpsc::unbounded_channel();
        let (second_updates, mut second_receiver) = mpsc::channel(1);
        let (second_controls, _second_controls_receiver) = mpsc::unbounded_channel();
        let _first = routes.register(
            "session-1",
            1,
            first_updates,
            first_controls,
            /*answered*/ None,
        );
        let _second = routes.register(
            "session-2",
            1,
            second_updates,
            second_controls,
            /*answered*/ None,
        );
        let update = SessionNotification::new(
            "session-1",
            SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new().title("First")),
        );

        assert!(
            routes
                .route_event(SessionEvent::update(update.clone()))
                .is_ok()
        );

        match first_receiver.recv().await {
            Some(SessionEvent::Update(received, _)) => assert_eq!(received, update),
            Some(SessionEvent::Permission(_) | SessionEvent::Response(_)) | None => {
                panic!("expected session update")
            }
        }
        assert!(second_receiver.try_recv().is_err());
    }

    /// Verifies a terminating response cannot overtake an update in the per-session FIFO.
    #[tokio::test]
    async fn preserves_update_then_response_order() {
        let response = session_response("session-1").await;
        let routes = Arc::new(RouteRegistry::default());
        let (events, mut events_receiver) = mpsc::channel(2);
        let (controls, _controls_receiver) = mpsc::unbounded_channel();
        let _registration =
            routes.register("session-1", 1, events, controls, /*answered*/ None);
        let update = SessionNotification::new(
            "session-1",
            SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new()),
        );

        assert!(
            routes
                .route_event(SessionEvent::update(update.clone()))
                .is_ok()
        );
        assert!(routes.route_event(SessionEvent::Response(response)).is_ok());

        match events_receiver.recv().await {
            Some(SessionEvent::Update(received, _)) => assert_eq!(received, update),
            Some(SessionEvent::Permission(_) | SessionEvent::Response(_)) | None => {
                panic!("expected session update")
            }
        }
        assert!(matches!(
            events_receiver.recv().await,
            Some(SessionEvent::Response(_))
        ));
    }

    /// Verifies an orphan permission is returned so the connection loop can cancel it immediately.
    #[test]
    fn returns_a_permission_that_has_no_session_route() {
        let routes = RouteRegistry::default();
        let permission = || PermissionRequest {
            credit: None,
            request_id: RequestId::Number(7),
            request: RequestPermissionRequest::new(
                "missing-session",
                ToolCallUpdate::new("tool-1", ToolCallUpdateFields::new()),
                Vec::new(),
            ),
        };

        match routes.route_event(SessionEvent::Permission(permission())) {
            Err(event) => match *event {
                SessionEvent::Permission(received) => {
                    let expected = permission();
                    assert_eq!(
                        (received.request_id, received.request),
                        (expected.request_id, expected.request)
                    );
                }
                SessionEvent::Update(_, _) | SessionEvent::Response(_) => {
                    panic!("expected permission request")
                }
            },
            Ok(()) => panic!("expected missing route"),
        }
    }

    /// A late answer cannot steal another route or refresh future setup deadlines.
    #[test]
    fn late_setup_cleanup_discards_only_the_unclaimed_prefix() {
        let routes = Arc::new(RouteRegistry::default());
        let budget = crate::ingress::Budget::default();
        let mut setup = routes.begin_session_setup();
        setup.failure = Some(budget.begin_setup());
        setup.budget = Some(budget.clone());
        let cleanup = setup.cleanup().unwrap();
        let _live = budget.register("live", false).unwrap();
        let frame = || serde_json::json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"late"}});
        let Some(ora_acp::Incoming::Frame(_, credit)) = budget.admit(frame(), 128) else {
            panic!("no prefix")
        };
        let update = SessionNotification::new(
            "late",
            SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new()),
        );
        routes
            .route_event(SessionEvent::Update(update, super::Arrival::new(credit)))
            .unwrap();
        assert_eq!(routes.pending_setup_updates.lock().unwrap().len(), 1);
        assert!(cleanup.retire("late"));
        assert!(routes.pending_setup_updates.lock().unwrap().is_empty());
        assert!(budget.admit(frame(), 128).is_none());
        assert!(!cleanup.retire("live"));
    }

    /// Verifies session/new updates survive until the provider id can be registered.
    #[tokio::test]
    async fn buffers_updates_during_session_setup() {
        let routes = Arc::new(RouteRegistry::default());
        let setup = routes.begin_session_setup();
        let update = SessionNotification::new(
            "new-session",
            SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new().title("Created")),
        );
        assert!(
            routes
                .route_event(SessionEvent::update(update.clone()))
                .is_ok()
        );
        let (updates, mut receiver) = mpsc::channel(1);
        let (controls, _controls_receiver) = mpsc::unbounded_channel();

        let _registration =
            routes.register("new-session", 1, updates, controls, /*answered*/ None);
        drop(setup);

        match receiver.recv().await {
            Some(SessionEvent::Update(received, _)) => assert_eq!(received, update),
            Some(SessionEvent::Permission(_) | SessionEvent::Response(_)) | None => {
                panic!("expected setup update")
            }
        }
    }

    /// The setup frames these tests route, and when the answer that set the session up was read.
    ///
    /// The agent pushes options, answers, then sends a title and options again.
    fn setup_frames(session_id: &str) -> ([(ReadOrder, SessionNotification); 3], ReadOrder) {
        let options = |current: &str| {
            let options = json!([{"id":"model", "name":"Model", "type":"select",
                "currentValue":current, "options":[{"value":current, "name":current}]}]);
            let options = serde_json::from_value(options).expect("model option");
            SessionNotification::new(
                session_id.to_string(),
                SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(options)),
            )
        };
        let title = SessionNotification::new(
            session_id.to_string(),
            SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new().title("Created")),
        );
        let pushed = ReadOrder::default().next();
        let answered = pushed.next();
        let titled = answered.next();
        let frames = [
            (pushed, options("old")),
            (titled, title),
            (titled.next(), options("new")),
        ];
        (frames, answered)
    }

    /// Returns every update queued on a route, in queue order.
    fn queued(receiver: &mut mpsc::Receiver<SessionEvent>) -> Vec<SessionNotification> {
        std::iter::from_fn(|| match receiver.try_recv() {
            Ok(SessionEvent::Update(update, _)) => Some(update),
            Ok(SessionEvent::Permission(_) | SessionEvent::Response(_)) => {
                panic!("expected only updates")
            }
            Err(_) => None,
        })
        .collect()
    }

    /// Options pushed before the answer that set the session up are dropped, whether they were
    /// waiting for its route or reached it afterwards; the rest is kept in order.
    #[test]
    fn options_read_before_the_setup_answer_are_dropped() {
        // The route can appear before any of the frames is routed, between them, or after all.
        for registered_after in 0..=3 {
            let routes = Arc::new(RouteRegistry::default());
            let setup = routes.begin_session_setup();
            let (frames, answered) = setup_frames("new-session");
            let kept = frames[1..]
                .iter()
                .map(|(_, update)| update.clone())
                .collect::<Vec<_>>();
            let (updates, mut receiver) = mpsc::channel(8);
            let (controls, _controls_receiver) = mpsc::unbounded_channel();
            let register = || {
                let (updates, controls) = (updates.clone(), controls.clone());
                routes.register(
                    "new-session",
                    1,
                    updates,
                    controls,
                    /*answered*/ Some(answered),
                )
            };
            let mut registration = None;
            for (routed, (order, update)) in frames.into_iter().enumerate() {
                if routed == registered_after {
                    registration = Some(register());
                }
                let event = SessionEvent::update(update);
                assert!(routes.route_read_event(event, order).is_ok());
            }
            let _registration = registration.unwrap_or_else(register);
            drop(setup);
            assert_eq!(
                queued(&mut receiver),
                kept,
                "registered after {registered_after}"
            );
        }
    }

    /// Another session being set up on the same connection keeps the options it pushed before this
    /// session was answered: the answer only replaces this session's own.
    #[test]
    fn another_session_keeps_options_read_before_this_answer() {
        let routes = Arc::new(RouteRegistry::default());
        let setup = routes.begin_session_setup();
        let (frames, answered) = setup_frames("other");
        let (order, pushed) = frames[0].clone();
        assert!(
            routes
                .route_read_event(SessionEvent::update(pushed.clone()), order)
                .is_ok()
        );
        let channel = || {
            let (updates, receiver) = mpsc::channel(8);
            let (controls, controls_receiver) = mpsc::unbounded_channel();
            (updates, receiver, controls, controls_receiver)
        };
        let (updates, mut answered_receiver, controls, _answered_controls) = channel();
        let _answered = routes.register(
            "new-session",
            1,
            updates,
            controls,
            /*answered*/ Some(answered),
        );
        let (updates, mut other_receiver, controls, _other_controls) = channel();
        let _other = routes.register("other", 1, updates, controls, /*answered*/ None);
        drop(setup);

        assert_eq!(queued(&mut answered_receiver), Vec::new());
        assert_eq!(queued(&mut other_receiver), vec![pushed]);
    }

    /// A session set up through its own queue keeps every option it pushed.
    #[test]
    fn options_are_kept_without_a_setup_answer() {
        let routes = Arc::new(RouteRegistry::default());
        let setup = routes.begin_session_setup();
        let (frames, _) = setup_frames("restored");
        let all = frames
            .iter()
            .map(|(_, update)| update.clone())
            .collect::<Vec<_>>();
        let (updates, mut receiver) = mpsc::channel(8);
        let (controls, _controls_receiver) = mpsc::unbounded_channel();
        let (buffered, routed) = frames.split_at(1);
        for (order, update) in buffered {
            let event = SessionEvent::update(update.clone());
            assert!(routes.route_read_event(event, *order).is_ok());
        }
        let _registration =
            routes.register("restored", 1, updates, controls, /*answered*/ None);
        for (order, update) in routed {
            let event = SessionEvent::update(update.clone());
            assert!(routes.route_read_event(event, *order).is_ok());
        }
        drop(setup);
        assert_eq!(queued(&mut receiver), all);
    }

    /// Verifies buffered setup traffic wakes a create deadline waiting on the activity signal.
    ///
    /// The permit is stored before anything waits, so the first `wait` observes it without a
    /// race — exactly the ordering a `session/new` deadline depends on when the agent emits
    /// updates between two deadline polls.
    #[tokio::test]
    async fn buffered_setup_updates_signal_activity() {
        let routes = Arc::new(RouteRegistry::default());
        let setup = routes.begin_session_setup();
        let update = SessionNotification::new(
            "new-session",
            SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new().title("Created")),
        );

        routes
            .route_event(SessionEvent::update(update))
            .expect("buffer setup update");

        setup.activity().wait().await;
    }

    /// Verifies only unrouted setup traffic signals activity, never a routed session's updates.
    ///
    /// A live session streaming updates proves nothing about a create the agent has not
    /// answered, so a busy neighbour must not keep a possibly-hung create's deadline alive.
    #[tokio::test]
    async fn routed_updates_do_not_signal_setup_activity() {
        let routes = Arc::new(RouteRegistry::default());
        let setup = routes.begin_session_setup();
        let (updates, _updates_receiver) = mpsc::channel(1);
        let (controls, _controls_receiver) = mpsc::unbounded_channel();
        let _registration =
            routes.register("live-session", 1, updates, controls, /*answered*/ None);
        let update = SessionNotification::new(
            "live-session",
            SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new()),
        );

        routes
            .route_event(SessionEvent::update(update))
            .expect("route live update");

        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(50),
                setup.activity().wait()
            )
            .await
            .is_err()
        );
    }

    /// Verifies one slow session is detached without invalidating unrelated routes.
    #[tokio::test]
    async fn isolates_a_session_whose_update_queue_overflows() {
        let routes = Arc::new(RouteRegistry::default());
        let (updates, _updates_receiver) = mpsc::channel(1);
        let (controls, mut controls_receiver) = mpsc::unbounded_channel();
        let _registration =
            routes.register("session-1", 1, updates, controls, /*answered*/ None);
        let update = SessionNotification::new(
            "session-1",
            SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new()),
        );

        assert!(
            routes
                .route_event(SessionEvent::update(update.clone()))
                .is_ok()
        );
        assert!(routes.route_event(SessionEvent::update(update)).is_err());

        assert!(matches!(
            controls_receiver.recv().await,
            Some(SessionControl::QueueOverflow)
        ));
        assert!(!routes.read_entries().contains_key("session-1"));
    }

    /// Verifies a connection failure invalidates only routes from its generation.
    #[tokio::test]
    async fn invalidates_only_the_failed_connection_generation() {
        let routes = Arc::new(RouteRegistry::default());
        let (old_updates, _old_updates_receiver) = mpsc::channel(1);
        let (old_controls, mut old_controls_receiver) = mpsc::unbounded_channel();
        let (new_updates, _new_updates_receiver) = mpsc::channel(1);
        let (new_controls, mut new_controls_receiver) = mpsc::unbounded_channel();
        let _old = routes.register("old", 1, old_updates, old_controls, /*answered*/ None);
        let _new = routes.register("new", 2, new_updates, new_controls, /*answered*/ None);
        let error = super::super::runtime_unavailable_because("connection lost");

        routes.fail_generation(1, error.clone());

        match old_controls_receiver.recv().await {
            Some(SessionControl::ConnectionLost(received)) => {
                assert_eq!(received.classification(), error.classification());
                assert_eq!(received.public_error(), error.public_error());
            }
            Some(SessionControl::QueueOverflow) | None => {
                panic!("expected connection loss")
            }
        }
        assert!(new_controls_receiver.try_recv().is_err());
        assert!(routes.read_entries().contains_key("new"));
    }

    /// Verifies an event already queued remains readable after generation failure notifies loss.
    ///
    /// Active scheduling drains this queue before applying a terminal connection control.
    #[tokio::test]
    async fn keeps_queued_events_readable_after_connection_loss() {
        let response = session_response("session-1").await;
        let routes = Arc::new(RouteRegistry::default());
        let (events, mut events_receiver) = mpsc::channel(2);
        let (controls, mut controls_receiver) = mpsc::unbounded_channel();
        let _registration =
            routes.register("session-1", 1, events, controls, /*answered*/ None);
        assert!(routes.route_event(SessionEvent::Response(response)).is_ok());
        let error = super::super::runtime_unavailable_because("connection lost");

        routes.fail_generation(1, error);

        assert!(matches!(
            events_receiver.recv().await,
            Some(SessionEvent::Response(_))
        ));
        assert!(matches!(
            controls_receiver.recv().await,
            Some(SessionControl::ConnectionLost(_))
        ));
    }
}
