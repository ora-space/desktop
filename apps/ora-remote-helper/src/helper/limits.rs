//! Limits only the helper applies. The ones Ora needs to know are in the protocol.

use ora_remote_protocol::limits::{OUTPUT_STREAM_MAX_BYTES, TAKEOVER_TIMEOUT};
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
    /// Time without a login after which a connection without running commands is removed.
    pub unused_connection_ms: u64,
    /// Time after which an uploaded directory nobody loaded is removed.
    pub unused_package_ms: u64,
    /// Time after which an unfinished upload, or a helper version nobody used yet, is given up.
    pub unused_upload_ms: u64,
    /// Time acknowledged output is kept.
    pub acknowledged_output_ms: u64,
    /// Bytes of acknowledged output kept per connection.
    pub acknowledged_output_bytes: u64,
    /// Space that must be free before another write or command is accepted. Records need little,
    /// but without them no result could be told.
    pub free_bytes: u64,
    /// Pause between two rounds of cleaning.
    pub cleaning_interval_ms: u64,
    /// Time a new helper waits for the lock and for the end of the previous one.
    pub takeover_ms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        const DAY_MS: u64 = 24 * 60 * 60 * 1000;
        Self {
            output_side_bytes: OUTPUT_STREAM_MAX_BYTES / 2,
            termination_ms: 5_000,
            server_termination_ms: 3_000,
            unused_command_ms: 7 * DAY_MS,
            unused_connection_ms: 14 * DAY_MS,
            unused_package_ms: 14 * DAY_MS,
            unused_upload_ms: DAY_MS,
            acknowledged_output_ms: 7 * DAY_MS,
            acknowledged_output_bytes: 1024 * 1024 * 1024,
            free_bytes: 16 * 1024 * 1024,
            cleaning_interval_ms: DAY_MS / 24,
            takeover_ms: TAKEOVER_TIMEOUT.as_millis() as u64,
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

    pub fn takeover(&self) -> Duration {
        Duration::from_millis(self.takeover_ms)
    }

    pub fn cleaning_interval(&self) -> Duration {
        Duration::from_millis(self.cleaning_interval_ms)
    }

    pub fn unused_connection(&self) -> Duration {
        Duration::from_millis(self.unused_connection_ms)
    }

    pub fn unused_upload(&self) -> Duration {
        Duration::from_millis(self.unused_upload_ms)
    }
}
