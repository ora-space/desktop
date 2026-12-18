use super::{SqliteWorkflowRunEngineRepository, engine_repository_error_from_database};
use ora_application::RepositoryError;
use ora_domain::{WorkflowRunId, WorkflowRunStatus};
use rusqlite::params;

impl SqliteWorkflowRunEngineRepository {
    /// Lists nonterminal runs across all workspaces for asset-removal impact checks.
    pub fn list_active_runs(&self) -> Result<Vec<WorkflowRunId>, RepositoryError> {
        self.pool
            .with_connection(|connection| {
                let mut statement = connection.prepare(
                    "SELECT id FROM workflow_runs WHERE is_deleted=0 AND run_status IN (?1, ?2)
                     ORDER BY created_at DESC, id",
                )?;
                let rows = statement.query_map(
                    params![
                        WorkflowRunStatus::Pending.database_value(),
                        WorkflowRunStatus::Running.database_value(),
                    ],
                    |row| Ok(WorkflowRunId::new(row.get::<_, String>(0)?)),
                )?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })
            .map_err(engine_repository_error_from_database)
    }
}
