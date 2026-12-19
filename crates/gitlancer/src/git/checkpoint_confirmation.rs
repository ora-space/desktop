use crate::{
    Git, GitRunner, GitlancerError, RestorePathsRequest, RestorePathsResponse, WorktreeHandle,
};
use ora_utils::hash::sha256_reader;
use ora_utils::path::{PortableRelativePath, check_directory_without_symlinks};
use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind};
use std::path::Path;

/// Current state of a path included in a user's checkpoint restore confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestorePathState {
    Missing,
    File { sha256: String, readonly: bool },
}

impl RestorePathState {
    /// Captures actual file bytes, bypassing Git clean filters and line-count summaries.
    /// Only ordinary files and absent paths are supported; links and directory replacements must
    /// be rejected before a confirmation can authorize mutation of the worktree.
    pub fn capture(worktree: &WorktreeHandle, path: &str) -> Result<Self, GitlancerError> {
        let relative = PortableRelativePath::parse(path)
            .map_err(|error| io::Error::new(ErrorKind::InvalidInput, error))?;
        if relative.is_root()
            || relative.as_str() != path
            || path
                .split('/')
                .any(|part| part.eq_ignore_ascii_case(".git"))
        {
            return Err(io::Error::new(ErrorKind::InvalidInput, "invalid restore path").into());
        }

        let root = worktree.worktree_root().as_path();
        check_directory_without_symlinks(root)?;
        let file_path = root.join(relative.to_path_buf());
        let parent = file_path.parent().expect("relative file has a parent");
        match check_directory_without_symlinks(parent) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::Missing),
            Err(error) => return Err(error.into()),
        }
        let before = match fs::symlink_metadata(&file_path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::Missing),
            Err(error) => return Err(error.into()),
        };
        let before = regular_file_metadata(&file_path, before)?;
        let file = File::open(&file_path)?;
        let opened = regular_file_metadata(&file_path, file.metadata()?)?;
        let sha256 = sha256_reader(&file)?;
        let closed = regular_file_metadata(&file_path, file.metadata()?)?;
        let after = regular_file_metadata(&file_path, fs::symlink_metadata(&file_path)?)?;
        if before != opened || opened != closed || closed != after {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "restore path changed while reading confirmation state",
            )
            .into());
        }
        Ok(Self::File {
            sha256,
            readonly: after.2,
        })
    }
}

/// Captures observable metadata around hashing to reject a file that changes during the read.
fn regular_file_metadata(
    path: &Path,
    metadata: Metadata,
) -> io::Result<(u64, std::time::SystemTime, bool)> {
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("restore path is not a regular file: {}", path.display()),
        ));
    }
    Ok((
        metadata.len(),
        metadata.modified()?,
        metadata.permissions().readonly(),
    ))
}

/// The path and actual state that formed part of a checkpoint restore confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmedRestorePath {
    pub path: String,
    pub state: RestorePathState,
}

impl<R: GitRunner> Git<R> {
    /// Restores only the confirmed paths, after the caller has created a pre-restore snapshot.
    ///
    /// A full validation pass avoids partial writes on an already stale confirmation. Checking
    /// each path again before its write also detects edits made while earlier paths were restored.
    /// The caller must hold the run gate. External processes are outside that gate and the final
    /// filesystem check and Git write are not an atomic compare-and-swap.
    pub fn restore_confirmed_paths(
        &self,
        worktree: &WorktreeHandle,
        commit_oid: &str,
        confirmed: &[ConfirmedRestorePath],
    ) -> Result<RestorePathsResponse, GitlancerError> {
        for item in confirmed {
            item.revalidate(worktree)?;
        }

        let mut response = RestorePathsResponse {
            restored: Vec::new(),
            deleted: Vec::new(),
        };
        for item in confirmed {
            item.revalidate(worktree)?;
            let result = self.restore_paths(RestorePathsRequest {
                worktree,
                commit_oid,
                paths: std::slice::from_ref(&item.path),
            })?;
            response.restored.extend(result.restored);
            response.deleted.extend(result.deleted);
        }
        Ok(response)
    }
}

impl ConfirmedRestorePath {
    /// Rejects stale confirmation state before the corresponding path can be written or deleted.
    fn revalidate(&self, worktree: &WorktreeHandle) -> Result<(), GitlancerError> {
        if RestorePathState::capture(worktree, &self.path)? != self.state {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("restore confirmation is stale for {}", self.path),
            )
            .into());
        }
        Ok(())
    }
}
