//! Walking the searched directory, and counting what could not be looked at.

use crate::helper::error::{invalid, remote_path};
use crate::helper::files::open;
use crate::helper::stop::Budget;
use ignore::overrides::{Override, OverrideBuilder};
use ignore::{DirEntry, Walk, WalkBuilder};
use ora_remote_protocol::{
    RemoteError, RemotePath, SearchCoverage, SearchScope, SkippedFiles, StopCause,
};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Skipped files named in a reply; the rest is only counted.
const MAX_EXAMPLES: usize = 5;

/// The entries of one scope in path order.
pub struct Scope {
    /// Real path of the searched directory or file.
    pub root: PathBuf,
    entries: Walk,
}

/// What comes next in a walk.
pub enum Step {
    Entry(DirEntry),
    /// The walk is over, or the time is.
    End,
}

impl Scope {
    pub fn new(scope: &SearchScope) -> Result<Self, RemoteError> {
        let opened = open(&scope.path, scope.within.as_ref())?;
        // A search of nothing must not look like a search without matches.
        if opened.metadata.is_dir() {
            std::fs::read_dir(opened.directory()?).map_err(|error| opened.failure(&error))?;
        } else {
            opened.read_file()?;
        }
        let root = opened.real_path;
        let globs = globs(&root, &scope.globs)?;
        let respect = !scope.include_ignored;
        let entries = WalkBuilder::new(&root)
            .hidden(false)
            .follow_links(false)
            .parents(respect)
            .ignore(respect)
            .git_ignore(respect)
            .git_global(respect)
            .git_exclude(respect)
            .require_git(false)
            .sort_by_file_name(OsStr::cmp)
            .filter_entry(move |entry| {
                let is_directory = entry.file_type().is_some_and(|kind| kind.is_dir());
                let excluded = (is_directory && entry.file_name() == ".git")
                    || globs.matched(entry.path(), is_directory).is_ignore();
                entry.depth() == 0 || !excluded
            })
            .build();
        Ok(Self { root, entries })
    }

    /// Advances the walk, recording entries that cannot be read and a used up time limit.
    pub fn next(
        &mut self,
        budget: &Budget<'_>,
        coverage: &mut SearchCoverage,
    ) -> Result<Step, RemoteError> {
        loop {
            if budget.is_spent()? {
                coverage.stopped = Some(StopCause::TimeLimit);
                return Ok(Step::End);
            }
            match self.entries.next() {
                Some(Ok(entry)) => return Ok(Step::Entry(entry)),
                Some(Err(error)) => {
                    skip(
                        &mut coverage.unreadable,
                        failed_path(&error).unwrap_or(&self.root),
                    );
                }
                None => return Ok(Step::End),
            }
        }
    }
}

/// Compiles the globs of a scope. They only narrow a search: a file that an ignore file excludes
/// stays excluded even when a glob names it.
fn globs(root: &Path, patterns: &[String]) -> Result<Override, RemoteError> {
    let mut builder = OverrideBuilder::new(root);
    for pattern in patterns {
        builder
            .add(pattern)
            .map_err(|error| invalid(format!("invalid glob: {error}")))?;
    }
    builder
        .build()
        .map_err(|error| invalid(format!("invalid globs: {error}")))
}

/// Counts something that was not searched.
pub fn skip(skipped: &mut SkippedFiles, path: &Path) {
    skipped.count += 1;
    if skipped.examples.len() < MAX_EXAMPLES {
        let shown = remote_path(path).ok();
        // A name that is not UTF-8 is still worth showing, even if it cannot be used as a path.
        let shown = shown.or_else(|| RemotePath::new(path.to_string_lossy()).ok());
        skipped.examples.extend(shown);
    }
}

/// The path a walk error is about.
fn failed_path(error: &ignore::Error) -> Option<&Path> {
    match error {
        ignore::Error::WithPath { path, .. } => Some(path),
        ignore::Error::WithDepth { err, .. } | ignore::Error::WithLineNumber { err, .. } => {
            failed_path(err)
        }
        ignore::Error::Partial(errors) => errors.iter().find_map(failed_path),
        _ => None,
    }
}
