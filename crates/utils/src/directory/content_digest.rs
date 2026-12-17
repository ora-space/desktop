//! Content identity of a directory tree that different users' machines agree on.
//!
//! [`super::fingerprint_directory`] answers "is this still the tree I installed" on one machine. A
//! digest compared between machines must also survive what checkouts, archives, and operating
//! systems change without changing the content, so the two stay separate.

use super::{
    DirectoryFingerprint, DirectoryTreeError, EntryKind, collect_entries, reject_link_root,
};
use sha2::{Digest as _, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use unicode_normalization::UnicodeNormalization as _;

#[cfg(test)]
mod tests;

/// Files and directories an operating system or archiver adds on its own.
const SYSTEM_ENTRIES: [&str; 4] = [".DS_Store", "Thumbs.db", "desktop.ini", "__MACOSX"];

/// Prefix of the AppleDouble files macOS writes next to the originals on foreign file systems.
const APPLE_DOUBLE_PREFIX: &str = "._";

/// Digests what the files of `root` contain, as `sha256:<hex>`.
///
/// Files are taken in order of their relative path. Each contributes the path length, the path, the
/// content length, and the content; lengths are unsigned 64-bit little-endian, so no two different
/// trees feed the hash the same bytes. Before that:
///
/// - paths use `/` and Unicode NFC, because macOS may hand back a decomposed file name;
/// - text files have CRLF replaced with LF, because Git may check them out either way. A file is
///   text when it is valid UTF-8 without a NUL byte;
/// - system files are left out, as are empty directories, permissions, and times.
///
/// Exported files carry this value, so changing any of these rules makes unchanged content look
/// different to everyone who compares against an older export.
///
/// Links and special entries are an error: what they stand for lies outside the tree, and leaving
/// them out would call two different trees equal.
pub fn digest_directory_content(root: &Path) -> Result<DirectoryFingerprint, DirectoryTreeError> {
    reject_link_root(root)?;
    let mut entries = Vec::new();
    collect_entries(root, root, &BTreeSet::new(), &mut entries)?;
    let mut files = entries
        .into_iter()
        .filter(|entry| entry.kind == EntryKind::File && !is_system_entry(&entry.relative))
        .map(|entry| (entry.relative.nfc().collect::<String>(), entry.relative))
        .collect::<Vec<_>>();
    files.sort();
    reject_colliding_paths(root, &files)?;

    let mut digest = Sha256::new();
    for (portable, relative) in files {
        let path = root.join(relative);
        let bytes = fs::read(&path).map_err(|source| DirectoryTreeError::Io { path, source })?;
        let content = normalized_content(&bytes);
        digest.update((portable.len() as u64).to_le_bytes());
        digest.update(portable.as_bytes());
        digest.update((content.len() as u64).to_le_bytes());
        digest.update(&content);
    }
    Ok(DirectoryFingerprint(format!(
        "sha256:{:x}",
        digest.finalize()
    )))
}

/// Rejects files whose path, or that of a directory above them, has a twin after normalization.
///
/// Names that only differ in normalization are one path on macOS. Merging two such directories would
/// also give their files the digest of a different tree. Directories without a digested file do not
/// take part, just as they do not count as content.
fn reject_colliding_paths(
    root: &Path,
    files: &[(String, String)],
) -> Result<(), DirectoryTreeError> {
    let mut spellings = BTreeMap::new();
    for (_, relative) in files {
        let directories = relative.match_indices('/').map(|(end, _)| &relative[..end]);
        for path in directories.chain([relative.as_str()]) {
            let portable = path.nfc().collect::<String>();
            if *spellings.entry(portable).or_insert(path) != path {
                return Err(DirectoryTreeError::NonPortablePath {
                    path: root.join(path),
                });
            }
        }
    }
    Ok(())
}

/// Returns whether any segment of a slash-separated path belongs to the system, not the author.
fn is_system_entry(relative: &str) -> bool {
    relative.split('/').any(|segment| {
        segment.starts_with(APPLE_DOUBLE_PREFIX)
            || SYSTEM_ENTRIES
                .iter()
                .any(|name| segment.eq_ignore_ascii_case(name))
    })
}

/// Unifies the line endings of text and leaves every other file byte for byte.
fn normalized_content(bytes: &[u8]) -> Cow<'_, [u8]> {
    match std::str::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => match crate::text::normalize_newlines(text) {
            Cow::Borrowed(_) => Cow::Borrowed(bytes),
            Cow::Owned(text) => Cow::Owned(text.into_bytes()),
        },
        _ => Cow::Borrowed(bytes),
    }
}
