//! One login together with what has to be written down because of it.

use std::path::PathBuf;
use std::sync::Arc;

use thiserror::Error;

use crate::failure::LoginFailure;
use crate::host_key::{HostKey, HostTrust};
use crate::login::{Answers, LoginRequest, SavedCredential, SshClient, SshSession};
use crate::secret::Secret;
use crate::target::SshTarget;

/// Everything a login needs to know about a saved connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub target: SshTarget,
    /// The `ssh` to run; `None` uses the system's.
    pub program: Option<PathBuf>,
    pub trust: HostTrust,
}

/// A record that could not be read or written.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("{0}")]
pub struct RecordError(pub String);

/// The stored side of one connection. Calls may block, for example on a keyring that waits to be
/// unlocked, so they run off the async workers.
pub trait Records: Send + Sync + 'static {
    /// The remembered secret, only if it belongs to exactly this account on this server or to
    /// this key file and may still be used.
    fn saved_credential(&self, profile: &Profile) -> Option<Secret>;
    /// The server proved to be the connection's machine at `profile`'s address. `new_key` is
    /// present when the person has just confirmed it for the first time.
    fn identified(&self, profile: &Profile, new_key: Option<&HostKey>) -> Result<(), RecordError>;
    /// Keeps a secret that has just worked. `key` is the server it worked on.
    fn remember_credential(
        &self,
        profile: &Profile,
        key: &HostKey,
        secret: &Secret,
    ) -> Result<(), RecordError>;
    /// Makes sure the remembered secret is never used again, then removes it. An error means only
    /// the removal failed.
    fn discard_credential(&self) -> Result<(), RecordError>;
}

/// Something about the remembered secret the person should know although it stopped nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialNotice {
    /// The login succeeded but the secret could not be kept.
    NotRemembered(RecordError),
    /// The secret was refused and will not be used again, but it is still in the secure store.
    NotRemoved(RecordError),
}

/// A finished login attempt whose consequences are already stored.
#[derive(Debug)]
pub struct SignIn {
    /// The address of the profile leads to the connection's machine and is now stored.
    pub identified: bool,
    pub notice: Option<CredentialNotice>,
    pub outcome: Result<SshSession, LoginFailure>,
}

/// Logs in once. The remembered secret is read only for a server whose key was confirmed before,
/// and what the attempt established is stored before the session is handed out.
pub async fn sign_in<R: Records, A: Answers>(
    client: &SshClient,
    records: &Arc<R>,
    profile: &Profile,
    remote_command: &str,
    answers: &A,
) -> SignIn {
    let saved = if matches!(profile.trust, HostTrust::Confirmed(_)) {
        let profile = profile.clone();
        blocking(records, move |records| records.saved_credential(&profile))
            .await
            .unwrap_or_default()
    } else {
        None
    };
    let report = client
        .login(
            LoginRequest {
                target: &profile.target,
                program: profile.program.as_deref(),
                trust: &profile.trust,
                saved,
                remote_command,
            },
            answers,
        )
        .await;

    let mut outcome = report.outcome;
    let mut identified = report.identified;
    let key = match (&report.confirmed, &profile.trust) {
        (Some(key), _) | (None, HostTrust::Confirmed(key)) => Some(key.clone()),
        (None, HostTrust::Unconfirmed | HostTrust::Lost) => None,
    };
    if identified {
        let profile = profile.clone();
        let new_key = report.confirmed;
        let stored = blocking(records, move |records| {
            records.identified(&profile, new_key.as_ref())
        })
        .await;
        if let Err(error) = stored.and_then(|stored| stored) {
            // Going on would leave a session whose server nobody can recognize next time.
            identified = false;
            outcome = Err(LoginFailure::Internal {
                detail: error.to_string(),
            });
        }
    }
    let notice = if report.saved == SavedCredential::Rejected {
        blocking(records, R::discard_credential)
            .await
            .and_then(|removed| removed)
            .err()
            .map(CredentialNotice::NotRemoved)
    } else if let (Ok(_), Some(secret), Some(key)) = (&outcome, report.to_remember, key) {
        let profile = profile.clone();
        blocking(records, move |records| {
            records.remember_credential(&profile, &key, &secret)
        })
        .await
        .and_then(|kept| kept)
        .err()
        .map(CredentialNotice::NotRemembered)
    } else {
        None
    };
    SignIn {
        identified,
        notice,
        outcome,
    }
}

/// Runs one record operation where it may block.
pub(crate) async fn blocking<R: Records, T: Send + 'static>(
    records: &Arc<R>,
    operation: impl FnOnce(&R) -> T + Send + 'static,
) -> Result<T, RecordError> {
    let records = Arc::clone(records);
    tokio::task::spawn_blocking(move || operation(&records))
        .await
        .map_err(|error| RecordError(error.to_string()))
}
