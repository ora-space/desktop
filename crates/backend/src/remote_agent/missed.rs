//! Calls that were not carried out because their server could not be used, for as long as the agent
//! does not know that it can make them again.

use ora_db::{RepositoryPool, SqliteRemoteMissedCallRepository};
use ora_domain::{RemoteConnectionId, RemoteMissedCall, SessionId};
use ora_logging::ora_warn;
use ora_remote_tools::{MissedCall, Tool};
use tokio::sync::Mutex;

use crate::BackendError;
use crate::repository_work::spawn_repository_work;

/// The calls of one session, the oldest first.
#[derive(Default)]
pub(super) struct Missed {
    entries: Vec<Entry>,
    /// The calls from before Ora was started are among them.
    is_recalled: bool,
    is_stored: bool,
}

struct Entry {
    call: RemoteMissedCall,
    /// The agent goes on by itself if the count of the person's turns is still this one when the
    /// server can be used again. `None` if somebody has to let it.
    turns: Option<u64>,
}

impl Missed {
    pub(super) fn is_recalled(&self) -> bool {
        self.is_recalled
    }

    /// Adds what was stored before Ora was started. The user may not be there any more, so those
    /// calls wait for them.
    pub(super) fn recall(&mut self, stored: Vec<RemoteMissedCall>) {
        if self.is_recalled {
            return;
        }
        self.is_recalled = true;
        self.is_stored = self.entries.is_empty();
        let mut entries: Vec<_> = stored
            .into_iter()
            .filter(|call| self.entries.iter().all(|entry| entry.call.key != call.key))
            .map(|call| Entry { call, turns: None })
            .collect();
        entries.append(&mut self.entries);
        self.entries = entries;
    }

    /// The latest attempt is the one that counts, since the agent was told what follows from it.
    pub(super) fn add(&mut self, call: RemoteMissedCall, turns: Option<u64>) {
        self.entries.retain(|entry| entry.call.key != call.key);
        self.entries.push(Entry { call, turns });
        self.is_stored = false;
    }

    pub(super) fn remove(&mut self, key: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.call.key != key);
        let is_changed = self.entries.len() != before;
        self.is_stored &= !is_changed;
        is_changed
    }

    pub(super) fn calls(&self) -> Vec<RemoteMissedCall> {
        self.entries
            .iter()
            .map(|entry| entry.call.clone())
            .collect()
    }

    /// The server they were meant for. A session never changes it.
    pub(super) fn connection(&self) -> Option<&RemoteConnectionId> {
        self.entries.first().map(|entry| &entry.call.connection_id)
    }

    /// Whether the user has to let the agent go on although the server can be used again.
    pub(super) fn waits(&self, connection: &RemoteConnectionId, turns: u64) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.call.connection_id == *connection && entry.turns != Some(turns))
    }

    /// What has to be stored, if anything has changed. Nothing is replaced unseen.
    pub(super) fn unstored(&mut self) -> Option<Vec<RemoteMissedCall>> {
        (self.is_recalled && !self.is_stored).then(|| {
            self.is_stored = true;
            self.calls()
        })
    }
}

/// The same on disk, for the next start of Ora.
pub(super) struct MissedCalls {
    repository: SqliteRemoteMissedCallRepository,
    /// Held while storing, so that an older state never replaces a newer one.
    order: Mutex<()>,
}

impl MissedCalls {
    pub(super) fn new(pool: RepositoryPool) -> Self {
        Self {
            repository: SqliteRemoteMissedCallRepository::new(pool),
            order: Mutex::default(),
        }
    }

    pub(super) async fn load(&self, session: &SessionId) -> Option<Vec<RemoteMissedCall>> {
        let (repository, of) = (self.repository.clone(), session.clone());
        let loaded = spawn_repository_work(move || {
            repository
                .of_session(&of)
                .map_err(|error| BackendError::internal("missed calls are unreadable", error))
        })
        .await;
        loaded
            .inspect_err(|error| {
                ora_warn!(session_id = %session, error = %error, "calls an agent has missed are not known");
            })
            .ok()
    }

    /// Stores what `present` returns once it is the turn of this change, see [`Missed::unstored`].
    pub(super) async fn store(
        &self,
        session: &SessionId,
        present: impl FnOnce() -> Option<Vec<RemoteMissedCall>>,
    ) {
        let _turn = self.order.lock().await;
        let Some(calls) = present() else {
            return;
        };
        let (repository, of) = (self.repository.clone(), session.clone());
        let stored = spawn_repository_work(move || {
            repository
                .replace(&of, &calls)
                .map_err(|error| BackendError::internal("missed calls are not storable", error))
        })
        .await;
        if let Err(error) = stored {
            ora_warn!(session_id = %session, error = %error, "calls an agent has missed were not recorded");
        }
    }
}

/// The call as its agent is reminded of it. A tool that is not offered any more has no name.
pub(super) fn missed_call(call: &RemoteMissedCall) -> Option<MissedCall> {
    let tool = Tool::ALL
        .into_iter()
        .find(|tool| tool.name() == call.tool)?;
    Some(MissedCall {
        tool,
        subject: call.subject.clone(),
    })
}
