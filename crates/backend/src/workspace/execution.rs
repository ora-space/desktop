//! Where a Workspace's files live and its commands run.
//!
//! Everything that touches project content asks here first. The answer comes from the Workspace
//! location alone, so neither a client nor an Agent can redirect it, and a remote Workspace never
//! resolves to a local path: an unreachable server is an error, not a reason to work locally.

use crate::{BackendError, ErrorClassification};
use ora_contracts::{EmptyErrorParams, PublicError};
use ora_domain::{RemoteConnectionId, RemotePath, WorkspaceLocation};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use thiserror::Error;

/// The one place a Workspace's file and command operations happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceExecution {
    /// A directory on this computer, as recorded; whether it exists is checked when it is used.
    Local(PathBuf),
    /// A directory on a server.
    Remote(RemoteWorkspace),
}

/// Identifies one project directory on one server.
///
/// Carries the connection's identity only. The server's name and address belong to the connection,
/// so they can change without this value going stale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteWorkspace {
    pub connection_id: RemoteConnectionId,
    pub root: RemotePath,
}

impl WorkspaceExecution {
    /// Reads the execution location recorded for a Workspace.
    pub(crate) fn from_location(location: WorkspaceLocation) -> Result<Self, BackendError> {
        match location {
            WorkspaceLocation::LocalFilesystem { path } => Ok(Self::Local(PathBuf::from(path))),
            WorkspaceLocation::Ssh {
                connection_id,
                path,
            } => Ok(Self::Remote(RemoteWorkspace {
                connection_id,
                root: path,
            })),
            // No execution location exists for plugin-provided targets.
            WorkspaceLocation::RemoteTarget { .. } => Err(location_unsupported()),
        }
    }

    /// Returns the local directory, refusing a Workspace whose files are elsewhere.
    ///
    /// Operations that only exist for local projects call this before doing anything else, so the
    /// refusal has no side effect.
    pub(crate) fn require_local(self) -> Result<PathBuf, BackendError> {
        match self {
            Self::Local(path) => Ok(path),
            Self::Remote(_) => Err(location_unsupported()),
        }
    }
}

/// Reports an operation this kind of Workspace does not offer.
///
/// A conflict rather than an invalid request: the request is well formed and would succeed on a
/// local project. It is deliberately neither "not a Git repository" nor "unavailable", which would
/// send the user to create a repository on the server or to look for a broken connection.
pub(crate) fn location_unsupported() -> BackendError {
    BackendError::new(
        ErrorClassification::Conflict,
        PublicError::WorkspaceLocationUnsupported(EmptyErrorParams {}),
        "operation is not supported for this workspace location",
    )
}

/// Reports work in a project whose SSH connection was deleted. The project and its sessions stay
/// so that they can be read, and this is all that can be said about its server from then on.
pub(crate) fn connection_deleted() -> BackendError {
    BackendError::new(
        ErrorClassification::Conflict,
        PublicError::RemoteConnectionDeleted(EmptyErrorParams {}),
        "the SSH connection of this project was deleted",
    )
}

/// The result of one request to a server.
pub type RemoteFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, RemoteExecutionError>> + Send + 'a>>;

/// Performs work on servers over connections that are already logged in.
///
/// Implemented by the remote connection owner; the Workspace layer depends only on this trait and
/// knows nothing about SSH or the wire protocol. Implementations must not log in, prompt, or fall
/// back to local files: without a usable connection every method returns
/// [`RemoteExecutionError::Disconnected`].
///
/// Methods taking a [`RemoteWorkspace`] accept paths relative to its root and must enforce the
/// boundary on the server after resolving symbolic links, because only the server can see where a
/// link leads. Dropping a returned future abandons the request.
///
/// The object is shared behind `Arc<dyn _>` so the composition root can choose the implementation
/// without making the whole backend generic.
pub trait RemoteExecutor: Send + Sync + 'static {
    /// Confirms that a directory exists and can be listed. `path` is what a person entered: absolute,
    /// or below the home directory when it starts with `~`.
    ///
    /// Whether the directory may become a project is for the caller to decide.
    fn resolve_directory<'a>(
        &'a self,
        connection_id: &'a RemoteConnectionId,
        path: &'a str,
    ) -> RemoteFuture<'a, ConfirmedDirectory>;

    /// Lists the directories below any directory of the server whose names start with a prefix.
    fn browse_directories<'a>(
        &'a self,
        connection_id: &'a RemoteConnectionId,
        path: &'a str,
        name_prefix: &'a str,
    ) -> RemoteFuture<'a, BrowsedDirectory>;

    /// Looks for project directories in the usual places of the server, within a few seconds.
    fn find_projects<'a>(
        &'a self,
        connection_id: &'a RemoteConnectionId,
    ) -> RemoteFuture<'a, FoundProjects>;

    /// Lists the immediate entries of one project directory.
    fn list_directory<'a>(
        &'a self,
        workspace: &'a RemoteWorkspace,
        relative_path: &'a str,
    ) -> RemoteFuture<'a, RemoteDirectory>;

    /// Reads one whole UTF-8 file, refusing it instead of truncating when it exceeds `max_bytes`.
    fn read_text_file<'a>(
        &'a self,
        workspace: &'a RemoteWorkspace,
        relative_path: &'a str,
        max_bytes: u64,
    ) -> RemoteFuture<'a, RemoteTextFile>;

    /// Searches file names or contents below the project directory.
    fn search<'a>(
        &'a self,
        workspace: &'a RemoteWorkspace,
        query: &'a RemoteSearchQuery,
    ) -> RemoteFuture<'a, RemoteSearchResults>;
}

/// A directory the server confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmedDirectory {
    /// The path as entered where possible, so a link such as `current` keeps following its target
    /// instead of being pinned to where it led on the day the project was added.
    pub path: RemotePath,
    /// Where the path leads now, with every link resolved by the server.
    pub real_path: RemotePath,
}

/// Directories to choose a project from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowsedDirectory {
    /// The directory that was listed.
    pub path: RemotePath,
    /// Names, each with whether the login user may list it.
    pub directories: Vec<(String, bool)>,
    /// Matching directories the server left out.
    pub omitted: u64,
}

/// Directories that look like projects, nearest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundProjects {
    pub paths: Vec<RemotePath>,
    /// The search ended early, so there may be more.
    pub incomplete: bool,
}

/// The immediate entries of one directory on a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteDirectory {
    pub entries: Vec<RemoteEntry>,
    /// Entries the server left out, so a long directory is not mistaken for a complete one.
    pub omitted: u64,
}

/// One directory entry on a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
    /// Final path component.
    pub name: String,
    pub kind: RemoteEntryKind,
    pub is_symbolic_link: bool,
}

/// What an entry is after following a symbolic link, and why it cannot be opened if it cannot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteEntryKind {
    File,
    Directory,
    /// A directory the login user may not list. It is not an empty directory.
    InaccessibleDirectory,
    /// A symbolic link leading outside the project directory.
    OutsideWorkspace,
    /// A broken link, or something that is neither a file nor a directory.
    Other,
}

/// One whole text file read from a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTextFile {
    pub content: String,
    /// Changes whenever the content changes.
    pub version: String,
    pub size_bytes: u64,
}

/// Selects what a search compares and how much it may return.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSearchQuery {
    pub text: String,
    pub target: RemoteSearchTarget,
    pub max_matches: usize,
}

impl RemoteSearchQuery {
    /// Tells whether a content search ignores case. Upper case in the text asks for an exact
    /// match, as in local projects.
    pub fn ignores_case(&self) -> bool {
        !self.text.chars().any(char::is_uppercase)
    }
}

/// Selects file paths or file contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteSearchTarget {
    Files,
    Contents,
}

/// Matches found on a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSearchResults {
    pub matches: Vec<RemoteSearchMatch>,
    /// Whether part of the project was skipped or the search stopped early, so absence from
    /// `matches` proves nothing.
    pub incomplete: bool,
}

/// One search hit, with a path relative to the project directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteSearchMatch {
    File {
        path: String,
    },
    /// A matching line; `line` counts from one.
    Line {
        path: String,
        line: u32,
        text: String,
    },
}

/// Why a server request produced no result. Each cause is shown to the user differently.
#[derive(Debug, Error)]
pub enum RemoteExecutionError {
    #[error("remote connection is not available")]
    Disconnected,
    #[error("remote path is not usable: {0}")]
    InvalidPath(String),
    #[error("remote path was not found")]
    NotFound,
    #[error("remote path is not a directory")]
    NotDirectory,
    #[error("remote path is not a regular file")]
    NotFile,
    #[error("remote path is not accessible to the login user")]
    PermissionDenied,
    #[error("remote path leads outside the project directory")]
    OutsideWorkspace,
    #[error("remote file exceeds the size limit")]
    TooLarge,
    #[error("remote file is not UTF-8 text")]
    NotText,
    #[error("remote request failed")]
    Failed(#[source] Box<dyn std::error::Error + Send + Sync>),
}
