//! What each session's agent has seen of which files. It is held in memory only: after a restart
//! of Ora files are read again before they are changed, which is always safe.
//!
//! Files are named by their real path, so different spellings and links lead to the same entry.

use std::collections::HashMap;

use ora_domain::SessionId;
use ora_remote_protocol::{
    ExpectedContent, FileSlice, OperationId, RemotePath, Sha256Digest, TextPosition, WriteReceipt,
};

/// A part of a file the agent has not seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gap {
    /// Reading on from here fills it.
    pub from: TextPosition,
    /// `None` when it reaches the end of the file.
    pub to: Option<TextPosition>,
}

#[derive(Debug, Default)]
pub(crate) struct Reads {
    sessions: HashMap<SessionId, Context>,
    /// Counts contexts, so that what an earlier one asked for is not credited to its successor.
    contexts: u64,
    /// Changes whose result is not known yet, with the context that asked for them.
    changes: HashMap<OperationId, (SessionId, u64, Change)>,
}

/// What one agent context of a session knows.
#[derive(Debug)]
struct Context {
    number: u64,
    files: HashMap<String, Seen>,
}

#[derive(Debug)]
struct Seen {
    digest: Sha256Digest,
    /// Parts in order, neither overlapping nor touching. An end of `None` is the end of the file.
    parts: Vec<(TextPosition, Option<TextPosition>)>,
}

#[derive(Debug, Clone)]
pub(crate) enum Change {
    Edit {
        replaced: Sha256Digest,
    },
    /// The agent wrote all of it, so it knows all of it.
    Write,
}

const START: TextPosition = TextPosition { byte: 0, line: 1 };

impl Reads {
    /// The number of the session's current context. Whoever begins something remembers it, so that
    /// a context that comes meanwhile is not taken for the one that asked.
    pub(crate) fn context(&mut self, session: &SessionId) -> u64 {
        self.current(session).number
    }

    /// Starts over: a new context has seen nothing.
    pub(crate) fn forget(&mut self, session: &SessionId) {
        self.sessions.remove(session);
    }

    fn current(&mut self, session: &SessionId) -> &mut Context {
        let contexts = &mut self.contexts;
        self.sessions.entry(session.clone()).or_insert_with(|| {
            *contexts += 1;
            Context {
                number: *contexts,
                files: HashMap::new(),
            }
        })
    }

    /// Notes a part that was handed to the agent. Another digest than before means that the file
    /// changed, so what was seen earlier no longer counts.
    pub(crate) fn saw(&mut self, session: &SessionId, context: u64, slice: &FileSlice) {
        let current = self.current(session);
        let Some(digest) = slice.sha256.clone().filter(|_| current.number == context) else {
            return;
        };
        let path = slice.real_path.to_string();
        let is_whole = slice.start.byte == 0 && slice.next.is_none();
        match current.files.get_mut(&path) {
            Some(seen) if seen.digest == digest => seen.add(slice.start, slice.next),
            // Behind the end of a file there is nothing to see of it, unless it is empty.
            _ if slice.text.is_empty() && !is_whole => {}
            _ => {
                let mut seen = Seen::nothing_of(digest);
                seen.add(slice.start, slice.next);
                current.files.insert(path, seen);
            }
        }
    }

    /// What the given context has seen of a file. A context that is over has seen nothing.
    fn seen(&self, session: &SessionId, context: u64, real_path: &RemotePath) -> Option<&Seen> {
        let current = self.sessions.get(session)?;
        let is_current = current.number == context;
        is_current.then(|| current.files.get(real_path.as_str()))?
    }

    /// The content an edit may replace. `None` if the context never read the file.
    pub(crate) fn digest(
        &self,
        session: &SessionId,
        context: u64,
        real_path: &RemotePath,
    ) -> Option<Sha256Digest> {
        let seen = self.seen(session, context, real_path)?;
        Some(seen.digest.clone())
    }

    /// The content that may be replaced as a whole, or what has to be read before.
    pub(crate) fn whole(
        &self,
        session: &SessionId,
        context: u64,
        real_path: &RemotePath,
    ) -> Result<ExpectedContent, Vec<Gap>> {
        let Some(seen) = self.seen(session, context, real_path) else {
            return Err(vec![Gap {
                from: START,
                to: None,
            }]);
        };
        let gaps = seen.gaps();
        if gaps.is_empty() {
            Ok(ExpectedContent::Digest(seen.digest.clone()))
        } else {
            Err(gaps)
        }
    }

    /// Changes whose result is awaited.
    #[cfg(test)]
    pub(crate) fn awaited(&self) -> usize {
        self.changes.len()
    }

    /// Notes a change that is about to be sent.
    pub(crate) fn begin(
        &mut self,
        session: &SessionId,
        context: u64,
        operation: OperationId,
        change: Change,
    ) {
        self.changes
            .insert(operation, (session.clone(), context, change));
    }

    /// Follows a change of the agent's own, so that it need not read the file again. `receipt` is
    /// `None` if nothing was written or nobody knows. Then the old digest stays, and the server
    /// refuses the next change should the file differ from it.
    pub(crate) fn finish(&mut self, operation: &OperationId, receipt: Option<&WriteReceipt>) {
        let (Some((session, number, change)), Some(receipt)) =
            (self.changes.remove(operation), receipt)
        else {
            return;
        };
        let context = self.current(&session);
        if context.number != number {
            return;
        }
        let path = receipt.real_path.to_string();
        let digest = receipt.sha256.clone();
        match change {
            Change::Write => {
                context.files.insert(path, Seen::all_of(digest));
            }
            Change::Edit { replaced } => {
                // A read may have shown the new content already.
                if let Some(seen) = context.files.get_mut(&path)
                    && seen.digest == replaced
                {
                    // Positions moved, so parts say nothing any more unless they are everything.
                    *seen = if seen.gaps().is_empty() {
                        Seen::all_of(digest)
                    } else {
                        Seen::nothing_of(digest)
                    };
                }
            }
        }
    }
}

impl Seen {
    fn nothing_of(digest: Sha256Digest) -> Self {
        Self {
            digest,
            parts: Vec::new(),
        }
    }

    fn all_of(digest: Sha256Digest) -> Self {
        Self {
            digest,
            parts: vec![(START, None)],
        }
    }

    fn add(&mut self, start: TextPosition, end: Option<TextPosition>) {
        if end.is_some_and(|end| end.byte <= start.byte) {
            return;
        }
        self.parts.push((start, end));
        self.parts.sort_by_key(|(start, _)| start.byte);
        let mut joined: Vec<(TextPosition, Option<TextPosition>)> = Vec::new();
        for (start, end) in self.parts.drain(..) {
            match joined.last_mut().map(|(_, end)| end) {
                Some(last) if last.is_none_or(|last| start.byte <= last.byte) => {
                    if let Some(known) = *last
                        && end.is_none_or(|end| end.byte > known.byte)
                    {
                        *last = end;
                    }
                }
                _ => joined.push((start, end)),
            }
        }
        self.parts = joined;
    }

    fn gaps(&self) -> Vec<Gap> {
        let mut gaps = Vec::new();
        let mut seen_to = Some(START);
        for (start, end) in &self.parts {
            if let Some(from) = seen_to
                && from.byte < start.byte
            {
                gaps.push(Gap {
                    from,
                    to: Some(*start),
                });
            }
            seen_to = *end;
        }
        if let Some(from) = seen_to {
            gaps.push(Gap { from, to: None });
        }
        gaps
    }
}

#[cfg(test)]
#[path = "reads_tests.rs"]
mod tests;
