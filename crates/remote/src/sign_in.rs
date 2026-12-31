//! One login together with what has to be written down because of it.

use std::path::PathBuf;
use std::sync::Arc;

use ora_remote_protocol::{ComputerId, ConnectionId, Epoch, Ready};
use thiserror::Error;
use tokio::sync::Mutex as AsyncMutex;

use crate::failure::LoginFailure;
use crate::host_key::{HostKey, HostTrust};
use crate::login::{Answers, LoginRequest, SavedCredential, SshClient, SshSession};
use crate::secret::Secret;
use crate::target::{LoginMethod, SshTarget};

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

/// What the connection introduces itself with to the helper on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Introduction {
    /// This installation of Ora. Two computers keep separate records on the server.
    pub computer: ComputerId,
    pub connection: ConnectionId,
    /// The highest epoch this connection has had so far.
    pub known_epoch: Epoch,
}

/// The part of the records that a connection needs beyond a single login.
pub trait ConnectionRecords: Records {
    /// The connection as it is stored now.
    fn profile(&self) -> Result<Profile, RecordError>;
    fn introduction(&self) -> Result<Introduction, RecordError>;
    /// A helper took over. Its epoch has to be on record before anything is sent to it.
    fn opened(&self, ready: &Ready) -> Result<(), RecordError>;
}

/// Shares the records of one connection and lets others wait until nothing is being written.
///
/// An attempt can be given up at any moment, but what it has started to store is still finished.
/// Deleting the connection in between would otherwise leave a password behind.
#[derive(Debug)]
pub struct Keeper<R> {
    records: Arc<R>,
    busy: Arc<AsyncMutex<()>>,
}

impl<R> Clone for Keeper<R> {
    fn clone(&self) -> Self {
        Self {
            records: Arc::clone(&self.records),
            busy: Arc::clone(&self.busy),
        }
    }
}

impl<R: Send + Sync + 'static> Keeper<R> {
    pub fn new(records: Arc<R>) -> Self {
        Self {
            records,
            busy: Arc::default(),
        }
    }

    /// Runs one group of record operations where it may block. Once started it is finished, even
    /// if the caller stops waiting.
    pub(crate) async fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&R) -> T + Send + 'static,
    ) -> Result<T, RecordError> {
        let busy = Arc::clone(&self.busy).lock_owned().await;
        let records = Arc::clone(&self.records);
        tokio::task::spawn_blocking(move || {
            let _busy = busy;
            operation(&records)
        })
        .await
        .map_err(|error| RecordError(error.to_string()))
    }

    /// Waits until everything that was started is stored.
    pub(crate) async fn settled(&self) {
        drop(self.busy.lock().await);
    }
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
    /// The remembered password was sent, and the server neither accepted nor refused it. Never
    /// set for a passphrase, which does not leave this computer.
    pub is_unjudged: bool,
    pub notice: Option<CredentialNotice>,
    pub outcome: Result<SshSession, LoginFailure>,
}

/// Logs in once. The remembered secret is read only for a server whose key was confirmed before,
/// and what the attempt established is stored before the session is handed out.
pub async fn sign_in<R: Records, A: Answers>(
    client: &SshClient,
    keeper: &Keeper<R>,
    profile: &Profile,
    remote_command: &str,
    answers: &A,
) -> SignIn {
    let saved = if matches!(profile.trust, HostTrust::Confirmed(_)) {
        let profile = profile.clone();
        keeper
            .run(move |records| records.saved_credential(&profile))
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
    let is_unjudged = report.saved == SavedCredential::Undecided
        && *profile.target.method() == LoginMethod::Password;
    let findings = Findings {
        profile: profile.clone(),
        identified: report.identified,
        confirmed: report.confirmed,
        rejected: report.saved == SavedCredential::Rejected,
        to_remember: report.to_remember,
    };
    let stored = keeper
        .run(move |records| findings.store(records))
        .await
        .and_then(|stored| stored);
    match stored {
        Ok(notice) => SignIn {
            identified: report.identified,
            is_unjudged,
            notice,
            outcome: report.outcome,
        },
        // Going on would leave a session whose server nobody can recognize next time.
        Err(error) => SignIn {
            identified: false,
            is_unjudged,
            notice: None,
            outcome: Err(LoginFailure::Internal {
                detail: error.to_string(),
            }),
        },
    }
}

/// What an attempt established and still has to be written down.
struct Findings {
    profile: Profile,
    identified: bool,
    confirmed: Option<HostKey>,
    rejected: bool,
    to_remember: Option<Secret>,
}

impl Findings {
    /// Fails only when the server's identity or address could not be stored.
    fn store(self, records: &impl Records) -> Result<Option<CredentialNotice>, RecordError> {
        // The refused secret goes first: nothing that fails later may keep it in use.
        let refused = self
            .rejected
            .then(|| records.discard_credential().err())
            .flatten()
            .map(CredentialNotice::NotRemoved);
        if self.identified {
            records.identified(&self.profile, self.confirmed.as_ref())?;
        }
        let key = match (&self.confirmed, &self.profile.trust) {
            (Some(key), _) | (None, HostTrust::Confirmed(key)) => key,
            (None, HostTrust::Unconfirmed | HostTrust::Lost) => return Ok(refused),
        };
        let forgotten = self.to_remember.and_then(|secret| {
            records
                .remember_credential(&self.profile, key, &secret)
                .err()
                .map(CredentialNotice::NotRemembered)
        });
        Ok(refused.or(forgotten))
    }
}
