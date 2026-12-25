//! Remembered passwords and passphrases: where they are kept and what each one belongs to.

use ora_remote::{HostKey, KeySource, LoginMethod, Profile, Secret};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The secure store could not be used. The message is for display and logs and never holds a
/// secret.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("{0}")]
pub struct CredentialStoreError(pub String);

/// The operating system's secure store, provided by the host. It holds at most one entry per
/// connection. Calls may block; an entry is never written anywhere else when the store fails.
pub trait CredentialStore: Send + Sync + 'static {
    /// Reads the entry of a connection, if any.
    fn load(&self, connection_id: &str) -> Result<Option<Secret>, CredentialStoreError>;
    /// Replaces the entry of a connection.
    fn save(&self, connection_id: &str, entry: &Secret) -> Result<(), CredentialStoreError>;
    /// Removes the entry of a connection; removing nothing is not an error.
    fn delete(&self, connection_id: &str) -> Result<(), CredentialStoreError>;
}

/// A stored entry: the secret and exactly what it was remembered for. The connection id is the
/// entry's name in the store.
#[derive(Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Entry {
    Password {
        user: String,
        host_key_fingerprint: String,
        secret: String,
    },
    Passphrase {
        key_path: String,
        secret: String,
    },
}

/// Packs a secret that has just worked for `profile` on the server with `key`. `None` means this
/// login has no secret that may be remembered.
pub(super) fn seal(profile: &Profile, key: &HostKey, secret: &Secret) -> Option<Secret> {
    let secret = secret.expose().to_owned();
    let entry = match profile.target.method() {
        LoginMethod::Password => Entry::Password {
            user: profile.target.user().to_owned(),
            host_key_fingerprint: key.fingerprint(),
            secret,
        },
        LoginMethod::Key(KeySource::File(path)) => Entry::Passphrase {
            key_path: path.to_str()?.to_owned(),
            secret,
        },
        LoginMethod::Key(KeySource::Automatic) => return None,
    };
    serde_json::to_string(&entry).ok().map(Secret::new)
}

/// Unpacks an entry if it was remembered for exactly this account and server, or this key file.
pub(super) fn open(profile: &Profile, key: &HostKey, entry: &Secret) -> Option<Secret> {
    let entry = serde_json::from_str(entry.expose()).ok()?;
    match (profile.target.method(), entry) {
        (
            LoginMethod::Password,
            Entry::Password {
                user,
                host_key_fingerprint,
                secret,
            },
        ) if user == profile.target.user() && host_key_fingerprint == key.fingerprint() => {
            Some(Secret::new(secret))
        }
        (LoginMethod::Key(KeySource::File(path)), Entry::Passphrase { key_path, secret })
            if path.to_str() == Some(key_path.as_str()) =>
        {
            Some(Secret::new(secret))
        }
        _ => None,
    }
}
