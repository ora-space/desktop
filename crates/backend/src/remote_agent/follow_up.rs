//! When the agent of a server project goes on by itself.
//!
//! A command may end long after the turn that started it. Its agent gets the result in a turn that
//! Ora begins, unless the user has reason to expect that nothing happens without them. What is
//! still to be delivered is never kept here: the record of operations knows it, so nothing is lost
//! when Ora ends.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures::future::BoxFuture;
use ora_agent_runtime::{PromptEndCause, TurnOrigin};
use ora_domain::{RemoteConnectionId, RemoteMissedCall, RemoteStopRequester, SessionId};
use ora_logging::ora_warn;
use ora_remote_operations::{Operation, RemoteOperations};
use ora_remote_protocol::OperationId;

use super::missed::{Missed, MissedCalls};
use crate::BackendError;

/// What following up needs from the rest of Ora.
pub(super) trait Surroundings: Send + Sync + 'static {
    /// Whether writes and commands are accepted now.
    fn is_usable(&self, connection: &RemoteConnectionId) -> bool;

    /// The same with what led to it. `None` if the server cannot be used, or what became of
    /// earlier operations is still being looked up.
    fn usable(&self, connection: &RemoteConnectionId) -> BoxFuture<'static, Option<Usable>>;

    /// Resolves once the turn has been accepted; it then goes on whether or not anybody watches.
    /// `admit` is asked right before that and may still refuse.
    fn start(
        &self,
        session: SessionId,
        admit: Box<dyn FnOnce() -> bool + Send + Sync>,
    ) -> BoxFuture<'static, Result<(), StartError>>;
}

/// How a server that can be used has got there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Usable {
    /// The present count of the person's turns.
    pub(super) turns: u64,
    /// It has changed since the server could last be used.
    pub(super) needed_person: bool,
}

#[derive(Debug)]
pub(super) enum StartError {
    /// Another turn was first, or the session is occupied otherwise.
    Busy,
    Failed(BackendError),
}

/// What is known about the turns of every session since Ora was started.
#[derive(Clone)]
pub(super) struct FollowUps(Arc<Inner>);

struct Inner {
    operations: RemoteOperations,
    surroundings: Box<dyn Surroundings>,
    missed: MissedCalls,
    sessions: Mutex<HashMap<SessionId, Follow>>,
}

struct Follow {
    /// The session's server. A session never changes it. `None` until its first turn.
    connection: Option<RemoteConnectionId>,
    turn: Option<Turn>,
    /// The attempt to begin a turn that is under way.
    attempt: Option<u64>,
    attempts: u64,
    /// The user has to send a message, or say so, before anything begins by itself.
    is_held: bool,
    /// Outcomes that went with a message which may not have arrived.
    unheard: Vec<OperationId>,
    missed: Missed,
}

struct Turn {
    name: String,
    origin: TurnOrigin,
    /// Finished operations its message told about.
    carried: Vec<OperationId>,
    /// Keys of the calls it said can be made again.
    carried_missed: Vec<String>,
}

/// What a turn's message must tell although nothing on record says so.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Unsaid {
    pub(super) origin: TurnOrigin,
    /// Operations that are on record as told.
    pub(super) again: Vec<OperationId>,
    pub(super) missed: Vec<RemoteMissedCall>,
}

impl Default for Follow {
    /// A session nobody has used since Ora was started waits for its user, who may not be there.
    fn default() -> Self {
        Self {
            connection: None,
            turn: None,
            attempt: None,
            attempts: 0,
            is_held: true,
            unheard: Vec::new(),
            missed: Missed::default(),
        }
    }
}

impl Follow {
    fn is_idle(&self) -> bool {
        self.turn.is_none() && self.attempt.is_none()
    }

    fn begin(&mut self) -> u64 {
        self.attempts += 1;
        self.attempt = Some(self.attempts);
        self.attempts
    }

    /// Ends the turn and returns what its agent has certainly been told.
    fn end_turn(&mut self, name: &str, cause: Option<PromptEndCause>) -> Vec<OperationId> {
        let Some(turn) = self.turn.take_if(|turn| turn.name == name) else {
            return Vec::new();
        };
        let has_arrived = matches!(
            cause,
            Some(PromptEndCause::Settled | PromptEndCause::UserStopped)
        );
        self.is_held |= matches!(
            cause,
            Some(PromptEndCause::UserStopped | PromptEndCause::SessionCrashed)
        ) || (turn.origin == TurnOrigin::Host && !has_arrived);
        if has_arrived {
            self.unheard.clear();
            for key in &turn.carried_missed {
                self.missed.remove(key);
            }
            return turn.carried;
        }
        for id in turn.carried {
            if !self.unheard.contains(&id) {
                self.unheard.push(id);
            }
        }
        Vec::new()
    }

    /// Whether the agent has yet to learn the outcome.
    fn is_untold(&self, operation: &Operation) -> bool {
        operation.outcome().is_some() && (!operation.told || self.unheard.contains(&operation.id))
    }

    /// Whether anything is a reason to go on. What the user stopped is not: it only comes along.
    fn has_news(&self, operations: &[Operation]) -> bool {
        operations.iter().any(|operation| {
            self.is_untold(operation)
                && operation.stop.map(|stop| stop.by) != Some(RemoteStopRequester::User)
        })
    }

    /// Leaves it to the user to go on if they had to bring back what the agent waits for. They may
    /// have come back for something else than this work.
    fn hold_after_help(&mut self, operations: &[Operation], usable: Usable) {
        let Some(connection) = &self.connection else {
            return;
        };
        let is_affected = operations.iter().any(|operation| {
            operation.connection == *connection
                && (operation.outcome().is_none() || self.is_untold(operation))
        });
        self.is_held |=
            (usable.needed_person && is_affected) || self.missed.waits(connection, usable.turns);
    }

    /// The agent might do again what may have been done, so somebody should be there.
    fn has_unknown(&self, operations: &[Operation]) -> bool {
        operations
            .iter()
            .any(|operation| operation.is_unknown() && self.is_untold(operation))
    }
}

impl FollowUps {
    pub(super) fn new(
        operations: RemoteOperations,
        missed: MissedCalls,
        surroundings: impl Surroundings,
    ) -> Self {
        Self(Arc::new(Inner {
            operations,
            surroundings: Box::new(surroundings),
            missed,
            sessions: Mutex::default(),
        }))
    }

    fn sessions(&self) -> MutexGuard<'_, HashMap<SessionId, Follow>> {
        self.0
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn with<T>(&self, session: &SessionId, work: impl FnOnce(&mut Follow) -> T) -> T {
        work(self.sessions().entry(session.clone()).or_default())
    }

    pub(super) fn turn_began(
        &self,
        session: &SessionId,
        connection: RemoteConnectionId,
        name: &str,
        origin: TurnOrigin,
    ) {
        self.with(session, |follow| {
            follow.connection = Some(connection);
            follow.attempt = None;
            follow.is_held &= origin == TurnOrigin::Host;
            follow.turn = Some(Turn {
                name: name.to_owned(),
                origin,
                carried: Vec::new(),
                carried_missed: Vec::new(),
            });
        });
    }

    /// What the message of the present turn must tell besides what is on record.
    pub(super) async fn unsaid(&self, session: &SessionId) -> Unsaid {
        self.recall(session).await;
        self.with(session, |follow| {
            let mut again = follow.unheard.clone();
            let turn = follow.turn.as_ref();
            again.extend(turn.iter().flat_map(|turn| turn.carried.clone()));
            Unsaid {
                origin: turn.map_or(TurnOrigin::Message, |turn| turn.origin),
                again,
                missed: follow.missed.calls(),
            }
        })
    }

    /// The message of this turn tells about these finished operations, and that these calls can be
    /// made again.
    pub(super) fn carries(
        &self,
        session: &SessionId,
        name: &str,
        told: Vec<OperationId>,
        missed: Vec<String>,
    ) {
        self.with(session, |follow| {
            if let Some(turn) = follow.turn.as_mut().filter(|turn| turn.name == name) {
                turn.carried = told;
                turn.carried_missed = missed;
            }
        });
    }

    /// Settles what the agent knows now, and whether it goes on.
    pub(super) async fn turn_ended(
        &self,
        session: &SessionId,
        name: &str,
        cause: Option<PromptEndCause>,
    ) {
        let told = {
            let mut sessions = self.sessions();
            // Every session of Ora reports here, and most have nothing to do with servers.
            let Some(follow) = sessions.get_mut(session) else {
                return;
            };
            follow.end_turn(name, cause)
        };
        self.store_missed(session).await;
        if !told.is_empty()
            && let Err(error) = self.0.operations.mark_told(session, &told).await
        {
            ora_warn!(session_id = %session, error = %error, "an agent will hear the same results again");
        }
        self.go_on_if_due(session).await;
    }

    /// The agent made a call that was not carried out, see [`Missed::add`]. To be followed by
    /// [`Self::settle_missed`].
    pub(super) fn missed(&self, session: &SessionId, call: RemoteMissedCall, turns: Option<u64>) {
        self.with(session, |follow| {
            // The news of this turn were about an earlier attempt.
            if let Some(turn) = &mut follow.turn {
                turn.carried_missed.retain(|key| *key != call.key);
            }
            follow.missed.add(call, turns);
        });
    }

    /// The agent has made such a call since, so it needs no reminder. Returns whether it would
    /// have got one.
    pub(super) fn made(&self, session: &SessionId, key: &str) -> bool {
        self.with(session, |follow| follow.missed.remove(key))
    }

    /// Records what was missed. The server may be back by now, with nothing else to notice it.
    pub(super) async fn settle_missed(&self, session: &SessionId) {
        self.store_missed(session).await;
        self.go_on_if_due(session).await;
    }

    /// Reads what was missed before Ora was started.
    async fn recall(&self, session: &SessionId) {
        if self.with(session, |follow| follow.missed.is_recalled()) {
            return;
        }
        if let Some(earlier) = self.0.missed.load(session).await {
            self.with(session, |follow| follow.missed.recall(earlier));
        }
    }

    /// Brings the stored calls in line with the present ones, whatever they are by then.
    async fn store_missed(&self, session: &SessionId) {
        self.0
            .missed
            .store(session, || {
                self.with(session, |follow| follow.missed.unstored())
            })
            .await;
    }

    /// The server can be used again, and what became of earlier operations is on record. Only
    /// settles who lets the agent go on. To be followed by [`Self::go_on_if_due`], once the count
    /// of the person's turns that `usable` compares with has been replaced.
    pub(super) async fn came_back(&self, session: &SessionId, usable: Usable) {
        if let Ok(operations) = self.0.operations.list(session).await {
            self.with(session, |follow| {
                follow.hold_after_help(&operations, usable);
            });
        }
    }

    /// The session was deleted.
    pub(super) async fn forget(&self, session: &SessionId) {
        let is_known = self.sessions().remove(session).is_some();
        // Most sessions have nothing to do with servers.
        let is_stored = async || self.0.missed.load(session).await != Some(Vec::new());
        if is_known || is_stored().await {
            self.0.missed.store(session, || Some(Vec::new())).await;
        }
    }

    /// Whether it is worth looking at the record.
    pub(super) fn may_go_on(&self, session: &SessionId) -> bool {
        self.sessions()
            .get(session)
            .is_some_and(|follow| follow.is_idle() && !follow.is_held)
    }

    /// Whether the session has had a turn with tools for a server.
    pub(super) fn knows(&self, session: &SessionId) -> bool {
        self.sessions().contains_key(session)
    }

    /// Sessions in which something may have been missed.
    pub(super) fn known(&self) -> Vec<SessionId> {
        self.sessions().keys().cloned().collect()
    }

    /// Those of one server.
    pub(super) fn known_on(&self, connection: &RemoteConnectionId) -> Vec<SessionId> {
        self.sessions()
            .iter()
            .filter(|(_, follow)| follow.connection.as_ref() == Some(connection))
            .map(|(session, _)| session.clone())
            .collect()
    }

    /// The servers of all known sessions.
    pub(super) fn connections(&self) -> HashSet<RemoteConnectionId> {
        self.sessions()
            .values()
            .filter_map(|follow| follow.connection.clone())
            .collect()
    }

    /// Begins a turn if the agent has results to get and nothing speaks against it.
    ///
    /// Results come in one by one while earlier operations are looked up after a login. Nothing
    /// begins until that is complete, so that one turn tells them all and the agent can work.
    pub(super) async fn go_on_if_due(&self, session: &SessionId) {
        if !self.may_go_on(session) {
            return;
        }
        let Some(connection) = self.with(session, |follow| follow.connection.clone()) else {
            return;
        };
        // Asked first: what is read afterwards is complete.
        let Some(usable) = self.0.surroundings.usable(&connection).await else {
            return;
        };
        let operations = match self.0.operations.list(session).await {
            Ok(operations) => operations,
            Err(error) => {
                ora_warn!(session_id = %session, error = %error, "results are not passed on now");
                return;
            }
        };
        let attempt = self.with(session, |follow| {
            follow.hold_after_help(&operations, usable);
            let is_due = follow.is_idle()
                && !follow.is_held
                && (follow.has_news(&operations) || self.can_make_up(follow))
                && !follow.has_unknown(&operations);
            is_due.then(|| follow.begin())
        });
        let Some(attempt) = attempt else {
            return;
        };
        if let Err(StartError::Failed(error)) = self.start(session, attempt).await {
            ora_warn!(session_id = %session, error = %error, "an agent did not go on by itself");
        }
    }

    /// Goes on because the user says so.
    pub(super) async fn go_on(&self, session: &SessionId) -> Result<(), StartError> {
        let attempt = self.with(session, |follow| {
            follow.is_idle().then(|| {
                follow.is_held = false;
                follow.begin()
            })
        });
        match attempt {
            Some(attempt) => self.start(session, attempt).await,
            None => Err(StartError::Busy),
        }
    }

    /// Whether calls were missed that can be made now.
    fn can_make_up(&self, follow: &Follow) -> bool {
        follow
            .missed
            .connection()
            .is_some_and(|connection| self.0.surroundings.is_usable(connection))
    }

    async fn start(&self, session: &SessionId, attempt: u64) -> Result<(), StartError> {
        let (this, of) = (self.clone(), session.clone());
        let admit = Box::new(move || this.with(&of, |follow| follow.attempt == Some(attempt)));
        let started = self.0.surroundings.start(session.clone(), admit).await;
        if let Err(error) = &started {
            self.with(session, |follow| {
                let is_current = follow.attempt.take_if(|current| *current == attempt);
                // Trying again and again would not help an agent that cannot be reached. A turn
                // that was faster ends and is the next occasion, but nothing announces the end of
                // whatever else occupies a session.
                follow.is_held |= is_current.is_some() || matches!(error, StartError::Failed(_));
            });
        }
        started
    }

    /// Whether the agent would have something to do, but only the user can let it.
    pub(super) async fn waits_for_user(
        &self,
        session: &SessionId,
        operations: &[Operation],
    ) -> bool {
        self.recall(session).await;
        self.with(session, |follow| {
            follow.is_idle()
                && (follow.has_news(operations) || self.can_make_up(follow))
                && (follow.is_held || follow.has_unknown(operations))
        })
    }
}

#[cfg(test)]
#[path = "follow_up_tests.rs"]
mod tests;
