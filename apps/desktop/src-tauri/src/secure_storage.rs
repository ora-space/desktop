//! The operating system's secure store: Windows Credential Manager or the Linux Secret Service.
//!
//! Every feature that keeps a secret at rest goes through here with its own service name. There is
//! no fallback to a file: when the store does not work, the secret is not kept.

use thiserror::Error;

/// Windows writes the entry itself, so it can keep the credential on this computer.
#[cfg(windows)]
#[path = "secure_storage/windows_credential.rs"]
mod platform;

/// Linux goes through `keyring` to the Secret Service.
#[cfg(not(windows))]
#[path = "secure_storage/secret_service.rs"]
mod platform;

pub(crate) use platform::{delete, read, write};

/// The secure store could not be used. The message is for display and logs and never holds the
/// secret.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("{0}")]
pub(crate) struct StoreError(pub(crate) String);
