//! Which session a request belongs to, and with it the server and the project.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ora_domain::{RemoteConnectionId, SessionId};
use ora_remote_operations::Owner;
use ora_remote_protocol::{OperationId, RemotePath};
use ora_utils::hash::sha256_hex;
use uuid::Uuid;

use crate::instructions::Instructions;
use crate::report::Reports;
use crate::server::lock;

/// The session's place of work. It comes from the workspace, never from the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSpec {
    pub session: SessionId,
    pub connection: RemoteConnectionId,
    /// The project directory on the server.
    pub project: RemotePath,
}

/// Where an agent finds its tools. The token opens this session's server to whoever has it, so it
/// must not get into histories, logs or messages. It is good for as long as the agent runs.
#[derive(Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub url: String,
    pub token: String,
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Endpoint")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// A session while its agent may call.
pub(crate) struct Desk {
    pub(crate) spec: SessionSpec,
    turn: Mutex<Turn>,
    instructions: Mutex<Arc<Instructions>>,
    /// Calls that were given up by the agent while they were being answered.
    given_up: Mutex<HashSet<String>>,
    /// See [`ToolServer::handed_over`](crate::ToolServer::handed_over).
    handed_over: Mutex<HashSet<OperationId>>,
    /// The present agent has connected to the tools.
    is_reached: AtomicBool,
    /// It had not when its latest turn was over.
    is_missed: AtomicBool,
}

/// The latest turn. A call between two turns counts to the earlier one.
struct Turn {
    name: String,
    reports: Option<Reports>,
}

impl Desk {
    fn new(spec: SessionSpec) -> Self {
        Self {
            spec,
            turn: Mutex::new(Turn {
                name: Uuid::new_v4().to_string(),
                reports: None,
            }),
            instructions: Mutex::default(),
            given_up: Mutex::default(),
            handed_over: Mutex::default(),
            is_reached: AtomicBool::new(false),
            is_missed: AtomicBool::new(false),
        }
    }

    /// The agent has sent something.
    pub(crate) fn reach(&self) {
        self.is_reached.store(true, Ordering::Relaxed);
        self.is_missed.store(false, Ordering::Relaxed);
    }

    /// Every agent connects before it answers for the first time, so one that has not by the end
    /// of a turn works without the tools.
    pub(crate) fn end_turn(&self) {
        let is_reached = self.is_reached.load(Ordering::Relaxed);
        self.is_missed.store(!is_reached, Ordering::Relaxed);
    }

    pub(crate) fn is_missed(&self) -> bool {
        self.is_missed.load(Ordering::Relaxed)
    }

    /// On whose behalf a call acts.
    pub(crate) fn owner(&self) -> Owner {
        Owner {
            connection: self.spec.connection.clone(),
            session: self.spec.session.clone(),
            turn: lock(&self.turn).name.clone(),
        }
    }

    /// Who wants to know what the calls of the present turn do.
    pub(crate) fn reports(&self) -> Option<Reports> {
        lock(&self.turn).reports.clone()
    }

    pub(crate) fn begin_turn(&self, name: String, reports: Reports) {
        *lock(&self.turn) = Turn {
            name,
            reports: Some(reports),
        };
        // Request ids start over with the next agent process, so old ones must not linger.
        lock(&self.given_up).clear();
    }

    /// What the agent knows of the project's instructions in its present context. A call keeps to
    /// the one it began with.
    pub(crate) fn instructions(&self) -> Arc<Instructions> {
        Arc::clone(&lock(&self.instructions))
    }

    /// For an agent that knows nothing yet.
    pub(crate) fn begin_instructions(&self) -> Arc<Instructions> {
        *lock(&self.instructions) = Arc::default();
        self.instructions()
    }

    /// The agent has got the number of a command and no longer waits for it.
    pub(crate) fn hand_over(&self, operation: OperationId) {
        lock(&self.handed_over).insert(operation);
    }

    pub(crate) fn handed_over(&self) -> HashSet<OperationId> {
        lock(&self.handed_over).clone()
    }

    pub(crate) fn give_up(&self, request: String) {
        lock(&self.given_up).insert(request);
    }

    /// Whether the agent no longer waits for this answer.
    pub(crate) fn was_given_up(&self, request: &str) -> bool {
        lock(&self.given_up).remove(request)
    }
}

/// Everybody who may call.
#[derive(Default)]
pub(crate) struct Sessions(Mutex<Open>);

#[derive(Default)]
struct Open {
    desks: HashMap<SessionId, Place>,
    /// By the digest of the token, so that looking one up takes the same time for every guess.
    by_token: HashMap<String, SessionId>,
}

struct Place {
    /// `None` while no agent runs.
    token: Option<String>,
    desk: Arc<Desk>,
}

impl Sessions {
    /// Returns a token for a new agent. The one before it may not call any more.
    pub(crate) fn open(&self, spec: SessionSpec) -> String {
        lock(&self.0).open(spec)
    }

    /// Returns the token of the agent that runs already, since one that is told its servers again
    /// must not lose those it uses.
    pub(crate) fn reopen(&self, spec: SessionSpec) -> String {
        let mut open = lock(&self.0);
        match open.desks.get(&spec.session) {
            Some(Place {
                token: Some(token),
                desk,
            }) if desk.spec == spec => token.clone(),
            _ => open.open(spec),
        }
    }

    /// The agent with this token is gone. Does nothing if another one has followed it.
    pub(crate) fn revoke(&self, session: &SessionId, token: &str) {
        let mut open = lock(&self.0);
        if let Some(place) = open.desks.get_mut(session)
            && place.token.take_if(|current| current == token).is_some()
        {
            open.by_token.retain(|_, of| of != session);
        }
    }

    pub(crate) fn close(&self, session: &SessionId) {
        lock(&self.0).close(session);
    }

    pub(crate) fn with_token(&self, token: &str) -> Option<Arc<Desk>> {
        let open = lock(&self.0);
        let session = open.by_token.get(&sha256_hex(token.as_bytes()))?;
        open.desks.get(session).map(|place| Arc::clone(&place.desk))
    }

    pub(crate) fn of(&self, session: &SessionId) -> Option<Arc<Desk>> {
        lock(&self.0)
            .desks
            .get(session)
            .map(|place| Arc::clone(&place.desk))
    }
}

impl Open {
    fn open(&mut self, spec: SessionSpec) -> String {
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let session = spec.session.clone();
        self.by_token.retain(|_, of| *of != session);
        self.by_token
            .insert(sha256_hex(token.as_bytes()), session.clone());
        // What is known about the session outlives its agent.
        let desk = match self.desks.remove(&session) {
            Some(place) if place.desk.spec == spec => place.desk,
            _ => Arc::new(Desk::new(spec)),
        };
        desk.is_reached.store(false, Ordering::Relaxed);
        let place = Place {
            token: Some(token.clone()),
            desk,
        };
        self.desks.insert(session, place);
        token
    }

    fn close(&mut self, session: &SessionId) {
        if self.desks.remove(session).is_some() {
            self.by_token.retain(|_, of| of != session);
        }
    }
}
