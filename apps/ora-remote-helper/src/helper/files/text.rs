//! What counts as text, and loading a whole file that may be changed.

use crate::helper::files::Opened;
use ora_remote_protocol::limits::EDIT_MAX_BYTES;
use ora_remote_protocol::{ErrorCode, RemoteError};
use std::io::Read;

/// Loads a complete file of an editable size. `None` means it is larger, whatever its metadata
/// said before.
pub fn load_whole(opened: &Opened) -> Result<Option<Vec<u8>>, RemoteError> {
    if opened.metadata.len() > EDIT_MAX_BYTES {
        opened.read_file()?;
        return Ok(None);
    }
    let mut content = Vec::with_capacity(opened.metadata.len() as usize + 1);
    opened
        .read_file()?
        .take(EDIT_MAX_BYTES + 1)
        .read_to_end(&mut content)
        .map_err(|error| opened.failure(&error))?;
    Ok((content.len() as u64 <= EDIT_MAX_BYTES).then_some(content))
}

/// Views bytes as text. A NUL byte is valid UTF-8 but never part of a text file.
pub fn as_text<'a>(opened: &Opened, content: &'a [u8]) -> Result<&'a str, RemoteError> {
    std::str::from_utf8(content)
        .ok()
        .filter(|_| memchr::memchr(0, content).is_none())
        .ok_or_else(|| not_text(opened))
}

pub fn not_text(opened: &Opened) -> RemoteError {
    opened.refuse(ErrorCode::NotText, "is binary or not UTF-8 text")
}
