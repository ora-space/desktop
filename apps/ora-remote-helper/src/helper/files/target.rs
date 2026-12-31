//! Finding the real place of a file that is to be changed or created.

use crate::helper::error::{invalid, io_failure};
use ora_remote_protocol::{ErrorCode, RemoteError, RemotePath};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

/// Where a change goes.
pub struct Target {
    /// The path after resolving `..` and symbolic links.
    pub real_path: PathBuf,
    pub exists: bool,
    /// The deepest directory that exists already. It is on the file system the file will be on.
    pub directory: PathBuf,
    /// Directories below it that must be created, outermost first.
    pub missing: Vec<PathBuf>,
}

/// Resolves a path whose last components may not exist yet. A symbolic link that leads nowhere
/// is refused: creating its target would put a file where nobody named one.
pub fn resolve(path: &RemotePath) -> Result<Target, RemoteError> {
    let text = path.as_str();
    if text.ends_with('/') || text.ends_with("/.") || text.ends_with("/..") {
        return Err(RemoteError::new(
            ErrorCode::NotAFile,
            format!("{path} names a directory"),
        ));
    }
    let mut existing = Path::new(text);
    let mut names = Vec::new();
    let real = loop {
        match fs::canonicalize(existing) {
            Ok(real) => break real,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(io_failure(path, &error)),
        }
        if fs::symlink_metadata(existing).is_ok() {
            return Err(RemoteError::new(
                ErrorCode::NotFound,
                format!("{}: symbolic link to a missing file", existing.display()),
            ));
        }
        match (existing.parent(), existing.components().next_back()) {
            (Some(parent), Some(Component::Normal(name))) => {
                names.push(name);
                existing = parent;
            }
            _ => return Err(invalid(format!("{path}: `..` behind a missing directory"))),
        }
    };
    let Some(file_name) = names.first() else {
        return match real.parent() {
            Some(directory) if !real.is_dir() => Ok(Target {
                directory: directory.to_path_buf(),
                real_path: real,
                exists: true,
                missing: Vec::new(),
            }),
            _ => Err(RemoteError::new(
                ErrorCode::NotAFile,
                format!("{path} is a directory"),
            )),
        };
    };
    if !real.is_dir() {
        return Err(RemoteError::new(
            ErrorCode::NotADirectory,
            format!("{} is not a directory", real.display()),
        ));
    }
    let mut parent = real.clone();
    let missing = names[1..]
        .iter()
        .rev()
        .map(|name| {
            parent.push(name);
            parent.clone()
        })
        .collect();
    Ok(Target {
        real_path: parent.join(file_name),
        exists: false,
        directory: real,
        missing,
    })
}
