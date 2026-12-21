//! Symlink-safe filesystem predicates and traversal for agent-native session stores.
//!
//! Store traversal must never follow symlinks (or Windows directory junctions) placed inside a
//! store root to files or directories outside the root.

use std::fs;
use std::path::{Path, PathBuf};

use crate::SessionStoreError;

/// Classifies a `symlink_metadata` file type without following symlinks or Windows junctions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EntryKind {
    RealFile,
    RealDir,
    Other,
}

/// Maps raw `FileType` flags onto `EntryKind`, rejecting symlinks and Windows symlink dirs
/// (including NTFS mount points/junctions).
fn classify_flags(
    is_symlink: bool,
    is_symlink_dir: bool,
    is_file: bool,
    is_dir: bool,
) -> EntryKind {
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

/// Iterates every `<id>.jsonl` session file one real project directory below `root`, in stable
/// order (the shared Claude Code / CodeAgentCLI projects layout). An absent root is an agent
/// that has never run here (empty list). Symlinked project directories and session files are
/// never followed; top-level cache files and orphan sibling directories are tolerated silently.
pub(crate) fn project_jsonl_files(root: &Path) -> Result<Vec<PathBuf>, SessionStoreError> {
    let mut files = Vec::new();
    let projects = match fs::read_dir(root) {
        Ok(projects) => projects,
        // An absent store is simply an agent that has never run here.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(files),
        Err(source) => {
            return Err(SessionStoreError::Io {
                path: root.to_path_buf(),
                source,
            });
        }
    };
    for project in projects {
        let project = project.map_err(|source| SessionStoreError::Io {
            path: root.to_path_buf(),
            source,
        })?;
        let project_path = project.path();
        if !is_real_dir(&project_path) {
            continue;
        }
        for entry in fs::read_dir(&project_path).map_err(|source| SessionStoreError::Io {
            path: project_path.clone(),
            source,
        })? {
            let entry = entry.map_err(|source| SessionStoreError::Io {
                path: project_path.clone(),
                source,
            })?;
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "jsonl") && is_real_file(&path) {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::{EntryKind, classify_flags, is_real_dir, is_real_file, project_jsonl_files};
    use pretty_assertions::assert_eq;

    /// Pure classification rejects symlinks and Windows symlink dirs even if file/dir flags are
    /// set, guaranteeing coverage on hosts where symlink creation requires elevated privileges.
    #[test]
    fn classifies_regular_entries_and_rejects_symlinks() {
        assert_eq!(
            classify_flags(
                /*is_symlink*/ false, /*is_symlink_dir*/ false, /*is_file*/ true,
                /*is_dir*/ false
            ),
            EntryKind::RealFile
        );
        assert_eq!(
            classify_flags(
                /*is_symlink*/ false, /*is_symlink_dir*/ false, /*is_file*/ false,
                /*is_dir*/ true
            ),
            EntryKind::RealDir
        );
        assert_eq!(
            classify_flags(
                /*is_symlink*/ true, /*is_symlink_dir*/ false, /*is_file*/ true,
                /*is_dir*/ false
            ),
            EntryKind::Other
        );
        assert_eq!(
            classify_flags(
                /*is_symlink*/ false, /*is_symlink_dir*/ true, /*is_file*/ false,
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

    /// A real Windows directory junction (created without the symlink privilege through
    /// `mklink /J`) is rejected by the classifier and skipped by store traversal; hosts that
    /// cannot create one fall back to the pure classification assertion.
    #[test]
    fn rejects_real_directory_links_and_windows_junctions() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(
            outside.path().join("escaped.jsonl"),
            b"{\"type\":\"user\"}\n",
        )
        .unwrap();
        let projects = root.path().join("projects");
        std::fs::create_dir_all(&projects).unwrap();
        let link = projects.join("linked-project");

        let created = create_directory_link(outside.path(), &link);
        if !created {
            // The host refused to create a directory junction (restricted policy, no cmd);
            // the pure predicate still pins the classification contract.
            assert_eq!(
                classify_flags(
                    /*is_symlink*/ false, /*is_symlink_dir*/ true,
                    /*is_file*/ false, /*is_dir*/ true
                ),
                EntryKind::Other
            );
            return;
        }
        assert!(!is_real_dir(&link));
        assert!(!is_real_file(&link));
        assert!(project_jsonl_files(&projects).unwrap().is_empty());
    }

    /// Creates a real directory link on the current platform: an NTFS junction on Windows
    /// (which needs no privilege, unlike `symlink_dir`), a directory symlink elsewhere.
    fn create_directory_link(target: &std::path::Path, link: &std::path::Path) -> bool {
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .status();
            matches!(status, Ok(status) if status.success())
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
    }
}
