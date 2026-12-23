//! Requests, their single reply, and the notifications the helper sends on its own.

use crate::{EndedCommand, Method};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Correlates a reply with its request inside one stream. Ora never reuses one while the request
/// is still open.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct RequestId(pub u64);

/// One request from Ora. Method and parameters stay untyped here so that a helper can answer a
/// method it does not know instead of losing the stream.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Request {
    pub id: RequestId,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl Request {
    /// Builds the request of one method; the reply is decoded with [`Response::decode`].
    pub fn new<M: Method>(id: RequestId, params: &M) -> Result<Self, serde_json::Error> {
        Ok(Self {
            id,
            method: M::NAME.to_owned(),
            params: serde_json::to_value(params)?,
        })
    }
}

/// The only reply to one request.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Response {
    pub id: RequestId,
    pub result: Result<Value, RemoteError>,
}

impl Response {
    /// Decodes the reply of the method the request named.
    pub fn decode<M: Method>(self) -> Result<Result<M::Reply, RemoteError>, serde_json::Error> {
        match self.result {
            Ok(value) => serde_json::from_value(value).map(Ok),
            Err(error) => Ok(Err(error)),
        }
    }
}

/// Everything the helper sends.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperMessage {
    Response(Response),
    Notification(Notification),
}

/// Sent without a request. A notification may be lost with the stream, so it only announces what
/// a query would also answer.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "event", content = "data")]
pub enum Notification {
    /// The helper is up and waits for the previous helper to let go of the connection. The reply
    /// to [`Hello`](crate::Hello) follows within
    /// [`TAKEOVER_TIMEOUT`](crate::limits::TAKEOVER_TIMEOUT).
    WaitingForTakeover,
    /// A command ended, or the last process it left behind did.
    CommandEnded(Box<EndedCommand>),
    /// Added by a later protocol version; receivers skip it, whatever data it carries.
    Unrecognized,
}

impl<'de> Deserialize<'de> for Notification {
    /// Written by hand because `#[serde(other)]` refuses an unknown event that carries data.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Event {
            event: String,
            #[serde(default)]
            data: Value,
        }
        let Event { event, data } = Event::deserialize(deserializer)?;
        match event.as_str() {
            "waiting_for_takeover" => Ok(Self::WaitingForTakeover),
            "command_ended" => serde_json::from_value(data)
                .map(Self::CommandEnded)
                .map_err(D::Error::custom),
            _ => Ok(Self::Unrecognized),
        }
    }
}

/// A refused or failed request.
///
/// For a write or a command, an error reply means this request started nothing: once an operation
/// is registered, its result is always an
/// [`OperationReport`](crate::OperationReport), failures included.
#[derive(Clone, Debug, Deserialize, Eq, Error, PartialEq, Serialize)]
#[error("{message}")]
pub struct RemoteError {
    pub code: ErrorCode,
    /// English explanation with the path or limit concerned.
    pub message: String,
}

impl RemoteError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// What went wrong, for callers that act on it.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Malformed parameters, or a value outside the documented range.
    InvalidRequest,
    UnknownMethod,
    /// The request came before the reply to [`Hello`](crate::Hello), or after the connection's
    /// record was removed.
    NotReady,
    /// The private directory cannot be created or written.
    PrivateDirectoryUnusable,
    /// Taking the connection's lock failed. This is not "held by someone else": the helper cannot
    /// give its guarantees here and does nothing.
    LockFailed,
    /// The lock stayed held by another process; nothing was done.
    LockBusy,
    /// A newer helper took over this connection; this one no longer acts.
    Superseded,
    /// The operation id is already registered with other content.
    OperationConflict,
    /// The id has no record here.
    OperationNotFound,
    /// The record of the operation exists but cannot be read any more, for example after a disk
    /// failure. The operation may have been executed, and is never executed again.
    RecordDamaged,
    /// The operation has no final result yet, so it cannot be acknowledged.
    OperationUnfinished,
    /// Too little space for another write or command, after removing acknowledged output.
    InsufficientSpace,
    NotFound,
    PermissionDenied,
    NotAFile,
    NotADirectory,
    /// The path leads outside the directory the request is limited to.
    OutsideDirectory,
    /// The file is binary or not UTF-8.
    NotText,
    TooLarge,
    /// The file no longer has the content the request was based on.
    FileChanged,
    /// The text to replace does not occur.
    TextNotFound,
    /// The text to replace occurs more than once.
    TextNotUnique,
    /// A file to be created exists already.
    AlreadyExists,
    /// A command was asked to stop before it started.
    Stopped,
    Cancelled,
    /// Too many requests are open at once.
    Overloaded,
    UploadNotFound,
    /// Uploaded content does not match its manifest.
    ContentMismatch,
    /// Any other failure of the server's file system or process interface.
    Io,
    /// Added by a later protocol version.
    #[serde(other)]
    Unrecognized,
}
