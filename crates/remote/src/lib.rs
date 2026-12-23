//! Connections from this computer to a server over the system's OpenSSH client.
//!
//! The crate owns everything between "a saved connection" and "a process on the server Ora can
//! talk to": starting `ssh`, answering its prompts, checking the server's identity and explaining
//! failures. It knows nothing about agents, chats, projects or how secrets are stored.

mod askpass;
mod private_dir;
mod secret;
mod target;
#[cfg(windows)]
mod windows_security;

/// Shared with the `ora-askpass` program of this package.
pub use askpass::wire as askpass_wire;
pub use askpass::{AskpassError, AskpassProgram};
pub use secret::Secret;
pub use target::{InvalidTarget, KeySource, LoginMethod, SshTarget};
