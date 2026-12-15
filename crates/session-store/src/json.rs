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

use crate::{MAX_TRANSCRIPT_FILE_BYTES, SessionStoreError};

/// A read-only handle on one JSONL file, tracking how many bytes have been consumed.
pub(super) struct JsonlFile {
    reader: BufReader<File>,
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
        })
    }

    /// Opens `path` for transcript reading under the byte cap (root ADR D6): files larger than
    /// [`MAX_TRANSCRIPT_FILE_BYTES`] are read as a tail window starting at the first complete
    /// line inside the window. Returns whether older bytes were dropped.
    pub(super) fn open_capped(path: &Path) -> Result<(Self, bool), SessionStoreError> {
        Self::open_tail(path, MAX_TRANSCRIPT_FILE_BYTES)
    }

    /// Opens `path` as a tail window of at most `window_bytes`, starting at the first complete
    /// line inside the window; smaller files are opened whole. Returns whether bytes were dropped.
    pub(super) fn open_tail(
        path: &Path,
        window_bytes: u64,
    ) -> Result<(Self, bool), SessionStoreError> {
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
                },
                false,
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
        if preceding[0] != b'\n' {
            reader
                .skip_until(b'\n')
                .map_err(|source| SessionStoreError::Io {
                    path: path.to_path_buf(),
                    source,
                })?;
        }
        Ok((Self { reader }, true))
    }

    /// Reads the next complete line into `buffer` and returns it with the number of bytes
    /// read to reach it, lines skipped on the way included, or `None` at end of file. A final
    /// line without a newline is not returned: the agent may still be writing it. A line that
    /// is not valid UTF-8 is skipped the way a malformed record is, so one corrupted line never
    /// fails the scan; skipping stops once it has consumed `max_bytes`, so a file of nothing
    /// but bad lines costs one budget, not a read to the end (root ADR D6). `u64::MAX` lifts
    /// the limit for transcript reads, which run inside their own byte cap.
    pub(super) fn read_complete_line<'a>(
        &mut self,
        path: &Path,
        buffer: &'a mut Vec<u8>,
        max_bytes: u64,
    ) -> Result<Option<(usize, &'a str)>, SessionStoreError> {
        let Some(read) = self.read_decodable_line(path, buffer, max_bytes)? else {
            return Ok(None);
        };
        // The buffer was only returned once it held valid UTF-8; a second failure is unreachable
        // and would read as end of file rather than a scan error.
        Ok(std::str::from_utf8(buffer).ok().map(|line| (read, line)))
    }

    /// Reads raw lines into `buffer` until one is complete and decodable, returning how many
    /// bytes that took with every skipped line counted; `None` at end of file, on an in-flight
    /// trailing fragment, or once `max_bytes` would be exceeded.
    ///
    /// Reads are strictly bounded by `take(remaining)` so a single oversized line can never read
    /// or allocate past `max_bytes` (root ADR D6).
    fn read_decodable_line(
        &mut self,
        path: &Path,
        buffer: &mut Vec<u8>,
        max_bytes: u64,
    ) -> Result<Option<usize>, SessionStoreError> {
        let mut skipped = 0usize;
        let mut remaining = max_bytes;
        loop {
            if remaining == 0 {
                return Ok(None);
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
            // A trailing fragment without a newline belongs either to an in-flight write or to a
            // line that exceeded `remaining`; either way, stop without handing out a partial record.
            if read == 0 || buffer.last() != Some(&b'\n') {
                return Ok(None);
            }
            if std::str::from_utf8(buffer).is_ok() {
                return Ok(Some(skipped.saturating_add(read)));
            }
            skipped = skipped.saturating_add(read);
            remaining = remaining.saturating_sub(read as u64);
        }
    }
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
    use super::JsonlFile;
    use crate::SessionStoreError;
    use pretty_assertions::assert_eq;

    /// Every complete line a tail window yields, read through a shared byte buffer.
    fn lines(path: &std::path::Path, window_bytes: u64) -> Result<Vec<String>, SessionStoreError> {
        let (mut file, _) = JsonlFile::open_tail(path, window_bytes)?;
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
        let (mut exact, truncated) = JsonlFile::open_tail(&path, 16).unwrap();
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
}
