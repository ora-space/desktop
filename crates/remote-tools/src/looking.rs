//! Reading files and searching. Both work while earlier operations are still being looked up.

use std::fmt::Write as _;
use std::time::Duration;

use ora_remote::CallError;
use ora_remote_operations::ReadError;
use ora_remote_protocol::{
    FileSlice, Method, NameQuery, NameTarget, ReadFile, ReadFrom, RemotePath, SearchContents,
    SearchCoverage, SearchNames, SearchPattern, SearchScope, SkippedFiles, StopCause,
};

use crate::Servers;
use crate::arguments::{Continuation, Read, Search, SearchMode};
use crate::call::{Answer, Call, Patience, Step};
use crate::output::{READ_LINES, SEARCH_RESULTS, TEXT_BYTES, beginning};

/// Leaves time for the answer within the call's own limit.
const SEARCH_TIME: Duration = Duration::from_secs(30);

impl<S: Servers> Call<S> {
    pub(crate) async fn read(&self, arguments: Read) -> Step<Answer> {
        let request = ReadFile {
            path: self.path(&arguments.path)?,
            within: None,
            from: match arguments.continue_from {
                Some(Continuation(position)) => ReadFrom::Position(position),
                None => ReadFrom::Line(arguments.start_line.unwrap_or(1).max(1)),
            },
            max_lines: arguments
                .max_lines
                .unwrap_or(READ_LINES)
                .clamp(1, READ_LINES),
            max_bytes: TEXT_BYTES,
        };
        let spec = &self.desk.spec;
        let mut patience = Patience::of(self);
        let slice = loop {
            patience.link().await?;
            let read = self
                .operations
                .read_file(&spec.connection, &spec.session, &request);
            match tokio::time::timeout_at(self.deadline, read).await {
                Ok(Ok(slice)) => break slice,
                Ok(Err(ReadError::Unavailable)) => {}
                Ok(Err(ReadError::Refused(error))) => return Err(Answer::failed(error.message)),
                Err(_) => return Err(too_slow()),
            }
        };
        let answer = Answer::done(describe(&slice)).showing(beginning(&slice.text));
        Ok(self.instruct(&request.path, answer).await)
    }

    pub(crate) async fn search(&self, arguments: Search) -> Step<Answer> {
        let scope = SearchScope {
            path: self.directory(arguments.path.as_deref())?,
            within: None,
            globs: arguments.globs,
            include_ignored: arguments.include_ignored,
        };
        let time_limit_ms = u64::try_from(SEARCH_TIME.as_millis()).unwrap_or(u64::MAX);
        let skip = arguments.skip;
        let (lines, coverage) = match arguments.mode {
            SearchMode::Content => {
                let reply = self
                    .ask(&SearchContents {
                        scope,
                        pattern: SearchPattern::Regex(arguments.pattern),
                        ignore_case: arguments.ignore_case,
                        skip,
                        limit: SEARCH_RESULTS,
                        time_limit_ms,
                    })
                    .await?;
                let lines = reply.matches.iter().map(|found| {
                    let more = if found.shortened { " […]" } else { "" };
                    let path = self.short(&found.path);
                    format!("{path}:{}:{}{more}", found.line, found.text)
                });
                (lines.collect::<Vec<_>>(), reply.coverage)
            }
            SearchMode::Files => {
                let reply = self
                    .ask(&SearchNames {
                        scope,
                        query: NameQuery::Glob(arguments.pattern),
                        target: NameTarget::Any,
                        skip,
                        limit: SEARCH_RESULTS,
                        time_limit_ms,
                    })
                    .await?;
                let paths = reply.paths.iter().map(|path| self.short(path).to_owned());
                (paths.collect(), reply.coverage)
            }
        };
        let listing = listing(&lines, skip, &coverage);
        let shown = beginning(&listing);
        Ok(Answer::done(listing).showing(shown))
    }

    /// Sends a question that can be repeated without harm.
    pub(crate) async fn ask<M: Method>(&self, question: &M) -> Step<M::Reply> {
        let mut patience = Patience::of(self);
        loop {
            let link = patience.link().await?;
            return match tokio::time::timeout_at(self.deadline, link.call(question)).await {
                Ok(Ok(reply)) => Ok(reply),
                Ok(Err(CallError::NotSent(_) | CallError::Lost)) => continue,
                Ok(Err(CallError::Remote(error))) => Err(Answer::failed(error.message)),
                Ok(Err(CallError::UnreadableReply(detail))) => Err(Answer::failed(detail)),
                Err(_) => Err(too_slow()),
            };
        }
    }
}

fn too_slow() -> Answer {
    Answer::failed("The server took too long to answer.")
}

/// The heading says which part it is; the text follows unchanged.
fn describe(slice: &FileSlice) -> String {
    let path = &slice.real_path;
    if slice.size == 0 {
        return format!("{path} is empty.");
    }
    if slice.text.is_empty() {
        return format!("{path} ends before line {}.", slice.start.line.max(1));
    }
    let last = slice.start.line + slice.text.trim_end_matches('\n').matches('\n').count() as u64;
    let more = match slice.next {
        Some(next) => format!(
            ". More follows: call again with continue_from \"{}\"",
            Continuation(next)
        ),
        None => ", to the end of the file".to_owned(),
    };
    let first = slice.start.line;
    format!("{path}, lines {first} to {last}{more}\n{}", slice.text)
}

/// Results with everything that keeps them from being all there are.
fn listing(lines: &[String], skipped: u64, coverage: &SearchCoverage) -> String {
    let mut text = String::new();
    let mut shown = 0_usize;
    for line in lines {
        if text.len() + line.len() > TEXT_BYTES as usize {
            break;
        }
        text.push_str(line);
        text.push('\n');
        shown += 1;
    }
    let is_cut = shown < lines.len() || coverage.stopped == Some(StopCause::Limit);
    let mut notes = String::new();
    if is_cut {
        let next = skipped + shown as u64;
        let _ = writeln!(
            notes,
            "There are more results: call again with skip {next}."
        );
    }
    if coverage.stopped == Some(StopCause::TimeLimit) {
        notes.push_str("The search ran out of time, so results may be missing. Narrow it down.\n");
    }
    for (what, files) in [
        ("files with overlong lines", &coverage.too_large),
        ("binary files", &coverage.binary),
        ("unreadable files or directories", &coverage.unreadable),
    ] {
        notes.push_str(&not_searched(what, files));
    }
    let heading = match (shown, skipped) {
        (0, 0) => "No results.".to_owned(),
        (0, _) => "No more results.".to_owned(),
        (count, 0) => format!("{count} results:"),
        (count, skipped) => format!("{count} results after the first {skipped}:"),
    };
    format!("{heading}\n{text}{notes}")
}

fn not_searched(what: &str, files: &SkippedFiles) -> String {
    if files.count == 0 {
        return String::new();
    }
    let examples: Vec<_> = files.examples.iter().map(RemotePath::as_str).collect();
    format!(
        "Not searched: {} {what}, such as {}\n",
        files.count,
        examples.join(", ")
    )
}
