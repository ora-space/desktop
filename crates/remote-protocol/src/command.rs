//! Running commands and reading their output.

use crate::{
    Bytes, OperationId, OperationReport, ProcessRef, RemotePath, UnreadableOperation, limits,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;
use thiserror::Error;

/// Runs one shell command with no standard input.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StartCommand {
    pub operation: OperationId,
    /// Text handed to the account's shell.
    pub command: String,
    pub directory: RemotePath,
    /// Added to the environment of the account's login shell.
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    pub mode: CommandMode,
}

/// Who limits the running time. Both kinds survive the end of the helper.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandMode {
    /// Ended after `timeout_secs`, or
    /// [`FOREGROUND_DEFAULT_TIMEOUT`](limits::FOREGROUND_DEFAULT_TIMEOUT) when absent.
    Foreground { timeout_secs: Option<u64> },
    /// Runs until it ends or is stopped.
    Background,
}

/// A foreground command asked for no time at all or for more than the longest allowed.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("a foreground timeout must be between 1 second and 24 hours")]
pub struct InvalidTimeout;

impl CommandMode {
    /// The running time to enforce; `None` for a background command.
    pub fn timeout(self) -> Result<Option<Duration>, InvalidTimeout> {
        match self {
            Self::Background => Ok(None),
            Self::Foreground { timeout_secs: None } => Ok(Some(limits::FOREGROUND_DEFAULT_TIMEOUT)),
            Self::Foreground {
                timeout_secs: Some(seconds),
            } => {
                let timeout = Duration::from_secs(seconds);
                if timeout.is_zero() || timeout > limits::FOREGROUND_MAX_TIMEOUT {
                    Err(InvalidTimeout)
                } else {
                    Ok(Some(timeout))
                }
            }
        }
    }
}

/// Returns once the command has a result, or after `wait_ms` with what there is. Output is only
/// sent in replies, so a command that prints a lot cannot hold up other requests.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WaitCommand {
    pub operation: OperationId,
    /// Zero returns at once; bounded by [`WAIT_MAX`](limits::WAIT_MAX).
    pub wait_ms: u64,
    pub stdout: OutputFrom,
    pub stderr: OutputFrom,
    /// Per stream; bounded by [`OUTPUT_CHUNK_MAX_BYTES`](limits::OUTPUT_CHUNK_MAX_BYTES).
    pub max_bytes: u32,
}

/// Which part of a stream to return.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputFrom {
    /// Starting at this byte of everything the command printed.
    Offset(u64),
    /// The last `max_bytes` bytes.
    End,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct CommandProgress {
    pub report: OperationReport,
    pub stdout: OutputChunk,
    pub stderr: OutputChunk,
}

/// Part of one output stream. Offsets count everything the command printed, kept or not.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputChunk {
    Kept {
        /// Offset of the first byte in `data`.
        start: u64,
        data: Bytes,
        /// Bytes between the requested offset and `start` that were not kept, because the stream
        /// exceeded its limit or the disk was full. Anything above zero must be shown.
        lost: u64,
        /// Offset to continue from.
        next: u64,
        /// Bytes printed so far.
        total: u64,
    },
    /// The output was removed after Ora acknowledged the operation. The result is still valid.
    Removed,
}

/// Ends a command and every process it started, or the processes a finished command left behind.
///
/// Repeating it is harmless. A command that already ended keeps its result. The reply is sent once
/// everything has stopped, or after `wait_ms`; what then still runs is listed in the report. It
/// works without a readable record too.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StopCommand {
    pub operation: OperationId,
    /// Processes the user picked from the ones the helper lists but cannot attribute with
    /// certainty. They are never ended otherwise.
    #[serde(default)]
    pub also: Vec<ProcessRef>,
    pub wait_ms: u64,
}

/// The state of a command after it was asked to end.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReply {
    Known(Box<OperationReport>),
    Unreadable(UnreadableOperation),
}
