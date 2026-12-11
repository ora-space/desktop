//! Symlink-safe filesystem predicates for traversing agent-native session stores.
//!
//! Store traversal must never follow symlinks (or Windows directory junctions) placed inside a
//! store root to files or directories outside the root.

use std::fs;
use std::path::Path;

/// Classifies a `symlink_metadata` file type without following symlinks or Windows junctions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EntryKind {
    RealFile,
    RealDir,
    Other,
}

/// Maps raw `FileType` flags onto `EntryKind`, rejecting symlinks and Windows symlink dirs
/// (including NTFS mount points/junctions).
fn classify_flags(is_symlink: bool, is_symlink_dir: bool, is_file: bool, is_dir: bool) -> EntryKind {
    if is_symlink || is_symlink_dir {
        return EntryKind::Other;
    }
    if is_file {
        return EntryKind::RealFile;
    }
    if is_dir {
        return EntryKind::RealDir;
    }
    EntryKind::Other
}

/// Inspects `path` with `symlink_metadata` so symlinks are never dereferenced.
fn entry_kind(path: &Path) -> EntryKind {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return EntryKind::Other;
    };
    let file_type = metadata.file_type();
    #[cfg(windows)]
    let is_symlink_dir = std::os::windows::fs::FileTypeExt::is_symlink_dir(&file_type);
    #[cfg(not(windows))]
    let is_symlink_dir = false;
    classify_flags(
        file_type.is_symlink(),
        is_symlink_dir,
        file_type.is_file(),
        file_type.is_dir(),
    )
}

/// Reports whether `path` is a real regular file (not a directory, symlink, or missing path).
pub(crate) fn is_real_file(path: &Path) -> bool {
    entry_kind(path) == EntryKind::RealFile
}

/// Reports whether `path` is a real directory (not a file, symlink, Windows junction, or missing).
pub(crate) fn is_real_dir(path: &Path) -> bool {
    entry_kind(path) == EntryKind::RealDir
}

#[cfg(test)]
mod tests {
    use super::{EntryKind, classify_flags, is_real_dir, is_real_file};
    use pretty_assertions::assert_eq;

    /// Pure classification rejects symlinks and Windows symlink dirs even if file/dir flags are
    /// set, guaranteeing coverage on hosts where symlink creation requires elevated privileges.
    #[test]
    fn classifies_regular_entries_and_rejects_symlinks() {
        assert_eq!(
            classify_flags(
                /*is_symlink*/ false,
                /*is_symlink_dir*/ false,
                /*is_file*/ true,
                /*is_dir*/ false
            ),
            EntryKind::RealFile
        );
        assert_eq!(
            classify_flags(
                /*is_symlink*/ false,
                /*is_symlink_dir*/ false,
                /*is_file*/ false,
                /*is_dir*/ true
            ),
            EntryKind::RealDir
        );
        assert_eq!(
            classify_flags(
                /*is_symlink*/ true,
                /*is_symlink_dir*/ false,
                /*is_file*/ true,
                /*is_dir*/ false
            ),
            EntryKind::Other
        );
        assert_eq!(
            classify_flags(
                /*is_symlink*/ false,
                /*is_symlink_dir*/ true,
                /*is_file*/ false,
                /*is_dir*/ true
            ),
            EntryKind::Other
        );
    }

    /// Distinguishes real files from real directories on disk (including a directory named
    /// `*.jsonl`).
    #[test]
    fn distinguishes_real_files_and_directories() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("session.jsonl");
        let dir = root.path().join("folder.jsonl");
        std::fs::write(&file, b"{}\n").unwrap();
        std::fs::create_dir(&dir).unwrap();

        assert!(is_real_file(&file));
        assert!(!is_real_dir(&file));
        assert!(is_real_dir(&dir));
        assert!(!is_real_file(&dir));
        assert!(!is_real_file(&root.path().join("missing.jsonl")));
        assert!(!is_real_dir(&root.path().join("missing")));
    }
}
