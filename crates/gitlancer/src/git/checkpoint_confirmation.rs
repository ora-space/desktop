use crate::{
    Git, GitRunner, GitlancerError, RestorePathsRequest, RestorePathsResponse, WorktreeHandle,
};
use ora_utils::hash::sha256_reader;
use ora_utils::path::{
    PhysicalDirectory, PortableRelativePath, check_directory_without_symlinks,
    has_multiple_hard_links,
};
#[cfg(windows)]
use ora_utils::path::{check_windows_relative_spelling, windows_case_insensitive_eq};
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
        let relative_path = relative.to_path_buf();
        #[cfg(windows)]
        check_windows_relative_spelling(root, &relative_path)?;
        let file_path = root.join(relative_path);
        let parent = file_path.parent().expect("relative file has a parent");
        let parent_exists = match check_directory_without_symlinks(parent) {
            Ok(()) => true,
            Err(error) if error.kind() == ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        // A file inside an independently initialized or linked checkout does not belong to the
        // checkpoint's worktree. This check is repeated at the individual restore boundary.
        for directory in parent
            .ancestors()
            .take_while(|directory| *directory != root)
        {
            match fs::symlink_metadata(directory.join(".git")) {
                Ok(_) => {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        format!(
                            "restore path enters nested checkout: {}",
                            directory.display()
                        ),
                    )
                    .into());
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        if !parent_exists {
            return Ok(Self::Missing);
        }
        let before = match fs::symlink_metadata(&file_path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::Missing),
            Err(error) => return Err(error.into()),
        };
        let before = regular_file_metadata(&file_path, before)?;
        if has_multiple_hard_links(&file_path)? {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!(
                    "restore path has multiple hard links: {}",
                    file_path.display()
                ),
            )
            .into());
        }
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

/// Recognizes the attribute file name using checkout-platform case semantics.
pub fn is_recovery_attribute_path(path: &str) -> Result<bool, GitlancerError> {
    let name = path.rsplit('/').next().unwrap_or(path);
    Ok(checkout_names_equal(name, ".gitattributes")?)
}

/// Compares checkout spellings without treating them as interchangeable tree keys.
fn checkout_names_equal(left: &str, right: &str) -> io::Result<bool> {
    #[cfg(windows)]
    {
        windows_case_insensitive_eq(left, right)
    }
    #[cfg(not(windows))]
    {
        Ok(left == right)
    }
}

impl<R: GitRunner> Git<R> {
    /// Proves the tree-based attribute contexts describe the actual affected worktree path.
    ///
    /// A path can see root and ancestor .gitattributes, including ignored files and the real
    /// index fallback. The current, target, and backup contexts suffice only if every relevant
    /// attribute file is accounted for and at most one can change during the confirmed writes.
    /// Multiple changed ancestors would admit intermediate combinations after a partial write.
    /// Returns whether this path needs checkout verification under both checkpoint trees.
    pub fn verify_recovery_attributes(
        &self,
        worktree: &WorktreeHandle,
        target: &str,
        backup: &str,
        path: &str,
        changed_attributes: &[&str],
    ) -> Result<bool, GitlancerError> {
        let mut attribute_paths = vec![".gitattributes".to_owned()];
        let mut remaining = path;
        while let Some((parent, _)) = remaining.rsplit_once('/') {
            attribute_paths.push(format!("{parent}/.gitattributes"));
            remaining = parent;
        }
        let mut relevant = Vec::new();
        let mut changed_count = 0;
        for attribute in attribute_paths {
            let mut changed = false;
            for candidate in changed_attributes {
                if checkout_names_equal(candidate, &attribute)? {
                    if *candidate != attribute {
                        return Err(io::Error::new(
                            ErrorKind::InvalidData,
                            format!(
                                "attribute path {candidate} aliases {attribute} during checkout"
                            ),
                        )
                        .into());
                    }
                    changed = true;
                }
            }
            changed_count += usize::from(changed);
            relevant.push((attribute, changed));
        }
        if changed_count == 0 {
            return Ok(false);
        }
        if changed_count > 1 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "multiple changing attribute files can produce an unverified intermediate context",
            )
            .into());
        }

        for (attribute, changed) in relevant {
            let current = match RestorePathState::capture(worktree, &attribute)? {
                RestorePathState::Missing => None,
                RestorePathState::File { sha256, .. } => Some(sha256),
            };
            let backup_blob = self.checkpoint_blob_sha256(worktree, backup, &attribute)?;
            let target_blob = self.checkpoint_blob_sha256(worktree, target, &attribute)?;
            if current != backup_blob || (!changed && current != target_blob) {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("actual attribute file {attribute} is not represented by the checkpoint trees"),
                ).into());
            }
            if (current.is_none() || target_blob.is_none())
                && self.index_contains_path(worktree, &attribute)?
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("attribute file {attribute} can fall back to the real Git index"),
                )
                .into());
            }
            if changed && target_blob.is_some() {
                // Git reads the blob in an attribute source tree, but normal checkout can
                // transform the attribute file itself. Require those representations to agree.
                for source in [None, Some(target), Some(backup)] {
                    if self.checkpoint_restored_sha256(worktree, target, &attribute, source)?
                        != target_blob
                    {
                        return Err(io::Error::new(
                            ErrorKind::InvalidData,
                            format!("checkout transforms attribute file {attribute}"),
                        )
                        .into());
                    }
                }
            }
        }
        Ok(true)
    }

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
        let root = worktree.worktree_root().as_path();
        let identity = PhysicalDirectory::open(root)?;
        for item in confirmed {
            item.revalidate(worktree)?;
        }

        let mut response = RestorePathsResponse {
            restored: Vec::new(),
            deleted: Vec::new(),
        };
        for item in confirmed {
            if PhysicalDirectory::open(root)? != identity {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "restore worktree identity changed",
                )
                .into());
            }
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
