//! Searching file and directory names.

use crate::helper::error::{invalid, remote_path};
use crate::helper::search::result_limit;
use crate::helper::search::walk::{Scope, Step, skip};
use crate::helper::stop::{Budget, Cancellation};
use globset::GlobBuilder;
use ora_remote_protocol::{
    NameQuery, NameTarget, RemoteError, SearchCoverage, SearchNames, SearchNamesReply, StopCause,
};
use std::path::Path;
use std::time::Instant;

/// Finds paths whose part below the searched directory matches.
pub fn names(
    request: &SearchNames,
    cancellation: &Cancellation,
) -> Result<SearchNamesReply, RemoteError> {
    let budget = Budget {
        cancellation,
        deadline: Instant::now() + request.time_limit(),
    };
    let matches = matcher(&request.query)?;
    let limit = result_limit(request.limit)?;
    let mut scope = Scope::new(&request.scope)?;
    let mut to_skip = request.skip;
    let mut paths = Vec::new();
    let mut coverage = SearchCoverage::default();
    while let Step::Entry(entry) = scope.next(&budget, &mut coverage)? {
        let is_directory = entry.file_type().is_some_and(|kind| kind.is_dir());
        let wanted = match request.target {
            NameTarget::Files => !is_directory,
            NameTarget::Directories => is_directory,
            NameTarget::Any => true,
        };
        let relative = entry
            .path()
            .strip_prefix(&scope.root)
            .unwrap_or(entry.path());
        if !wanted || entry.depth() == 0 || !matches(relative) {
            continue;
        }
        if to_skip > 0 {
            to_skip -= 1;
        } else if paths.len() == limit {
            coverage.stopped = Some(StopCause::Limit);
            break;
        } else {
            match remote_path(entry.path()) {
                Ok(path) => paths.push(path),
                Err(_) => skip(&mut coverage.unreadable, entry.path()),
            }
        }
    }
    Ok(SearchNamesReply { paths, coverage })
}

/// Tests one relative path.
type Matcher = Box<dyn Fn(&Path) -> bool>;

/// Turns a query into a test of relative paths.
fn matcher(query: &NameQuery) -> Result<Matcher, RemoteError> {
    Ok(match query {
        NameQuery::Contains(text) => {
            let text = text.to_lowercase();
            Box::new(move |path| path.to_string_lossy().to_lowercase().contains(&text))
        }
        NameQuery::Glob(pattern) => {
            let glob = GlobBuilder::new(pattern)
                .literal_separator(true)
                .build()
                .map_err(|error| invalid(format!("invalid glob: {error}")))?
                .compile_matcher();
            Box::new(move |path| glob.is_match(path))
        }
    })
}
