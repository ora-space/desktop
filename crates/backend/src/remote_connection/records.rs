//! What Ora keeps about one connection, split between the database and the secure store.

use std::path::PathBuf;
use std::sync::Arc;

use ora_application::Clock as _;
use ora_db::SqliteRemoteConnectionRepository;
use ora_domain::{
    RemoteAddress, RemoteConnection, RemoteConnectionId, RemoteCredential, RemoteHostKey,
    RemoteLogin,
};
use ora_logging::ora_warn;
use ora_remote::{
    HostKey, HostTrust, InvalidTarget, KeySource, LoginMethod, Profile, RecordError, Records,
    Secret, SshTarget,
};

use super::credential::{self, CredentialStore};
use crate::clock::SystemClock;

/// The stored side of one connection.
#[derive(Clone)]
pub(super) struct ConnectionRecords {
    id: RemoteConnectionId,
    repository: SqliteRemoteConnectionRepository,
    store: Arc<dyn CredentialStore>,
    clock: SystemClock,
}

/// Hides which record failed behind what the person can be told.
fn failed(error: impl std::fmt::Display) -> RecordError {
    RecordError(error.to_string())
}

impl ConnectionRecords {
    pub(super) fn new(
        id: RemoteConnectionId,
        repository: SqliteRemoteConnectionRepository,
        store: Arc<dyn CredentialStore>,
        clock: SystemClock,
    ) -> Self {
        Self {
            id,
            repository,
            store,
            clock,
        }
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
            connection.address.host.as_str(),
            connection.address.port,
            connection.user.as_str(),
            method,
        )?,
        program: connection.ssh_program.as_ref().map(PathBuf::from),
        trust,
    })
}

impl Records for ConnectionRecords {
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

    /// The state changes last, so an entry that was only half written is never used.
    fn remember_credential(
        &self,
        profile: &Profile,
        key: &HostKey,
        secret: &Secret,
    ) -> Result<(), RecordError> {
        let Some(entry) = credential::seal(profile, key, secret) else {
            return Ok(());
        };
        self.store.save(self.id.as_ref(), &entry).map_err(failed)?;
        self.set_credential(RemoteCredential::Saved)
    }

    /// The state changes first: whatever happens to the entry afterwards, including a crash, it is
    /// not used again, not even after a restart.
    fn discard_credential(&self) -> Result<(), RecordError> {
        let disabled = self.set_credential(RemoteCredential::Disabled);
        self.store.delete(self.id.as_ref()).map_err(failed)?;
        // The entry is gone, so a state that could not be written no longer matters for safety.
        disabled?;
        self.set_credential(RemoteCredential::None)
    }
}

#[cfg(test)]
#[path = "records_tests.rs"]
mod tests;
