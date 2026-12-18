use ora_application::{
    RepositoryError, graphs_equal_ignoring_viewport, rewrite_graph_skill_references,
};
use ora_domain::{WorkflowId, WorkflowSnapshot, WorkflowSnapshotId};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use crate::repository::connection::bool_to_sqlite;
use crate::repository::workflow::SqliteWorkflowRepository;

const DRAFT_VERSION: &str = "draft";
const MAX_AUTOMATIC_VERSION_COLLISION_RETRIES: u16 = 100;

/// Outcome of atomically rewriting a workflow draft's skill references and publishing a new
/// snapshot within a single SQLite `IMMEDIATE` transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RewriteAndPublishResult {
    Published(WorkflowSnapshot),
    WorkflowNotFound,
    DraftNotFound,
    BaselineConflict,
    NoMatches,
    VersionExhausted,
}

impl SqliteWorkflowRepository {
    /// Atomically verifies the expected published baseline, confirms the rewritten draft matches
    /// the already-validated graph, updates the draft, inserts the new published snapshot, and
    /// activates it within one `IMMEDIATE` SQLite transaction.
    ///
    /// Keeping the read-modify-publish sequence inside one write-locked transaction prevents
    /// concurrent editor saves or publishes from slipping between the baseline check and commit.
    pub fn rewrite_draft_and_publish_snapshot(
        &self,
        workflow_id: &WorkflowId,
        expected_published_snapshot_id: &WorkflowSnapshotId,
        replacements: &[(String, String)],
        expected_rewritten_graph: &str,
        snapshot_id: WorkflowSnapshotId,
        created_at: i64,
    ) -> Result<RewriteAndPublishResult, RepositoryError> {
        self.pool()
            .with_connection_mut(|connection| {
                let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
                let Some((workflow_origin, published_snapshot_id)) = transaction
                    .query_row(
                        "SELECT origin, published_snapshot_id FROM workflows WHERE id = ?1 AND is_deleted = 0",
                        params![workflow_id.as_ref()],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
                    )
                    .optional()?
                else {
                    return Ok(RewriteAndPublishResult::WorkflowNotFound);
                };

                if published_snapshot_id.as_deref() != Some(expected_published_snapshot_id.as_ref())
                {
                    return Ok(RewriteAndPublishResult::BaselineConflict);
                }

                let Some(published_graph) = transaction
                    .query_row(
                        "SELECT graph FROM workflow_snapshots WHERE id = ?1 AND workflow_id = ?2 AND is_deleted = 0",
                        params![expected_published_snapshot_id.as_ref(), workflow_id.as_ref()],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()?
                else {
                    return Ok(RewriteAndPublishResult::BaselineConflict);
                };

                let Some(draft_graph) = transaction
                    .query_row(
                        "SELECT graph FROM workflow_snapshots WHERE workflow_id = ?1 AND version = ?2 AND is_deleted = 0",
                        params![workflow_id.as_ref(), DRAFT_VERSION],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()?
                else {
                    return Ok(RewriteAndPublishResult::DraftNotFound);
                };

                let matches_baseline = graphs_equal_ignoring_viewport(&draft_graph, &published_graph)
                    .unwrap_or(false);
                if !matches_baseline {
                    return Ok(RewriteAndPublishResult::BaselineConflict);
                }

                let (rewritten_graph, changed) =
                    match rewrite_graph_skill_references(&draft_graph, replacements) {
                        Ok(result) => result,
                        Err(_) => return Ok(RewriteAndPublishResult::BaselineConflict),
                    };
                if !changed {
                    return Ok(RewriteAndPublishResult::NoMatches);
                }

                // If another writer touched the draft (even only viewport) between pre-validation
                // and acquiring the transaction lock, check that the rewritten non-viewport content
                // still matches what was validated.
                let validated_matches =
                    graphs_equal_ignoring_viewport(&rewritten_graph, expected_rewritten_graph)
                        .unwrap_or(false);
                if !validated_matches {
                    return Ok(RewriteAndPublishResult::BaselineConflict);
                }

                let Some(version) =
                    next_available_automatic_version(&transaction, workflow_id, created_at)?
                else {
                    return Ok(RewriteAndPublishResult::VersionExhausted);
                };

                let draft_rows = transaction.execute(
                    "UPDATE workflow_snapshots SET graph = ?2, updated_at = ?3 WHERE workflow_id = ?1 AND version = ?4 AND is_deleted = 0",
                    params![
                        workflow_id.as_ref(),
                        &rewritten_graph,
                        created_at,
                        DRAFT_VERSION,
                    ],
                )?;
                if draft_rows == 0 {
                    return Ok(RewriteAndPublishResult::DraftNotFound);
                }

                let snapshot = WorkflowSnapshot::new(
                    snapshot_id,
                    workflow_id.clone(),
                    version,
                    rewritten_graph,
                    created_at,
                    /*updated_at*/ None,
                    /*is_deleted*/ false,
                );
                transaction.execute(
                    "INSERT INTO workflow_snapshots (id, workflow_id, version, graph, origin, created_at, updated_at, is_deleted) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        snapshot.id.as_ref(),
                        snapshot.workflow_id.as_ref(),
                        &snapshot.version,
                        &snapshot.graph,
                        &workflow_origin,
                        snapshot.created_at,
                        snapshot.updated_at,
                        bool_to_sqlite(snapshot.is_deleted),
                    ],
                )?;
                let workflow_rows = transaction.execute(
                    "UPDATE workflows SET published_snapshot_id = ?2, updated_at = ?3 WHERE id = ?1 AND is_deleted = 0",
                    params![
                        workflow_id.as_ref(),
                        snapshot.id.as_ref(),
                        snapshot.created_at,
                    ],
                )?;
                if workflow_rows == 0 {
                    return Err(crate::DatabaseError::Sqlite(rusqlite::Error::InvalidQuery));
                }
                transaction.commit()?;
                Ok(RewriteAndPublishResult::Published(snapshot))
            })
            .map_err(RepositoryError::new)
    }
}

fn next_available_automatic_version(
    transaction: &Transaction<'_>,
    workflow_id: &WorkflowId,
    now: i64,
) -> Result<Option<String>, crate::DatabaseError> {
    for collision_retry in 0..=MAX_AUTOMATIC_VERSION_COLLISION_RETRIES {
        let candidate = if collision_retry == 0 {
            format!("v{now}")
        } else {
            format!("v{now}-{collision_retry}")
        };
        let exists = transaction
            .query_row(
                "SELECT 1 FROM workflow_snapshots WHERE workflow_id = ?1 AND version = ?2 AND is_deleted = 0",
                params![workflow_id.as_ref(), &candidate],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !exists {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}
