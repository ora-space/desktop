//! Shared wire contract between Ora and the remote helper it runs on a server.
//!
//! Ora and `ora-remote-helper` compile against this one definition of the frames, the methods
//! and the meaning of every operation state and error. The crate performs no file access, starts
//! no process and knows no transport: Ora carries the frames over one `ssh` process, tests carry
//! them over plain pipes. It has no notion of agents, models, tool protocols or approvals.

mod command;
mod files;
mod frame;
mod identity;
mod layout;
pub mod limits;
mod message;
mod method;
mod operation;
mod package;
mod search;
mod session;

pub use command::{
    CommandMode, CommandProgress, InvalidTimeout, OutputChunk, OutputFrom, StartCommand,
    StopCommand, StopReply, WaitCommand,
};
pub use files::{
    DirectoryEntry, DirectoryListing, EditFile, EntryFilter, EntryKind, ExpectedContent,
    FileMetadata, FileSlice, FileStatus, LinkTarget, ListDirectory, NodeKind, ReadFile, ReadFrom,
    StatPaths, StatReply, TextPosition, WriteFile,
};
pub use frame::{
    FrameError, JSON_FRAME_TYPE, MAX_FRAME_LENGTH, encode_frame, read_frame, write_frame,
};
#[cfg(feature = "tokio")]
pub use frame::{read_frame_async, write_frame_async};
pub use identity::{
    Bytes, ComputerId, ConnectionId, Epoch, InvalidIdentity, InvalidRemotePath, OperationId,
    RecordId, RemotePath, Sha256Digest, UploadId,
};
pub use layout::{HELPER_BINARY_NAME, HELPER_VERSIONS_DIRECTORY, PRIVATE_DIRECTORY};
pub use message::{
    ErrorCode, HelperMessage, Notification, RemoteError, Request, RequestId, Response,
};
pub use method::{Call, Method, UnknownCall};
pub use operation::{
    AcknowledgeOperation, EndStatus, EndedCommand, GetOperation, ListOperations, OperationLookup,
    OperationOutcome, OperationPage, OperationReport, OperationState, OperationSubject,
    ProcessEvidence, ProcessRef, RemoteProcess, RemoteProcesses, RemoveConnection,
    RemoveConnectionReply, StopReason, TextChange, UnreadableOperation, WriteReceipt,
};
pub use package::{
    CommitPackage, InvalidManifest, OpenPackage, OpenPackageReply, PackageFile, PackageManifest,
    PackageReady, UploadChunk,
};
pub use search::{
    FindProjects, FindProjectsReply, MatchLine, NameQuery, NameTarget, SearchContents,
    SearchContentsReply, SearchCoverage, SearchNames, SearchNamesReply, SearchPattern, SearchScope,
    SkippedFiles, StopCause,
};
pub use session::{
    CancelRequest, Empty, Hello, HelloReply, LogoutCleanup, Ping, ProtocolRange, ProtocolVersion,
    Ready, RecordIdentity, SUPPORTED_PROTOCOLS, ServerInfo, Shutdown, negotiate,
};
