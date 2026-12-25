//! Searching the lines of text files.

use crate::helper::error::{invalid, remote_path};
use crate::helper::search::lines::{self, Next, Outcome};
use crate::helper::search::result_limit;
use crate::helper::search::walk::{Scope, Step, skip};
use crate::helper::stop::{Budget, Cancellation};
use ora_remote_protocol::{
    MatchLine, RemoteError, SearchContents, SearchContentsReply, SearchCoverage, SearchPattern,
    StopCause,
};
use regex::bytes::{Regex, RegexBuilder};
use rustix::fs::OFlags;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Instant;

/// Most bytes returned of one matching line.
const MAX_TEXT_BYTES: usize = 2000;

/// Finds matching lines, and says which files it could not search.
pub fn contents(
    request: &SearchContents,
    cancellation: &Cancellation,
) -> Result<SearchContentsReply, RemoteError> {
    let budget = Budget {
        cancellation,
        deadline: Instant::now() + request.time_limit(),
    };
    let pattern = compile(request)?;
    let limit = result_limit(request.limit)?;
    let mut scope = Scope::new(&request.scope)?;
    let mut search = Search {
        pattern,
        to_skip: request.skip,
        limit,
        reply: SearchContentsReply {
            matches: Vec::new(),
            coverage: SearchCoverage::default(),
        },
    };
    while let Step::Entry(entry) = scope.next(&budget, &mut search.reply.coverage)? {
        if entry.file_type().is_some_and(|kind| kind.is_file()) {
            search.file(entry.path(), &budget)?;
        }
        if search.reply.coverage.stopped.is_some() {
            break;
        }
    }
    Ok(search.reply)
}

/// Compiles the pattern. A pattern that needs several lines is refused, since it would never
/// match and look like an absence of matches.
fn compile(request: &SearchContents) -> Result<Regex, RemoteError> {
    let several_lines = || invalid("the pattern spans lines; a search looks at single lines");
    let pattern = match &request.pattern {
        SearchPattern::Literal(text) if text.contains('\n') => return Err(several_lines()),
        SearchPattern::Literal(text) => regex::escape(text),
        SearchPattern::Regex(pattern) if names_line_feed(pattern) => return Err(several_lines()),
        SearchPattern::Regex(pattern) => pattern.clone(),
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(request.ignore_case)
        .build()
        .map_err(|error| invalid(format!("invalid pattern: {error}")))
}

/// Whether a regular expression contains a line feed or its escape.
fn names_line_feed(pattern: &str) -> bool {
    let mut characters = pattern.chars();
    while let Some(character) = characters.next() {
        match character {
            '\n' => return true,
            '\\' if characters.next() == Some('n') => return true,
            _ => {}
        }
    }
    false
}

struct Search {
    pattern: Regex,
    to_skip: u64,
    limit: usize,
    reply: SearchContentsReply,
}

/// Why reading a file ended early.
enum Interruption {
    Unreadable,
    Failed(RemoteError),
}

impl From<io::Error> for Interruption {
    fn from(_: io::Error) -> Self {
        Self::Unreadable
    }
}

impl Search {
    /// Searches one file.
    fn file(&mut self, path: &Path, budget: &Budget<'_>) -> Result<(), RemoteError> {
        let coverage = &mut self.reply.coverage;
        let (Ok(name), Ok(file)) = (remote_path(path), open_file(path)) else {
            skip(&mut coverage.unreadable, path);
            return Ok(());
        };
        let mut stopped = None;
        let outcome = lines::for_each(
            file,
            || match budget.is_spent() {
                Ok(false) => Ok(Next::Continue),
                Ok(true) => {
                    coverage.stopped = Some(StopCause::TimeLimit);
                    Ok(Next::Stop)
                }
                Err(error) => Err(Interruption::Failed(error)),
            },
            |line, text| {
                if !self.pattern.is_match(text) {
                    return Next::Continue;
                }
                if self.to_skip > 0 {
                    self.to_skip -= 1;
                    return Next::Continue;
                }
                if self.reply.matches.len() == self.limit {
                    stopped = Some(StopCause::Limit);
                    return Next::Stop;
                }
                let shown = &text[..text.len().min(MAX_TEXT_BYTES)];
                self.reply.matches.push(MatchLine {
                    path: name.clone(),
                    line,
                    text: String::from_utf8_lossy(shown).into_owned(),
                    shortened: shown.len() < text.len(),
                });
                Next::Continue
            },
        );
        match outcome {
            Ok(Outcome::Complete | Outcome::Stopped) => {}
            Ok(Outcome::LongLines) => skip(&mut coverage.too_large, path),
            Ok(Outcome::Binary) => skip(&mut coverage.binary, path),
            Err(Interruption::Unreadable) => skip(&mut coverage.unreadable, path),
            Err(Interruption::Failed(error)) => return Err(error),
        }
        if stopped.is_some() {
            coverage.stopped = stopped;
        }
        Ok(())
    }
}

/// Opens a file found by the walk. Whatever replaced it meanwhile is neither followed nor waited
/// for.
fn open_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::names_line_feed;
    use pretty_assertions::assert_eq;

    #[test]
    fn an_escaped_backslash_is_not_a_line_feed() {
        let patterns = [r"a\nb", "a\nb", r"C:\\new", r"\\\n", r"\d+n"];
        assert_eq!(
            patterns.map(names_line_feed),
            [true, true, false, true, false]
        );
    }
}
