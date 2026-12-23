//! Limits only the helper applies. The ones Ora needs to know are in the protocol.

use serde::Deserialize;
use std::sync::OnceLock;
use std::time::Duration;

/// Initial values; they may be tuned without changing the rules they belong to.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// Bytes kept of the start of an output stream, and the same again of its end.
    pub output_side_bytes: u64,
    /// Time between asking the processes of a command to end and killing them.
    pub termination_ms: u64,
    /// The same when the server itself ends the supervisor, which then has little time left.
    pub server_termination_ms: u64,
    /// Time without a login after which commands of a connection are ended.
    pub unused_command_ms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        const DAY_MS: u64 = 24 * 60 * 60 * 1000;
        Self {
            output_side_bytes: ora_remote_protocol::limits::OUTPUT_STREAM_MAX_BYTES / 2,
            termination_ms: 5_000,
            server_termination_ms: 3_000,
            unused_command_ms: 7 * DAY_MS,
        }
    }
}

impl Limits {
    /// The limits of this process. Tests of debug builds shorten them through
    /// `ORA_REMOTE_HELPER_LIMITS`, a JSON object naming the ones to change.
    pub fn get() -> &'static Self {
        static LIMITS: OnceLock<Limits> = OnceLock::new();
        LIMITS.get_or_init(|| {
            #[cfg(debug_assertions)]
            if let Ok(changed) = std::env::var("ORA_REMOTE_HELPER_LIMITS") {
                match serde_json::from_str(&changed) {
                    Ok(limits) => return limits,
                    Err(error) => eprintln!("ora-remote-helper: ignoring limits: {error}"),
                }
            }
            Self::default()
        })
    }

    pub fn termination(&self) -> Duration {
        Duration::from_millis(self.termination_ms)
    }

    pub fn server_termination(&self) -> Duration {
        Duration::from_millis(self.server_termination_ms)
    }

    pub fn unused_command(&self) -> Duration {
        Duration::from_millis(self.unused_command_ms)
    }
}
