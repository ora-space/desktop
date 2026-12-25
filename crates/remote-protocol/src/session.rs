//! Opening a stream: version negotiation, takeover and what the helper found on the server.

use crate::{ComputerId, ConnectionId, Epoch, RecordId, RemotePath, RequestId};
use serde::{Deserialize, Serialize};

/// Version of the messages exchanged after [`Hello`].
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct ProtocolVersion(pub u16);

/// Every version one side can speak, both ends included.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ProtocolRange {
    pub oldest: ProtocolVersion,
    pub newest: ProtocolVersion,
}

/// What this crate implements.
pub const SUPPORTED_PROTOCOLS: ProtocolRange = ProtocolRange {
    oldest: ProtocolVersion(1),
    newest: ProtocolVersion(1),
};

/// Picks the newest version both sides speak; `None` means they cannot work together.
pub fn negotiate(ours: ProtocolRange, theirs: ProtocolRange) -> Option<ProtocolVersion> {
    let newest = ours.newest.min(theirs.newest);
    (newest >= ours.oldest.max(theirs.oldest)).then_some(newest)
}

/// First request on a stream. The framing, this method's name, its `protocol` field and
/// [`HelloReply::Incompatible`] stay readable for every later version; the helper checks
/// `protocol` before it looks at the other fields.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Hello {
    pub protocol: ProtocolRange,
    pub computer: ComputerId,
    pub connection: ConnectionId,
    /// Largest epoch Ora remembers for this connection. The new epoch is larger than both this
    /// and the recorded one, even when the server's record went back to an older state.
    #[serde(default)]
    pub known_epoch: Epoch,
}

/// Outcome of opening the stream. Failures that need the user to act are errors instead.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "outcome")]
pub enum HelloReply {
    /// The previous helper can no longer act and this one accepts requests.
    Ready(Box<Ready>),
    /// The two sides have no version in common. Nothing was touched on the server.
    Incompatible { supported: ProtocolRange },
    /// The previous helper did not let go in time. This passes; Ora may send [`Hello`] again on
    /// this stream, or connect again.
    TakeoverBusy,
}

/// Facts Ora needs before it sends anything else.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Ready {
    pub protocol: ProtocolVersion,
    /// This helper's number; every operation it registers carries it.
    pub epoch: Epoch,
    pub record: RecordIdentity,
    pub server: ServerInfo,
}

/// Lets Ora decide whether "no record of this operation" proves that it never ran. It does not
/// when the identity differs from the one Ora dispatched against, when `previous_epoch` is older
/// than the epoch Ora remembers, or when an operation known to be registered is gone.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RecordIdentity {
    /// Changes whenever the record is created anew or found to have gone back to an older state.
    pub id: RecordId,
    /// The epoch recorded before this takeover; zero in a new record.
    pub previous_epoch: Epoch,
}

/// The account and system the helper runs in.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ServerInfo {
    /// Kernel architecture as `uname -m` spells it.
    pub architecture: String,
    pub kernel: String,
    pub user: String,
    pub home: RemotePath,
    /// Ora's private directory, for telling the user where files are kept.
    pub private_directory: RemotePath,
    /// Shell that runs commands.
    pub shell: RemotePath,
    pub logout_cleanup: LogoutCleanup,
}

/// Whether the server ends every process of a login when that login ends. It never blocks
/// anything; Ora tells the user and the agent.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LogoutCleanup {
    EndsProcesses,
    KeepsProcesses,
    /// The setting could not be read. It must not be presented as `KeepsProcesses`.
    Unknown,
}

/// Keeps the stream alive in both directions; see
/// [`HEARTBEAT_INTERVAL`](crate::limits::HEARTBEAT_INTERVAL).
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Ping {}

/// Ends the helper after its reply. Running commands continue.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Shutdown {}

/// Asks to give up an open read, search or wait, which then fails with
/// [`ErrorCode::Cancelled`](crate::ErrorCode::Cancelled). It never affects a write or a command,
/// and an already answered request is not an error.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CancelRequest {
    pub request: RequestId,
}

/// A reply without content.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Empty {}
