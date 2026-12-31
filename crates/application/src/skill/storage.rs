use ora_domain::SkillId;
use ora_utils::path::StrictRelativePath;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Names of the directories this layer reserves under the skills root.
///
/// They are owned by `ora-domain` because [`ora_domain::validate_skill_name`] rejects every
/// dot-prefixed skill name, which keeps these dot-prefixed directories unclaimable without
/// needing to enumerate them individually. Re-exporting instead of redeclaring keeps one literal
/// per directory, so the two layers cannot drift apart.
pub use ora_domain::{BACKUP_DIR_NAME, JOURNAL_DIR_NAME, STAGING_DIR_NAME};

/// Captures one durable intent record written before a formal skill mutation.
///
/// The journal lets startup recovery restore or clean a transaction that was interrupted
/// between the filesystem swap and the database write. Ownership is recorded by immutable
/// `skill_id` so recovery cannot attribute a directory to an unrelated row that happens to
/// share the same user-facing name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransactionJournal {
    pub op: JournalOp,
    /// Immutable skill identity this transaction mutates.
    pub skill_id: String,
    /// Target (new) skill name the transaction writes.
    pub name: String,
    /// Previous skill name before the transaction (equal to `name` for create/delete).
    pub from_name: String,
    /// Absolute staging directory path.
    pub staging: String,
    /// Absolute compensation backup directory path (empty when not yet created).
    pub backup: String,
    pub phase: JournalPhase,
    /// Absolute path of the journal marker file itself.
    pub file: String,
}

/// Kinds of durable skill mutation that participate in startup recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JournalOp {
    Create,
    /// Replaces an existing package whose database row must advance beyond this version.
    Swap {
        /// Previous visible database version for an owned package update. `Some(updated_at)`
        /// means an active row owned `from_name` at that version; `None` means no visible row
        /// owned the previous package (a new skill claiming an untracked package, or restoring a
        /// soft-deleted local skill over its residual package).
        previous_updated_at: Option<i64>,
    },
    Delete,
}

/// Tracks whether the filesystem swap completed before the database write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JournalPhase {
    Prepared,
    Swapped,
}

/// Handle for a pending create transaction returned by [`SkillStorage::commit_create`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateHandle {
    pub name: String,
    pub staging: PathBuf,
    pub journal: PathBuf,
}

/// Handle for a pending overwrite/rename transaction returned by [`SkillStorage::commit_swap`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwapHandle {
    pub name: String,
    pub from_name: String,
    pub staging: PathBuf,
    pub backup: PathBuf,
    pub journal: PathBuf,
}

/// Handle for a pending delete transaction returned by [`SkillStorage::commit_delete`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteHandle {
    pub name: String,
    pub backup: PathBuf,
    pub journal: PathBuf,
}

/// Reports filesystem failures surfaced by the skill storage port.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SkillStorageError {
    #[error("skill formal directory is missing: {name}")]
    FormalDirectoryMissing { name: String },
    #[error("skill formal directory already exists: {name}")]
    FormalDirectoryExists { name: String },
    #[error("skill storage operation failed: {message}")]
    OperationFailed { message: String },
}

/// Classifies manifest metadata into "regular file present" without swallowing read failures.
///
/// `Path::is_file()` folds every metadata error into `false`, so an unreadable package
/// directory (revoked permissions, offline cloud placeholders, disconnected shares) would
/// look like a missing manifest and make callers announce the skill as deleted. `NotFound`
/// means absent, and so does `NotADirectory`: a plain file where a package directory is
/// expected is a deterministic answer that Windows already reports as `NotFound`, so it must
/// not surface as a permanent read failure on Unix. Successful metadata that is not a regular
/// file (for example a `SKILL.md` directory) also means "no manifest". Every other metadata
/// error must surface so readers fail closed instead of reporting absence.
pub(crate) fn manifest_present(metadata: io::Result<fs::Metadata>) -> Result<bool, io::Error> {
    match metadata {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// Loads manifest bytes after metadata classified the manifest path, surfacing byte-read errors.
///
/// Once metadata reports a regular file, every read error — including `NotFound` from a package
/// removed between the two syscalls — is a read failure rather than absence. `read_bytes` is a
/// parameter so tests can inject that byte-stage failure without racing the filesystem.
pub(crate) fn load_manifest(
    manifest: &Path,
    read_bytes: impl FnOnce(&Path) -> io::Result<Vec<u8>>,
    map_error: impl Fn(io::Error) -> SkillStorageError,
) -> Result<Option<Vec<u8>>, SkillStorageError> {
    if !manifest_present(fs::metadata(manifest)).map_err(&map_error)? {
        return Ok(None);
    }
    read_bytes(manifest).map(Some).map_err(map_error)
}

/// Windows raw OS error codes that report an unreachable drive or share as [`io::ErrorKind::NotFound`].
///
/// `ERROR_INVALID_DRIVE` (15), `ERROR_BAD_NETPATH` (53) and `ERROR_BAD_NET_NAME` (67) mean the
/// drive or network share cannot be reached at all. Windows folds them into `NotFound`, so a
/// mapped network drive that disconnects would otherwise look like a missing skills root and
/// leave readers acting on a fabricated empty listing. The remaining `NotFound` codes (for
/// example `ERROR_FILE_NOT_FOUND` 2 and `ERROR_PATH_NOT_FOUND` 3) still mean absent.
const UNREACHABLE_ROOT_OS_ERRORS: [i32; 3] = [15, 53, 67];

/// Reports whether one metadata failure says the root cannot be reached rather than being absent.
fn is_unreachable_root_error(error: &io::Error) -> bool {
    error
        .raw_os_error()
        .is_some_and(|code| UNREACHABLE_ROOT_OS_ERRORS.contains(&code))
}

/// Classifies formal-root metadata into "directory present" without swallowing reachability failures.
///
/// `Path::is_dir()` folds every metadata error into `false`, so a disconnected network drive or
/// revoked permission makes the whole skills root look like an empty tree. `NotFound` and
/// `NotADirectory` mean there is no formal tree yet, which readers treat as empty; a non-directory
/// path that can be inspected has no formal tree either. Windows drive and network failures that
/// only surface as `NotFound` through the raw OS error code still count as unreachable. Every other
/// metadata error must surface so callers diagnose an unreachable root instead of acting on a
/// fabricated empty listing.
pub(crate) fn formal_root_present(metadata: io::Result<fs::Metadata>) -> Result<bool, io::Error> {
    match metadata {
        Ok(metadata) => Ok(metadata.is_dir()),
        Err(error) if is_unreachable_root_error(&error) => Err(error),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// Supplies the on-disk formal skill tree operations required by atomic CRUD and import.
///
/// Implementations must keep formal directories at `<skills_root>/<name>/` with a root
/// `SKILL.md`, reserve transaction staging under `<skills_root>/<STAGING_DIR_NAME>`, keep
/// compensation backups under `<skills_root>/<BACKUP_DIR_NAME>`, and record intent in
/// `<skills_root>/<JOURNAL_DIR_NAME>`. Journals store the skill id so startup recovery can
/// decide directory ownership without treating a same-named unrelated row as the owner.
/// All staging, backup, and journal paths live on the same filesystem as the formal tree so
/// promotion uses rename instead of cross-device copies.
///
/// Reserved directory names and committed skill names occupy disjoint namespaces:
/// [`ora_domain::validate_skill_name`] refuses every dot-prefixed name, which keeps any
/// dot-prefixed reserved directory unclaimable. Without that split a skill would be promoted
/// onto a transaction root and startup reconciliation would delete its package as a leftover, so
/// a new reserved directory must keep the leading dot rather than needing a validation change.
pub trait SkillStorage {
    /// Serializes local mutations from catalog lookup through commit or compensation.
    /// Clones and decorators serving one catalog must expose the same mutex.
    fn mutation_lock(&self) -> &std::sync::Mutex<()>;

    /// Returns the formal package root used by source-state readers after a successful promote.
    fn formal_package_path(&self, _name: &str) -> Option<PathBuf> {
        None
    }

    /// Reserves a unique staging directory for one transaction.
    fn create_staging(&self) -> Result<PathBuf, SkillStorageError>;

    /// Copies the entire formal package for `name` into a staging directory.
    ///
    /// Used by update so an atomic swap preserves every package file the user did not modify
    /// while the handler rewrites only the manifest inside the staging copy.
    fn stage_existing(&self, name: &str, staging: &Path) -> Result<(), SkillStorageError>;

    /// Writes one ordinary file into a staging directory at a validated relative path.
    fn write_file(
        &self,
        staging: &Path,
        relative: &StrictRelativePath,
        bytes: &[u8],
    ) -> Result<(), SkillStorageError>;

    /// Streams one source file into a staging directory at a validated relative path.
    ///
    /// Import commit uses this so package bytes are copied in bounded chunks instead of being
    /// buffered whole, and the destination is created with application-defined permissions.
    fn copy_file(
        &self,
        staging: &Path,
        relative: &StrictRelativePath,
        source: &Path,
    ) -> Result<(), SkillStorageError>;

    /// Writes the `SKILL.md` content into a staging directory root.
    fn write_manifest(&self, staging: &Path, content: &[u8]) -> Result<(), SkillStorageError>;

    /// Promotes a staging directory to the formal `<name>` directory for a new skill.
    fn commit_create(
        &self,
        name: &str,
        skill_id: &SkillId,
        staging: &Path,
    ) -> Result<CreateHandle, SkillStorageError>;

    /// Removes a partially created formal directory and cleans the staging and journal.
    fn rollback_create(&self, handle: &CreateHandle) -> Result<(), SkillStorageError>;

    /// Finalizes a successful create by removing the journal and leftover staging.
    fn finish_create(&self, handle: &CreateHandle) -> Result<(), SkillStorageError>;

    /// Swaps the formal directory for `from_name` (or `name`) with staging content.
    fn commit_swap(
        &self,
        name: &str,
        from_name: &str,
        skill_id: &SkillId,
        previous_updated_at: Option<i64>,
        staging: &Path,
    ) -> Result<SwapHandle, SkillStorageError>;

    /// Restores the original formal directory after an interrupted swap.
    fn rollback_swap(&self, handle: &SwapHandle) -> Result<(), SkillStorageError>;

    /// Finalizes a successful swap by removing the journal and compensation backup.
    fn finish_swap(&self, handle: &SwapHandle) -> Result<(), SkillStorageError>;

    /// Moves the formal `<name>` directory into a compensation backup for deletion.
    fn commit_delete(
        &self,
        name: &str,
        skill_id: &SkillId,
    ) -> Result<DeleteHandle, SkillStorageError>;

    /// Restores the formal directory after an interrupted delete.
    fn rollback_delete(&self, handle: &DeleteHandle) -> Result<(), SkillStorageError>;

    /// Finalizes a successful delete by removing the journal and backup directory.
    fn finish_delete(&self, handle: &DeleteHandle) -> Result<(), SkillStorageError>;

    /// Returns whether a formal directory exists for the name.
    fn formal_exists(&self, name: &str) -> bool;

    /// Checks whether the formal skills root can be inspected.
    ///
    /// A missing root is `Ok(())`: it is a valid empty formal tree, not a failure. Any other
    /// metadata error surfaces as [`SkillStorageError::OperationFailed`] so startup and catalog
    /// readers can diagnose an unreachable root separately from one unreadable package.
    fn check_formal_root(&self) -> Result<(), SkillStorageError>;

    /// Reads `SKILL.md` from an immutable package root outside local formal storage.
    ///
    /// `Ok(None)` strictly means the manifest is absent; an unreadable package root surfaces
    /// as [`SkillStorageError::OperationFailed`] so callers cannot mistake it for deletion.
    fn read_package_manifest(
        &self,
        package_root: &Path,
    ) -> Result<Option<Vec<u8>>, SkillStorageError> {
        let manifest = package_root.join("SKILL.md");
        let read_error = |error: io::Error| SkillStorageError::OperationFailed {
            message: format!("failed to read {}: {error}", manifest.display()),
        };
        load_manifest(&manifest, |path| fs::read(path), read_error)
    }

    /// Reads the formal `SKILL.md` bytes, if the manifest exists.
    ///
    /// `Ok(None)` strictly means the manifest is absent; metadata failures other than
    /// absence surface as [`SkillStorageError::OperationFailed`] so an unreadable package
    /// directory is never reported as a deleted skill.
    fn read_manifest(&self, name: &str) -> Result<Option<Vec<u8>>, SkillStorageError>;

    /// Lists formal directory names excluding reserved transaction directories.
    fn list_formal_names(&self) -> Result<Vec<String>, SkillStorageError>;

    /// Removes one temporary staging or backup entry.
    ///
    /// A package directory's position can be occupied by a plain file; delete still journals
    /// that placeholder into the backup root, so cleanup removes directories recursively and
    /// unlinks non-directory entries instead of assuming every leftover is a directory.
    fn remove_temp(&self, path: &Path) -> Result<(), SkillStorageError>;

    /// Restores a compensation backup directory to the formal `<name>` location.
    fn restore_backup(&self, backup: &Path, name: &str) -> Result<(), SkillStorageError>;

    /// Removes one directory (best effort by the caller's recovery policy).
    fn remove_dir(&self, path: &Path) -> Result<(), SkillStorageError>;

    /// Removes the formal `<name>` directory when it still exists.
    ///
    /// Callers must only use this for incomplete leftovers (no root `SKILL.md`) or for
    /// post-delete cleanup when `commit_delete` already reported the directory missing.
    /// Create and import of an unclaimed name replace leftovers through a journaled swap
    /// instead of calling this, so a failed persist can restore the original package.
    fn remove_formal(&self, name: &str) -> Result<(), SkillStorageError>;

    /// Lists every unresolved transaction journal for startup recovery.
    fn list_journals(&self) -> Result<Vec<TransactionJournal>, SkillStorageError>;

    /// Removes one resolved journal file.
    fn remove_journal(&self, journal: &TransactionJournal) -> Result<(), SkillStorageError>;
}

#[cfg(test)]
mod tests {
    use super::{SkillStorageError, formal_root_present, load_manifest, manifest_present};
    use pretty_assertions::assert_eq;
    use std::{fs, io};
    use tempfile::TempDir;

    #[test]
    fn not_found_metadata_means_the_manifest_is_absent() {
        let error = io::Error::new(io::ErrorKind::NotFound, "missing");

        assert_eq!(manifest_present(Err(error)).unwrap(), false);
    }

    #[test]
    fn not_a_directory_metadata_means_the_manifest_is_absent() {
        // A plain file where a package directory is expected: deterministic on every platform,
        // so it must read as absent instead of an endless read failure.
        let error = io::Error::new(io::ErrorKind::NotADirectory, "not a directory");

        assert_eq!(manifest_present(Err(error)).unwrap(), false);
    }

    #[test]
    fn other_metadata_errors_stay_errors() {
        let error = manifest_present(Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "denied",
        )))
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(error.to_string(), "denied");

        let other = manifest_present(Err(io::Error::other("disk on fire"))).unwrap_err();
        assert_eq!(other.to_string(), "disk on fire");
    }

    #[test]
    fn regular_file_metadata_means_present() {
        let temp = TempDir::new().unwrap();
        let manifest = temp.path().join("SKILL.md");
        fs::write(&manifest, b"# body").unwrap();

        assert_eq!(manifest_present(fs::metadata(&manifest)).unwrap(), true);
    }

    #[test]
    fn directory_metadata_means_no_manifest() {
        let temp = TempDir::new().unwrap();
        let manifest = temp.path().join("SKILL.md");
        fs::create_dir(&manifest).unwrap();

        assert_eq!(manifest_present(fs::metadata(&manifest)).unwrap(), false);
    }

    #[test]
    fn byte_read_errors_after_regular_metadata_are_read_failures() {
        let temp = TempDir::new().unwrap();
        let manifest = temp.path().join("SKILL.md");
        fs::write(&manifest, b"# body").unwrap();

        for kind in [
            io::ErrorKind::NotFound,
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::Other,
        ] {
            let error = load_manifest(
                &manifest,
                |_| Err(io::Error::new(kind, "byte read failed")),
                |error| SkillStorageError::OperationFailed {
                    message: error.to_string(),
                },
            )
            .unwrap_err();

            assert_eq!(
                error,
                SkillStorageError::OperationFailed {
                    message: "byte read failed".to_string(),
                },
                "{kind:?} must surface instead of reading as absent"
            );
        }
    }

    #[test]
    fn absent_metadata_skips_the_byte_read() {
        let temp = TempDir::new().unwrap();
        let manifest = temp.path().join("missing").join("SKILL.md");

        let loaded = load_manifest(
            &manifest,
            |_| panic!("absent manifests must not be read"),
            |error| SkillStorageError::OperationFailed {
                message: error.to_string(),
            },
        )
        .unwrap();

        assert_eq!(loaded, None);
    }

    #[test]
    fn not_found_root_metadata_means_no_formal_tree() {
        let error = io::Error::new(io::ErrorKind::NotFound, "missing");

        assert_eq!(formal_root_present(Err(error)).unwrap(), false);
    }

    #[test]
    fn not_a_directory_root_metadata_means_no_formal_tree() {
        let error = io::Error::new(io::ErrorKind::NotADirectory, "not a directory");

        assert_eq!(formal_root_present(Err(error)).unwrap(), false);
    }

    #[test]
    fn other_root_metadata_errors_stay_errors() {
        let error = formal_root_present(Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "denied",
        )))
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(error.to_string(), "denied");

        let disconnected =
            formal_root_present(Err(io::Error::other("network name no longer available")))
                .unwrap_err();
        assert_eq!(disconnected.to_string(), "network name no longer available");
    }

    #[test]
    fn windows_drive_and_network_errors_are_unreachable_roots_not_absent_trees() {
        // Windows reports these three codes as NotFound: an unmapped drive (15), a missing
        // network path (53) and a missing network name (67). A disconnected mapped drive must
        // surface as unreachable instead of passing for an empty formal tree.
        for code in [15, 53, 67] {
            let error = formal_root_present(Err(io::Error::from_raw_os_error(code))).unwrap_err();

            assert_eq!(error.raw_os_error(), Some(code));
        }
    }

    #[cfg(windows)]
    #[test]
    fn absent_file_and_path_errors_keep_meaning_no_formal_tree() {
        for code in [2, 3] {
            assert_eq!(
                formal_root_present(Err(io::Error::from_raw_os_error(code))).unwrap(),
                false
            );
        }
    }

    #[test]
    fn directory_metadata_means_the_root_is_present() {
        let temp = TempDir::new().unwrap();

        assert_eq!(
            formal_root_present(fs::metadata(temp.path())).unwrap(),
            true
        );
    }

    #[test]
    fn file_metadata_means_no_formal_tree() {
        let temp = TempDir::new().unwrap();
        let root = temp.path().join("skills");
        fs::write(&root, b"not a directory").unwrap();

        assert_eq!(formal_root_present(fs::metadata(&root)).unwrap(), false);
    }
}
