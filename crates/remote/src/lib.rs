//! Connections from this computer to a server over the system's OpenSSH client.
//!
//! The crate owns everything between "a saved connection" and "a helper on the server Ora can talk
//! to": starting `ssh`, answering its prompts, checking the server's identity, uploading the helper,
//! reconnecting and explaining failures. It knows nothing about agents, chats, projects or how secrets are stored.

mod askpass;
mod connection;
mod failure;
mod helper_package;
mod host_key;
mod link;
mod login;
mod prepare;
mod private_dir;
mod secret;
mod sign_in;
mod ssh_config;
mod target;
mod transcript;
#[cfg(windows)]
mod windows_security;

/// Shared with the `ora-askpass` program of this package.
pub use askpass::wire as askpass_wire;
pub use askpass::{AskpassError, AskpassProgram};
pub use connection::{
    AddressKept, ConnectFailure, Connection, ConnectionState, ConnectionStatus, LoginDemand, Timing,
};
pub use failure::{LoginFailure, LoginStep, RejectedAnswer, UnreachableReason, UnusableKey};
pub use helper_package::{HelperPackage, HelperPackages};
pub use host_key::{HostKey, HostTrust, UnreadableHostKey};
pub use link::{CallError, HelperLink};
pub use login::{
    Answer, Answers, LoginReport, LoginRequest, Question, QuestionKind, SavedCredential, SshClient,
    SshOutput, SshProcess, SshSession,
};
pub use prepare::{PreparationFailure, PreparationStep, StorageProblem};
pub use secret::Secret;
pub use sign_in::{
    ConnectionRecords, CredentialNotice, Introduction, Keeper, Profile, RecordError, Records,
    SignIn, sign_in,
};
pub use ssh_config::ProxySetting;
pub use target::{InvalidTarget, KeySource, LoginMethod, SshAddress, SshTarget};
