//! The project's own instructions for agents, read from the server.
//!
//! Agents look for them on this computer, where there is nothing to be found. Ora sends them as
//! text instead: those of the project directory at the start of every context, and those of a
//! directory below it with the first file in there. They are never written to this computer, since
//! some agents follow the paths in such a file.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Mutex;
use std::time::Duration;

use ora_remote::{CallError, HelperLink};
use ora_remote_protocol::{
    ErrorCode, FileStatus, Method, NodeKind, ReadFile, ReadFrom, RemoteError, RemotePath, StatPaths,
};
use thiserror::Error;
use tokio::time::Instant;

use crate::output::{READ_LINES, TEXT_BYTES};
use crate::server::lock;

const NAME: &str = "AGENTS.md";
/// How long the start of a context or an answer may be held up.
pub(crate) const LOOK_TIME: Duration = Duration::from_secs(10);
/// Less than this is not worth beginning with.
const LEAST_BYTES: usize = 1024;
const HEADING: &str = "Instructions of the project for agents, from its server. Follow them. \
     Where they differ, those closest to a file count for it.\n";

/// Why instructions could not be read. The agent gets this text; for the user it is worded by the
/// frontend.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InstructionsProblem {
    #[error("the server cannot be reached")]
    Unreachable,
    #[error("the connection was lost")]
    ConnectionLost,
    #[error("the server took too long to answer")]
    TimedOut,
    #[error("{file}: {}", error.message)]
    File {
        file: RemotePath,
        error: RemoteError,
    },
    /// The server did not look for them, or its answer makes no sense.
    #[error("{0}")]
    Failed(String),
}

/// How much one message or answer can take.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Room {
    bytes: usize,
    lines: usize,
}

impl Room {
    /// In the first message of a context.
    pub(crate) const MESSAGE: Self = Self {
        bytes: 32 * 1024,
        lines: READ_LINES as usize,
    };

    /// What an answer leaves of the size at which agents begin to cut.
    pub(crate) fn beside(answer: &str) -> Self {
        Self {
            bytes: (TEXT_BYTES as usize).saturating_sub(answer.len()),
            lines: (READ_LINES as usize).saturating_sub(answer.lines().count()),
        }
    }

    fn take(&mut self, text: &str) {
        self.bytes = self.bytes.saturating_sub(text.len());
        self.lines = self.lines.saturating_sub(text.lines().count());
    }

    fn is_full(self) -> bool {
        self.bytes < LEAST_BYTES || self.lines == 0
    }
}

/// Tells one state of a file from another without reading it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Version {
    size: u64,
    modified_at_ms: u64,
}

/// What one context of an agent has been told. A new context begins with a new one.
#[derive(Debug, Default)]
pub(crate) struct Instructions {
    /// Also what a call is just reading, so that calls made at the same time do not all bring the
    /// same text.
    known: Mutex<HashMap<RemotePath, Version>>,
    /// Why some of it could not be read at the last attempt.
    problem: Mutex<Option<InstructionsProblem>>,
}

/// Instructions the agent did not know yet.
#[derive(Debug, Default)]
pub(crate) struct Found {
    /// For the agent. Empty if there is nothing to say.
    pub(crate) text: String,
    /// The files it is from.
    pub(crate) files: Vec<RemotePath>,
}

impl Instructions {
    pub(crate) fn problem(&self) -> Option<InstructionsProblem> {
        lock(&self.problem).clone()
    }

    /// The agent did not get these after all.
    pub(crate) fn forget(&self, files: &[RemotePath]) {
        lock(&self.known).retain(|file, _| !files.contains(file));
    }

    /// Reads what applies to a file, or to the project as a whole, and is not known yet.
    ///
    /// What cannot be read is looked for again with the next file.
    pub(crate) async fn look(
        &self,
        link: Option<&HelperLink>,
        project: &RemotePath,
        file: Option<&RemotePath>,
        mut room: Room,
        deadline: Instant,
    ) -> Found {
        let places = places(project, file);
        if places.is_empty() {
            return Found::default();
        }
        let mut found = Found::default();
        let mut problem = None;
        let request = StatPaths {
            paths: places.clone(),
            within: Some(project.clone()),
        };
        let statuses = match ask(link, &request, /*file*/ None, deadline).await {
            Ok(reply) => reply.statuses,
            Err(why) => {
                problem = Some(why);
                Vec::new()
            }
        };
        for (place, status) in places.into_iter().zip(statuses) {
            let version = match status {
                FileStatus::Found(file) if file.kind == NodeKind::File => Version {
                    size: file.size,
                    modified_at_ms: file.modified_at_ms,
                },
                FileStatus::Found(_) => continue,
                FileStatus::Failed(error) if is_absent(error.code) => continue,
                FileStatus::Failed(error) => {
                    problem = Some(InstructionsProblem::File { file: place, error });
                    continue;
                }
            };
            let before = lock(&self.known).insert(place.clone(), version);
            if before == Some(version) {
                continue;
            }
            // Writing to a string cannot fail.
            if room.is_full() {
                let _ = writeln!(
                    found.text,
                    "\n--- {place} ---\n[There is no room for it here. Read it before you go on.]"
                );
            } else {
                let request = ReadFile {
                    path: place.clone(),
                    within: Some(project.clone()),
                    from: ReadFrom::Line(1),
                    max_lines: u32::try_from(room.lines).unwrap_or(READ_LINES),
                    max_bytes: u32::try_from(room.bytes).unwrap_or(TEXT_BYTES),
                };
                let slice = match ask(link, &request, Some(&place), deadline).await {
                    Ok(slice) => slice,
                    Err(why) => {
                        self.forget(std::slice::from_ref(&place));
                        problem = Some(why);
                        continue;
                    }
                };
                room.take(&slice.text);
                let _ = writeln!(found.text, "\n--- {place} ---\n{}", slice.text.trim_end());
                if slice.next.is_some() {
                    let _ = writeln!(found.text, "[Cut here. Read the rest before you go on.]");
                }
            }
            found.files.push(place);
        }
        if !found.text.is_empty() {
            found.text.insert_str(0, HEADING);
        }
        let before = std::mem::replace(&mut *lock(&self.problem), problem.clone());
        // Saying the same with every file would only be noise.
        if let Some(why) = problem.filter(|why| before.as_ref() != Some(why)) {
            let _ = writeln!(
                found.text,
                "The project's instructions for agents ({NAME}) could not be read: {why}. Ora tries \
                 again with the next file you read or change. Tell the user so."
            );
        }
        found
    }
}

/// The places where instructions for a file may be, the project directory first. None for a file
/// outside the project.
fn places(project: &RemotePath, file: Option<&RemotePath>) -> Vec<RemotePath> {
    let root = project.as_str().trim_end_matches('/');
    let below = match file.map(|file| file.as_str().strip_prefix(root)) {
        None => "",
        Some(Some(below)) if below.starts_with('/') => below,
        Some(_) => return Vec::new(),
    };
    let mut directory = root.to_owned();
    let mut places = vec![format!("{directory}/{NAME}")];
    let parents = below.rsplit_once('/').map_or("", |(parents, _)| parents);
    for name in parents.split('/').filter(|name| !name.is_empty()) {
        directory.push('/');
        directory.push_str(name);
        places.push(format!("{directory}/{NAME}"));
    }
    places
        .into_iter()
        .filter_map(|place| RemotePath::new(place).ok())
        // The agent has just seen or written that one.
        .filter(|place| Some(place) != file)
        .collect()
}

/// Nothing is there, or not in the project. Only instructions within the project count.
fn is_absent(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::NotFound | ErrorCode::NotADirectory | ErrorCode::OutsideDirectory
    )
}

/// `file` is what the question is about, unless it is about several.
async fn ask<M: Method>(
    link: Option<&HelperLink>,
    question: &M,
    file: Option<&RemotePath>,
    deadline: Instant,
) -> Result<M::Reply, InstructionsProblem> {
    let link = link.ok_or(InstructionsProblem::Unreachable)?;
    match tokio::time::timeout_at(deadline, link.call(question)).await {
        Ok(Ok(reply)) => Ok(reply),
        Ok(Err(CallError::Remote(error))) => Err(match file {
            Some(file) => InstructionsProblem::File {
                file: file.clone(),
                error,
            },
            None => InstructionsProblem::Failed(error.message),
        }),
        Ok(Err(CallError::NotSent(_) | CallError::Lost)) => {
            Err(InstructionsProblem::ConnectionLost)
        }
        Ok(Err(CallError::UnreadableReply(detail))) => Err(InstructionsProblem::Failed(detail)),
        Err(_) => Err(InstructionsProblem::TimedOut),
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn looks_in_every_directory_on_the_way() -> Result<(), Box<dyn std::error::Error>> {
        let project = RemotePath::new("/srv/shop")?;
        let of = |file: Option<&str>| -> Result<Vec<String>, Box<dyn std::error::Error>> {
            let file = file.map(RemotePath::new).transpose()?;
            let places = places(&project, file.as_ref());
            Ok(places.iter().map(ToString::to_string).collect())
        };
        let root = "/srv/shop/AGENTS.md";
        assert_eq!(of(None)?, [root]);
        assert_eq!(of(Some("/srv/shop/main.rs"))?, [root]);
        assert_eq!(
            of(Some("/srv/shop/web/app/main.ts"))?,
            [
                root,
                "/srv/shop/web/AGENTS.md",
                "/srv/shop/web/app/AGENTS.md"
            ]
        );
        // The agent sees that one anyway.
        assert_eq!(of(Some("/srv/shop/web/AGENTS.md"))?, [root]);
        assert_eq!(of(Some("/srv/shopping/main.rs"))?, [""; 0]);
        assert_eq!(of(Some("/etc/hosts"))?, [""; 0]);
        Ok(())
    }
}
