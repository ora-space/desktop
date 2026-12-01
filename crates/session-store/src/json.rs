//! Line-oriented JSONL reading shared by Claude Code session files and subagent transcripts.
//!
//! The agent that owns the file may be appending to it while Ora reads. Readers therefore only
//! hand out lines terminated by a newline, so a partially written tail never reaches a parser.

use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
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
        file.seek(SeekFrom::Start(len - window_bytes))
            .map_err(|source| SessionStoreError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        let mut reader = BufReader::new(file);
        // The window almost always starts mid-line; drop that fragment so parsing begins at
        // the first complete record inside the window.
        let mut fragment = String::new();
        reader
            .read_line(&mut fragment)
            .map_err(|source| SessionStoreError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        Ok((Self { reader }, true))
    }

    /// Reads the next complete line into `line`, returning its byte length or `None` at end of
    /// file. A final line without a newline is not returned: the agent may still be writing it.
    pub(super) fn read_complete_line(
        &mut self,
        path: &Path,
        line: &mut String,
    ) -> Result<Option<usize>, SessionStoreError> {
        line.clear();
        let read = self
            .reader
            .read_line(line)
            .map_err(|source| SessionStoreError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        // A trailing fragment without a newline belongs to an in-flight write; leave it for the
        // next scan instead of parsing half a record.
        if read == 0 || !line.ends_with('\n') {
            return Ok(None);
        }
        Ok(Some(read))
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
