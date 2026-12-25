use crate::RemoteConnectionId;

/// A call on a server that was not carried out because the server could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMissedCall {
    /// Identifies the tool together with its arguments.
    pub key: String,
    pub connection_id: RemoteConnectionId,
    pub tool: String,
    /// The path, pattern or command, for people and agents to read.
    pub subject: String,
    pub missed_at: i64,
}
