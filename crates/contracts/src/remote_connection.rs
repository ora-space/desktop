//! Saved SSH logins to servers, their state, and the questions a login asks.
//!
//! Secrets only travel in one direction, inside [`AnswerRemotePromptRequest`]; no reply or event
//! carries one.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The one way a connection logs in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub enum RemoteLoginMethod {
    Password,
    /// The keys of the SSH configuration, the SSH agent and the default locations.
    AutomaticKey,
    /// Exactly this private key file.
    KeyFile {
        path: String,
    },
}

/// The part of a connection attempt something happened in, in the order they run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub enum RemoteConnectionStep {
    CheckConfig,
    Reach,
    HostKey,
    Login,
    CheckSystem,
    PrepareHelper,
}

/// Why an attempt failed. `RemoteConnectionFailure::detail` holds the technical text, if any.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub enum RemoteFailureReason {
    SshUnavailable,
    ConfigUnreadable,
    /// The SSH configuration names a jump host or a proxy command, which Ora does not support.
    ProxyConfigured,
    /// Ora's own login program does not work; says nothing about the password or the server.
    AskpassUnavailable,
    Internal,
    UnknownHost,
    ConnectionRefused,
    ConnectionTimedOut,
    Unreachable,
    Interrupted,
    HostKeyChanged,
    HostKeyLost,
    PasswordRejected,
    /// The server kept ending the login after the remembered password without a verdict, so Ora
    /// stopped sending it before the account is locked.
    PasswordUnjudged,
    PassphraseRejected,
    AnswerRejected,
    MethodNotOffered,
    KeyNotAccepted,
    KeyNotFound,
    KeyPermissions,
    KeyFormat,
    FurtherVerification,
    InputRequired,
    Cancelled,
    UnsupportedSystem,
    LoginScriptStuck,
    LoginScriptEnded,
    ToolMissing,
    NoSpace,
    NotPermitted,
    StorageFailed,
    UploadDamaged,
    NotExecutable,
    LockFailed,
    HelperIncompatible,
    HelperFailed,
    PreparationTimedOut,
    /// The helper of the previous login is still active; trying again later helps.
    TakeoverBusy,
}

/// One failed attempt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct RemoteConnectionFailure {
    pub step: RemoteConnectionStep,
    pub reason: RemoteFailureReason,
    pub detail: Option<String>,
    /// The same attempt can succeed later without anybody changing anything.
    pub temporary: bool,
}

/// Where a connection stands. Only `connected` allows work on the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub enum RemoteConnectionState {
    Disconnected,
    Connecting,
    AwaitingInput,
    Preparing,
    Connected {
        server: RemoteServer,
    },
    /// The connection was up and is being restored without a limit.
    Reconnecting {
        failure: Option<RemoteConnectionFailure>,
    },
    /// The person has to enter something; `failure` says what was refused, if anything.
    LoginRequired {
        failure: Option<RemoteConnectionFailure>,
    },
    Failed {
        failure: RemoteConnectionFailure,
    },
}

/// Whether the server ends running commands when the connection breaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub enum RemoteLogoutCleanup {
    EndsProcesses,
    KeepsProcesses,
    Unknown,
}

/// What Ora found on the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct RemoteServer {
    pub architecture: String,
    pub kernel: String,
    pub user: String,
    pub home: String,
    /// Where Ora keeps its files on the server.
    pub private_directory: String,
    pub logout_cleanup: RemoteLogoutCleanup,
    /// What the account's login scripts printed, for diagnosis.
    pub login_output: String,
}

/// What a login asks for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "remote-connection.ts")]
pub enum RemotePromptKind {
    /// Confirm the fingerprint of a server seen for the first time.
    HostKey {
        key_kind: String,
        fingerprint: String,
    },
    Password,
    Passphrase,
    /// A prompt Ora does not recognize, shown as it is.
    Other,
}

/// An open question of a login the person started.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct RemotePrompt {
    pub id: String,
    pub kind: RemotePromptKind,
    /// The prompt as `ssh` or the server worded it.
    pub text: String,
    /// "Remember" may be offered. It is off unless the person ticks it.
    pub can_remember: bool,
}

/// Trouble with the remembered password or passphrase that did not stop anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub enum RemoteCredentialNotice {
    /// The login worked but the secret could not be kept.
    NotRemembered,
    /// It is not used any more, but the secure store did not remove it.
    NotRemoved,
}

/// A saved connection and its current state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct RemoteConnection {
    pub id: String,
    pub name: String,
    pub host: String,
    /// Absent when the SSH configuration decides.
    pub port: Option<u16>,
    pub user: String,
    pub login: RemoteLoginMethod,
    /// Absent when the system's `ssh` is used.
    pub ssh_program: Option<String>,
    pub credential_saved: bool,
    pub state: RemoteConnectionState,
    pub prompt: Option<RemotePrompt>,
    pub notice: Option<RemoteCredentialNotice>,
}

/// Lists the connections in the order they were added.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct ListRemoteConnectionsRequest {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct ListRemoteConnectionsResponse {
    pub connections: Vec<RemoteConnection>,
    /// Servers that are only being added. They can be tested and ask questions like the others,
    /// and are gone at the next start of Ora unless they were kept.
    pub drafts: Vec<RemoteConnection>,
}

/// Starts to add a server without contacting it. An unusable address, user name or key path is
/// rejected as an invalid request.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct DraftRemoteConnectionRequest {
    /// The draft this one takes the place of, which is discarded. The server does not have to be
    /// confirmed again if host and port stay the same.
    pub replaces: Option<String>,
    pub name: String,
    pub host: String,
    pub port: Option<u16>,
    pub user: String,
    pub login: RemoteLoginMethod,
    pub ssh_program: Option<String>,
}

/// Changes only the shown name; the connection stays up.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct RenameRemoteConnectionRequest {
    pub id: String,
    pub name: String,
}

/// Changes how the connection logs in and connects anew. A remembered secret that no longer
/// applies is removed.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct SetRemoteLoginRequest {
    pub id: String,
    pub login: RemoteLoginMethod,
    pub ssh_program: Option<String>,
}

/// The change is stored. `credential_removed` is `false` when the secure store did not remove the
/// credential of the previous login; Ora no longer uses it and tries again at its next start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct SetRemoteLoginResponse {
    pub credential_removed: bool,
}

/// Moves the connection to another address of the same machine. Answered after the attempt.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct ChangeRemoteAddressRequest {
    pub id: String,
    pub host: String,
    pub port: Option<u16>,
}

/// Whether the new address was stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub enum ChangeRemoteAddressResponse {
    /// It leads to the same machine. `failure` tells why the login there did not succeed, if so.
    Changed {
        failure: Option<RemoteConnectionFailure>,
    },
    /// The old address stays.
    Kept { failure: RemoteConnectionFailure },
}

/// Names one saved connection.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct RemoteConnectionRequest {
    pub id: String,
}

/// Deletes one saved connection.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct DeleteRemoteConnectionRequest {
    pub id: String,
    /// Also remove what Ora keeps for the connection on the server.
    pub clean_server: bool,
    /// Delete it although projects or sessions still use it. They stay, and nothing can be done
    /// in them any more. Without this such a connection is not deleted and they are listed.
    pub even_if_in_use: bool,
}

/// How far one step of a connection test came.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub enum RemoteTestOutcome {
    Passed,
    Failed,
    /// An earlier step failed.
    NotReached,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct RemoteTestStep {
    pub step: RemoteConnectionStep,
    pub outcome: RemoteTestOutcome,
}

/// Result of going through a real connection step by step. The connection stays up afterwards.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct TestRemoteConnectionResponse {
    pub steps: Vec<RemoteTestStep>,
    pub failure: Option<RemoteConnectionFailure>,
    /// Present when every step passed.
    pub server: Option<RemoteServer>,
}

/// Whether the secure store removed a remembered secret. It is out of use either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct ForgetRemoteCredentialResponse {
    pub removed: bool,
}

/// A project or session that uses a connection and can do nothing without it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "remote-connection.ts")]
pub enum RemoteConnectionDependent {
    Project {
        id: String,
        name: String,
    },
    Session {
        id: String,
        title: Option<String>,
        project_id: String,
        project_name: String,
    },
}

/// The projects and sessions that use a connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct ListRemoteConnectionDependentsResponse {
    pub dependents: Vec<RemoteConnectionDependent>,
}

/// Outcome of deleting a connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "remote-connection.ts")]
pub enum DeleteRemoteConnectionResponse {
    /// `credential_removed` is false when the secure store still holds the unused secret.
    Deleted {
        credential_removed: bool,
        /// Commands that could not be confirmed to have ended.
        may_run: Vec<String>,
    },
    /// Nothing was deleted, because the server was to be cleaned and could not be.
    NotCleaned { problem: RemoteCleaningProblem },
    /// Nothing was changed: these use the connection, and the request did not say to delete it
    /// all the same.
    InUse {
        dependents: Vec<RemoteConnectionDependent>,
    },
}

/// Why the server still has what belongs to a connection.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "remote-connection.ts")]
pub enum RemoteCleaningProblem {
    /// These may still run, so their records stay.
    StillRunning {
        commands: Vec<String>,
        /// How many there are besides whose record cannot be read.
        unreadable: u32,
    },
    /// Not connected, or earlier operations are still being looked up.
    Unavailable,
    Refused {
        detail: String,
    },
}

/// The person's reply to a prompt.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub enum RemotePromptAnswer {
    /// The fingerprint is right.
    Confirm,
    Text {
        value: String,
        remember: bool,
    },
    /// Ends the attempt.
    Cancel,
}

/// Keeps the typed secret out of every log line and error message.
impl std::fmt::Debug for RemotePromptAnswer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Confirm => "Confirm",
            Self::Text { .. } => "Text(..)",
            Self::Cancel => "Cancel",
        })
    }
}

/// Answers an open prompt. A prompt that is no longer open is ignored.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct AnswerRemotePromptRequest {
    pub connection_id: String,
    pub prompt_id: String,
    pub answer: RemotePromptAnswer,
}

/// A reply without content.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-connection.ts")]
pub struct RemoteConnectionAccepted {}

/// Exports the SSH connection DTO family.
pub(crate) fn export(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    RemoteLoginMethod::export(config)?;
    RemoteConnectionStep::export(config)?;
    RemoteFailureReason::export(config)?;
    RemoteConnectionFailure::export(config)?;
    RemoteConnectionState::export(config)?;
    RemoteLogoutCleanup::export(config)?;
    RemoteServer::export(config)?;
    RemotePromptKind::export(config)?;
    RemotePrompt::export(config)?;
    RemoteCredentialNotice::export(config)?;
    RemoteConnection::export(config)?;
    ListRemoteConnectionsRequest::export(config)?;
    ListRemoteConnectionsResponse::export(config)?;
    DraftRemoteConnectionRequest::export(config)?;
    RenameRemoteConnectionRequest::export(config)?;
    SetRemoteLoginRequest::export(config)?;
    SetRemoteLoginResponse::export(config)?;
    ChangeRemoteAddressRequest::export(config)?;
    ChangeRemoteAddressResponse::export(config)?;
    RemoteConnectionRequest::export(config)?;
    RemoteTestOutcome::export(config)?;
    RemoteTestStep::export(config)?;
    TestRemoteConnectionResponse::export(config)?;
    ForgetRemoteCredentialResponse::export(config)?;
    RemoteConnectionDependent::export(config)?;
    ListRemoteConnectionDependentsResponse::export(config)?;
    DeleteRemoteConnectionRequest::export(config)?;
    DeleteRemoteConnectionResponse::export(config)?;
    RemoteCleaningProblem::export(config)?;
    RemotePromptAnswer::export(config)?;
    AnswerRemotePromptRequest::export(config)?;
    RemoteConnectionAccepted::export(config)?;
    Ok(())
}
