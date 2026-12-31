//! What the server's record says about a write or a command.
//!
//! registered → started → finished → acknowledged → output removed. The id and the outcome are
//! kept for as long as the record exists.

use crate::{CommandMode, Epoch, OperationId, RemoteError, RemotePath, Sha256Digest};
use serde::{Deserialize, Serialize};

/// Everything known about one operation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct OperationReport {
    pub operation: OperationId,
    pub subject: OperationSubject,
    /// Epoch of the helper that registered it.
    pub epoch: Epoch,
    pub registered_at_ms: u64,
    /// Counts the registrations of that helper in the order in which they happened, which the
    /// time does not tell. Zero from a helper that does not count.
    #[serde(default)]
    pub registration: u64,
    pub state: OperationState,
    /// Whether it was marked as started, also when it is finished. An older state of the record may
    /// deny this. `None` from a helper that does not say.
    #[serde(default)]
    pub was_started: Option<bool>,
    /// Processes of a command that may still run, whatever its state.
    pub processes: RemoteProcesses,
    /// Ora saved the outcome; output may be removed.
    pub acknowledged: bool,
}

/// What the operation is about, for listing it without Ora's own record.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationSubject {
    Edit {
        path: RemotePath,
    },
    Write {
        path: RemotePath,
    },
    Command {
        command: String,
        directory: RemotePath,
        mode: CommandMode,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationState {
    /// Recorded, not begun. Only seen while the registering helper is still at work.
    Registered,
    Started {
        at_ms: u64,
    },
    /// Final; it never changes again.
    Finished {
        at_ms: u64,
        outcome: OperationOutcome,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationOutcome {
    /// It provably had no effect, and never will have. It was refused, failed before changing
    /// anything, or was interrupted before it began.
    NotExecuted(RemoteError),
    /// The file holds the requested content.
    Written(WriteReceipt),
    /// The command ended by itself. Any exit code counts, zero or not.
    Exited(EndStatus),
    /// The command was ended before it was done.
    Stopped {
        reason: StopReason,
        status: EndStatus,
    },
    /// Nothing proves what happened; part of it may have run. The text says why.
    Unknown { detail: String },
}

/// How the command's own process ended.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EndStatus {
    Code(i32),
    Signal(i32),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// [`StopCommand`](crate::StopCommand).
    Requested,
    TimedOut,
    /// The connection was not used for the allowed time.
    ConnectionUnused,
    /// The server asked its processes to end, for example at logout or shutdown.
    Server,
}

/// Evidence of a successful edit or write.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WriteReceipt {
    /// The file that was changed, after resolving `..` and symbolic links.
    pub real_path: RemotePath,
    /// The real path is outside the project directory named by the request.
    pub outside_project: bool,
    pub created: bool,
    pub sha256: Sha256Digest,
    /// `None` when the write was confirmed later from the file's content alone, and once the
    /// write was acknowledged.
    pub change: Option<TextChange>,
}

/// The lines that differ, for showing the change.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TextChange {
    /// Number of the first line that differs, counted from 1.
    pub first_line: u64,
    pub removed: String,
    pub added: String,
    /// `removed` or `added` was cut to its first part.
    pub shortened: bool,
}

/// One process, named so that a later process with the same number is never mistaken for it.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct ProcessRef {
    pub pid: u32,
    /// Start time in clock ticks since boot.
    pub start_ticks: u64,
}

/// Processes attributed to one command.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteProcesses {
    /// Nothing of the command runs any more, or the operation is not a command.
    None,
    /// The command or what it left behind still runs and is supervised.
    Supervised(Vec<RemoteProcess>),
    /// The supervisor is gone. These were found by looking for them, so some may be missing.
    Unsupervised(Vec<RemoteProcess>),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RemoteProcess {
    pub process: ProcessRef,
    pub command_line: String,
    pub evidence: ProcessEvidence,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessEvidence {
    /// It certainly belongs to the command and is ended with it.
    Confirmed,
    /// Only its Linux session number matches, which the system may have given to an unrelated
    /// program. It is ended only when the user picks it.
    SessionOnly,
}

/// Sent when a command ends, and again when the last process it left behind does. Without a
/// supervisor nobody notices the latter; a query does.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct EndedCommand {
    pub report: OperationReport,
}

/// What can still be said about an operation whose record exists but cannot be read. It may have
/// been executed, and is never executed again.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct UnreadableOperation {
    pub operation: OperationId,
    /// [`ErrorCode::RecordDamaged`](crate::ErrorCode) means that the outcome will stay unknown.
    /// Any other failure may pass.
    pub error: RemoteError,
    /// Processes of the command that may still run. They are found without the record: by the
    /// lock its supervisor holds, or by what they carry in their environment.
    pub processes: RemoteProcesses,
}

/// Queries one operation. A query never executes anything, but it may settle an interrupted
/// operation, whose outcome is then final.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct GetOperation {
    pub operation: OperationId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationLookup {
    Found(Box<OperationReport>),
    Unreadable(UnreadableOperation),
    /// Whether this proves "not executed" is for Ora to decide; see
    /// [`RecordIdentity`](crate::RecordIdentity).
    NotRecorded,
}

/// Lists the operations that still need attention, ordered by id: not acknowledged, or with
/// processes still running. Both lists of a page together hold at most `limit` operations.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ListOperations {
    /// Continue behind this id.
    #[serde(default)]
    pub after: Option<OperationId>,
    pub limit: u32,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct OperationPage {
    pub operations: Vec<OperationReport>,
    #[serde(default)]
    pub unreadable: Vec<UnreadableOperation>,
    /// `after` of the next page; `None` at the end.
    pub next: Option<OperationId>,
}

/// Tells the helper that Ora has saved the outcome. Repeating it is harmless.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AcknowledgeOperation {
    pub operation: OperationId,
}

/// Removes this connection's record and output, and helper versions nothing else uses. Uploaded
/// packages are shared by the account and stay. Afterwards the helper only answers
/// [`Ping`](crate::Ping) and [`Shutdown`](crate::Shutdown).
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct RemoveConnection {}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoveConnectionReply {
    Removed,
    /// These may still have running processes. Nothing was removed.
    StillRunning {
        operations: Vec<OperationReport>,
        unreadable: Vec<UnreadableOperation>,
    },
}
