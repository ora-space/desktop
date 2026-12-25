//! Names inside Ora's private directory that both sides must agree on.
//!
//! Ora uploads the helper before any frame can be exchanged, so the place it is installed in is
//! part of the contract. Everything else below the private directory belongs to the helper alone.

/// Ora's private directory below the account's home directory. Its position is fixed.
pub const PRIVATE_DIRECTORY: &str = ".ora-remote";

/// Directory below [`PRIVATE_DIRECTORY`] holding one subdirectory per installed helper version.
/// The helper removes versions that no connection and no process uses any more.
pub const HELPER_VERSIONS_DIRECTORY: &str = "bin";

/// File name of the helper inside its version directory.
pub const HELPER_BINARY_NAME: &str = "ora-remote-helper";
