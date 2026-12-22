//! Line-oriented JSONL reading shared by Claude Code session files and subagent transcripts.
//!
//! The agent that owns the file may be appending to it while Ora reads. Readers therefore only
//! hand out lines terminated by a newline, so a partially written tail never reaches a parser.
//! Lines move as bytes until they are known to be complete: a tail window may start inside a
//! multi-byte character, and one corrupted record must be skipped like any other malformed
//! line rather than failing the whole harness list.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::Value;

use crate::SessionStoreError;

/// A read-only handle on one JSONL file, tracking how many bytes have been consumed.
pub(super) struct JsonlFile {
    reader: BufReader<File>,
    /// Set when a tail window's fragment skip consumed the whole window without reaching a
    /// newline: the window held only a partial line, so the reader yields end of file rather
    /// than letting a caller read appended bytes mid-line as a standalone record (P2-5).
    tail_exhausted: bool,
}

/// One outcome of a bounded complete-line read ([`JsonlFile::read_complete_line_bounded`]).
/// The stop reason lets a scanner decide in the same pass whether it consumed the whole
/// file, instead of re-reading past its budget to probe for unread records (root ADR D6).
pub(super) enum CompleteLine<'a> {
    /// A complete decodable line; `read` counts every byte consumed to reach it, skipped
    /// malformed lines included.
    Line { read: usize, text: &'a str },
    /// End of file: no complete line remains unread. An in-flight trailing fragment (no
    /// newline yet) may have been consumed without being handed out.
    End,
    /// The byte budget stopped the read before end of file: complete lines may remain
    /// unread, so stats derived from the scan are a lower bound.
    Budget,
}

impl JsonlFile {
    /// Opens `path` read-only.
    pub(super) fn open(path: &Path) -> Result<Self, SessionStoreError> {
        let file = File::open(path).map_err(|source| SessionStoreError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(Self {
            reader: BufReader::new(file),
            tail_exhausted: false,
        })
    }

    /// Opens `path` as a tail window of at most `window_bytes`, starting at the first complete
    /// line inside the window; smaller files are opened whole. Returns whether bytes were
    /// dropped and how many fragment bytes the open discarded inside the window, so callers
    /// can charge them against their read budget. The one-byte boundary probe sits outside
    /// the window and is not charged.
    pub(super) fn open_tail(
        path: &Path,
        window_bytes: u64,
    ) -> Result<(Self, bool, u64), SessionStoreError> {
        Self::open_tail_inner(path, window_bytes, || {})
    }

    /// Tail open with a test hook between the boundary probe and the fragment skip, so the
    /// skip's window bound can be exercised against a file that grows mid-open.
    #[cfg(test)]
    pub(super) fn open_tail_with_hook(
        path: &Path,
        window_bytes: u64,
        before_fragment_skip: impl FnOnce(),
    ) -> Result<(Self, bool, u64), SessionStoreError> {
        Self::open_tail_inner(path, window_bytes, before_fragment_skip)
    }

    fn open_tail_inner(
        path: &Path,
        window_bytes: u64,
        before_fragment_skip: impl FnOnce(),
    ) -> Result<(Self, bool, u64), SessionStoreError> {
        let mut file = File::open(path).map_err(|source| SessionStoreError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let len = file
            .metadata()
            .map_err(|source| SessionStoreError::Io {
                path: path.to_path_buf(),
                source,
            })?
            .len();
        if len <= window_bytes {
            return Ok((
                Self {
                    reader: BufReader::new(file),
                    tail_exhausted: false,
                },
                false,
                0,
            ));
        }
        let start = len - window_bytes;
        // Inspect the byte just before `start` to tell whether the window begins on a line
        // boundary. After reading that one byte, the cursor sits at `start`: if it was `\n`,
        // the line beginning at `start` is complete and must be kept; otherwise `start` fell
        // mid-line (possibly mid-UTF-8 character) and that fragment is skipped as raw bytes.
        file.seek(SeekFrom::Start(start - 1))
            .map_err(|source| SessionStoreError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        let mut preceding = [0u8; 1];
        file.read_exact(&mut preceding)
            .map_err(|source| SessionStoreError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        let mut reader = BufReader::new(file);
        before_fragment_skip();
        let mut skipped = 0u64;
        let mut tail_exhausted = false;
        if preceding[0] != b'\n' {
            // Bound the fragment skip by the window: a window made entirely of one incomplete
            // line yields no records instead of chasing a newline past the window, so
            // concurrent appends can never extend the open itself (root ADR D6). The scratch
            // buffer stays chunk-sized: discarding a fragment never allocates its full size.
            let mut chunk = Vec::with_capacity(8192);
            let mut budget = window_bytes;
            let mut found_newline = false;
            while budget > 0 {
                chunk.clear();
                let read = reader
                    .by_ref()
                    .take(budget.min(8192))
                    .read_until(b'\n', &mut chunk)
                    .map_err(|source| SessionStoreError::Io {
                        path: path.to_path_buf(),
                        source,
                    })?;
                if read == 0 {
                    break;
                }
                skipped = skipped.saturating_add(read as u64);
                budget = budget.saturating_sub(read as u64);
                if chunk.last() == Some(&b'\n') {
                    found_newline = true;
                    break;
                }
            }
            // The whole window was consumed without a newline: the reader sits mid-line at
            // the window's end. The window held no complete line, so yield end of file —
            // otherwise a caller reading without a byte budget would read appended bytes from
            // mid-line as a partial-line record and continue past the window (P2-5).
            tail_exhausted = !found_newline && budget == 0;
        }
        Ok((
            Self {
                reader,
                tail_exhausted,
            },
            true,
            skipped,
        ))
    }

    /// Reports whether the open handle still has bytes past the current read position.
    ///
    /// Used when a caller's byte budget reaches exactly zero: an exact EOF is not truncation,
    /// while a concurrently appended record leaves unread bytes and conservatively reports it.
    pub(super) fn has_unread_bytes(&mut self, path: &Path) -> Result<bool, SessionStoreError> {
        if self.tail_exhausted {
            return Ok(false);
        }
        self.reader
            .fill_buf()
            .map(|buffer| !buffer.is_empty())
            .map_err(|source| SessionStoreError::Io {
                path: path.to_path_buf(),
                source,
            })
    }

    /// Reports the file's current length from the open handle rather than the path, so an
    /// external agent deleting or renaming the file mid-scan cannot fail the read with a path
    /// lookup error while the open handle still holds the content (circus#2309).
    pub(super) fn metadata_len(&self, path: &Path) -> Result<u64, SessionStoreError> {
        self.reader
            .get_ref()
            .metadata()
            .map(|metadata| metadata.len())
            .map_err(|source| SessionStoreError::Io {
                path: path.to_path_buf(),
                source,
            })
    }

    /// Reads the next complete line into `buffer` and returns it with the number of bytes
    /// read to reach it, lines skipped on the way included, or `None` at end of file or once
    /// `max_bytes` would be exceeded. A final line without a newline is not returned: the
    /// agent may still be writing it. A line that is not valid UTF-8 is skipped the way a
    /// malformed record is, so one corrupted line never fails the scan (root ADR D6).
    /// `u64::MAX` lifts the limit for transcript reads, which run inside their own byte cap.
    /// Callers that need to know WHY the read stopped use [`Self::read_complete_line_bounded`].
    pub(super) fn read_complete_line<'a>(
        &mut self,
        path: &Path,
        buffer: &'a mut Vec<u8>,
        max_bytes: u64,
    ) -> Result<Option<(usize, &'a str)>, SessionStoreError> {
        match self.read_complete_line_bounded(path, buffer, max_bytes)? {
            CompleteLine::Line { read, text } => Ok(Some((read, text))),
            CompleteLine::End | CompleteLine::Budget => Ok(None),
        }
    }

    /// Reads raw lines into `buffer` until one is complete and decodable, reporting every
    /// skipped line's bytes with the line that follows, and distinguishing end of file from
    /// a budget stop so a scanner can decide exactness in the same pass (root ADR D6).
    ///
    /// Reads are strictly bounded by `take(remaining)` so a single oversized line can never
    /// read or allocate past `max_bytes`. A trailing fragment without a newline only proves
    /// end of file when the read stopped short of the budget: a fragment that filled the
    /// whole remaining budget may be an oversized line with complete records past it.
    pub(super) fn read_complete_line_bounded<'a>(
        &mut self,
        path: &Path,
        buffer: &'a mut Vec<u8>,
        max_bytes: u64,
    ) -> Result<CompleteLine<'a>, SessionStoreError> {
        match self.read_decodable_line(path, buffer, max_bytes)? {
            // The buffer was only reported complete once it held valid UTF-8; a second
            // failure is unreachable and would read as end of file rather than a scan error.
            LineRead::Line(read) => match std::str::from_utf8(buffer) {
                Ok(text) => Ok(CompleteLine::Line { read, text }),
                Err(_) => Ok(CompleteLine::End),
            },
            LineRead::End => Ok(CompleteLine::End),
            LineRead::Budget => Ok(CompleteLine::Budget),
        }
    }

    fn read_decodable_line(
        &mut self,
        path: &Path,
        buffer: &mut Vec<u8>,
        max_bytes: u64,
    ) -> Result<LineRead, SessionStoreError> {
        // A tail window whose fragment skip exhausted the window mid-line holds no complete
        // record: yield end of file instead of reading appended bytes from mid-line (P2-5).
        if self.tail_exhausted {
            return Ok(LineRead::End);
        }
        let mut skipped = 0usize;
        let mut remaining = max_bytes;
        loop {
            if remaining == 0 {
                return Ok(LineRead::Budget);
            }
            buffer.clear();
            let read = self
                .reader
                .by_ref()
                .take(remaining)
                .read_until(b'\n', buffer)
                .map_err(|source| SessionStoreError::Io {
                    path: path.to_path_buf(),
                    source,
                })?;
            if read == 0 {
                return Ok(LineRead::End);
            }
            if buffer.last() != Some(&b'\n') {
                // No newline: either end of file mid-line (an in-flight write) or the
                // budget cut an oversized line. Only the former proves nothing complete
                // remains; the latter must not claim exactness.
                return Ok(if read as u64 == remaining {
                    LineRead::Budget
                } else {
                    LineRead::End
                });
            }
            if std::str::from_utf8(buffer).is_ok() {
                return Ok(LineRead::Line(skipped.saturating_add(read)));
            }
            skipped = skipped.saturating_add(read);
            remaining = remaining.saturating_sub(read as u64);
        }
    }
}

/// Internal stop outcome of [`JsonlFile::read_decodable_line`], without the buffer borrow.
enum LineRead {
    Line(usize),
    End,
    Budget,
}

/// Parses one JSONL line into a JSON value, returning `None` for blank or malformed lines.
pub(super) fn parse_line(line: &str) -> Option<Value> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str::<Value>(trimmed).ok()
}

#[cfg(test)]
mod tests {
    use super::{CompleteLine, JsonlFile};
    use crate::SessionStoreError;
    use pretty_assertions::assert_eq;

    /// Every complete line a tail window yields, read through a shared byte buffer.
    fn lines(path: &std::path::Path, window_bytes: u64) -> Result<Vec<String>, SessionStoreError> {
        let (mut file, _, _) = JsonlFile::open_tail(path, window_bytes)?;
        let mut buffer = Vec::new();
        let mut lines = Vec::new();
        while let Some((_, line)) = file.read_complete_line(path, &mut buffer, u64::MAX)? {
            lines.push(line.trim_end().to_owned());
        }
        Ok(lines)
    }

    /// A tail window that starts inside a multi-byte character still yields every complete
    /// line after it: the fragment is skipped as bytes, never decoded.
    #[test]
    fn tail_window_starting_mid_character_yields_complete_lines() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("cjk.jsonl");
        // Each line is 300 CJK characters (900 bytes) plus a newline: 901 bytes.
        let line = format!("{}\n", "中".repeat(300));
        let body = line.repeat(20);
        std::fs::write(&path, &body).unwrap();
        // 1002 bytes from the end lands inside the 19th line's characters (offset 800 of 901,
        // two bytes into a character), not on a line boundary or a newline.
        let window = 1002;
        let start = body.len() - window as usize;
        assert_ne!(start % 901, 0, "window must not start on a line boundary");
        assert!(std::str::from_utf8(&body.as_bytes()[start..start + 3]).is_err());

        // The cut line is dropped whole; only the one complete line after it is returned.
        let lines = lines(&path, window).unwrap();
        assert_eq!(lines.len(), 1);
        assert!(lines.iter().all(|line| line == &"中".repeat(300)));
    }

    /// A line that is not valid UTF-8 is skipped like a malformed one; the lines around it
    /// still read and the scan never fails. The bytes spent on the skipped line are reported
    /// with the line that follows, so a caller's byte budget sees them (root ADR D6).
    #[test]
    fn undecodable_line_is_skipped_not_fatal() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("mixed.jsonl");
        let mut body = Vec::new();
        body.extend_from_slice(b"{\"a\":1}\n");
        body.extend_from_slice(&[0xFF, 0xFE, 0xFD, b'\n']);
        body.extend_from_slice(b"{\"a\":2}\n");
        std::fs::write(&path, &body).unwrap();

        let mut file = JsonlFile::open(&path).unwrap();
        let mut buffer = Vec::new();
        let mut read = Vec::new();
        while let Some((len, line)) = file
            .read_complete_line(&path, &mut buffer, u64::MAX)
            .unwrap()
        {
            read.push((len, line.trim_end().to_owned()));
        }
        assert_eq!(
            read,
            vec![
                (8usize, "{\"a\":1}".to_owned()),
                (12, "{\"a\":2}".to_owned())
            ]
        );
    }

    /// Skipping bad lines spends the caller's budget: once `max_bytes` has gone to skipped
    /// lines the read stops as if at end of file, so a file made only of bad lines never runs
    /// to its end on every list (root ADR D6).
    #[test]
    fn skipped_lines_spend_the_byte_budget() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("bad.jsonl");
        let mut body = Vec::new();
        for _ in 0..8 {
            body.extend_from_slice(&[0xFF; 999]);
            body.push(b'\n');
        }
        body.extend_from_slice(b"{\"a\":1}\n");
        std::fs::write(&path, &body).unwrap();

        // Four bad lines exhaust a 3500-byte budget before the good line is reached.
        let mut file = JsonlFile::open(&path).unwrap();
        let mut buffer = Vec::new();
        assert_eq!(
            file.read_complete_line(&path, &mut buffer, 3_500).unwrap(),
            None
        );
        // Without a limit the good line arrives with every skipped byte counted.
        let mut file = JsonlFile::open(&path).unwrap();
        let (read, line) = file
            .read_complete_line(&path, &mut buffer, u64::MAX)
            .unwrap()
            .expect("good line");
        assert_eq!((read, line.trim_end()), (8 * 1000 + 8, "{\"a\":1}"));
    }

    /// A final line without its newline is an in-flight write and is not handed out.
    #[test]
    fn trailing_fragment_without_newline_is_not_returned() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("partial.jsonl");
        std::fs::write(&path, b"{\"a\":1}\n{\"a\":2").unwrap();
        assert_eq!(
            lines(&path, u64::MAX).unwrap(),
            vec!["{\"a\":1}".to_owned()]
        );
    }

    /// When the tail window lands directly on the start of a line (the byte before `len - window`
    /// is `\n`), that line is complete and must be preserved rather than dropped.
    #[test]
    fn tail_window_starting_at_line_boundary_preserves_first_line() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("exact.jsonl");
        let body = "{\"a\":1}\n{\"a\":2}\n{\"a\":3}\n";
        std::fs::write(&path, body).unwrap();

        // Each line is 8 bytes; a 16-byte tail window starts right at `{"a":2}\n`.
        let (mut exact, truncated, _) = JsonlFile::open_tail(&path, 16).unwrap();
        assert!(truncated);
        let mut buffer = Vec::new();
        let mut exact_lines = Vec::new();
        while let Some((_, line)) = exact
            .read_complete_line(&path, &mut buffer, u64::MAX)
            .unwrap()
        {
            exact_lines.push(line.trim_end().to_owned());
        }
        assert_eq!(
            exact_lines,
            vec!["{\"a\":2}".to_owned(), "{\"a\":3}".to_owned()]
        );

        // One byte shorter lands mid-line (`{"a":2}` cut at `{`), so only `{"a":3}` survives.
        assert_eq!(lines(&path, 15).unwrap(), vec!["{\"a\":3}".to_owned()]);
    }

    /// A single line larger than the remaining byte budget is never read past the budget,
    /// bounding both I/O and buffer allocation.
    #[test]
    fn oversized_line_never_reads_past_byte_budget() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("huge-line.jsonl");
        let first = "{\"a\":1}\n";
        let huge = format!("{{\"text\":\"{}\"}}\n", "x".repeat(64 * 1024));
        let trailing = "{\"a\":2}\n";
        std::fs::write(&path, format!("{first}{huge}{trailing}")).unwrap();

        let budget = 256u64;
        let mut file = JsonlFile::open(&path).unwrap();
        let mut buffer = Vec::new();
        let (read_first, line) = file
            .read_complete_line(&path, &mut buffer, budget)
            .unwrap()
            .expect("first small line fits in budget");
        assert_eq!(read_first, first.len());
        assert_eq!(line.trim_end(), "{\"a\":1}");

        // The second line is 64 KiB; the remaining budget must cap the read and return `None`.
        let remaining = budget - read_first as u64;
        assert_eq!(
            file.read_complete_line(&path, &mut buffer, remaining)
                .unwrap(),
            None
        );
        assert!(
            buffer.len() as u64 <= remaining,
            "buffer grew to {} bytes past remaining budget {remaining}",
            buffer.len()
        );
    }

    /// The byte budget is inclusive at its boundary: a line whose length exactly equals the
    /// remaining budget is still handed out, and one byte less stops the read.
    #[test]
    fn line_exactly_at_the_remaining_budget_is_returned() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("exact-budget.jsonl");
        let first = "{\"a\":1}\n";
        let second = "{\"a\":2}\n";
        std::fs::write(&path, format!("{first}{second}")).unwrap();

        // A fresh read whose whole budget equals the first line's length returns that line.
        let mut file = JsonlFile::open(&path).unwrap();
        let mut buffer = Vec::new();
        let (read, line) = file
            .read_complete_line(&path, &mut buffer, first.len() as u64)
            .unwrap()
            .expect("a line exactly at the budget must be returned");
        assert_eq!((read, line.trim_end()), (first.len(), "{\"a\":1}"));

        // One byte short of that line cannot complete it.
        let mut file = JsonlFile::open(&path).unwrap();
        assert_eq!(
            file.read_complete_line(&path, &mut buffer, first.len() as u64 - 1)
                .unwrap(),
            None
        );

        // The remaining budget after the first line is inclusive as well: a caller that spent
        // part of its budget still reads a line that exactly fills what is left.
        let mut file = JsonlFile::open(&path).unwrap();
        let (read_first, _) = file
            .read_complete_line(&path, &mut buffer, 2 * first.len() as u64)
            .unwrap()
            .expect("first line");
        let remaining = 2 * first.len() as u64 - read_first as u64;
        assert_eq!(remaining, second.len() as u64);
        let (read_second, line) = file
            .read_complete_line(&path, &mut buffer, remaining)
            .unwrap()
            .expect("a line exactly filling the remaining budget must be returned");
        assert_eq!((read_second, line.trim_end()), (second.len(), "{\"a\":2}"));
    }

    /// The tail open reports the fragment bytes it discarded inside the window, so callers
    /// can charge them against their read budget. The boundary probe sits outside the window
    /// and is not charged.
    #[test]
    fn tail_open_reports_the_skipped_fragment_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        // 27 bytes: "a"*10 + \n (0..=10), "b"*10 + \n (11..=21), "c"*4 + \n (22..=26).
        let mut body = String::new();
        body.push_str(&"a".repeat(10));
        body.push('\n');
        body.push_str(&"b".repeat(10));
        body.push('\n');
        body.push_str(&"cccc");
        body.push('\n');
        std::fs::write(&path, body).unwrap();

        // Window starts exactly on the line boundary at 11: no fragment is discarded.
        let (mut file, truncated, skipped) = JsonlFile::open_tail(&path, 16).unwrap();
        assert!(truncated);
        assert_eq!(skipped, 0);
        let mut buffer = Vec::new();
        let mut lines = Vec::new();
        while let Some((_, line)) = file
            .read_complete_line(&path, &mut buffer, u64::MAX)
            .unwrap()
        {
            lines.push(line.trim_end().to_owned());
        }
        assert_eq!(lines, vec!["b".repeat(10), "cccc".to_owned()]);

        // Window starts mid-line at 12: the 10-byte fragment through the newline is discarded.
        let (mut file, truncated, skipped) = JsonlFile::open_tail(&path, 15).unwrap();
        assert!(truncated);
        assert_eq!(skipped, 10);
        let mut lines = Vec::new();
        while let Some((_, line)) = file
            .read_complete_line(&path, &mut buffer, u64::MAX)
            .unwrap()
        {
            lines.push(line.trim_end().to_owned());
        }
        assert_eq!(lines, vec!["cccc".to_owned()]);

        // A file opened whole consumes nothing at open.
        let (_, truncated, skipped) = JsonlFile::open_tail(&path, 27).unwrap();
        assert!(!truncated);
        assert_eq!(skipped, 0);
    }

    /// A window made entirely of one incomplete line discards at most the window bytes and
    /// yields no records: the fragment skip never chases a newline past the window.
    #[test]
    fn tail_fragment_skip_is_bounded_by_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inflight.jsonl");
        // An in-flight line with no newline yet; the window lies entirely inside it.
        std::fs::write(&path, "a".repeat(100)).unwrap();
        let (mut file, truncated, skipped) = JsonlFile::open_tail(&path, 10).unwrap();
        assert!(truncated);
        assert_eq!(skipped, 10);
        let mut buffer = Vec::new();
        assert!(
            file.read_complete_line(&path, &mut buffer, u64::MAX)
                .unwrap()
                .is_none()
        );
    }

    /// The fragment skip stays bounded by the window even when a newline lands past the
    /// window between the open and the skip: the growth hook completes the in-flight line
    /// after the boundary probe, and the skip must still discard exactly the window bytes
    /// instead of chasing the new newline to the file's end.
    #[test]
    fn tail_fragment_skip_stays_bounded_when_the_file_grows_mid_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("growing.jsonl");
        std::fs::write(&path, "a".repeat(100)).unwrap();
        let grown = path.clone();
        let (mut file, truncated, skipped) = JsonlFile::open_tail_with_hook(&path, 10, move || {
            // The agent finishes the line and starts another, all past the window.
            let mut body = std::fs::read(&grown).unwrap();
            body.extend_from_slice("a".repeat(900).as_bytes());
            body.push(b'\n');
            body.extend_from_slice(b"{\"a\":1}\n");
            std::fs::write(&grown, body).unwrap();
        })
        .unwrap();
        assert!(truncated);
        // Exactly the window bytes are discarded; the skip never reads to the new newline.
        assert_eq!(skipped, 10);
        // The window lay entirely inside the unfinished line, so it held no complete record.
        // Even a caller reading without a byte budget must get end of file, never the appended
        // mid-line remainder as a partial record (P2-5).
        let mut buffer = Vec::new();
        let mut lines = Vec::new();
        while let Some((_, line)) = file
            .read_complete_line(&path, &mut buffer, u64::MAX)
            .unwrap()
        {
            lines.push(line.trim_end().to_owned());
        }
        assert!(
            lines.is_empty(),
            "a window exhausted mid-line yields no records"
        );
    }

    /// P2-5 regression at the shared-reader level: a tail window that lies entirely inside one
    /// unfinished line, with the writer appending during the open, must not hand a caller a
    /// partial-line record even when the caller reads without subtracting the discarded fragment,
    /// so the reader itself yields end of file once the window is exhausted mid-line.
    #[test]
    fn tail_window_exhausted_mid_line_yields_eof_even_with_unlimited_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("partial.jsonl");
        // One unfinished line longer than the window; the window is entirely inside it.
        std::fs::write(&path, "x".repeat(500)).unwrap();
        let grown = path.clone();
        let (mut file, truncated, skipped) =
            JsonlFile::open_tail_with_hook(&path, 100, move || {
                // The writer completes the long line and adds a fresh record, all past the
                // window, while the open is in flight.
                let mut body = std::fs::read(&grown).unwrap();
                body.extend_from_slice("x".repeat(500).as_bytes());
                body.push(b'\n');
                body.extend_from_slice(b"{\"late\":true}\n");
                std::fs::write(&grown, body).unwrap();
            })
            .unwrap();
        assert!(truncated);
        assert_eq!(skipped, 100);
        // Unlimited read (the Claude/Pi tail-window shape) still yields nothing: no partial
        // line, no data past the window.
        let mut buffer = Vec::new();
        assert!(
            file.read_complete_line(&path, &mut buffer, u64::MAX)
                .unwrap()
                .is_none()
        );
    }

    /// The fragment's newline landing exactly on the window's last byte (budget hits zero AND
    /// a newline was found) leaves the reader on a line boundary, still usable — not exhausted.
    /// Pins the `!found_newline` half of the exhaustion condition: a refactor to
    /// `tail_exhausted = budget == 0` would wrongly yield end of file here.
    #[test]
    fn tail_fragment_newline_at_window_end_keeps_the_reader_usable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("boundary.jsonl");
        // One line longer than the window; its newline is the file's (and window's) last byte.
        std::fs::write(&path, format!("{}\n", "a".repeat(15))).unwrap();
        let grown = path.clone();
        let (mut file, truncated, skipped) = JsonlFile::open_tail_with_hook(&path, 10, move || {
            // A fresh complete record is appended past the window while the open is in
            // flight; the skip ends exactly on the window's final newline.
            let mut body = std::fs::read(&grown).unwrap();
            body.extend_from_slice(b"{\"next\":1}\n");
            std::fs::write(&grown, body).unwrap();
        })
        .unwrap();
        assert!(truncated);
        assert_eq!(skipped, 10);
        // The reader landed on a line boundary, so the appended complete record still reads.
        let mut buffer = Vec::new();
        let (read, line) = file
            .read_complete_line(&path, &mut buffer, u64::MAX)
            .unwrap()
            .expect("the reader must remain usable after a newline at the window end");
        assert_eq!(line.trim_end(), "{\"next\":1}");
        assert_eq!(read, 11);
    }

    /// The bounded reader reports WHY it stopped: end of file (with or without an in-flight
    /// trailing fragment) is distinct from a budget stop, so a scanner can decide exactness
    /// in the same pass instead of re-reading past its budget.
    #[test]
    fn bounded_reader_reports_end_versus_budget() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stops.jsonl");
        let mut buffer = Vec::new();

        // Clean end of file after the last complete line.
        std::fs::write(&path, "{\"a\":1}\n").unwrap();
        let mut file = JsonlFile::open(&path).unwrap();
        assert!(matches!(
            file.read_complete_line_bounded(&path, &mut buffer, u64::MAX)
                .unwrap(),
            CompleteLine::Line { .. }
        ));
        assert!(matches!(
            file.read_complete_line_bounded(&path, &mut buffer, u64::MAX)
                .unwrap(),
            CompleteLine::End
        ));

        // An in-flight trailing fragment short of the budget still proves end of file.
        std::fs::write(&path, "{\"a\":1}\n{\"a\":2").unwrap();
        let mut file = JsonlFile::open(&path).unwrap();
        assert!(matches!(
            file.read_complete_line_bounded(&path, &mut buffer, u64::MAX)
                .unwrap(),
            CompleteLine::Line { .. }
        ));
        assert!(matches!(
            file.read_complete_line_bounded(&path, &mut buffer, u64::MAX)
                .unwrap(),
            CompleteLine::End
        ));

        // A fragment that fills the whole remaining budget may be an oversized line with
        // complete records past it: the stop is a budget stop, never a claim of exactness.
        let mut file = JsonlFile::open(&path).unwrap();
        assert!(matches!(
            file.read_complete_line_bounded(&path, &mut buffer, u64::MAX)
                .unwrap(),
            CompleteLine::Line { .. }
        ));
        // The trailing fragment `{"a":2` is 6 bytes: a 6-byte budget fills exactly.
        assert!(matches!(
            file.read_complete_line_bounded(&path, &mut buffer, 6)
                .unwrap(),
            CompleteLine::Budget
        ));

        // A complete line larger than the remaining budget is cut mid-line: budget stop.
        std::fs::write(&path, format!("{{\"a\":1}}\n{}\n", "x".repeat(100))).unwrap();
        let mut file = JsonlFile::open(&path).unwrap();
        assert!(matches!(
            file.read_complete_line_bounded(&path, &mut buffer, u64::MAX)
                .unwrap(),
            CompleteLine::Line { .. }
        ));
        assert!(matches!(
            file.read_complete_line_bounded(&path, &mut buffer, 50)
                .unwrap(),
            CompleteLine::Budget
        ));

        // A zero remaining budget is a budget stop without any read.
        let mut file = JsonlFile::open(&path).unwrap();
        assert!(matches!(
            file.read_complete_line_bounded(&path, &mut buffer, 0)
                .unwrap(),
            CompleteLine::Budget
        ));

        // Skipped undecodable lines that exhaust the budget stop as a budget stop; the same
        // lines followed by end of file stop as end of file.
        let mut body = Vec::new();
        for _ in 0..4 {
            body.extend_from_slice(&[0xff, 0xfe, b'\n']);
        }
        std::fs::write(&path, &body).unwrap();
        let mut file = JsonlFile::open(&path).unwrap();
        assert!(matches!(
            file.read_complete_line_bounded(&path, &mut buffer, 12)
                .unwrap(),
            CompleteLine::Budget
        ));
        let mut file = JsonlFile::open(&path).unwrap();
        assert!(matches!(
            file.read_complete_line_bounded(&path, &mut buffer, 13)
                .unwrap(),
            CompleteLine::End
        ));

        // A short NON-UTF-8 trailing fragment is the same in-flight shape: end of file,
        // not a budget stop and not a fatal scan error.
        let mut body = b"{\"a\":1}\n".to_vec();
        body.extend_from_slice(&[0xff, 0xfe]);
        std::fs::write(&path, &body).unwrap();
        let mut file = JsonlFile::open(&path).unwrap();
        assert!(matches!(
            file.read_complete_line_bounded(&path, &mut buffer, u64::MAX)
                .unwrap(),
            CompleteLine::Line { .. }
        ));
        assert!(matches!(
            file.read_complete_line_bounded(&path, &mut buffer, u64::MAX)
                .unwrap(),
            CompleteLine::End
        ));
    }
}
