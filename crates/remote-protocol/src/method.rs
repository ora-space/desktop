//! The list of methods. Each parameter type names its method and its reply, so neither side can
//! pair them differently.

use crate::{
    AcknowledgeOperation, CancelRequest, CommandProgress, CommitPackage, DirectoryListing,
    EditFile, Empty, FileSlice, FindProjects, FindProjectsReply, GetOperation, Hello, HelloReply,
    ListDirectory, ListOperations, OpenPackage, OpenPackageReply, OperationLookup, OperationPage,
    OperationReport, PackageReady, Ping, ReadFile, RemoveConnection, RemoveConnectionReply,
    Request, SearchContents, SearchContentsReply, SearchNames, SearchNamesReply, Shutdown,
    StartCommand, StatPaths, StatReply, StopCommand, StopReply, UploadChunk, WaitCommand,
    WriteFile,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;

/// Parameters of one method. Implemented only by the types listed in this module; callers use it
/// to send a request and decode the matching reply.
pub trait Method: Serialize + DeserializeOwned {
    /// Name on the wire.
    const NAME: &'static str;
    /// Result when the request succeeds.
    type Reply: Serialize + DeserializeOwned;
}

/// Why a request does not name a call this version understands.
#[derive(Debug, Error)]
pub enum UnknownCall {
    #[error("unknown method {0}")]
    Method(String),
    #[error("invalid parameters: {0}")]
    Parameters(#[from] serde_json::Error),
}

macro_rules! methods {
    ($($params:ident = $name:literal -> $reply:ty;)*) => {
        $(impl Method for $params {
            const NAME: &'static str = $name;
            type Reply = $reply;
        })*

        /// A decoded request, for the helper to match exhaustively.
        #[derive(Clone, Debug, PartialEq)]
        pub enum Call {
            $($params($params),)*
        }

        impl Call {
            /// Decodes the parameters according to the method named by the request.
            pub fn decode(request: Request) -> Result<Self, UnknownCall> {
                match request.method.as_str() {
                    $($name => Ok(Self::$params(serde_json::from_value(request.params)?)),)*
                    _ => Err(UnknownCall::Method(request.method)),
                }
            }
        }
    };
}

methods! {
    Hello = "helper/hello" -> HelloReply;
    Ping = "helper/ping" -> Empty;
    Shutdown = "helper/shutdown" -> Empty;
    CancelRequest = "request/cancel" -> Empty;
    StatPaths = "fs/stat" -> StatReply;
    ReadFile = "fs/read" -> FileSlice;
    ListDirectory = "fs/list" -> DirectoryListing;
    SearchContents = "fs/search_contents" -> SearchContentsReply;
    SearchNames = "fs/search_names" -> SearchNamesReply;
    FindProjects = "fs/find_projects" -> FindProjectsReply;
    EditFile = "fs/edit" -> OperationReport;
    WriteFile = "fs/write" -> OperationReport;
    OpenPackage = "package/open" -> OpenPackageReply;
    UploadChunk = "package/upload" -> Empty;
    CommitPackage = "package/commit" -> PackageReady;
    StartCommand = "command/start" -> OperationReport;
    WaitCommand = "command/wait" -> CommandProgress;
    StopCommand = "command/stop" -> StopReply;
    GetOperation = "operation/get" -> OperationLookup;
    ListOperations = "operation/list" -> OperationPage;
    AcknowledgeOperation = "operation/acknowledge" -> OperationReport;
    RemoveConnection = "connection/remove" -> RemoveConnectionReply;
}
