//! The server key a person confirmed, and how `ssh` is told to accept only that one.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// The host key kinds a first connection may present, strongest first. Certificates are left out:
/// they are trusted through a signer, so there would be no single fingerprint to confirm.
pub(crate) const FIRST_CONNECTION_ALGORITHMS: &str = "ssh-ed25519,ecdsa-sha2-nistp256,\
ecdsa-sha2-nistp384,ecdsa-sha2-nistp521,rsa-sha2-512,rsa-sha2-256";

/// A public host key: its kind and its wire encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKey {
    kind: String,
    blob: Vec<u8>,
}

/// Stored text that is not a host key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the stored host key is unreadable")]
pub struct UnreadableHostKey;

impl HostKey {
    /// Reads the `<kind> <base64>` form used by OpenSSH public keys and by the database.
    ///
    /// The kind inside the encoding must match the one in front of it, so a damaged record is
    /// reported instead of pinning a key no server can present.
    pub fn parse(text: &str) -> Result<Self, UnreadableHostKey> {
        let mut words = text.split_whitespace();
        let (Some(kind), Some(encoded), None) = (words.next(), words.next(), words.next()) else {
            return Err(UnreadableHostKey);
        };
        let blob = STANDARD.decode(encoded).map_err(|_| UnreadableHostKey)?;
        let inner_kind = blob
            .split_at_checked(4)
            .and_then(|(length, rest)| {
                let length = u32::from_be_bytes(length.try_into().ok()?);
                rest.get(..usize::try_from(length).ok()?)
            })
            .ok_or(UnreadableHostKey)?;
        if inner_kind != kind.as_bytes() {
            return Err(UnreadableHostKey);
        }
        Ok(Self {
            kind: kind.to_owned(),
            blob,
        })
    }

    /// The `<kind> <base64>` form [`HostKey::parse`] reads.
    pub fn to_text(&self) -> String {
        format!("{} {}", self.kind, STANDARD.encode(&self.blob))
    }

    /// The fingerprint as `ssh` prints it, `SHA256:` followed by unpadded base64.
    pub fn fingerprint(&self) -> String {
        let digest = Sha256::digest(&self.blob);
        format!("SHA256:{}", STANDARD_NO_PAD.encode(digest))
    }

    /// The signature algorithms that prove possession of this very kind of key.
    ///
    /// Restricting negotiation to them keeps a server with several host keys from presenting
    /// another one, whose fingerprint would look like a changed server.
    pub(crate) fn algorithms(&self) -> &str {
        match self.kind.as_str() {
            "ssh-rsa" => "rsa-sha2-512,rsa-sha2-256",
            kind => kind,
        }
    }

    /// The `known_hosts` line that makes `ssh` accept this key under `alias`.
    pub(crate) fn known_hosts_line(&self, alias: &str) -> String {
        format!("{alias} {}\n", self.to_text())
    }

    /// Finds the key `ssh` recorded under `alias` after the person confirmed it.
    pub(crate) fn from_known_hosts(contents: &str, alias: &str) -> Option<Self> {
        contents.lines().find_map(|line| {
            let (name, key) = line.split_once(' ')?;
            (name == alias).then(|| Self::parse(key).ok()).flatten()
        })
    }
}

/// What a connection knows about its server before `ssh` starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostTrust {
    /// Nobody has confirmed a fingerprint yet, so the person is asked.
    Unconfirmed,
    /// Only this key is accepted, without asking.
    Confirmed(HostKey),
    /// A key was confirmed but its record is gone. Asking again would look like an ordinary first
    /// connection and could hide an impostor, so nothing is started.
    Lost,
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::HostKey;

    const KEY: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILoRqSr5jHUiCytbGuyWf0WHoi8TIlxnmhm2u3UDRm+v";

    /// The stored text round-trips and hashes to the fingerprint OpenSSH prints for the same key.
    #[test]
    fn matches_the_openssh_fingerprint() {
        let key = HostKey::parse(KEY).expect("parse key");
        assert_eq!(key.to_text(), KEY);
        assert_eq!(
            key.fingerprint(),
            "SHA256:piIM7aSA7igkyeVbRPnFfwD7rJY/DIhM/9gCQUqj8P4"
        );
        let known_hosts = format!("other {KEY}\n{}", key.known_hosts_line("ora-c1"));
        assert_eq!(HostKey::from_known_hosts(&known_hosts, "ora-c1"), Some(key));
        assert_eq!(HostKey::from_known_hosts(&known_hosts, "ora-c2"), None);
    }

    /// Truncated, relabelled and empty records are unreadable, never a usable key.
    #[test]
    fn rejects_damaged_records() {
        for text in [
            "",
            "ssh-ed25519",
            "ssh-ed25519 !!!",
            "ssh-rsa AAAAC3NzaC1lZDI1NTE5AAAAILoRqSr5jHUiCytbGuyWf0WHoi8TIlxnmhm2u3UDRm+v",
        ] {
            assert!(HostKey::parse(text).is_err(), "{text}");
        }
    }
}
