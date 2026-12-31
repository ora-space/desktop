//! Reading, listing and changing files.

use crate::{OperationId, RemoteError, RemotePath, Sha256Digest};
use serde::{Deserialize, Serialize};

/// Reads part of a UTF-8 text file. One reply holds at most
/// [`READ_MAX_LINES`](crate::limits::READ_MAX_LINES) lines and
/// [`READ_MAX_BYTES`](crate::limits::READ_MAX_BYTES) bytes; smaller limits may be named.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ReadFile {
    pub path: RemotePath,
    /// Refuse a path whose real location is outside this directory.
    #[serde(default)]
    pub within: Option<RemotePath>,
    pub from: ReadFrom,
    pub max_lines: u32,
    pub max_bytes: u32,
}

/// Where a read starts.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadFrom {
    /// A line number, counted from 1.
    Line(u64),
    /// The `next` position of an earlier slice; it may lie inside a line.
    Position(TextPosition),
}

/// A byte offset together with the number of the line it lies in.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TextPosition {
    pub byte: u64,
    pub line: u64,
}

/// The part of a file that was read. The returned bytes are `start.byte` up to `next.byte`, or up
/// to `size` when nothing follows, so a caller can tell whether several slices cover the file.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FileSlice {
    /// Path after resolving `..` and symbolic links.
    pub real_path: RemotePath,
    pub text: String,
    /// Where `text` starts; the end of the file when the requested line does not exist.
    pub start: TextPosition,
    /// Where to continue. `None` only when `text` reaches the end of the file.
    pub next: Option<TextPosition>,
    pub size: u64,
    pub modified_at_ms: u64,
    /// Digest of the whole file, even for a partial read. `None` for a file above
    /// [`EDIT_MAX_BYTES`](crate::limits::EDIT_MAX_BYTES), which cannot be edited either.
    pub sha256: Option<Sha256Digest>,
}

/// Looks up several paths at once.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StatPaths {
    pub paths: Vec<RemotePath>,
    #[serde(default)]
    pub within: Option<RemotePath>,
}

/// One status per requested path, in the same order.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StatReply {
    pub statuses: Vec<FileStatus>,
}

/// One path may fail without affecting the others.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Found(FileMetadata),
    Failed(RemoteError),
}

/// Metadata of the object a path finally leads to.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FileMetadata {
    pub real_path: RemotePath,
    pub kind: NodeKind,
    pub size: u64,
    pub modified_at_ms: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    File,
    Directory,
    /// A device, socket or pipe.
    Other,
}

/// Lists one directory, sorted by name.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ListDirectory {
    pub path: RemotePath,
    #[serde(default)]
    pub within: Option<RemotePath>,
    /// Keep only names starting with this text; empty keeps all.
    #[serde(default)]
    pub name_prefix: String,
    pub filter: EntryFilter,
    pub limit: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryFilter {
    All,
    /// Directories, and symbolic links leading to one.
    Directories,
}

/// A listing says itself when it is not complete.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DirectoryListing {
    pub real_path: RemotePath,
    pub entries: Vec<DirectoryEntry>,
    /// Matching entries left out because of `limit`.
    pub beyond_limit: u64,
    /// Entries left out because their names are not UTF-8.
    pub unreadable_names: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DirectoryEntry {
    pub name: String,
    pub kind: EntryKind,
}

/// What a name in a directory is.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    File {
        size: u64,
    },
    /// `accessible` is false when the account may not list it.
    Directory {
        accessible: bool,
    },
    Link(LinkTarget),
    Other,
}

/// Where a symbolic link leads.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkTarget {
    File,
    Directory,
    Other,
    /// Outside the directory the request is limited to.
    Outside,
    /// Missing or not reachable for the account.
    Broken,
}

/// Replaces one piece of text in an existing file. It must occur exactly once.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct EditFile {
    pub operation: OperationId,
    pub path: RemotePath,
    /// Project directory; the receipt says whether the real path lies outside it.
    pub project: RemotePath,
    /// Digest of the file as it was last read.
    pub expected: Sha256Digest,
    /// Real path of the file that was read. If `path` leads anywhere else when the content is put
    /// in place, the edit is refused, whatever is there. `None`, as from an earlier version of
    /// Ora, compares the content only.
    #[serde(default)]
    pub expected_path: Option<RemotePath>,
    pub old_text: String,
    pub new_text: String,
}

/// Creates a file, or replaces the whole content of an existing one. Missing parent directories
/// are created.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WriteFile {
    pub operation: OperationId,
    pub path: RemotePath,
    pub project: RemotePath,
    pub expected: ExpectedContent,
    /// The same as [`EditFile::expected_path`].
    #[serde(default)]
    pub expected_path: Option<RemotePath>,
    pub content: String,
}

/// What must be at the path when the content is put in place; anything else refuses the write.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpectedContent {
    Absent,
    Digest(Sha256Digest),
}
