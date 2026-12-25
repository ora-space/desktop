//! Reading part of a text file.

use crate::helper::error::invalid;
use crate::helper::files::text::{as_text, load_whole, not_text};
use crate::helper::files::{Opened, open};
use crate::helper::stop::Cancellation;
use ora_remote_protocol::limits::{READ_MAX_BYTES, READ_MAX_LINES};
use ora_remote_protocol::{
    ErrorCode, FileSlice, ReadFile, ReadFrom, RemoteError, Sha256Digest, TextPosition,
};
use std::io::{Read, Seek, SeekFrom};

/// Longest UTF-8 character; a smaller limit could not return anything.
const MAX_CHARACTER_BYTES: u32 = 4;
/// How much of a large file is looked at in one step.
const SCAN_BYTES: usize = 256 * 1024;

/// Returns one slice. An editable file is read and digested as a whole; from a larger one only
/// the lines up to the end of the slice are looked at.
pub fn read(request: &ReadFile, cancellation: &Cancellation) -> Result<FileSlice, RemoteError> {
    if request.max_lines == 0 || request.max_bytes < MAX_CHARACTER_BYTES {
        return Err(invalid(format!(
            "a read needs room for 1 line and {MAX_CHARACTER_BYTES} bytes"
        )));
    }
    if matches!(request.from, ReadFrom::Line(0)) {
        return Err(invalid("lines are counted from 1"));
    }
    let opened = open(&request.path, request.within.as_ref())?;
    let window = match load_whole(&opened)? {
        Some(content) => {
            as_text(&opened, &content)?;
            whole_window(&opened, content, request.from)?
        }
        None => large_window(&opened, request, cancellation)?,
    };
    let Window {
        start,
        content,
        size,
        sha256,
    } = window;
    let length = slice_length(&content, request);
    let text = std::str::from_utf8(&content[..length]).map_err(|_| not_text(&opened))?;
    let next = TextPosition {
        byte: start.byte + length as u64,
        line: start.line + count_lines(&content[..length]),
    };
    Ok(FileSlice {
        real_path: opened.remote_path()?,
        text: text.to_owned(),
        start,
        next: (next.byte < size).then_some(next),
        size,
        modified_at_ms: opened.modified_at_ms(),
        sha256,
    })
}

/// The bytes a slice is cut from.
struct Window {
    start: TextPosition,
    content: Vec<u8>,
    size: u64,
    sha256: Option<Sha256Digest>,
}

/// Cuts the wanted part out of a file that is in memory and known to be text.
fn whole_window(
    opened: &Opened,
    mut content: Vec<u8>,
    from: ReadFrom,
) -> Result<Window, RemoteError> {
    let size = content.len() as u64;
    let sha256 = Some(Sha256Digest::of(&content));
    let start = match from {
        ReadFrom::Line(line) => {
            let before = memchr::memchr_iter(b'\n', &content);
            match line.checked_sub(2) {
                None => TextPosition { byte: 0, line: 1 },
                Some(skipped) => match before.map(|end| end as u64 + 1).nth(skipped as usize) {
                    Some(byte) => TextPosition { byte, line },
                    None => TextPosition {
                        byte: size,
                        line: count_lines(&content) + 1,
                    },
                },
            }
        }
        ReadFrom::Position(position) => {
            check_position(opened, &content, position.byte, size)?;
            position
        }
    };
    content.drain(..start.byte as usize);
    Ok(Window {
        start,
        content,
        size,
        sha256,
    })
}

/// Reads the wanted part of a file that is too large to be held in memory.
fn large_window(
    opened: &Opened,
    request: &ReadFile,
    cancellation: &Cancellation,
) -> Result<Window, RemoteError> {
    let failed = |error: std::io::Error| opened.failure(&error);
    let mut file = opened.read_file()?;
    let size = file.metadata().map_err(failed)?.len();
    let start = match request.from {
        ReadFrom::Position(position) => position,
        ReadFrom::Line(line) => {
            let mut position = TextPosition { byte: 0, line: 1 };
            let mut chunk = vec![0; SCAN_BYTES];
            while position.line < line {
                cancellation.check()?;
                let count = file.read(&mut chunk).map_err(failed)?;
                let read = &chunk[..count];
                if memchr::memchr(0, read).is_some() {
                    return Err(not_text(opened));
                }
                if count == 0 {
                    break;
                }
                let wanted = (line - position.line - 1) as usize;
                match memchr::memchr_iter(b'\n', read).nth(wanted) {
                    Some(end) => {
                        position.byte += end as u64 + 1;
                        position.line = line;
                    }
                    None => {
                        position.byte += count as u64;
                        position.line += count_lines(read);
                    }
                }
            }
            position
        }
    };
    file.seek(SeekFrom::Start(start.byte)).map_err(failed)?;
    let mut content = Vec::new();
    // One byte more than a slice holds shows whether the limit cuts a character.
    file.take(u64::from(READ_MAX_BYTES) + 1)
        .read_to_end(&mut content)
        .map_err(failed)?;
    if memchr::memchr(0, &content).is_some() {
        return Err(not_text(opened));
    }
    check_position(opened, &content, 0, content.len() as u64)?;
    if start.byte > size {
        return Err(shrunk(opened));
    }
    Ok(Window {
        start,
        content,
        size,
        sha256: None,
    })
}

/// Refuses a position that no earlier slice of this file can have returned.
fn check_position(
    opened: &Opened,
    content: &[u8],
    byte: u64,
    size: u64,
) -> Result<(), RemoteError> {
    if byte > size {
        return Err(shrunk(opened));
    }
    match content.get(byte as usize) {
        Some(first) if first & 0b1100_0000 == 0b1000_0000 => {
            Err(opened.refuse(ErrorCode::FileChanged, "has no character at this position"))
        }
        _ => Ok(()),
    }
}

fn shrunk(opened: &Opened) -> RemoteError {
    opened.refuse(ErrorCode::FileChanged, "ends before this position")
}

/// How many bytes to return: whole lines within both limits, or part of a line that is longer
/// than the byte limit, cut between characters.
fn slice_length(content: &[u8], request: &ReadFile) -> usize {
    let max_lines = request.max_lines.min(READ_MAX_LINES) as usize;
    let max_bytes = request.max_bytes.min(READ_MAX_BYTES) as usize;
    let lines_end = memchr::memchr_iter(b'\n', content)
        .nth(max_lines - 1)
        .map_or(content.len(), |end| end + 1);
    if lines_end <= max_bytes {
        return lines_end;
    }
    if let Some(end) = memchr::memrchr(b'\n', &content[..max_bytes]) {
        return end + 1;
    }
    let is_boundary = |end: &usize| content[*end] & 0b1100_0000 != 0b1000_0000;
    (max_bytes - 3..=max_bytes)
        .rev()
        .find(is_boundary)
        .unwrap_or(max_bytes)
}

fn count_lines(content: &[u8]) -> u64 {
    memchr::memchr_iter(b'\n', content).count() as u64
}
