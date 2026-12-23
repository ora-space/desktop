//! Which session a request belongs to, and with it the server and the project.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex};

use ora_domain::{RemoteConnectionId, SessionId};
use ora_remote_operations::Owner;
use ora_remote_protocol::RemotePath;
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
/// must not get into histories, logs or messages.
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
        }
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
    desks: HashMap<SessionId, (String, Arc<Desk>)>,
    /// By the digest of the token, so that looking one up takes the same time for every guess.
    by_token: HashMap<String, SessionId>,
}

impl Sessions {
    /// Returns the session's token. It stays the same as long as Ora runs, because an agent that
    /// is told its servers again must not lose the ones it already uses.
    pub(crate) fn open(&self, spec: SessionSpec) -> String {
        let mut open = lock(&self.0);
        if let Some((token, desk)) = open.desks.get(&spec.session)
            && desk.spec == spec
        {
            return token.clone();
        }
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let session = spec.session.clone();
        open.close(&session);
        open.by_token
            .insert(sha256_hex(token.as_bytes()), session.clone());
        open.desks
            .insert(session, (token.clone(), Arc::new(Desk::new(spec))));
        token
    }

    pub(crate) fn close(&self, session: &SessionId) {
        lock(&self.0).close(session);
    }

    pub(crate) fn with_token(&self, token: &str) -> Option<Arc<Desk>> {
        let open = lock(&self.0);
        let session = open.by_token.get(&sha256_hex(token.as_bytes()))?;
        open.desks.get(session).map(|(_, desk)| Arc::clone(desk))
    }

    pub(crate) fn of(&self, session: &SessionId) -> Option<Arc<Desk>> {
        lock(&self.0)
            .desks
            .get(session)
            .map(|(_, desk)| Arc::clone(desk))
    }
}

impl Open {
    fn close(&mut self, session: &SessionId) {
        if self.desks.remove(session).is_some() {
            self.by_token.retain(|_, of| of != session);
        }
    }
}
