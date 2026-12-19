use super::RepositoryPool;
use ora_application::RepositoryError;
use ora_domain::WorkflowId;
use rusqlite::params;

/// Durable SQLite store for script-node execution confirmations in non-local workflows.
#[derive(Clone, Debug)]
pub struct SqliteWorkflowScriptConfirmationRepository {
    pool: RepositoryPool,
}

impl SqliteWorkflowScriptConfirmationRepository {
    /// Creates a repository backed by the shared SQLite pool.
    pub fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Returns whether `(workflow_id, node_id, fingerprint)` has an explicit user confirmation.
    pub fn is_confirmed(
        &self,
        workflow_id: &WorkflowId,
        node_id: &str,
        fingerprint: &str,
    ) -> Result<bool, RepositoryError> {
        self.pool
            .with_connection_mut(|connection| {
                let exists: i64 = connection.query_row(
                    "SELECT EXISTS(
                        SELECT 1
                        FROM workflow_script_confirmations
                        WHERE workflow_id = ?1 AND node_id = ?2 AND fingerprint = ?3
                    )",
                    params![workflow_id.as_ref(), node_id, fingerprint],
                    |row| row.get(0),
                )?;
                Ok(exists != 0)
            })
            .map_err(RepositoryError::new)
    }

    /// Atomically persists explicit user confirmations for one workflow's script nodes.
    pub fn confirm_all(
        &self,
        workflow_id: &WorkflowId,
        run_id: &str,
        entries: &[(String, String)],
        confirmed_at: i64,
    ) -> Result<usize, RepositoryError> {
        self.pool
            .with_connection_mut(|connection| {
                let transaction = connection
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                super::ensure_workflow_live(&transaction, run_id)?;
                let mut count = 0usize;
                for (node_id, fingerprint) in entries {
                    let inserted = transaction.execute(
                        "INSERT OR REPLACE INTO workflow_script_confirmations
                         (workflow_id, node_id, fingerprint, confirmed_at)
                         SELECT ?1, ?2, ?3, ?4
                         WHERE EXISTS (SELECT 1 FROM workflows WHERE id = ?1 AND is_deleted = 0)",
                        params![workflow_id.as_ref(), node_id, fingerprint, confirmed_at],
                    )?;
                    if inserted == 0 {
                        return Err(rusqlite::Error::QueryReturnedNoRows.into());
                    }
                    count += inserted;
                }
                transaction.commit()?;
                Ok(count)
            })
            .map_err(RepositoryError::new)
    }
}
