//! Answers `ssh` prompts from inside Ora.
//!
//! `ssh` starts the `ora-askpass` program for every question. The program connects back over a
//! channel only the current operating-system user can open, hands over the prompt and prints the
//! answer it receives. It stores nothing, and the secret never appears in an argument, an
//! environment variable or a file.

mod channel;
mod program;
mod prompt;
pub mod wire;

pub(crate) use channel::{AskpassChannel, PendingPrompt};
pub use program::{AskpassError, AskpassProgram};
pub(crate) use prompt::{PromptClass, classify, readable_text};
