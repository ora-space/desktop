//! Identities and scalar values validated at the boundary, so the helper can use them as names on
//! disk and neither side has to re-check them.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use std::fmt::{self, Display, Formatter};
use thiserror::Error;

/// Longest identity; it leaves room for the suffixes the helper adds to file names.
const MAX_IDENTITY_LENGTH: usize = 64;
/// Longest path Linux accepts, including the terminating NUL.
const MAX_PATH_LENGTH: usize = 4096;

/// The value cannot name one file on every file system.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[error("{kind} must be 1 to 64 ASCII letters, digits, `-` or `_`")]
pub struct InvalidIdentity {
    kind: &'static str,
}

macro_rules! name_identity {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// Accepts only values that are safe as one file name.
            pub fn new(value: impl Into<String>) -> Result<Self, InvalidIdentity> {
                let value = value.into();
                let valid = (1..=MAX_IDENTITY_LENGTH).contains(&value.len())
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
                if valid {
                    Ok(Self(value))
                } else {
                    Err(InvalidIdentity {
                        kind: stringify!($name),
                    })
                }
            }

            /// Returns the stable wire representation.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = InvalidIdentity;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl Display for $name {
            fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }
    };
}

name_identity!(
    OperationId,
    "Ora's identity of one write or command. The helper performs each at most once."
);
name_identity!(ComputerId, "Identity of one Ora installation.");
name_identity!(
    ConnectionId,
    "Identity of one saved connection inside one Ora installation."
);
name_identity!(
    RecordId,
    "Identity of one server-side record. A record that was removed and created again has another one."
);
name_identity!(UploadId, "Identity of one package upload in progress.");

/// Number of a takeover. It only grows, and a helper whose number is no longer the current one
/// may not register, start, replace or launch anything.
#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(transparent)]
pub struct Epoch(u64);

impl Epoch {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the numeric wire representation.
    pub const fn value(self) -> u64 {
        self.0
    }
}

/// The value is not an absolute path a Linux server can open.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[error("a remote path must be absolute, without NUL, and shorter than 4096 bytes")]
pub struct InvalidRemotePath;

/// An absolute path on the server, always spelled by Linux rules.
///
/// It is deliberately not a [`std::path::Path`]: Ora may run on Windows, where that type would
/// reinterpret separators and drive-like prefixes.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct RemotePath(String);

impl RemotePath {
    /// Checks the spelling only; `..` and symbolic links are resolved by the helper.
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidRemotePath> {
        let value = value.into();
        if value.starts_with('/') && !value.contains('\0') && value.len() < MAX_PATH_LENGTH {
            Ok(Self(value))
        } else {
            Err(InvalidRemotePath)
        }
    }

    /// Resolves what a user or agent typed: an absolute path stays, anything else is appended.
    pub fn join(&self, path: &str) -> Result<Self, InvalidRemotePath> {
        if path.starts_with('/') {
            return Self::new(path);
        }
        Self::new(format!("{}/{path}", self.0.trim_end_matches('/')))
    }

    /// Returns the path exactly as it was given.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for RemotePath {
    type Error = InvalidRemotePath;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<RemotePath> for String {
    fn from(value: RemotePath) -> Self {
        value.0
    }
}

impl Display for RemotePath {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Lowercase hexadecimal SHA-256 of a complete file or manifest.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Sha256Digest(String);

impl Sha256Digest {
    /// Digests content that is already in memory.
    pub fn of(content: &[u8]) -> Self {
        Self(ora_utils::hash::sha256_hex(content))
    }

    /// Accepts only the canonical lowercase spelling, so equal digests compare equal.
    pub fn parse(value: impl Into<String>) -> Result<Self, InvalidIdentity> {
        let value = value.into();
        if value.len() == 64
            && value
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            Ok(Self(value))
        } else {
            Err(InvalidIdentity {
                kind: "Sha256Digest",
            })
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Sha256Digest {
    type Error = InvalidIdentity;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl From<Sha256Digest> for String {
    fn from(value: Sha256Digest) -> Self {
        value.0
    }
}

/// Bytes that need not be text, such as command output cut at an arbitrary position. They travel
/// as base64.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Bytes(pub Vec<u8>);

impl TryFrom<String> for Bytes {
    type Error = base64::DecodeError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        STANDARD.decode(value).map(Self)
    }
}

impl From<Bytes> for String {
    fn from(value: Bytes) -> Self {
        STANDARD.encode(value.0)
    }
}
