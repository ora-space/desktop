//! Host-owned structured logs for workflow document import results.
//!
//! Host logs report lifecycle facts only (plugin logging decision D1): one line per document's
//! outcome plus one operation-level summary, carrying metadata and never the document body.

use ora_contracts::{ImportedWorkflowOutcome, MarketplaceWorkflowOutcome};
use ora_logging::{ora_info, ora_warn};

/// Longest failure reason kept in a host log line, counted in characters.
///
/// A parse or store error is diagnostic metadata, not a place to dump an unbounded message into
/// `ora.log`; truncating keeps each line bounded while retaining the leading cause.
const FAILURE_REASON_MAX_CHARS: usize = 512;

/// Identifies the host path whose workflow document import is being logged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WorkflowImportOperation {
    /// A marketplace install, including a pack install.
    Install,
    /// A marketplace upgrade.
    Update,
    /// An explicit retry from an installed plugin card.
    Retry,
    /// A local `.orax` package import.
    LocalImport,
}

impl WorkflowImportOperation {
    /// Returns the closed `operation` field value used to grep one import path in `ora.log`.
    fn as_str(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Update => "update",
            Self::Retry => "retry",
            Self::LocalImport => "import",
        }
    }
}

/// Counts one operation's document outcomes for the summary line.
#[derive(Debug, Default, PartialEq, Eq)]
struct ImportCounts {
    documents: usize,
    imported: usize,
    skipped_processed: usize,
    skipped_deleted_copy: usize,
    skipped_conflict: usize,
    new_conflicts: usize,
    failed: usize,
}

impl ImportCounts {
    /// Adds one marketplace outcome to the operation's totals.
    fn record_marketplace(&mut self, outcome: &MarketplaceWorkflowOutcome) {
        self.documents += 1;
        match outcome {
            MarketplaceWorkflowOutcome::Imported { .. } => self.imported += 1,
            MarketplaceWorkflowOutcome::SkippedProcessed { .. } => self.skipped_processed += 1,
            MarketplaceWorkflowOutcome::SkippedDeletedCopy { .. } => {
                self.skipped_deleted_copy += 1;
            }
            MarketplaceWorkflowOutcome::SkippedConflict { known_conflict, .. } => {
                self.skipped_conflict += 1;
                if !known_conflict {
                    self.new_conflicts += 1;
                }
            }
            MarketplaceWorkflowOutcome::Failed { .. } => self.failed += 1,
        }
    }

    /// Adds one local import outcome to the operation's totals.
    fn record_local(&mut self, outcome: &ImportedWorkflowOutcome) {
        self.documents += 1;
        match outcome {
            ImportedWorkflowOutcome::Imported { .. } => self.imported += 1,
            ImportedWorkflowOutcome::Failed { .. } => self.failed += 1,
        }
    }
}

/// Logs every marketplace document outcome, then the operation-level summary.
pub(super) fn log_marketplace_import(
    operation: WorkflowImportOperation,
    package_plugin_id: &str,
    outcomes: &[MarketplaceWorkflowOutcome],
) {
    let mut counts = ImportCounts::default();
    for outcome in outcomes {
        counts.record_marketplace(outcome);
        log_marketplace_outcome(operation, outcome);
    }
    log_summary(operation, package_plugin_id, &counts);
}

/// Logs one marketplace document outcome with its structured metadata and no document body.
fn log_marketplace_outcome(
    operation: WorkflowImportOperation,
    outcome: &MarketplaceWorkflowOutcome,
) {
    let operation = operation.as_str();
    match outcome {
        MarketplaceWorkflowOutcome::Imported {
            plugin_id,
            source_file,
            workflow_id,
            ..
        } => ora_info!(
            operation,
            plugin_id = %plugin_id,
            source_file = %source_file,
            outcome = "imported",
            workflow_id = %workflow_id,
            "workflow document import result"
        ),
        MarketplaceWorkflowOutcome::SkippedProcessed {
            plugin_id,
            source_file,
        } => ora_info!(
            operation,
            plugin_id = %plugin_id,
            source_file = %source_file,
            outcome = "skipped_processed",
            "workflow document import result"
        ),
        MarketplaceWorkflowOutcome::SkippedDeletedCopy {
            plugin_id,
            source_file,
        } => ora_info!(
            operation,
            plugin_id = %plugin_id,
            source_file = %source_file,
            outcome = "skipped_deleted_copy",
            "workflow document import result"
        ),
        // A conflict the record already carried is a neutral fact on a later operation; a newly
        // hit or first conflict is what needs to stand out as a warning.
        MarketplaceWorkflowOutcome::SkippedConflict {
            plugin_id,
            source_file,
            known_conflict,
            ..
        } if *known_conflict => ora_info!(
            operation,
            plugin_id = %plugin_id,
            source_file = %source_file,
            outcome = "skipped_conflict",
            known_conflict = *known_conflict,
            "workflow document import result"
        ),
        MarketplaceWorkflowOutcome::SkippedConflict {
            plugin_id,
            source_file,
            known_conflict,
            ..
        } => ora_warn!(
            operation,
            plugin_id = %plugin_id,
            source_file = %source_file,
            outcome = "skipped_conflict",
            known_conflict = *known_conflict,
            "workflow document import result"
        ),
        MarketplaceWorkflowOutcome::Failed {
            plugin_id,
            source_file,
            reason,
        } => ora_warn!(
            operation,
            plugin_id = %plugin_id,
            source_file = %source_file,
            outcome = "failed",
            reason = %bounded_reason(reason),
            "workflow document import result"
        ),
    }
}

/// Logs every local `.orax` document outcome, then the operation-level summary.
pub(super) fn log_local_import(plugin_id: &str, outcomes: &[ImportedWorkflowOutcome]) {
    let operation = WorkflowImportOperation::LocalImport;
    let mut counts = ImportCounts::default();
    for outcome in outcomes {
        counts.record_local(outcome);
        log_local_outcome(operation, plugin_id, outcome);
    }
    log_summary(operation, plugin_id, &counts);
}

/// Logs one local import outcome with its structured metadata and no document body.
fn log_local_outcome(
    operation: WorkflowImportOperation,
    plugin_id: &str,
    outcome: &ImportedWorkflowOutcome,
) {
    let operation = operation.as_str();
    match outcome {
        ImportedWorkflowOutcome::Imported {
            source_file,
            workflow_id,
            ..
        } => ora_info!(
            operation,
            plugin_id = %plugin_id,
            source_file = %source_file,
            outcome = "imported",
            workflow_id = %workflow_id,
            "workflow document import result"
        ),
        ImportedWorkflowOutcome::Failed {
            source_file,
            reason,
        } => ora_warn!(
            operation,
            plugin_id = %plugin_id,
            source_file = %source_file,
            outcome = "failed",
            reason = %bounded_reason(reason),
            "workflow document import result"
        ),
    }
}

/// Emits one summary line per operation so a single grep finds every document outcome of it.
fn log_summary(operation: WorkflowImportOperation, plugin_id: &str, counts: &ImportCounts) {
    let operation = operation.as_str();
    // A failure or a newly hit conflict needs attention; a known conflict stays a neutral fact.
    if counts.failed > 0 || counts.new_conflicts > 0 {
        ora_warn!(
            operation,
            plugin_id = %plugin_id,
            documents = counts.documents,
            imported = counts.imported,
            skipped_processed = counts.skipped_processed,
            skipped_deleted_copy = counts.skipped_deleted_copy,
            skipped_conflict = counts.skipped_conflict,
            new_conflicts = counts.new_conflicts,
            failed = counts.failed,
            "workflow document import summary"
        );
    } else {
        ora_info!(
            operation,
            plugin_id = %plugin_id,
            documents = counts.documents,
            imported = counts.imported,
            skipped_processed = counts.skipped_processed,
            skipped_deleted_copy = counts.skipped_deleted_copy,
            skipped_conflict = counts.skipped_conflict,
            new_conflicts = counts.new_conflicts,
            failed = counts.failed,
            "workflow document import summary"
        );
    }
}

/// Caps a failure reason at [`FAILURE_REASON_MAX_CHARS`] on a character boundary.
fn bounded_reason(reason: &str) -> String {
    match reason.char_indices().nth(FAILURE_REASON_MAX_CHARS) {
        Some((cut, _)) => format!("{}…", &reason[..cut]),
        None => reason.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::{FAILURE_REASON_MAX_CHARS, bounded_reason};

    /// Short reasons are preserved so the whole diagnostic survives.
    #[test]
    fn a_short_failure_reason_is_kept_verbatim() {
        assert_eq!(
            bounded_reason("document is not valid JSON"),
            "document is not valid JSON"
        );
    }

    /// A reason exactly at the limit is not marked as truncated.
    #[test]
    fn a_failure_reason_at_the_limit_is_not_truncated() {
        let reason = "x".repeat(FAILURE_REASON_MAX_CHARS);
        assert_eq!(bounded_reason(&reason), reason);
    }

    /// A longer reason is cut on a character boundary and marked as truncated.
    #[test]
    fn a_long_failure_reason_is_truncated_by_characters() {
        let reason = "错".repeat(FAILURE_REASON_MAX_CHARS + 10);
        let bounded = bounded_reason(&reason);
        assert_eq!(
            bounded,
            format!("{}…", "错".repeat(FAILURE_REASON_MAX_CHARS))
        );
    }
}
