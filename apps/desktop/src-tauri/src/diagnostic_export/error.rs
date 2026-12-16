//! Destination validation and contract-error classification for diagnostic ZIP exports.
//!
//! Keeps recoverable failure reasons typed at the host boundary so the frontend never parses raw
//! English strings, while attaching path-free sanitized error sources for `RequestLifecycle` host
//! logging.

use ora_backend::{BackendError, ErrorClassification};
use ora_contracts::{EmptyErrorParams, PublicError};
use ora_utils::archive::ZipExportError;
use ora_utils::fs::PathWriteLockError;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use thiserror::Error;

use super::package::PackageError;

/// Path-free summary of an `io::Error` for host logs.
///
/// `docs/core/logging.md` forbids absolute paths in log fields, and `tempfile::NamedTempFile`
/// embeds the full destination directory in its `PathError` message. Recording only `ErrorKind`
/// and the raw OS code keeps failures diagnosable without leaking user paths into exported logs.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
struct SanitizedIoError {
    kind: io::ErrorKind,
    raw_os_error: Option<i32>,
}

impl SanitizedIoError {
    fn from_io(error: &io::Error) -> Self {
        Self {
            kind: error.kind(),
            raw_os_error: error.raw_os_error(),
        }
    }
}

impl fmt::Display for SanitizedIoError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.raw_os_error {
            Some(code) => write!(
                formatter,
                "I/O error (kind={:?}, os_error={code})",
                self.kind
            ),
            None => write!(formatter, "I/O error (kind={:?})", self.kind),
        }
    }
}

impl std::error::Error for SanitizedIoError {}

/// Path-free error source attached to `BackendError` for host logging.
#[derive(Debug, Error)]
enum SanitizedExportSource {
    #[error("the export destination has no file name")]
    MissingFileName,
    #[error("the export destination is inside Ora's own directories")]
    Protected,
    #[error("the export destination directory is unavailable: {0}")]
    DestinationUnavailable(#[source] SanitizedIoError),
    #[error("archive I/O failed: {0}")]
    ArchiveIo(#[source] SanitizedIoError),
    #[error("archive entry copy failed: {0}")]
    EntryIo(#[source] SanitizedIoError),
    #[error("{0}")]
    Other(String),
}

impl SanitizedExportSource {
    fn from_destination(destination: &DestinationError) -> Self {
        match destination {
            DestinationError::MissingFileName => Self::MissingFileName,
            DestinationError::Protected => Self::Protected,
            DestinationError::Unavailable(source) => {
                Self::DestinationUnavailable(SanitizedIoError::from_io(source))
            }
        }
    }

    fn from_package(error: &PackageError) -> Self {
        match error {
            PackageError::Archive(archive_error) => match archive_error.io_error() {
                Some(io_error) => {
                    if let Some(destination) = io_error
                        .get_ref()
                        .and_then(|source| source.downcast_ref::<DestinationError>())
                    {
                        Self::from_destination(destination)
                    } else {
                        Self::ArchiveIo(SanitizedIoError::from_io(io_error))
                    }
                }
                None => match archive_error {
                    ZipExportError::InvalidEntryName(_) => {
                        Self::Other("archive entry name was rejected".to_owned())
                    }
                    ZipExportError::Poisoned => Self::Other(archive_error.to_string()),
                    ZipExportError::Zip(zip_error) => {
                        Self::Other(format!("zip archive error: {zip_error}"))
                    }
                    ZipExportError::Io(io_error) => {
                        Self::ArchiveIo(SanitizedIoError::from_io(io_error))
                    }
                },
            },
            PackageError::Entry(io_error) => Self::EntryIo(SanitizedIoError::from_io(io_error)),
            PackageError::Manifest(manifest_error) => {
                Self::Other(format!("manifest encoding failed: {manifest_error}"))
            }
        }
    }
}

/// Reports why a user-selected export destination cannot be written to.
#[derive(Debug, Error)]
pub(super) enum DestinationError {
    #[error("the export destination has no file name")]
    MissingFileName,
    #[error("the export destination directory is unavailable: {0}")]
    Unavailable(#[source] io::Error),
    #[error("the export destination is inside Ora's own directories")]
    Protected,
}

/// Identifies whether destination validation ran before packaging or immediately before publish.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DestinationCheckPhase {
    Initial,
    BeforePublish,
}

impl DestinationError {
    /// Classifies a destination refusal into its single canonical contract-error mapping.
    fn classify(
        &self,
        phase: DestinationCheckPhase,
    ) -> (ErrorClassification, PublicError, &'static str) {
        match self {
            Self::Protected => (
                ErrorClassification::Forbidden,
                PublicError::DiagnosticExportDestinationProtected(EmptyErrorParams {}),
                match phase {
                    DestinationCheckPhase::Initial => {
                        "diagnostic export destination is inside Ora's own directories"
                    }
                    DestinationCheckPhase::BeforePublish => {
                        "diagnostic export destination moved inside Ora's own directories before publish"
                    }
                },
            ),
            Self::MissingFileName => (
                ErrorClassification::InvalidRequest,
                PublicError::DiagnosticExportDestinationUnavailable(EmptyErrorParams {}),
                "diagnostic export destination has no file name",
            ),
            Self::Unavailable(source) if is_not_writable(source) => (
                ErrorClassification::Forbidden,
                PublicError::DiagnosticExportPermissionDenied(EmptyErrorParams {}),
                match phase {
                    DestinationCheckPhase::Initial => {
                        "diagnostic export destination directory cannot be accessed"
                    }
                    DestinationCheckPhase::BeforePublish => {
                        "diagnostic export destination directory cannot be accessed before publish"
                    }
                },
            ),
            Self::Unavailable(_) => (
                ErrorClassification::HostUnavailable,
                PublicError::DiagnosticExportDestinationUnavailable(EmptyErrorParams {}),
                match phase {
                    DestinationCheckPhase::Initial => {
                        "diagnostic export destination directory is unavailable"
                    }
                    DestinationCheckPhase::BeforePublish => {
                        "diagnostic export destination directory became unavailable before publish"
                    }
                },
            ),
        }
    }

    /// Converts a destination refusal into its typed public contract error with path-free logging.
    pub(super) fn into_backend_error(self) -> BackendError {
        let (classification, public_error, context) = self.classify(DestinationCheckPhase::Initial);
        let source = SanitizedExportSource::from_destination(&self);
        BackendError::with_source(classification, public_error, context, source)
    }

    /// Wraps this error as an `io::Error` so `before_publish` can carry it through `ZipExport`
    /// without losing the distinction between a protected directory and ordinary permission denial.
    pub(super) fn into_io_error(self) -> io::Error {
        let kind = match &self {
            Self::Protected => io::ErrorKind::PermissionDenied,
            Self::MissingFileName => io::ErrorKind::InvalidInput,
            Self::Unavailable(source) => source.kind(),
        };
        io::Error::new(kind, self)
    }
}

/// Refuses a destination whose resolved location is inside one of Ora's own directories.
///
/// The save dialog's overwrite confirmation only says the user accepts replacing the chosen file;
/// if that file is Ora-managed data (a session history, a database, an installed plugin), the
/// replacement would destroy it. The check resolves symbolic links and directory aliases on both
/// sides before comparing.
pub(super) fn validate_destination(
    destination: &Path,
    protected: &[PathBuf],
) -> Result<(), DestinationError> {
    let file_name = destination
        .file_name()
        .ok_or(DestinationError::MissingFileName)?;
    let parent = destination
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let resolved_parent = parent
        .canonicalize()
        .map_err(DestinationError::Unavailable)?;
    let resolved = resolved_parent.join(file_name);
    // An existing destination may itself be a link into a protected directory.
    let resolved = resolved.canonicalize().unwrap_or(resolved);
    for directory in protected {
        let directory = directory
            .canonicalize()
            .unwrap_or_else(|_| directory.clone());
        // Both checks matter: `persist` replaces the directory entry, not a link's target, so a
        // link inside a protected directory that points elsewhere would still put the ZIP there
        // even though `resolved` points outside it.
        if resolved_parent.starts_with(&directory) || resolved.starts_with(&directory) {
            return Err(DestinationError::Protected);
        }
    }
    Ok(())
}

/// Reports that another diagnostic export already holds the single export slot.
pub(super) fn export_in_progress_error() -> BackendError {
    BackendError::new(
        ErrorClassification::Conflict,
        PublicError::DiagnosticExportInProgress(EmptyErrorParams {}),
        "another diagnostic export is already running",
    )
}

/// Classifies a refusal to lock the destination, using the existing destination error contract.
///
/// Does not attach `PathWriteLockError` as a source because its `Display` includes the absolute
/// destination path, which `docs/core/logging.md` forbids in host logs.
pub(super) fn destination_lock_error(error: PathWriteLockError) -> BackendError {
    match error {
        PathWriteLockError::Busy { .. } => BackendError::new(
            ErrorClassification::Conflict,
            PublicError::DiagnosticExportDestinationBusy(EmptyErrorParams {}),
            "another export is already writing to the diagnostic export destination",
        ),
        PathWriteLockError::MissingFileName { .. } => {
            DestinationError::MissingFileName.into_backend_error()
        }
        PathWriteLockError::Unavailable {
            kind, raw_os_error, ..
        } => {
            let source = raw_os_error
                .map(io::Error::from_raw_os_error)
                .unwrap_or_else(|| io::Error::from(kind));
            DestinationError::Unavailable(source).into_backend_error()
        }
    }
}

/// Maps invalid or missing session lookups to the dedicated export error while keeping genuine
/// internal backend faults intact.
pub(super) fn classify_session_error(error: BackendError) -> BackendError {
    match error.classification() {
        ErrorClassification::InvalidRequest | ErrorClassification::NotFound => {
            BackendError::with_source(
                error.classification(),
                PublicError::DiagnosticExportSessionUnavailable(EmptyErrorParams {}),
                "the session cannot be exported",
                error,
            )
        }
        _ => error,
    }
}

/// Maps package assembly and publish failures to their public contract errors without leaking
/// destination paths into host logs.
pub(super) fn classify_package_error(error: PackageError) -> BackendError {
    let classification = match &error {
        PackageError::Archive(archive_error) => archive_error.io_error().and_then(|io_error| {
            if let Some(destination) = io_error
                .get_ref()
                .and_then(|source| source.downcast_ref::<DestinationError>())
            {
                return Some(destination.classify(DestinationCheckPhase::BeforePublish));
            }
            if is_storage_full(io_error) {
                return Some((
                    ErrorClassification::HostUnavailable,
                    PublicError::DiagnosticExportStorageFull(EmptyErrorParams {}),
                    "diagnostic export ran out of disk space",
                ));
            }
            if is_not_writable(io_error) {
                return Some((
                    ErrorClassification::Forbidden,
                    PublicError::DiagnosticExportPermissionDenied(EmptyErrorParams {}),
                    "diagnostic export destination is not writable",
                ));
            }
            match io_error.kind() {
                io::ErrorKind::NotFound
                | io::ErrorKind::IsADirectory
                | io::ErrorKind::NotADirectory => Some((
                    ErrorClassification::HostUnavailable,
                    PublicError::DiagnosticExportDestinationUnavailable(EmptyErrorParams {}),
                    "diagnostic export destination directory is unavailable",
                )),
                _ => None,
            }
        }),
        PackageError::Entry(io_error) if is_storage_full(io_error) => Some((
            ErrorClassification::HostUnavailable,
            PublicError::DiagnosticExportStorageFull(EmptyErrorParams {}),
            "diagnostic export ran out of disk space",
        )),
        PackageError::Entry(io_error) if is_read_only(io_error) => Some((
            ErrorClassification::Forbidden,
            PublicError::DiagnosticExportPermissionDenied(EmptyErrorParams {}),
            "diagnostic export destination is not writable",
        )),
        _ => None,
    };

    let source = SanitizedExportSource::from_package(&error);
    match classification {
        Some((kind, public_error, context)) => {
            BackendError::with_source(kind, public_error, context, source)
        }
        None => BackendError::internal("diagnostic export failed", source),
    }
}

/// Reports whether permissions or a read-only mount prevent destination writes.
fn is_not_writable(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::PermissionDenied || is_read_only(error)
}

/// Recognizes read-only mounts and write-protected media, including raw OS codes (`EROFS` on
/// Unix, `ERROR_WRITE_PROTECT` on Windows), without matching ordinary source-read permissions.
fn is_read_only(error: &io::Error) -> bool {
    if error.kind() == io::ErrorKind::ReadOnlyFilesystem {
        return true;
    }
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(19)) {
        return true;
    }
    #[cfg(unix)]
    if matches!(error.raw_os_error(), Some(30)) {
        return true;
    }
    false
}

/// Recognizes disk-full and disk-quota I/O errors across platforms, including raw OS codes when
/// `ErrorKind` is still mapped to `Uncategorized` or `Other`.
fn is_storage_full(error: &io::Error) -> bool {
    if matches!(
        error.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    ) {
        return true;
    }
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(112 | 39)) {
        return true;
    }
    #[cfg(target_os = "linux")]
    if matches!(error.raw_os_error(), Some(28 | 122)) {
        return true;
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    if matches!(error.raw_os_error(), Some(28 | 69)) {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{
        DestinationError, classify_package_error, classify_session_error, export_in_progress_error,
    };
    use crate::diagnostic_export::package::PackageError;
    use ora_backend::{BackendError, ErrorClassification};
    use ora_contracts::{EmptyErrorParams, PublicError};
    use ora_utils::archive::ZipExportError;
    use pretty_assertions::assert_eq;
    use std::io;

    /// A pre-publish protected-directory refusal stays `diagnostic_export_destination_protected`
    /// even though `before_publish` passes it back as an `io::Error` with `PermissionDenied` kind.
    #[test]
    fn pre_publish_protected_destination_is_not_masked_as_permission_denied() {
        let package_error = PackageError::Archive(ZipExportError::Io(
            DestinationError::Protected.into_io_error(),
        ));
        let backend_error = classify_package_error(package_error);

        assert_eq!(
            (
                backend_error.classification(),
                backend_error.public_error().code(),
            ),
            (
                ErrorClassification::Forbidden,
                "diagnostic_export_destination_protected",
            )
        );
    }

    /// Disk-full, permission-denied, missing-directory, and uncategorized archive errors map to
    /// their respective public codes.
    #[test]
    fn archive_io_errors_classify_into_actionable_contract_codes() {
        let storage_full = classify_package_error(PackageError::Archive(ZipExportError::Io(
            io::Error::from(io::ErrorKind::StorageFull),
        )));
        let quota_exceeded = classify_package_error(PackageError::Archive(ZipExportError::Io(
            io::Error::from(io::ErrorKind::QuotaExceeded),
        )));
        let permission_denied = classify_package_error(PackageError::Archive(ZipExportError::Io(
            io::Error::from(io::ErrorKind::PermissionDenied),
        )));
        let read_only_fs = classify_package_error(PackageError::Archive(ZipExportError::Io(
            io::Error::from(io::ErrorKind::ReadOnlyFilesystem),
        )));
        let missing_dir = classify_package_error(PackageError::Archive(ZipExportError::Io(
            io::Error::from(io::ErrorKind::NotFound),
        )));
        let became_dir = classify_package_error(PackageError::Archive(ZipExportError::Io(
            io::Error::from(io::ErrorKind::IsADirectory),
        )));
        let not_a_dir = classify_package_error(PackageError::Archive(ZipExportError::Io(
            io::Error::from(io::ErrorKind::NotADirectory),
        )));
        let entry_read_only = classify_package_error(PackageError::Entry(io::Error::from(
            io::ErrorKind::ReadOnlyFilesystem,
        )));
        let entry_permission_denied = classify_package_error(PackageError::Entry(io::Error::from(
            io::ErrorKind::PermissionDenied,
        )));
        let entry_read_error = classify_package_error(PackageError::Entry(io::Error::from(
            io::ErrorKind::UnexpectedEof,
        )));
        let recheck_permission_denied =
            classify_package_error(PackageError::Archive(ZipExportError::Io(
                DestinationError::Unavailable(io::Error::from(io::ErrorKind::PermissionDenied))
                    .into_io_error(),
            )));

        assert_eq!(
            [
                storage_full.public_error().code(),
                quota_exceeded.public_error().code(),
                permission_denied.public_error().code(),
                read_only_fs.public_error().code(),
                missing_dir.public_error().code(),
                became_dir.public_error().code(),
                not_a_dir.public_error().code(),
                entry_read_only.public_error().code(),
                entry_permission_denied.public_error().code(),
                entry_read_error.public_error().code(),
                recheck_permission_denied.public_error().code(),
            ],
            [
                "diagnostic_export_storage_full",
                "diagnostic_export_storage_full",
                "diagnostic_export_permission_denied",
                "diagnostic_export_permission_denied",
                "diagnostic_export_destination_unavailable",
                "diagnostic_export_destination_unavailable",
                "diagnostic_export_destination_unavailable",
                "diagnostic_export_permission_denied",
                "internal_error",
                "internal_error",
                "diagnostic_export_permission_denied",
            ]
        );
    }

    /// Initial destination validation maps protected directories to
    /// `diagnostic_export_destination_protected`, not generic permission denied.
    #[test]
    fn initial_protected_destination_maps_to_protected_code() {
        let protected = DestinationError::Protected.into_backend_error();
        let read_only =
            DestinationError::Unavailable(io::Error::from(io::ErrorKind::ReadOnlyFilesystem))
                .into_backend_error();

        assert_eq!(
            [
                (protected.classification(), protected.public_error().code()),
                (read_only.classification(), read_only.public_error().code()),
            ],
            [
                (
                    ErrorClassification::Forbidden,
                    "diagnostic_export_destination_protected",
                ),
                (
                    ErrorClassification::Forbidden,
                    "diagnostic_export_permission_denied",
                ),
            ]
        );
    }

    /// Temporary-file creation errors from `tempfile` embed the absolute destination path in
    /// `PathError`; host log error chains must strip the path while retaining the I/O kind.
    #[test]
    fn host_error_chain_never_contains_absolute_destination_paths() {
        let temp = tempfile::TempDir::new().unwrap();
        let secret_dir = temp.path().join("private-user-export-folder");
        let path_bearing_io = tempfile::NamedTempFile::new_in(&secret_dir).unwrap_err();
        assert!(
            path_bearing_io
                .to_string()
                .contains("private-user-export-folder"),
            "expected tempfile error to embed the destination path"
        );

        let backend_error =
            classify_package_error(PackageError::Archive(ZipExportError::Io(path_bearing_io)));
        let mut chain = vec![backend_error.to_string()];
        let mut current: Option<&(dyn std::error::Error + 'static)> =
            std::error::Error::source(&backend_error);
        while let Some(source) = current {
            chain.push(source.to_string());
            current = source.source();
        }
        let joined = chain.join(" | ");

        assert_eq!(
            backend_error.public_error().code(),
            "diagnostic_export_destination_unavailable"
        );
        assert!(
            !joined.contains("private-user-export-folder"),
            "host error chain leaked destination path: {joined}"
        );
        assert!(
            joined.contains("NotFound"),
            "host error chain should still include ErrorKind: {joined}"
        );
    }

    /// Platform raw OS disk-full codes are classified as `diagnostic_export_storage_full`.
    #[test]
    fn platform_disk_full_os_code_classifies_as_storage_full() {
        #[cfg(windows)]
        let raw_code = 112;
        #[cfg(unix)]
        let raw_code = 28;

        let error =
            classify_package_error(PackageError::Entry(io::Error::from_raw_os_error(raw_code)));
        assert_eq!(
            error.public_error().code(),
            "diagnostic_export_storage_full"
        );
    }

    /// Platform raw OS read-only / write-protected codes classify as
    /// `diagnostic_export_permission_denied` for both archive and entry write failures.
    #[test]
    fn platform_read_only_os_code_classifies_as_permission_denied() {
        #[cfg(windows)]
        let raw_code = 19;
        #[cfg(unix)]
        let raw_code = 30;

        let archive_error = classify_package_error(PackageError::Archive(ZipExportError::Io(
            io::Error::from_raw_os_error(raw_code),
        )));
        let entry_error =
            classify_package_error(PackageError::Entry(io::Error::from_raw_os_error(raw_code)));
        assert_eq!(
            [
                archive_error.public_error().code(),
                entry_error.public_error().code(),
            ],
            [
                "diagnostic_export_permission_denied",
                "diagnostic_export_permission_denied",
            ]
        );
    }

    /// Session lookup refusals map to `diagnostic_export_session_unavailable` while internal
    /// backend faults remain `internal_error`.
    #[test]
    fn session_errors_distinguish_unavailable_session_from_internal_fault() {
        let invalid = classify_session_error(BackendError::new(
            ErrorClassification::InvalidRequest,
            PublicError::InvalidRequest(EmptyErrorParams {}),
            "invalid session id",
        ));
        let not_found = classify_session_error(BackendError::new(
            ErrorClassification::NotFound,
            PublicError::SessionNotFound(EmptyErrorParams {}),
            "session missing",
        ));
        let internal = classify_session_error(BackendError::internal(
            "db failure",
            io::Error::other("sqlite busy"),
        ));

        assert_eq!(
            [
                invalid.public_error().code(),
                not_found.public_error().code(),
                internal.public_error().code(),
                export_in_progress_error().public_error().code(),
            ],
            [
                "diagnostic_export_session_unavailable",
                "diagnostic_export_session_unavailable",
                "internal_error",
                "diagnostic_export_in_progress",
            ]
        );
    }
}
