//! Searching contents and names, and finding project directories. Every reply states what it did
//! not cover, so that "no match" is never confused with "not searched".

use crate::{RemotePath, limits};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Where to search. `.git` directories are never entered and symbolic links are not followed.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SearchScope {
    /// A directory, or a single file for a content search.
    pub path: RemotePath,
    #[serde(default)]
    pub within: Option<RemotePath>,
    /// Glob patterns relative to `path`; a leading `!` excludes. Empty means everything.
    #[serde(default)]
    pub globs: Vec<String>,
    /// Also search what `.gitignore` and similar files exclude.
    #[serde(default)]
    pub include_ignored: bool,
}

/// Searches the lines of text files. Matches come in path order, so `skip` pages through them.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SearchContents {
    pub scope: SearchScope,
    pub pattern: SearchPattern,
    #[serde(default)]
    pub ignore_case: bool,
    #[serde(default)]
    pub skip: u64,
    pub limit: u32,
    pub time_limit_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchPattern {
    Literal(String),
    Regex(String),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SearchContentsReply {
    pub matches: Vec<MatchLine>,
    pub coverage: SearchCoverage,
}

/// One matching line.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MatchLine {
    pub path: RemotePath,
    pub line: u64,
    pub text: String,
    /// The line is longer than what `text` holds.
    pub shortened: bool,
}

/// Searches file and directory names. Results come in path order, so `skip` pages through them.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SearchNames {
    pub scope: SearchScope,
    pub query: NameQuery,
    pub target: NameTarget,
    #[serde(default)]
    pub skip: u64,
    pub limit: u32,
    pub time_limit_ms: u64,
}

/// How a path relative to the searched directory is matched.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NameQuery {
    /// The relative path contains the text, ignoring case.
    Contains(String),
    /// The relative path matches a glob.
    Glob(String),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NameTarget {
    Files,
    Directories,
    Any,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SearchNamesReply {
    pub paths: Vec<RemotePath>,
    pub coverage: SearchCoverage,
}

/// What a search did not look at. A search is complete only when nothing was skipped and it was
/// not stopped.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct SearchCoverage {
    /// Files with a line too long to search.
    pub too_large: SkippedFiles,
    pub binary: SkippedFiles,
    /// Files and directories that could not be read.
    pub unreadable: SkippedFiles,
    /// Why the search ended before covering its scope.
    pub stopped: Option<StopCause>,
}

impl SearchCoverage {
    /// Whether "no match" can be trusted for the whole scope.
    pub fn is_complete(&self) -> bool {
        *self == Self::default()
    }
}

/// How many were skipped, with the first few by name.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct SkippedFiles {
    pub count: u64,
    pub examples: Vec<RemotePath>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopCause {
    /// `limit` was reached; continue with a larger `skip`.
    Limit,
    TimeLimit,
}

/// Finds directories that look like projects, for choosing one. Hidden directories,
/// `node_modules`, other file systems and unreadable directories are left out by design.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FindProjects {
    /// Directories to start from; missing ones are ignored.
    pub roots: Vec<RemotePath>,
    /// A directory containing an entry with one of these names is a project.
    pub markers: Vec<String>,
    pub max_depth: u32,
    pub limit: u32,
    pub time_limit_ms: u64,
}

/// Found directories, nearest first.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FindProjectsReply {
    pub projects: Vec<RemotePath>,
    pub stopped: Option<StopCause>,
}

impl SearchContents {
    /// The requested time limit, bounded so that a search never outlives its caller's patience.
    pub fn time_limit(&self) -> Duration {
        bounded(self.time_limit_ms)
    }
}

impl SearchNames {
    /// See [`SearchContents::time_limit`].
    pub fn time_limit(&self) -> Duration {
        bounded(self.time_limit_ms)
    }
}

impl FindProjects {
    /// See [`SearchContents::time_limit`].
    pub fn time_limit(&self) -> Duration {
        bounded(self.time_limit_ms)
    }
}

/// Applies the same ceiling as other blocking calls.
fn bounded(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds).min(limits::WAIT_MAX)
}
