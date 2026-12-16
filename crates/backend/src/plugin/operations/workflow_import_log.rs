//! Host-owned structured logs for workflow document import results.
//!
//! Host logs report lifecycle facts only (plugin logging decision D1): one line per document's
//! outcome plus one operation-level summary, carrying metadata and never the document body.
//! Failure reasons that quote document values (JSON/graph diagnostics and workflow name/version
//! conflicts) are reduced to their fixed category before logging; other system errors keep their
//! diagnostic text.

use ora_contracts::{ImportedWorkflowOutcome, MarketplaceWorkflowOutcome};
use ora_logging::{ora_info, ora_warn};

/// How many leading characters of a failure reason a host log line keeps.
///
/// A parse or store error is diagnostic metadata, not a place to dump an unbounded message into
/// `ora.log`; when a reason is longer, the line keeps these 512 characters followed by `…` (513
/// characters at most), retaining the leading cause while keeping the line bounded.
const FAILURE_REASON_PREFIX_MAX_CHARS: usize = 512;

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

    /// Returns whether a conflict the record already carried is a neutral fact for this operation.
    ///
    /// Only an upgrade stays inside the running install cycle and treats a known conflict as
    /// neutral. An install (including a pack install) and the explicit card retry still need
    /// attention for any conflict, because that action did not import the document.
    fn treats_known_conflict_as_neutral(self) -> bool {
        matches!(self, Self::Update)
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
    let operation_field = operation.as_str();
    match outcome {
        MarketplaceWorkflowOutcome::Imported {
            plugin_id,
            source_file,
            workflow_id,
            ..
        } => ora_info!(
            operation = operation_field,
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
            operation = operation_field,
            plugin_id = %plugin_id,
            source_file = %source_file,
            outcome = "skipped_processed",
            "workflow document import result"
        ),
        MarketplaceWorkflowOutcome::SkippedDeletedCopy {
            plugin_id,
            source_file,
        } => ora_info!(
            operation = operation_field,
            plugin_id = %plugin_id,
            source_file = %source_file,
            outcome = "skipped_deleted_copy",
            "workflow document import result"
        ),
        // Only an upgrade treats a conflict the record already carried as a neutral fact.
        MarketplaceWorkflowOutcome::SkippedConflict {
            plugin_id,
            source_file,
            known_conflict,
            ..
        } if operation.treats_known_conflict_as_neutral() && *known_conflict => ora_info!(
            operation = operation_field,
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
            operation = operation_field,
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
            operation = operation_field,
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
///
/// The summary is also emitted when `documents` is zero: a zero-document operation is itself a
/// fact worth finding in host logs, and every operation reports its outcome the same way.
fn log_summary(operation: WorkflowImportOperation, plugin_id: &str, counts: &ImportCounts) {
    // A failure, a first conflict, or any conflict reported by an explicit install or retry needs
    // attention; only an upgrade treats a conflict the record already carried as neutral.
    let needs_attention = counts.failed > 0
        || counts.new_conflicts > 0
        || (!operation.treats_known_conflict_as_neutral() && counts.skipped_conflict > 0);
    let operation = operation.as_str();
    if needs_attention {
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

/// Caps a failure reason to its leading [`FAILURE_REASON_PREFIX_MAX_CHARS`] characters.
///
/// Parser, graph-validation and workflow name/version conflict diagnostics can echo arbitrary
/// values from the document, such as node prompts or the workflow title. Host logs keep only their
/// fixed category and drop everything after the first `: `; failures from the data directory or
/// the store keep their diagnostic text.
fn bounded_reason(reason: &str) -> String {
    let reason = match reason.split_once(": ") {
        Some((category, _))
            if matches!(
                category,
                "document is not valid JSON"
                    | "document is not an executable workflow graph"
                    | "document is not valid UTF-8"
                    | "workflow name already exists"
                    | "workflow version already exists"
            ) =>
        {
            category
        }
        _ => reason,
    };
    match reason.char_indices().nth(FAILURE_REASON_PREFIX_MAX_CHARS) {
        Some((cut, _)) => format!("{}…", &reason[..cut]),
        None => reason.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::{FAILURE_REASON_PREFIX_MAX_CHARS, WorkflowImportOperation, bounded_reason};

    /// Only an upgrade treats a known conflict as neutral; install and retry stay warnings.
    #[test]
    fn only_an_upgrade_treats_a_known_conflict_as_neutral() {
        assert!(WorkflowImportOperation::Update.treats_known_conflict_as_neutral());
        assert!(!WorkflowImportOperation::Install.treats_known_conflict_as_neutral());
        assert!(!WorkflowImportOperation::Retry.treats_known_conflict_as_neutral());
        assert!(!WorkflowImportOperation::LocalImport.treats_known_conflict_as_neutral());
    }

    /// An operation with no documents still emits one zero-count summary line.
    #[test]
    fn an_empty_operation_still_logs_one_zero_document_summary() {
        let ((), logged) = ora_logging::capture_trace_logging(|| {
            super::log_marketplace_import(WorkflowImportOperation::Install, "official/demo", &[]);
        });
        assert!(
            logged.contains("workflow document import summary"),
            "{logged}"
        );
        assert!(logged.contains("documents=0"), "{logged}");
        assert!(
            !logged.contains("workflow document import result"),
            "{logged}"
        );
    }

    /// Short reasons are preserved so the whole diagnostic survives.
    #[test]
    fn a_short_failure_reason_is_kept_verbatim() {
        assert_eq!(
            bounded_reason("document is not valid JSON"),
            "document is not valid JSON"
        );
    }

    /// A reason exactly at the kept prefix is not marked as truncated.
    #[test]
    fn a_failure_reason_at_the_prefix_limit_is_not_truncated() {
        let reason = "x".repeat(FAILURE_REASON_PREFIX_MAX_CHARS);
        assert_eq!(bounded_reason(&reason), reason);
    }

    /// Document-quoting diagnostics keep only their fixed category.
    #[test]
    fn document_quoting_failure_reasons_keep_only_their_category() {
        let cases = [
            (
                "document is not valid JSON: invalid type: string \"PRIVATE_MARKER\", expected struct DeclaredDocument",
                "document is not valid JSON",
            ),
            (
                "document is not an executable workflow graph: node start has unknown node type PRIVATE_MARKER",
                "document is not an executable workflow graph",
            ),
            (
                "document is not valid UTF-8: stream did not contain valid UTF-8",
                "document is not valid UTF-8",
            ),
            (
                "workflow name already exists: local/PRIVATE_MARKER",
                "workflow name already exists",
            ),
            (
                "workflow version already exists: id/PRIVATE_MARKER",
                "workflow version already exists",
            ),
        ];
        for (reason, expected) in cases {
            assert_eq!(bounded_reason(reason), expected, "{reason}");
        }
    }

    /// Non-document failure reasons keep their diagnostics, including a colon.
    #[test]
    fn other_failure_reasons_keep_their_diagnostics() {
        assert_eq!(
            bounded_reason("database is locked: retry later"),
            "database is locked: retry later"
        );
        assert_eq!(
            bounded_reason("the workflow document source kept changing while it was imported"),
            "the workflow document source kept changing while it was imported"
        );
        assert_eq!(
            bounded_reason("document is not valid UTF-8"),
            "document is not valid UTF-8"
        );
    }

    /// A longer reason is cut on a character boundary and marked as truncated.
    #[test]
    fn a_long_failure_reason_is_truncated_by_characters() {
        let reason = "错".repeat(FAILURE_REASON_PREFIX_MAX_CHARS + 10);
        let bounded = bounded_reason(&reason);
        assert_eq!(
            bounded,
            format!("{}…", "错".repeat(FAILURE_REASON_PREFIX_MAX_CHARS))
        );
    }
}
