//! Why a connection attempt ended, in the terms the person can act on.

use thiserror::Error;

use crate::askpass::AskpassError;
use crate::ssh_config::ProxySetting;

/// The part of an attempt a failure belongs to, in the order the attempt runs through them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LoginStep {
    CheckConfig,
    Reach,
    HostKey,
    Login,
}

/// Which answer the server or key refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectedAnswer {
    Password,
    Passphrase,
    /// An answer typed for a prompt Ora does not recognize. The password before it was accepted.
    Other,
}

/// Why the server could not be reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnreachableReason {
    UnknownHost,
    Refused,
    TimedOut,
    Other,
}

/// Why `ssh` could not use the chosen private key file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnusableKey {
    NotFound,
    /// Other users may read the file, so `ssh` ignores it.
    OpenPermissions,
    /// Not an OpenSSH or PEM key, for example a PuTTY `.ppk` file.
    UnknownFormat,
}

/// Why a login did not succeed. `detail` fields carry what `ssh` itself said.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum LoginFailure {
    #[error("the ssh program could not be started: {detail}")]
    SshUnavailable { detail: String },
    #[error("ssh cannot read its configuration: {detail}")]
    ConfigUnreadable { detail: String },
    #[error("the SSH configuration names a jump host or proxy command")]
    ProxyConfigured(ProxySetting),
    #[error("Ora's askpass program does not work: {detail}")]
    AskpassUnavailable { detail: String },
    #[error("Ora could not prepare the login: {detail}")]
    Internal { detail: String },
    #[error("the server could not be reached: {detail}")]
    Unreachable {
        reason: UnreachableReason,
        detail: String,
    },
    #[error("the connection ended during the login: {detail}")]
    Interrupted { at: LoginStep, detail: String },
    /// Several automatic logins in a row sent the remembered password and were cut off without a
    /// verdict. Going on could lock the account.
    #[error("the server keeps ending the login after the password: {detail}")]
    PasswordUnjudged { detail: String },
    #[error("the server presented a different host key")]
    HostKeyChanged,
    #[error("the confirmed host key of this connection is no longer on record")]
    HostKeyLost,
    #[error("the answer was rejected: {0:?}")]
    Rejected(RejectedAnswer),
    #[error("the server does not offer the chosen login method (it offers: {offered})")]
    MethodNotOffered { offered: String },
    #[error("the server does not accept the key")]
    KeyNotAccepted,
    #[error("the private key cannot be used: {0:?}")]
    KeyUnusable(UnusableKey),
    #[error("the server requires a further verification step")]
    FurtherVerification,
    /// An attempt nobody started by hand met a question only a person can answer.
    #[error("the login needs an answer from the person")]
    InputRequired,
    #[error("the person cancelled the login")]
    Cancelled { at: LoginStep },
}

impl LoginFailure {
    /// The step to mark as failed in a connection test.
    pub fn step(&self) -> LoginStep {
        match self {
            Self::SshUnavailable { .. }
            | Self::ConfigUnreadable { .. }
            | Self::ProxyConfigured(_)
            | Self::AskpassUnavailable { .. }
            | Self::Internal { .. }
            | Self::KeyUnusable(UnusableKey::NotFound) => LoginStep::CheckConfig,
            Self::Unreachable { .. } => LoginStep::Reach,
            Self::HostKeyChanged | Self::HostKeyLost => LoginStep::HostKey,
            Self::Interrupted { at, .. } | Self::Cancelled { at } => *at,
            Self::Rejected(_)
            | Self::PasswordUnjudged { .. }
            | Self::MethodNotOffered { .. }
            | Self::KeyNotAccepted
            | Self::KeyUnusable(_)
            | Self::FurtherVerification
            | Self::InputRequired => LoginStep::Login,
        }
    }

    /// Whether only the network stood in the way, so that trying again later can succeed and says
    /// nothing about the credential.
    pub fn is_network(&self) -> bool {
        matches!(self, Self::Unreachable { .. } | Self::Interrupted { .. })
    }
}

impl From<AskpassError> for LoginFailure {
    fn from(error: AskpassError) -> Self {
        Self::AskpassUnavailable {
            detail: error.to_string(),
        }
    }
}
