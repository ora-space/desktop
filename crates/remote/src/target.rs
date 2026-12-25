//! What a connection logs in to: the saved address, account and login method.

use std::path::PathBuf;

use thiserror::Error;

/// How the person chose to log in. `ssh` is only ever offered this one method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginMethod {
    Password,
    Key(KeySource),
}

/// Which private keys a key login may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    /// Whatever the SSH configuration, `ssh-agent` and the default locations provide.
    Automatic,
    /// Exactly this file; no other key is tried when the server refuses it.
    File(PathBuf),
}

/// Where a server is reached. `port` is absent when the SSH configuration decides it, which is how
/// host aliases work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshAddress {
    host: String,
    port: Option<u16>,
}

impl SshAddress {
    /// Refuses anything `ssh` could read as something else than a host name.
    pub fn new(host: impl Into<String>, port: Option<u16>) -> Result<Self, InvalidTarget> {
        let host = host.into();
        if !is_plain_word(&host) || host.contains(['@', '/']) {
            return Err(InvalidTarget::Host);
        }
        if port == Some(0) {
            return Err(InvalidTarget::Port);
        }
        Ok(Self { host, port })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> Option<u16> {
        self.port
    }
}

/// The login half of one saved connection. Constructed only through [`SshTarget::new`], so the
/// host and account can never be read by `ssh` as an option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTarget {
    connection_id: String,
    address: SshAddress,
    user: String,
    method: LoginMethod,
}

/// Why an address or account cannot be handed to `ssh`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidTarget {
    #[error("the connection id is not a plain identifier")]
    ConnectionId,
    #[error("the host is empty or contains characters a host name cannot have")]
    Host,
    #[error("the port must not be zero")]
    Port,
    #[error("the user name is empty or contains characters an account name cannot have")]
    User,
    #[error("the private key path must be absolute and must not contain quotes or variables")]
    KeyPath,
}

impl SshTarget {
    /// Validates every part that reaches the `ssh` command line or its configuration.
    pub fn new(
        connection_id: impl Into<String>,
        address: SshAddress,
        user: impl Into<String>,
        method: LoginMethod,
    ) -> Result<Self, InvalidTarget> {
        let target = Self {
            connection_id: connection_id.into(),
            address,
            user: user.into(),
            method,
        };
        let plain_id = |id: &str| {
            !id.is_empty()
                && id
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || character == '-')
        };
        if !plain_id(&target.connection_id) {
            return Err(InvalidTarget::ConnectionId);
        }
        if !is_plain_word(&target.user) {
            return Err(InvalidTarget::User);
        }
        if let LoginMethod::Key(KeySource::File(path)) = &target.method {
            // `ssh` expands `${NAME}` in key paths and offers no escape for it, so such a path
            // could silently name a different key.
            let usable = path.is_absolute()
                && path.to_str().is_some_and(|text| {
                    !text.contains(['"', '\n', '\r', '\0']) && !text.contains("${")
                });
            if !usable {
                return Err(InvalidTarget::KeyPath);
            }
        }
        Ok(target)
    }

    pub fn connection_id(&self) -> &str {
        &self.connection_id
    }

    /// The same account of the same connection at another address.
    pub(crate) fn at(self, address: SshAddress) -> Self {
        Self { address, ..self }
    }

    pub fn address(&self) -> &SshAddress {
        &self.address
    }

    pub fn host(&self) -> &str {
        self.address.host()
    }

    pub fn port(&self) -> Option<u16> {
        self.address.port()
    }

    pub fn user(&self) -> &str {
        &self.user
    }

    pub fn method(&self) -> &LoginMethod {
        &self.method
    }

    /// The name `ssh` looks host keys up under and prints in its prompts.
    ///
    /// Tying it to the connection instead of the address keeps the confirmed key with the
    /// connection when its address or alias changes, and lets a prompt be recognized as belonging
    /// to this connection's server.
    pub(crate) fn host_key_alias(&self) -> String {
        format!("ora-{}", self.connection_id)
    }
}

/// Whether `text` survives as one word on a command line and in an SSH configuration file.
fn is_plain_word(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('-')
        && !text.chars().any(|character| {
            character.is_whitespace()
                || character.is_control()
                || matches!(
                    character,
                    '"' | '\'' | '\\' | '#' | '%' | '$' | '`' | '*' | '?' | '!'
                )
        })
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::{InvalidTarget, KeySource, LoginMethod, SshAddress, SshTarget};

    fn target(host: &str, port: Option<u16>, user: &str) -> Result<(), InvalidTarget> {
        let address = SshAddress::new(host, port)?;
        SshTarget::new("c1", address, user, LoginMethod::Password).map(|_| ())
    }

    /// Nothing the person types can become an `ssh` option or a second configuration line.
    #[test]
    fn rejects_values_ssh_would_interpret() {
        assert_eq!(target("build.example.com", Some(22), "alice"), Ok(()));
        assert_eq!(target("fe80::1", None, "alice"), Ok(()));
        for host in [
            "",
            "-oProxyCommand=x",
            "a b",
            "a\nProxyCommand x",
            "bob@a",
            "a/b",
            "a*",
        ] {
            assert_eq!(
                target(host, None, "alice"),
                Err(InvalidTarget::Host),
                "{host}"
            );
        }
        for user in ["", "-l", "a b", "a\"b", "a%h"] {
            assert_eq!(target("a", None, user), Err(InvalidTarget::User), "{user}");
        }
        assert_eq!(target("a", Some(0), "alice"), Err(InvalidTarget::Port));
    }

    /// Key paths may hold spaces and any script, but nothing `ssh` expands or ends a string on.
    #[test]
    fn accepts_only_unambiguous_key_paths() {
        let base = std::env::temp_dir();
        let with_key = |path: std::path::PathBuf| {
            SshTarget::new(
                "c1",
                SshAddress::new("a", None).expect("address"),
                "u",
                LoginMethod::Key(KeySource::File(path)),
            )
            .map(|_| ())
        };
        assert_eq!(with_key(base.join("张 三").join("id_ed25519")), Ok(()));
        assert_eq!(with_key("id_ed25519".into()), Err(InvalidTarget::KeyPath));
        assert_eq!(with_key(base.join("a\"b")), Err(InvalidTarget::KeyPath));
        assert_eq!(with_key(base.join("${HOME}")), Err(InvalidTarget::KeyPath));
    }
}
