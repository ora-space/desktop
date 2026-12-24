//! What Ora knows about writes and commands on servers, as chats and lists show it.
//!
//! [`RemoteCall`] is stored in session histories, inside the metadata of a tool call. Fields may be
//! added; existing ones keep their names and meaning.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::ServerSkillExclusion;

/// Metadata key of the tool call a [`RemoteCall`] belongs to.
pub const REMOTE_CALL_META_KEY: &str = "ora/remote-call";
/// Metadata key set to `true` on a call of an agent's own tool, which acted on this computer.
pub const LOCAL_CALL_META_KEY: &str = "ora/local-call";

/// Metadata key of a content block in a user turn that Ora wrote, holding [`RemoteNews`]. The block's
/// text is what the agent got.
pub const REMOTE_NEWS_META_KEY: &str = "ora/remote-news";

/// The tools Ora offers for projects on a server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub enum RemoteTool {
    Read,
    Search,
    Edit,
    Write,
    Exec,
    Wait,
    Stop,
    LoadSkill,
}

/// A call of one of Ora's tools for a project on a server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct RemoteCall {
    pub tool: RemoteTool,
    /// The server's name at the time of the call.
    pub server: String,
    /// The write or command the call has begun, as it was when the call returned.
    pub operation: Option<RemoteOperation>,
    /// The skill, for a call that loads one. Histories from before there were such calls lack it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub skill: Option<RemoteSkill>,
    /// Why nothing was executed, if no operation was begun.
    pub refusal: Option<RemoteRefusal>,
    /// The call only looked after an earlier operation and is shown on the card of that one.
    pub belongs_to: Option<String>,
}

/// A skill of this computer that an agent wanted on the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct RemoteSkill {
    pub id: String,
    /// `None` if there is no such skill.
    pub name: Option<String>,
    pub state: RemoteSkillState,
}

/// The latest about one call that loads a skill. Its upload may outlast the turn it began in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct RemoteSkillLoad {
    /// The tool call whose card shows it.
    pub call_id: String,
    pub skill: RemoteSkill,
    pub refusal: Option<RemoteRefusal>,
}

/// How far the loading of a skill got.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "remote-operation.ts")]
pub enum RemoteSkillState {
    /// Being uploaded, even if the call has returned.
    Loading {
        /// Only while somebody can still see it move, so histories lack it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        progress: Option<RemoteUploadProgress>,
    },
    Ready {
        /// Where the skill is on the server.
        directory: String,
    },
    /// It is not installed any more.
    Removed,
    /// Ora does not offer it for projects on a server.
    NotOffered { reason: ServerSkillExclusion },
    /// Its files could not be read on this computer.
    Unreadable { detail: String },
    UploadFailed {
        /// What the server said.
        detail: String,
    },
    /// The refusal of the call says why.
    NotLoaded,
}

/// How much of a skill's files the server has got.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct RemoteUploadProgress {
    #[ts(type = "number")]
    pub sent_bytes: u64,
    #[ts(type = "number")]
    pub total_bytes: u64,
}

/// Why a call was not executed at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub enum RemoteRefusal {
    Disconnected,
    /// Ora was still finding out what became of earlier operations.
    Checking,
    /// The agent did not know yet that the outcome of an earlier operation is unknown.
    UnknownOutcomes,
    /// The user had stopped the turn.
    Stopped,
    /// The request itself; the text of the card says what is wrong with it.
    Rejected,
}

/// One write or command on a server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct RemoteOperation {
    pub id: String,
    /// `None` for one that was found on the server and is not on record here.
    pub session_id: Option<String>,
    pub subject: RemoteOperationSubject,
    pub state: RemoteOperationState,
    /// Processes of the command that may still run after it has ended.
    pub processes: Vec<RemoteProcess>,
    /// Something of the command may still run, whatever the state, and can be stopped.
    #[serde(default)]
    pub may_run: bool,
    /// Somebody asked for its end.
    pub stop: Option<RemoteStopRequest>,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number | null")]
    pub finished_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "remote-operation.ts")]
pub enum RemoteOperationSubject {
    Edit {
        path: String,
    },
    Write {
        path: String,
    },
    Command {
        command: String,
        directory: String,
        background: bool,
    },
}

/// How far an operation got.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "remote-operation.ts")]
pub enum RemoteOperationState {
    /// Sent, without an answer yet.
    Sent,
    /// Begun, and not ended when the server was last heard of.
    Running,
    /// It certainly had no effect.
    NotExecuted {
        /// The server's reason. `None` if it never got there.
        detail: Option<String>,
    },
    Written {
        /// The file that was changed, after following links.
        real_path: String,
        outside_project: bool,
        created: bool,
    },
    /// The command ended by itself.
    Exited { end: RemoteCommandEnd },
    /// The command was ended before it was done.
    Stopped {
        reason: RemoteStopReason,
        end: RemoteCommandEnd,
    },
    /// Nobody can prove what happened.
    Unknown { cause: RemoteUnknownCause },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub enum RemoteCommandEnd {
    Code(i32),
    Signal(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub enum RemoteStopReason {
    Requested,
    TimedOut,
    /// Nobody had logged in to the server over this connection for too long.
    ConnectionUnused,
    /// The server ended it, for example at a logout or shutdown.
    Server,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub enum RemoteUnknownCause {
    /// The server knows it but has no proof of how it ended.
    Unproven,
    RecordDamaged,
    /// The server's records were removed or replaced by older ones.
    RecordsLost,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct RemoteStopRequest {
    pub by: RemoteStopRequester,
    /// The server has not confirmed it yet.
    pub pending: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub enum RemoteStopRequester {
    User,
    Agent,
}

/// A process on the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct RemoteProcess {
    pub pid: u32,
    /// Tells it from a later process with the same number.
    #[ts(type = "number")]
    pub start_ticks: u64,
    pub command_line: String,
    /// It certainly belongs to the command. Others are ended only if the user picks them.
    pub certain: bool,
}

/// What Ora told an agent about its work on a server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct RemoteNews {
    pub server: String,
    pub topic: RemoteNewsTopic,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "remote-operation.ts")]
pub enum RemoteNewsTopic {
    Operation {
        /// As it was when the message was sent.
        operation: RemoteOperation,
        /// The end of what the command has printed.
        output: String,
    },
    /// Calls that were not carried out for want of a connection.
    MissedCalls {
        calls: Vec<RemoteMissedCall>,
        /// The server could be used again when the message was sent.
        usable: bool,
    },
}

/// A call that was not carried out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct RemoteMissedCall {
    pub tool: RemoteTool,
    /// The path, pattern or command.
    pub subject: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct ListRemoteOperationsRequest {
    pub session_id: String,
}

/// Why the project's instructions for agents could not be read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "remote-operation.ts")]
pub enum RemoteInstructionsProblem {
    Unreachable,
    ConnectionLost,
    TimedOut,
    PermissionDenied {
        path: String,
    },
    NotText {
        path: String,
    },
    /// Anything else, in the words of the server.
    Failed {
        detail: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct ListRemoteOperationsResponse {
    /// The name of the session's server. `None` if the session has not used it yet.
    pub server: Option<String>,
    /// Operations whose unknown outcome the agent has not been told.
    pub untold_unknown: Vec<String>,
    /// Why Ora cannot find out what became of earlier operations. It keeps trying, and until then
    /// nothing is changed on the server.
    pub check_problem: Option<String>,
    /// Why the project's instructions for agents could not be read. Ora tries again with the next
    /// file the agent reads or changes.
    pub instructions_problem: Option<RemoteInstructionsProblem>,
    /// The agent has done a turn without ever connecting to the tools for the server. It cannot do
    /// anything there.
    pub tools_missed: bool,
    /// Everything the session's agent has started, the oldest first.
    pub operations: Vec<RemoteOperation>,
    /// Commands whose call was answered before they had ended, so that the agent went on without
    /// them. This is not kept when Ora ends.
    pub handed_over: Vec<String>,
    /// Every skill the agent has loaded since Ora started, in no particular order.
    pub skill_loads: Vec<RemoteSkillLoad>,
    /// The agent has results to get but does not go on until the user writes or says so.
    pub waits_for_user: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct ContinueRemoteSessionRequest {
    pub session_id: String,
}

/// Reply without content: the turn is shown by whoever has the session open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct ContinueRemoteSessionResponse {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct ReadRemoteOutputRequest {
    pub session_id: String,
    pub operation_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct ReadRemoteOutputResponse {
    pub output: RemoteOutput,
}

/// What a command has printed so far.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "remote-operation.ts")]
pub enum RemoteOutput {
    /// It never ran.
    None,
    Kept {
        stdout: RemoteStream,
        stderr: RemoteStream,
    },
    /// The server has removed it to save space. The outcome is still valid.
    Removed,
    /// Only the server has it, and it cannot be asked now.
    Unreachable,
    Failed {
        detail: String,
    },
}

/// The end of one of the two streams.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct RemoteStream {
    pub text: String,
    /// There was more before it.
    pub is_cut: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct StopRemoteOperationRequest {
    pub operation_id: String,
    /// Processes to end as well that may not belong to the command. Ignored without a connection.
    pub also: Vec<RemoteProcessRef>,
}

/// One process and no later one with the same number.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct RemoteProcessRef {
    pub pid: u32,
    #[ts(type = "number")]
    pub start_ticks: u64,
}

/// Reply without content: the operation shows whether its end is confirmed yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct StopRemoteOperationResponse {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct ListRunningRemoteOperationsRequest {
    pub scope: RemoteOperationScope,
}

/// What is about to be deleted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "remote-operation.ts")]
pub enum RemoteOperationScope {
    Sessions { session_ids: Vec<String> },
    Connection { id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-operation.ts")]
pub struct ListRunningRemoteOperationsResponse {
    /// Commands that may still run, or have left something running.
    pub operations: Vec<RemoteOperation>,
    /// False if a server cannot be asked now, so that they may have ended by themselves.
    pub is_certain: bool,
}

/// Writes the TypeScript declarations of this module.
pub(crate) fn export(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    RemoteTool::export(config)?;
    RemoteRefusal::export(config)?;
    RemoteCall::export(config)?;
    RemoteSkill::export(config)?;
    RemoteSkillLoad::export(config)?;
    RemoteUploadProgress::export(config)?;
    RemoteSkillState::export(config)?;
    RemoteOperation::export(config)?;
    RemoteOperationSubject::export(config)?;
    RemoteOperationState::export(config)?;
    RemoteCommandEnd::export(config)?;
    RemoteStopReason::export(config)?;
    RemoteUnknownCause::export(config)?;
    RemoteStopRequest::export(config)?;
    RemoteStopRequester::export(config)?;
    RemoteProcess::export(config)?;
    RemoteNews::export(config)?;
    RemoteNewsTopic::export(config)?;
    RemoteMissedCall::export(config)?;
    ListRemoteOperationsRequest::export(config)?;
    RemoteInstructionsProblem::export(config)?;
    ListRemoteOperationsResponse::export(config)?;
    ContinueRemoteSessionRequest::export(config)?;
    ContinueRemoteSessionResponse::export(config)?;
    ReadRemoteOutputRequest::export(config)?;
    ReadRemoteOutputResponse::export(config)?;
    RemoteOutput::export(config)?;
    RemoteStream::export(config)?;
    StopRemoteOperationRequest::export(config)?;
    RemoteProcessRef::export(config)?;
    StopRemoteOperationResponse::export(config)?;
    ListRunningRemoteOperationsRequest::export(config)?;
    RemoteOperationScope::export(config)?;
    ListRunningRemoteOperationsResponse::export(config)?;
    Ok(())
}
