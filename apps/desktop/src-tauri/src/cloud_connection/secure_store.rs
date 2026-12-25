//! The operating system's secure store as the only place a token is kept at rest.

use ora_contracts::CloudAccount;
use serde::{Deserialize, Serialize};

use super::secret::SessionToken;
use super::server::CloudServer;
use crate::secure_storage;
pub(crate) use crate::secure_storage::StoreError;

/// Service name of every Cloud token entry; the entry's account is the server origin, so a token
/// can only be read back for the server that issued it.
const KEYRING_SERVICE: &str = "space.ora.desktop.cloud";

/// What is kept for one server: the token and the account it belongs to, so the account can be
/// shown before the server answers again (or while it is unreachable).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StoredSession {
    pub(crate) token: SessionToken,
    pub(crate) account: CloudAccount,
}

/// Keeps at most one session per server origin. Calls may block (Secret Service talks over D-Bus
/// and may wait for an unlock prompt), so callers run them off the async workers.
pub(crate) trait SecureStore: Send + Sync + 'static {
    /// Reads the session stored for `server`, if any.
    fn load(&self, server: &CloudServer) -> Result<Option<StoredSession>, StoreError>;
    /// Replaces the session stored for `server`.
    fn save(&self, server: &CloudServer, session: &StoredSession) -> Result<(), StoreError>;
    /// Removes the session stored for `server`; removing nothing is not an error.
    fn delete(&self, server: &CloudServer) -> Result<(), StoreError>;
}

/// Windows Credential Manager or the Linux Secret Service.
///
/// An entry belongs to the operating-system user and one Cloud origin, nothing else: a debug build
/// with its own `ORA_DATA_DIR` and the packaged app share it, so signing in or out of the same
/// origin in one overwrites or deletes the other's entry. The single-instance plugin, keyed by the
/// app identifier, keeps the two from running at once.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct KeyringStore;

/// The serialized entry. Field names are part of what earlier versions wrote.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EntryValue {
    token: String,
    account_id: String,
    display_name: String,
}

impl SecureStore for KeyringStore {
    /// An unreadable entry is reported rather than treated as signed out, so a corrupted or
    /// foreign value is never silently overwritten by the next sign-in's assumptions.
    fn load(&self, server: &CloudServer) -> Result<Option<StoredSession>, StoreError> {
        let Some(raw) = secure_storage::read(KEYRING_SERVICE, server.origin())? else {
            return Ok(None);
        };
        let value: EntryValue = serde_json::from_str(&raw)
            .map_err(|_| StoreError("the stored Cloud credential is unreadable".to_owned()))?;
        Ok(Some(StoredSession {
            token: SessionToken::new(value.token),
            account: CloudAccount {
                id: value.account_id,
                display_name: value.display_name,
            },
        }))
    }

    /// Writes the whole entry at once.
    fn save(&self, server: &CloudServer, session: &StoredSession) -> Result<(), StoreError> {
        let value = serde_json::to_string(&EntryValue {
            token: session.token.expose().to_owned(),
            account_id: session.account.id.clone(),
            display_name: session.account.display_name.clone(),
        })
        .map_err(|error| StoreError(error.to_string()))?;
        secure_storage::write(KEYRING_SERVICE, server.origin(), &value)
    }

    /// Deletes the entry if present.
    fn delete(&self, server: &CloudServer) -> Result<(), StoreError> {
        secure_storage::delete(KEYRING_SERVICE, server.origin())
    }
}
