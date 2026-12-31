use crate::{AuditFields, DomainModelError, ProjectId, RemoteConnectionId, SessionId};

/// Where a server is found. It may change; the confirmed host key and the user name decide which
/// machine and account the connection stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteAddress {
    /// A host name, an address or a host alias of the person's SSH configuration.
    pub host: String,
    /// `None` leaves the port to the SSH configuration.
    pub port: Option<u16>,
}

/// The one way a connection logs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteLogin {
    Password,
    /// The keys of the SSH configuration, the SSH agent and the default locations.
    AutomaticKey,
    /// Exactly this private key; only its path is stored.
    KeyFile {
        path: String,
    },
}

impl RemoteLogin {
    /// Returns the stable text stored in SQLite for the login method.
    pub fn database_value(&self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::AutomaticKey => "automatic_key",
            Self::KeyFile { .. } => "key_file",
        }
    }

    /// Rebuilds the login from its stored method and key path, which belong together.
    pub fn from_database_values(
        method: &str,
        key_path: Option<String>,
    ) -> Result<Self, DomainModelError> {
        match (method, key_path) {
            ("password", None) => Ok(Self::Password),
            ("automatic_key", None) => Ok(Self::AutomaticKey),
            ("key_file", Some(path)) => Ok(Self::KeyFile { path }),
            (other, _) => Err(DomainModelError::InvalidRemoteLoginMethod(other.to_owned())),
        }
    }

    /// The path of the chosen private key.
    pub fn key_path(&self) -> Option<&str> {
        match self {
            Self::KeyFile { path } => Some(path),
            Self::Password | Self::AutomaticKey => None,
        }
    }

    /// Whether this login has a secret that may be remembered. Without a chosen key it is unknown
    /// which key a passphrase belongs to, so none is kept.
    pub fn can_remember_credential(&self) -> bool {
        !matches!(self, Self::AutomaticKey)
    }
}

/// What is known about the identity of the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteHostKey {
    /// Nobody confirmed this server yet.
    Unconfirmed,
    /// The confirmed public key, as `<algorithm> <base64>`.
    Confirmed(String),
    /// A key was confirmed once but its record is gone. Asking again would hide an impostor behind
    /// an ordinary first-connection question.
    Lost,
}

/// Whether the secure store holds a credential Ora may use. The secret itself is never here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteCredential {
    None,
    Saved,
    /// It must not be used again, but removing it from the secure store has not succeeded yet.
    Disabled,
}

impl RemoteCredential {
    /// Returns the stable text stored in SQLite for this state.
    pub fn database_value(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Saved => "saved",
            Self::Disabled => "disabled",
        }
    }

    /// Converts a persisted state into the supported domain value.
    pub fn from_database_value(value: &str) -> Result<Self, DomainModelError> {
        match value {
            "none" => Ok(Self::None),
            "saved" => Ok(Self::Saved),
            "disabled" => Ok(Self::Disabled),
            other => Err(DomainModelError::InvalidRemoteCredentialState(
                other.to_owned(),
            )),
        }
    }
}

/// A saved login to one server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteConnection {
    pub id: RemoteConnectionId,
    /// The name shown to the person.
    pub name: String,
    pub address: RemoteAddress,
    /// Fixed for the life of the connection: another user is another account.
    pub user: String,
    pub login: RemoteLogin,
    /// The `ssh` program to run; `None` uses the system's.
    pub ssh_program: Option<String>,
    pub host_key: RemoteHostKey,
    pub credential: RemoteCredential,
    /// The largest takeover number the server's helper reported.
    pub known_epoch: u64,
    /// Only being added: its login is tested, but nobody has decided to keep it yet.
    pub is_draft: bool,
    pub audit_fields: AuditFields,
}

/// A project or session that uses a connection and can do nothing without it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteConnectionDependent {
    Project {
        id: ProjectId,
        name: String,
    },
    Session {
        id: SessionId,
        title: Option<String>,
        project_id: ProjectId,
        project_name: String,
    },
}
