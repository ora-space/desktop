//! When the agent of a server project goes on by itself.
//!
//! A command may end long after the turn that started it. Its agent gets the result in a turn that
//! Ora begins, unless the user has reason to expect that nothing happens without them. What is
//! still to be delivered is never kept here: the record of operations knows it, so nothing is lost
//! when Ora ends.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures::future::BoxFuture;
use ora_agent_runtime::{PromptEndCause, TurnOrigin};
use ora_domain::{RemoteStopRequester, SessionId};
use ora_logging::ora_warn;
use ora_remote_operations::{Operation, RemoteOperations};
use ora_remote_protocol::OperationId;

use crate::BackendError;

/// Begins turns without a message.
pub(super) trait StartTurn: Send + Sync + 'static {
    /// Resolves once the turn has been accepted; it then goes on whether or not anybody watches.
    /// `admit` is asked right before that and may still refuse.
    fn start(
        &self,
        session: SessionId,
        admit: Box<dyn FnOnce() -> bool + Send + Sync>,
    ) -> BoxFuture<'static, Result<(), StartError>>;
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
    turns: Box<dyn StartTurn>,
    sessions: Mutex<HashMap<SessionId, Follow>>,
}

struct Follow {
    turn: Option<Turn>,
    /// The attempt to begin a turn that is under way.
    attempt: Option<u64>,
    attempts: u64,
    /// The user has to send a message, or say so, before anything begins by itself.
    is_held: bool,
    /// Outcomes that went with a message which may not have arrived.
    unheard: Vec<OperationId>,
}

struct Turn {
    name: String,
    origin: TurnOrigin,
    /// Finished operations its message told about.
    carried: Vec<OperationId>,
}

impl Default for Follow {
    /// A session nobody has used since Ora was started waits for its user, who may not be there.
    fn default() -> Self {
        Self {
            turn: None,
            attempt: None,
            attempts: 0,
            is_held: true,
            unheard: Vec::new(),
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

    /// The agent might do again what may have been done, so somebody should be there.
    fn has_unknown(&self, operations: &[Operation]) -> bool {
        operations
            .iter()
            .any(|operation| operation.is_unknown() && self.is_untold(operation))
    }
}

impl FollowUps {
    pub(super) fn new(operations: RemoteOperations, turns: impl StartTurn) -> Self {
        Self(Arc::new(Inner {
            operations,
            turns: Box::new(turns),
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

    pub(super) fn turn_began(&self, session: &SessionId, name: &str, origin: TurnOrigin) {
        self.with(session, |follow| {
            follow.attempt = None;
            follow.is_held &= origin == TurnOrigin::Host;
            follow.turn = Some(Turn {
                name: name.to_owned(),
                origin,
                carried: Vec::new(),
            });
        });
    }

    /// Who began the present turn, and what its message must tell although it is on record as told.
    pub(super) fn message(&self, session: &SessionId) -> (TurnOrigin, Vec<OperationId>) {
        self.with(session, |follow| {
            let mut again = follow.unheard.clone();
            let turn = follow.turn.as_ref();
            again.extend(turn.iter().flat_map(|turn| turn.carried.clone()));
            let origin = turn.map_or(TurnOrigin::Message, |turn| turn.origin);
            (origin, again)
        })
    }

    /// The message of this turn tells about these finished operations.
    pub(super) fn carries(&self, session: &SessionId, name: &str, told: Vec<OperationId>) {
        self.with(session, |follow| {
            if let Some(turn) = follow.turn.as_mut().filter(|turn| turn.name == name) {
                turn.carried = told;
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
        if !told.is_empty()
            && let Err(error) = self.0.operations.mark_told(session, &told).await
        {
            ora_warn!(session_id = %session, error = %error, "an agent will hear the same results again");
        }
        self.go_on_if_due(session).await;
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

    /// Begins a turn if the agent has results to get and nothing speaks against it.
    pub(super) async fn go_on_if_due(&self, session: &SessionId) {
        if !self.may_go_on(session) {
            return;
        }
        let operations = match self.0.operations.list(session).await {
            Ok(operations) => operations,
            Err(error) => {
                ora_warn!(session_id = %session, error = %error, "results are not passed on now");
                return;
            }
        };
        let attempt = self.with(session, |follow| {
            let is_due = follow.is_idle()
                && !follow.is_held
                && follow.has_news(&operations)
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

    async fn start(&self, session: &SessionId, attempt: u64) -> Result<(), StartError> {
        let (this, of) = (self.clone(), session.clone());
        let admit = Box::new(move || this.with(&of, |follow| follow.attempt == Some(attempt)));
        let started = self.0.turns.start(session.clone(), admit).await;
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
    pub(super) fn waits_for_user(&self, session: &SessionId, operations: &[Operation]) -> bool {
        let sessions = self.sessions();
        let unused = Follow::default();
        let follow = sessions.get(session).unwrap_or(&unused);
        follow.is_idle()
            && follow.has_news(operations)
            && (follow.is_held || follow.has_unknown(operations))
    }
}

#[cfg(test)]
#[path = "follow_up_tests.rs"]
mod tests;
