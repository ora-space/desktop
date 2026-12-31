//! What Ora keeps about one connection, split between the database and the secure store.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ora_application::Clock as _;
use ora_db::SqliteRemoteConnectionRepository;
use ora_domain::{
    RemoteAddress, RemoteConnection, RemoteConnectionId, RemoteCredential, RemoteHostKey,
    RemoteLogin,
};
use ora_logging::ora_warn;
use ora_remote::{
    ConnectionRecords, HostKey, HostTrust, Introduction, InvalidTarget, KeySource, LoginMethod,
    Profile, RecordError, Records, Secret, SshAddress, SshTarget,
};

use ora_remote_protocol::{ComputerId, ConnectionId, Epoch, Ready};

use uuid::Uuid;

use super::credential::{self, CredentialStore};
use crate::clock::SystemClock;

/// Makes every change of a connection's entry in the secure store one step with the state that
/// allows the entry, for all who change it: a login that remembers, and a removal of what is out
/// of use. Without it a removal could land between the two halves of a save and take the entry
/// away from under a state that says it is there.
#[derive(Clone, Default)]
pub(super) struct CredentialChanges(Arc<Mutex<HashMap<RemoteConnectionId, Arc<Mutex<()>>>>>);

impl CredentialChanges {
    fn of(&self, id: &RemoteConnectionId) -> Arc<Mutex<()>> {
        let mut changes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(changes.entry(id.clone()).or_default())
    }
}

/// The stored side of one connection.
#[derive(Clone)]
pub(super) struct StoredConnection {
    id: RemoteConnectionId,
    repository: SqliteRemoteConnectionRepository,
    store: Arc<dyn CredentialStore>,
    clock: SystemClock,
    /// Held while the entry and its state change together.
    credential_change: Arc<Mutex<()>>,
}

/// Hides which record failed behind what the person can be told.
fn failed(error: impl std::fmt::Display) -> RecordError {
    RecordError(error.to_string())
}

impl StoredConnection {
    pub(super) fn new(
        id: RemoteConnectionId,
        repository: SqliteRemoteConnectionRepository,
        store: Arc<dyn CredentialStore>,
        clock: SystemClock,
        changes: &CredentialChanges,
    ) -> Self {
        Self {
            credential_change: changes.of(&id),
            id,
            repository,
            store,
            clock,
        }
    }

    fn changing_credential(&self) -> MutexGuard<'_, ()> {
        self.credential_change
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the row as it is now.
    fn load(&self) -> Result<RemoteConnection, RecordError> {
        self.repository
            .find(&self.id)
            .map_err(failed)?
            .ok_or_else(|| RecordError("the connection was deleted".to_owned()))
    }

    /// The name of this installation towards servers, made up when the first server is told.
    fn computer(&self) -> Result<ComputerId, RecordError> {
        let id = self
            .repository
            .computer_id(&Uuid::new_v4().to_string())
            .map_err(failed)?;
        ComputerId::new(id).map_err(failed)
    }

    /// Changes whether the secure store's entry may be used.
    fn set_credential(&self, state: RemoteCredential) -> Result<(), RecordError> {
        self.repository
            .set_credential(&self.id, state, self.clock.now_timestamp_millis())
            .map_err(failed)
    }
}

/// Turns a stored connection into what a login needs.
///
/// A stored key that cannot be read counts as lost: without it nobody can tell whether the server
/// is still the same.
pub(super) fn profile(connection: &RemoteConnection) -> Result<Profile, InvalidTarget> {
    let method = match &connection.login {
        RemoteLogin::Password => LoginMethod::Password,
        RemoteLogin::AutomaticKey => LoginMethod::Key(KeySource::Automatic),
        RemoteLogin::KeyFile { path } => LoginMethod::Key(KeySource::File(PathBuf::from(path))),
    };
    let trust = match &connection.host_key {
        RemoteHostKey::Unconfirmed => HostTrust::Unconfirmed,
        RemoteHostKey::Confirmed(key) => {
            HostKey::parse(key).map_or(HostTrust::Lost, HostTrust::Confirmed)
        }
        RemoteHostKey::Lost => HostTrust::Lost,
    };
    Ok(Profile {
        target: SshTarget::new(
            connection.id.as_ref(),
            SshAddress::new(connection.address.host.as_str(), connection.address.port)?,
            connection.user.as_str(),
            method,
        )?,
        program: connection.ssh_program.as_ref().map(PathBuf::from),
        trust,
    })
}

impl Records for StoredConnection {
    /// An entry that belongs to something else is removed on the spot, and one the store cannot
    /// return is treated as absent: the person is asked instead.
    fn saved_credential(&self, profile: &Profile) -> Option<Secret> {
        let connection = self.repository.find(&self.id).ok()??;
        let HostTrust::Confirmed(key) = &profile.trust else {
            return None;
        };
        if connection.credential != RemoteCredential::Saved {
            return None;
        }
        let entry = match self.store.load(self.id.as_ref()) {
            Ok(entry) => entry?,
            Err(error) => {
                ora_warn!(connection_id = %self.id, error = %error, "stored SSH credential could not be read");
                return None;
            }
        };
        let secret = credential::open(profile, key, &entry);
        if secret.is_none()
            && let Err(error) = self.discard_credential()
        {
            ora_warn!(connection_id = %self.id, error = %error, "SSH credential that no longer applies was not removed");
        }
        secret
    }

    fn identified(&self, profile: &Profile, new_key: Option<&HostKey>) -> Result<(), RecordError> {
        let now = self.clock.now_timestamp_millis();
        if let Some(key) = new_key {
            self.repository
                .confirm_host_key(&self.id, &key.to_text(), now)
                .map_err(failed)?;
        }
        let address = RemoteAddress {
            host: profile.target.host().to_owned(),
            port: profile.target.port(),
        };
        self.repository
            .set_address(&self.id, &address, now)
            .map_err(failed)
    }

    /// The state allows the entry only after it was written, and lists it as left over before
    /// that. So whatever fails or crashes in between, an entry nobody may use is removed now or at
    /// the next start.
    fn remember_credential(
        &self,
        profile: &Profile,
        key: &HostKey,
        secret: &Secret,
    ) -> Result<(), RecordError> {
        let Some(entry) = credential::seal(profile, key, secret) else {
            return Ok(());
        };
        let _change = self.changing_credential();
        self.set_credential(RemoteCredential::Disabled)?;
        let remembered = self
            .store
            .save(self.id.as_ref(), &entry)
            .map_err(failed)
            .and_then(|()| self.set_credential(RemoteCredential::Saved));
        if remembered.is_err()
            && let Err(error) = self.discard_changing_credential()
        {
            ora_warn!(connection_id = %self.id, error = %error, "SSH credential that could not be remembered was not removed");
        }
        remembered
    }

    /// The state changes first: whatever happens to the entry afterwards, including a crash, it is
    /// not used again, not even after a restart.
    fn discard_credential(&self) -> Result<(), RecordError> {
        let _change = self.changing_credential();
        self.discard_changing_credential()
    }
}

impl StoredConnection {
    /// Does what [`Records::discard_credential`] does, for a caller that is already changing the
    /// credential.
    fn discard_changing_credential(&self) -> Result<(), RecordError> {
        let disabled = self.set_credential(RemoteCredential::Disabled);
        self.store.delete(self.id.as_ref()).map_err(failed)?;
        // The entry is gone, so a state that could not be written no longer matters for safety.
        disabled?;
        self.set_credential(RemoteCredential::None)
    }

    /// Removes an entry that is out of use, for example one listed as left over at the start. A
    /// login may have saved an entry anew since it was listed; that one is in use and stays.
    pub(super) fn remove_unused_credential(&self) -> Result<(), RecordError> {
        let _change = self.changing_credential();
        if !self
            .repository
            .is_credential_unused(&self.id)
            .map_err(failed)?
        {
            return Ok(());
        }
        self.store.delete(self.id.as_ref()).map_err(failed)?;
        if let Err(error) = self.repository.credential_removed(&self.id) {
            ora_warn!(connection_id = %self.id, error = %error, "removal of an SSH credential was not recorded");
        }
        Ok(())
    }
}

impl ConnectionRecords for StoredConnection {
    fn profile(&self) -> Result<Profile, RecordError> {
        profile(&self.load()?).map_err(failed)
    }

    fn introduction(&self) -> Result<Introduction, RecordError> {
        Ok(Introduction {
            computer: self.computer()?,
            connection: ConnectionId::new(self.id.as_ref()).map_err(failed)?,
            known_epoch: Epoch::new(self.load()?.known_epoch),
        })
    }

    fn opened(&self, ready: &Ready) -> Result<(), RecordError> {
        self.repository
            .raise_known_epoch(
                &self.id,
                ready.epoch.value(),
                self.clock.now_timestamp_millis(),
            )
            .map_err(failed)
    }
}

#[cfg(test)]
#[path = "records_tests.rs"]
mod tests;
