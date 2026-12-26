use crate::error::HistoryError;
use std::path::{Path, PathBuf};

/// Splits the session tree two levels deep, the way Git shards its object store.
pub(crate) const SHARD_WIDTH: usize = 2;
/// File suffix of a committed session history.
pub(crate) const HISTORY_SUFFIX: &str = ".jsonl";
/// File suffix of a branch snapshot staged for an atomic rename.
pub(crate) const TEMP_HISTORY_SUFFIX: &str = ".jsonl.tmp";
/// File suffix of the marker that protects an uncommitted branch snapshot from startup cleanup.
pub(crate) const PENDING_HISTORY_SUFFIX: &str = ".jsonl.pending";

/// Derives the controlled relative history file path (`<shard1>/<shard2>/<session_id>.jsonl`)
/// using forward slashes so diagnostics can identify the file without exposing host absolute paths.
pub fn relative_history_file(session_id: &str) -> Result<String, HistoryError> {
    let (first, second, identifier) = sharded_components(session_id)?;
    Ok(format!("{first}/{second}/{identifier}{HISTORY_SUFFIX}"))
}

/// Derives the history file path that belongs to one Ora session identifier.
///
/// Session identifiers are random UUID v4 values, so the leading hex characters
/// are uniformly distributed and split the tree into 65,536 directories. The path
/// is derived rather than stored because a second recorded location would be a
/// second thing that can disagree about where a session's history lives.
pub fn history_path(root: &Path, session_id: &str) -> Result<PathBuf, HistoryError> {
    history_file_path(root, session_id, HISTORY_SUFFIX)
}

/// Derives the staging path used while a branch snapshot is written atomically.
pub(crate) fn temp_history_path(root: &Path, session_id: &str) -> Result<PathBuf, HistoryError> {
    history_file_path(root, session_id, TEMP_HISTORY_SUFFIX)
}

/// Derives the pending marker path that protects an uncommitted branch snapshot from cleanup.
pub(crate) fn pending_history_path(root: &Path, session_id: &str) -> Result<PathBuf, HistoryError> {
    history_file_path(root, session_id, PENDING_HISTORY_SUFFIX)
}

/// Joins the two-level shard directory for one session with a caller-selected file suffix.
fn history_file_path(root: &Path, session_id: &str, suffix: &str) -> Result<PathBuf, HistoryError> {
    let (first, second, identifier) = sharded_components(session_id)?;
    Ok(root
        .join(first)
        .join(second)
        .join(format!("{identifier}{suffix}")))
}

/// Validates the identifier and computes its two-level shard prefix once for all path helpers.
fn sharded_components(session_id: &str) -> Result<(&str, &str, &str), HistoryError> {
    let identifier = validated_identifier(session_id)?;
    let (first, rest) = identifier.split_at(SHARD_WIDTH.min(identifier.len()));
    let second = &rest[..SHARD_WIDTH.min(rest.len())];
    Ok((first, second, identifier))
}

/// Rejects any identifier that would not be a single, self-contained file name.
///
/// The identifier becomes a path component, so this is the boundary where a value
/// that never came from Ora's own generator has to be refused rather than
/// resolved. Every identifier Ora mints is a UUID and passes unchanged.
fn validated_identifier(session_id: &str) -> Result<&str, HistoryError> {
    if is_valid_identifier_component(session_id) {
        Ok(session_id)
    } else {
        Err(HistoryError::InvalidSessionId {
            session_id: session_id.to_string(),
        })
    }
}

/// Reports whether one string is usable as a complete identifier or a shard directory name.
pub(crate) fn is_valid_identifier_component(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-')
}
