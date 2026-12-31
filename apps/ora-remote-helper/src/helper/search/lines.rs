//! Going through the lines of a file of any size with bounded memory.

use std::io::{self, Read};

/// Longest line that is searched.
pub const MAX_LINE_BYTES: usize = 1024 * 1024;
/// How far into a file a NUL byte marks it as binary, as Git decides it too.
const BINARY_PROBE_BYTES: usize = 8 * 1024;
const READ_BYTES: usize = 64 * 1024;

/// How the walk through one file ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Complete,
    /// Complete except for at least one line longer than [`MAX_LINE_BYTES`].
    LongLines,
    Binary,
    /// The visitor asked to stop.
    Stopped,
}

/// What the visitor wants after a line or a block.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Next {
    Continue,
    Stop,
}

/// Calls `line` with the number and content of every line, without its line ending, and `block`
/// before each block that is read.
pub fn for_each<E: From<io::Error>>(
    mut reader: impl Read,
    mut block: impl FnMut() -> Result<Next, E>,
    mut line: impl FnMut(u64, &[u8]) -> Next,
) -> Result<Outcome, E> {
    let mut buffer = Vec::with_capacity(READ_BYTES);
    let mut number = 1;
    let mut probed = false;
    let mut long_lines = false;
    // Inside a line that is too long; its rest is thrown away.
    let mut discarding = false;
    loop {
        if block()? == Next::Stop {
            return Ok(Outcome::Stopped);
        }
        let known = buffer.len();
        // The first block is as long as the probe whatever the size of single reads.
        let read = (&mut reader)
            .take(READ_BYTES as u64)
            .read_to_end(&mut buffer)?;
        if !probed {
            probed = true;
            let probe = &buffer[..buffer.len().min(BINARY_PROBE_BYTES)];
            if memchr::memchr(0, probe).is_some() {
                return Ok(Outcome::Binary);
            }
        }
        let mut start = 0;
        for end in memchr::memchr_iter(b'\n', &buffer[known..]).map(|end| known + end) {
            if !std::mem::take(&mut discarding)
                && line(number, without_carriage_return(&buffer[start..end])) == Next::Stop
            {
                return Ok(Outcome::Stopped);
            }
            number += 1;
            start = end + 1;
        }
        buffer.drain(..start);
        if read == 0 {
            if !buffer.is_empty() && !discarding && line(number, &buffer) == Next::Stop {
                return Ok(Outcome::Stopped);
            }
            return Ok(if long_lines {
                Outcome::LongLines
            } else {
                Outcome::Complete
            });
        }
        if discarding || buffer.len() > MAX_LINE_BYTES {
            long_lines = true;
            discarding = true;
            buffer.clear();
        }
    }
}

fn without_carriage_return(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\r").unwrap_or(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// Collects the visited lines of `content`.
    fn visit(content: &[u8]) -> io::Result<(Outcome, Vec<(u64, usize)>)> {
        let mut lines = Vec::new();
        let outcome = for_each(
            content,
            || Ok::<_, io::Error>(Next::Continue),
            |number, line| {
                lines.push((number, line.len()));
                Next::Continue
            },
        )?;
        Ok((outcome, lines))
    }

    #[test]
    fn lines_across_blocks_are_whole() -> io::Result<()> {
        let mut content = vec![b'a'; READ_BYTES + 10];
        content.extend(b"\r\nbb\n\nend");
        assert_eq!(
            visit(&content)?,
            (
                Outcome::Complete,
                vec![(1, READ_BYTES + 10), (2, 2), (3, 0), (4, 3)]
            )
        );
        Ok(())
    }

    #[test]
    fn a_line_that_is_too_long_is_left_out_and_reported() -> io::Result<()> {
        let mut content = b"first\n".to_vec();
        content.extend(vec![b'a'; MAX_LINE_BYTES * 2]);
        content.extend(b"\nthird\n");
        assert_eq!(visit(&content)?, (Outcome::LongLines, vec![(1, 5), (3, 5)]));
        Ok(())
    }

    #[test]
    fn a_nul_byte_near_the_start_marks_a_binary_file() -> io::Result<()> {
        assert_eq!(visit(b"text\n\0")?, (Outcome::Binary, vec![]));
        Ok(())
    }
}
