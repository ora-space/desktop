//! Running commands: starting a supervisor for each, and what the supervisor does.

pub mod launch;
pub mod shell;
mod signals;
mod supervise;
mod supervision;

pub use supervise::supervise;

/// Role argument of a supervisor; the directory of its operation follows.
pub const SUPERVISE: &str = "supervise";
/// Role argument for printing the environment, see [`shell`].
pub const PRINT_ENVIRONMENT: &str = "print-environment";
/// Environment variable that marks the processes of an operation with its id.
pub const MARK: &str = "ORA_REMOTE_OPERATION";
