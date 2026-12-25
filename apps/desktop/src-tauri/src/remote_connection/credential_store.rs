//! Remembered SSH passwords and passphrases in the operating system's secure store.

use ora_backend::{CredentialStore, CredentialStoreError};
use ora_remote::Secret;

use crate::secure_storage::{self, StoreError};

/// Service name of every SSH entry; the entry's account is the connection id.
const KEYRING_SERVICE: &str = "space.ora.desktop.ssh";

/// One entry per saved connection.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct KeyringCredentialStore;

impl From<StoreError> for CredentialStoreError {
    fn from(error: StoreError) -> Self {
        Self(error.0)
    }
}

impl CredentialStore for KeyringCredentialStore {
    fn load(&self, connection_id: &str) -> Result<Option<Secret>, CredentialStoreError> {
        let entry = secure_storage::read(KEYRING_SERVICE, connection_id)?;
        Ok(entry.map(Secret::new))
    }

    fn save(&self, connection_id: &str, entry: &Secret) -> Result<(), CredentialStoreError> {
        Ok(secure_storage::write(
            KEYRING_SERVICE,
            connection_id,
            entry.expose(),
        )?)
    }

    fn delete(&self, connection_id: &str) -> Result<(), CredentialStoreError> {
        Ok(secure_storage::delete(KEYRING_SERVICE, connection_id)?)
    }
}
