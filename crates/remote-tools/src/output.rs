//! How much one answer holds, and command output as text.
//!
//! Agents cut long tool results themselves, some of them at 2,000 lines or 50 KB, and then keep the
//! rest on this computer. Staying below that keeps every answer whole, which reads depend on.

use ora_remote_protocol::{Bytes, OutputChunk};

/// Most lines of one read.
pub(crate) const READ_LINES: u32 = 1900;
/// Most bytes of text in one read or search.
pub(crate) const TEXT_BYTES: u32 = 48 * 1024 - 2 * 1024;
/// Most results of one search.
pub(crate) const SEARCH_RESULTS: u32 = 200;
/// Most bytes of one of the two output streams.
pub(crate) const STREAM_BYTES: u32 = 23 * 1024;
/// Most lines of one of the two output streams.
const STREAM_LINES: usize = 900;

/// Which side of a too long piece is given up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Keep {
    /// The agent asked for the output from some point on.
    Start,
    /// The end says how a command went.
    End,
}

/// Describes one stream with its text. Empty for a stream without output.
pub(crate) fn stream(name: &str, chunk: &OutputChunk, keep: Keep) -> String {
    let OutputChunk::Kept {
        start,
        data: Bytes(data),
        lost,
        next,
        total,
    } = chunk
    else {
        return String::new();
    };
    if *total == 0 {
        return String::new();
    }
    let (mut start, mut next) = (*start, *next);
    let mut data = data.as_slice();
    let breaks = |data: &[u8]| -> Vec<usize> {
        data.iter()
            .enumerate()
            .filter(|(_, byte)| **byte == b'\n')
            .map(|(index, _)| index + 1)
            .collect()
    };
    let lines = breaks(data);
    match keep {
        Keep::Start => {
            if let Some(end) = lines.get(STREAM_LINES - 1) {
                next -= length(&data[*end..]);
                data = &data[..*end];
            }
        }
        Keep::End => {
            if let Some(cut) = lines.len().checked_sub(STREAM_LINES + 1) {
                start += length(&data[..lines[cut]]);
                data = &data[lines[cut]..];
            }
            // The cut may have gone through a character.
            let partial = data
                .iter()
                .take(3)
                .take_while(|byte| start > 0 && **byte & 0b1100_0000 == 0b1000_0000)
                .count();
            start += length(&data[..partial]);
            data = &data[partial..];
        }
    }
    let mut notes = Vec::new();
    if start > 0 || next < *total {
        notes.push(format!("bytes {start} to {next} of {total}"));
    }
    if *lost > 0 {
        notes.push(format!(
            "{lost} bytes before this were not kept on the server"
        ));
    }
    let notes = if notes.is_empty() {
        String::new()
    } else {
        format!(" ({})", notes.join("; "))
    };
    let text = String::from_utf8_lossy(data);
    let end = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    format!("--- {name}{notes} ---\n{text}{end}")
}

fn length(data: &[u8]) -> u64 {
    data.len() as u64
}

#[cfg(test)]
#[path = "output_tests.rs"]
mod tests;
