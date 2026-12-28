//! Saved logins to servers: the one list the whole application shares, what each connection is
//! doing, and the rules for changing and deleting them.

mod credential;
mod draft;
#[cfg(test)]
pub(crate) mod fake_store;
mod input;
mod leftovers;
mod patience;
mod person;
mod records;
#[cfg(test)]
mod tests;
mod view;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ora_application::Clock as _;
use ora_contracts::{
    AnswerRemotePromptRequest, AppEvent, ChangeRemoteAddressRequest, ChangeRemoteAddressResponse,
    DeleteRemoteConnectionRequest, DeleteRemoteConnectionResponse, EmptyErrorParams,
    ListRemoteConnectionsResponse, PublicError, RemoteConnectionDependent, RemotePromptAnswer,
    SetRemoteLoginRequest, TestRemoteConnectionResponse,
};
use ora_db::{DeleteRemoteConnection, RepositoryPool, SqliteRemoteConnectionRepository};
use ora_domain::{RemoteConnection, RemoteConnectionId, RemoteCredential};
use ora_logging::ora_warn;
use ora_remote::{
    Answer, ConnectFailure, Connection, ConnectionStatus, HelperLink, HelperPackages, LoginFailure,
    LoginStep, Records as _, Secret, SshAddress, SshClient, Timing, UnreachableReason,
};
use ora_remote_operations::RemoteOperations;
use ora_remote_protocol::Ping;
use tokio::sync::{Mutex as AsyncMutex, watch};

pub use credential::{CredentialStore, CredentialStoreError};
use input::{checked_name, checked_program, invalid, stored_login};
use person::Person;
use records::{StoredConnection, profile};

use crate::app_event::AppEventPublisher;
use crate::clock::SystemClock;
use crate::repository_work::spawn_repository_work;
use crate::{BackendError, ErrorClassification};

/// How long a connection that is up may take to answer a test.
const CHECK_LIMIT: Duration = Duration::from_secs(10);
/// How long a test waits for a login before it reports that the server does not answer. Every
/// part of a login has a shorter limit of its own, so this one ends only a test that none of them
/// ended.
const TEST_LIMIT: Duration = Duration::from_secs(60);

/// What the host provides for SSH connections.
pub struct RemoteConnectionSetup {
    pub credential_store: Arc<dyn CredentialStore>,
    pub client: SshClient,
    pub packages: HelperPackages,
    pub timing: Timing,
}

/// The saved SSH connections. Nothing is contacted until somebody opens one.
#[derive(Clone)]
pub struct RemoteConnections(Arc<Inner>);

struct Inner {
    repository: SqliteRemoteConnectionRepository,
    store: Arc<dyn CredentialStore>,
    client: SshClient,
    packages: Arc<HelperPackages>,
    timing: Timing,
    clock: SystemClock,
    events: AppEventPublisher,
    active: Mutex<HashMap<RemoteConnectionId, Active>>,
    /// Made by this run and not decided on yet.
    drafts: Mutex<HashSet<RemoteConnectionId>>,
    operations: RemoteOperations,
}

/// A connection somebody has used since Ora started.
#[derive(Clone)]
struct Active {
    connection: Connection<Person>,
    person: Person,
    /// Held while the stored login changes, and while a draft is saved or discarded, so two changes
    /// never mix.
    editing: Arc<AsyncMutex<()>>,
}

/// Tells every view to query the connection again.
fn changed(id: &RemoteConnectionId) -> AppEvent {
    AppEvent::RemoteConnectionChanged {
        connection_id: id.as_ref().to_owned(),
    }
}

/// What a test reports when it stopped waiting for the login.
fn took_too_long() -> ConnectFailure {
    LoginFailure::Unreachable {
        reason: UnreachableReason::TimedOut,
        detail: format!(
            "the test stopped waiting for the login after {} seconds",
            TEST_LIMIT.as_secs()
        ),
    }
    .into()
}

fn storage_failed(error: ora_db::DatabaseError) -> BackendError {
    BackendError::internal("SSH connection storage failed", error)
}

fn not_found() -> BackendError {
    BackendError::new(
        ErrorClassification::NotFound,
        PublicError::InvalidRequest(EmptyErrorParams {}),
        "the SSH connection does not exist",
    )
}

impl RemoteConnections {
    /// Reads and writes nothing, so trouble with the saved connections shows where they are used
    /// and never keeps Ora from starting.
    pub(crate) fn open(
        pool: RepositoryPool,
        events: AppEventPublisher,
        setup: RemoteConnectionSetup,
    ) -> Self {
        Self(Arc::new(Inner {
            operations: RemoteOperations::new(pool.clone()),
            repository: SqliteRemoteConnectionRepository::new(pool),
            store: setup.credential_store,
            client: setup.client,
            packages: Arc::new(setup.packages),
            timing: setup.timing,
            clock: SystemClock,
            events,
            active: Mutex::default(),
            drafts: Mutex::default(),
        }))
    }

    /// Writes and commands on the servers, and what became of them.
    pub fn operations(&self) -> &RemoteOperations {
        &self.0.operations
    }

    /// Removes what an earlier run could not: servers that were only being added, and secrets that
    /// were taken out of use.
    pub async fn remove_leftovers(&self) -> Result<(), BackendError> {
        self.remove_leftover_drafts().await?;
        let inner = Arc::clone(&self.0);
        spawn_repository_work(move || {
            let leftovers = inner.repository.leftover_credentials();
            for id in leftovers.map_err(storage_failed)? {
                inner.remove_unused_credential(&id);
            }
            Ok(())
        })
        .await
    }

    /// Lists every connection with its current state, and apart from them those being added.
    pub async fn list(&self) -> Result<ListRemoteConnectionsResponse, BackendError> {
        let stored = self
            .read(|repository| repository.list().map_err(storage_failed))
            .await?;
        let (drafts, connections): (Vec<_>, Vec<_>) = stored
            .into_iter()
            .partition(|connection| connection.is_draft);
        let view = |stored: Vec<_>| stored.into_iter().map(|one| self.view(one)).collect();
        Ok(ListRemoteConnectionsResponse {
            connections: view(connections),
            drafts: view(drafts),
        })
    }

    /// Shows one connection.
    pub async fn get(&self, id: &str) -> Result<ora_contracts::RemoteConnection, BackendError> {
        Ok(self.view(self.find(&RemoteConnectionId::new(id)).await?))
    }

    /// Changes the shown name. The connection does not notice.
    pub async fn rename(&self, id: &str, name: &str) -> Result<(), BackendError> {
        let (id, name) = (RemoteConnectionId::new(id), checked_name(name)?);
        self.find(&id).await?;
        let (target, now) = (id.clone(), self.0.clock.now_timestamp_millis());
        self.read(move |repository| {
            repository
                .rename(&target, &name, now)
                .map_err(storage_failed)
        })
        .await?;
        self.0.events.try_publish(changed(&id));
        Ok(())
    }

    /// Changes how the connection logs in and connects anew. Answers once the change is stored;
    /// the state tells how the login goes. `false` means that the secure store did not remove the
    /// credential of the previous login; it is not used any more either way.
    pub async fn set_login(&self, request: SetRemoteLoginRequest) -> Result<bool, BackendError> {
        let id = RemoteConnectionId::new(request.id);
        let mut connection = self.find(&id).await?;
        let old_login = std::mem::replace(&mut connection.login, stored_login(request.login));
        connection.ssh_program = checked_program(request.ssh_program);
        profile(&connection).map_err(|error| invalid(error.to_string()))?;

        let active = self.active(&id);
        // An attempt with the old login must neither finish nor store anything afterwards.
        active.connection.disconnect().await;
        let _editing = active.editing.lock().await;
        active.connection.disconnect().await;
        let inner = Arc::clone(&self.0);
        let credential_removed = spawn_repository_work(move || {
            let credential_removed = connection.login == old_login
                || connection.credential == RemoteCredential::None
                || inner.discard_credential(&connection.id);
            inner
                .repository
                .set_login(
                    &connection.id,
                    &connection.login,
                    connection.ssh_program.as_deref(),
                    inner.clock.now_timestamp_millis(),
                )
                .map_err(storage_failed)?;
            Ok(credential_removed)
        })
        .await?;
        self.start(&active);
        Ok(credential_removed)
    }

    /// Moves the connection to another address, which is stored only if the same machine answers
    /// there. Asks the person where needed.
    pub async fn change_address(
        &self,
        request: ChangeRemoteAddressRequest,
    ) -> Result<ChangeRemoteAddressResponse, BackendError> {
        let id = RemoteConnectionId::new(request.id);
        // A draft is replaced instead. A question about its address would keep it from being
        // discarded.
        self.expect_saved(&id).await?;
        let address = SshAddress::new(request.host.trim(), request.port)
            .map_err(|error| invalid(error.to_string()))?;
        let active = self.active(&id);
        let _editing = active.editing.lock().await;
        let result = active
            .connection
            .change_address(address, active.person.clone())
            .await;
        // The address is part of what the views show, whatever the state did.
        self.0.events.try_publish(changed(&id));
        Ok(match result {
            Ok(outcome) => ChangeRemoteAddressResponse::Changed {
                failure: outcome.err().as_ref().map(view::failure),
            },
            Err(kept) => ChangeRemoteAddressResponse::Kept {
                failure: view::failure(&kept.0),
            },
        })
    }

    /// Connects because the person asked for it. The state and the open question tell the rest.
    pub async fn connect(&self, id: &str) -> Result<(), BackendError> {
        let id = RemoteConnectionId::new(id);
        self.find(&id).await?;
        self.start(&self.active(&id));
        Ok(())
    }

    /// Connects because a project or session is being opened; never asks anything. A connection
    /// that is in `failed` or `loginRequired` stays there: only what the person does with the
    /// connection itself repeats a login that failed.
    pub async fn open_for_use(&self, id: &RemoteConnectionId) -> Result<(), BackendError> {
        self.find(id).await?;
        self.active(id).connection.open();
        Ok(())
    }

    /// The stream to the server, only while the connection is up. A connection that is being
    /// restored tries again at once, but nobody waits for it here.
    pub fn link(&self, id: &RemoteConnectionId) -> Option<HelperLink> {
        let active = self.lock_active().get(id).cloned()?;
        active.connection.link()
    }

    /// What the connection is doing, now and from now on, without starting anything. The channel
    /// closes when the connection is deleted.
    pub async fn status(
        &self,
        id: &RemoteConnectionId,
    ) -> Result<watch::Receiver<ConnectionStatus>, BackendError> {
        self.find(id).await?;
        Ok(self.active(id).connection.subscribe())
    }

    /// Goes through a real connection and reports every step. One that is up is only asked for a
    /// sign of life.
    pub async fn test(&self, id: &str) -> Result<TestRemoteConnectionResponse, BackendError> {
        let id = RemoteConnectionId::new(id);
        self.find(&id).await?;
        let active = self.active(&id);
        // The attempt goes on if the test stops waiting: it may belong to a connection that is
        // being restored, and ending it would end that too.
        let attempt = active.connection.connect(active.person.clone());
        let mut result = patience::wait(TEST_LIMIT, active.connection.subscribe(), attempt)
            .await
            .unwrap_or_else(|| Err(took_too_long()));
        if let Ok(link) = &result {
            let answered = tokio::time::timeout(CHECK_LIMIT, link.call(&Ping {})).await;
            if !matches!(answered, Ok(Ok(_))) {
                result = Err(ConnectFailure::Login(LoginFailure::Interrupted {
                    at: LoginStep::Reach,
                    detail: String::new(),
                }));
            }
        }
        Ok(view::test(result))
    }

    /// Ends the connection or the attempt until somebody connects again.
    pub async fn disconnect(&self, id: &str) -> Result<(), BackendError> {
        let id = RemoteConnectionId::new(id);
        self.find(&id).await?;
        self.active(&id).connection.disconnect().await;
        Ok(())
    }

    /// Passes the person's answer to the login that waits for it.
    pub fn answer(&self, request: AnswerRemotePromptRequest) {
        let id = RemoteConnectionId::new(request.connection_id);
        let active = self.lock_active().get(&id).cloned();
        if let Some(active) = active {
            let answer = match request.answer {
                RemotePromptAnswer::Confirm => Answer::Confirm,
                RemotePromptAnswer::Text { value, remember } => Answer::Text {
                    secret: Secret::new(value),
                    remember,
                },
                RemotePromptAnswer::Cancel => Answer::Cancel,
            };
            active.person.answer(&request.prompt_id, answer);
        }
    }

    /// Forgets the remembered password or passphrase. `false` means that the secure store did not
    /// remove it; it is not used any more either way.
    pub async fn forget_credential(&self, id: &str) -> Result<bool, BackendError> {
        let id = RemoteConnectionId::new(id);
        self.find(&id).await?;
        let (inner, target) = (Arc::clone(&self.0), id.clone());
        let removed = spawn_repository_work(move || Ok(inner.discard_credential(&target))).await?;
        self.0.events.try_publish(changed(&id));
        Ok(removed)
    }

    /// The projects and sessions that use the connection.
    pub async fn dependents(
        &self,
        id: &str,
    ) -> Result<Vec<RemoteConnectionDependent>, BackendError> {
        let id = RemoteConnectionId::new(id);
        let dependents = self
            .read(move |repository| repository.dependents(&id).map_err(storage_failed))
            .await?;
        Ok(dependents.into_iter().map(view::dependent).collect())
    }

    /// Deletes the connection and its credential. One that a project or session still uses is
    /// deleted only if the request says so; they stay and can do nothing on the server any more.
    /// What still runs on the server is ended first. If the server was to be cleaned and could not
    /// be, nothing is deleted, since nobody could do it later.
    pub async fn delete(
        &self,
        request: DeleteRemoteConnectionRequest,
    ) -> Result<DeleteRemoteConnectionResponse, BackendError> {
        let DeleteRemoteConnectionRequest {
            id,
            clean_server,
            even_if_in_use,
        } = request;
        // Before anything is ended on the server. The transaction that deletes checks again.
        if !even_if_in_use {
            let dependents = self.dependents(&id).await?;
            if !dependents.is_empty() {
                return Ok(DeleteRemoteConnectionResponse::InUse { dependents });
            }
        }
        let id = RemoteConnectionId::new(id);
        self.find(&id).await?;
        let mut may_run = Vec::new();
        if clean_server {
            if let Err(error) = self.0.operations.remove_from_server(&id).await {
                return Ok(DeleteRemoteConnectionResponse::NotCleaned {
                    problem: leftovers::problem(error)?,
                });
            }
        } else {
            may_run = leftovers::end(&self.0.operations, &id).await?;
        }
        self.remove(id, may_run, even_if_in_use).await
    }

    /// Removes the connection and its credential from this computer.
    async fn remove(
        &self,
        id: RemoteConnectionId,
        may_run: Vec<String>,
        even_if_in_use: bool,
    ) -> Result<DeleteRemoteConnectionResponse, BackendError> {
        let active = self.active(&id);
        // Ends a change that waits for the person.
        active.connection.disconnect().await;
        let _editing = active.editing.lock().await;
        self.remove_locked(&active, id, may_run, even_if_in_use)
            .await
    }

    /// Does the same for a caller that holds `editing`.
    async fn remove_locked(
        &self,
        active: &Active,
        id: RemoteConnectionId,
        may_run: Vec<String>,
        even_if_in_use: bool,
    ) -> Result<DeleteRemoteConnectionResponse, BackendError> {
        // Whatever needs the server has to happen before this point: from here on nobody can log
        // in with the remembered credential any more.
        active.connection.disconnect().await;
        let (inner, target) = (Arc::clone(&self.0), id.clone());
        let deleted = spawn_repository_work(move || {
            // Checked again in the transaction that deletes.
            match inner
                .repository
                .delete(&target, inner.clock.now_timestamp_millis(), even_if_in_use)
                .map_err(storage_failed)?
            {
                // Without a credential the secure store is left alone. A system that has none would
                // otherwise report a password that was never there.
                DeleteRemoteConnection::Deleted { had_credential } => {
                    Ok(DeleteRemoteConnectionResponse::Deleted {
                        credential_removed: !had_credential
                            || inner.remove_unused_credential(&target),
                        may_run,
                    })
                }
                DeleteRemoteConnection::NotFound => Err(not_found()),
                DeleteRemoteConnection::InUse(dependents) => {
                    Ok(DeleteRemoteConnectionResponse::InUse {
                        dependents: dependents.into_iter().map(view::dependent).collect(),
                    })
                }
            }
        })
        .await?;
        if matches!(deleted, DeleteRemoteConnectionResponse::Deleted { .. }) {
            self.lock_active().remove(&id);
            if let Err(error) = self.0.operations.forget_connection(&id).await {
                ora_warn!(connection_id = %id, error = %error, "remote operations of a deleted SSH connection were not removed");
            }
            self.0.events.try_publish(changed(&id));
        }
        Ok(deleted)
    }

    /// Ends every connection in an orderly way before Ora exits. Remote commands keep running.
    pub async fn shut_down(&self) {
        let mut closing = tokio::task::JoinSet::new();
        // Nobody can add them any more, and only now their server can still be reached.
        let drafts = self.lock_drafts().clone();
        for id in &drafts {
            let (connections, id) = (self.clone(), id.clone());
            closing.spawn(async move {
                if let Err(error) = connections.discard(&id).await {
                    ora_warn!(connection_id = %id, error = %error, "a server that was not added was not removed");
                }
                // Still there if it was saved in the meantime.
                let saved = connections.lock_active().remove(&id);
                if let Some(active) = saved {
                    active.connection.disconnect().await;
                }
            });
        }
        let active: Vec<_> = self
            .lock_active()
            .extract_if(|id, _| !drafts.contains(id))
            .map(|(_, active)| active)
            .collect();
        for active in active {
            closing.spawn(async move { active.connection.disconnect().await });
        }
        closing.join_all().await;
    }

    /// Connects in the background; questions wait for the person.
    fn start(&self, active: &Active) {
        let active = active.clone();
        tokio::spawn(async move {
            let _ = active.connection.connect(active.person.clone()).await;
        });
    }

    fn view(&self, stored: RemoteConnection) -> ora_contracts::RemoteConnection {
        let active = self.lock_active().get(&stored.id).cloned();
        let (status, question) = active.map_or_else(
            || (ConnectionStatus::default(), None),
            |active| (active.connection.status(), active.person.open_question()),
        );
        view::connection(stored, status, question)
    }

    async fn find(&self, id: &RemoteConnectionId) -> Result<RemoteConnection, BackendError> {
        let id = id.clone();
        self.read(move |repository| repository.find(&id).map_err(storage_failed))
            .await?
            .ok_or_else(not_found)
    }

    /// Looks the connection up and refuses one that is only being added: nothing may depend on it.
    pub(crate) async fn expect_saved(&self, id: &RemoteConnectionId) -> Result<(), BackendError> {
        if self.find(id).await?.is_draft {
            return Err(invalid("the SSH connection is not saved yet"));
        }
        Ok(())
    }

    async fn read<T: Send + 'static>(
        &self,
        work: impl FnOnce(&SqliteRemoteConnectionRepository) -> Result<T, BackendError> + Send + 'static,
    ) -> Result<T, BackendError> {
        let repository = self.0.repository.clone();
        spawn_repository_work(move || work(&repository)).await
    }

    fn lock_active(&self) -> MutexGuard<'_, HashMap<RemoteConnectionId, Active>> {
        self.0.active.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The running side of a connection, created on first use without contacting anything.
    fn active(&self, id: &RemoteConnectionId) -> Active {
        self.lock_active()
            .entry(id.clone())
            .or_insert_with(|| {
                let inner = &self.0;
                let connection = Connection::new(
                    inner.client.clone(),
                    Arc::clone(&inner.packages),
                    inner.timing,
                    Arc::new(inner.records(id)),
                );
                inner.operations.attach(id, connection.subscribe());
                let (mut status, events) = (connection.subscribe(), inner.events.clone());
                let event = changed(id);
                // Ends with the connection.
                tokio::spawn(async move {
                    while status.changed().await.is_ok() {
                        events.try_publish(event.clone());
                    }
                });
                Active {
                    connection,
                    person: Person::new(id.clone(), Arc::clone(&inner.store), inner.events.clone()),
                    editing: Arc::default(),
                }
            })
            .clone()
    }
}

impl Inner {
    fn records(&self, id: &RemoteConnectionId) -> StoredConnection {
        StoredConnection::new(
            id.clone(),
            self.repository.clone(),
            Arc::clone(&self.store),
            self.clock,
        )
    }

    /// Takes a credential out of use and tells whether the secure store removed it. If not, the
    /// next start tries again.
    fn discard_credential(&self, id: &RemoteConnectionId) -> bool {
        self.records(id)
            .discard_credential()
            .inspect_err(|error| {
                ora_warn!(connection_id = %id, error = %error, "SSH credential was not removed");
            })
            .is_ok()
    }

    /// Removes an entry that is out of use. It stays listed when the store refuses, and the next
    /// start tries again.
    fn remove_unused_credential(&self, id: &RemoteConnectionId) -> bool {
        match self.store.delete(id.as_ref()) {
            Ok(()) => {
                if let Err(error) = self.repository.credential_removed(id) {
                    ora_warn!(connection_id = %id, error = %error, "removal of an SSH credential was not recorded");
                }
                true
            }
            Err(error) => {
                ora_warn!(connection_id = %id, error = %error, "unused SSH credential was not removed");
                false
            }
        }
    }
}
