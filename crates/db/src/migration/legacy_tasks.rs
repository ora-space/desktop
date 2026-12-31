use crate::{DatabaseError, MigrationCatalog, TimestampSource};
use rusqlite::{Transaction, params};

/// The last task-based release used a different sequence starting at 0001.
/// Archive the old tables and bootstrap the workspace foundation in the same
/// transaction. Later steps (including root scopes) then see populated tables.
pub(super) fn adopt(
    tx: &Transaction<'_>,
    catalog: &MigrationCatalog,
    clock: &impl TimestampSource,
    create_history: &str,
) -> Result<(), DatabaseError> {
    let legacy: bool = tx.query_row(
        "SELECT (SELECT group_concat(name) FROM pragma_table_info('migrations')) IS 'version,executed_at'",
        [], |row| row.get(0),
    )?;
    if !legacy {
        return Ok(());
    }
    let compatible: bool = tx.query_row(
        "SELECT (SELECT group_concat(version) FROM (SELECT version FROM migrations ORDER BY version)) = '0001,0002,0003,0004,0005,0006,0007,0008,0009'
        AND (SELECT group_concat(name) FROM pragma_table_info('tasks')) = 'id,project_id,title,status,worktree_id,created_at,updated_at,is_deleted,type,workflow_run_id'
        AND (SELECT group_concat(name) FROM pragma_table_info('sessions')) = 'id,task_id,agent_cli,agent_session_id,status,created_at,updated_at,is_deleted,history_degraded_reason,title'
        AND NOT EXISTS (SELECT 1 FROM sqlite_master WHERE name IN ('workspaces','workspace_locations'))",
        [], |row| row.get::<_,Option<bool>>(0),
    )?.unwrap_or(false);
    let versions = ["0001", "0002", "0003"];
    if !compatible || !catalog.target_versions().starts_with(&versions) {
        return Err(DatabaseError::UnsupportedTaskDatabase);
    }
    let path = tx
        .path()
        .and_then(|p| std::path::Path::new(p).parent())
        .filter(|p| p.is_absolute())
        .ok_or(DatabaseError::UnsupportedTaskDatabase)?;
    let root = path.join("worktrees");
    let prefix = format!("{}{}", root.display(), std::path::MAIN_SEPARATOR);
    let invalid: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM tasks t WHERE t.id IS NULL OR length(t.id) != 36
          OR t.id GLOB '*[^a-fA-F0-9-]*' OR (t.worktree_id IS NOT NULL AND NOT EXISTS
            (SELECT 1 FROM worktrees w WHERE w.id=t.worktree_id AND w.task_id=t.id)))
        OR EXISTS(SELECT 1 FROM workflow_runs r WHERE (SELECT count(*) FROM tasks t WHERE t.workflow_run_id=r.id) != 1)
        OR EXISTS(SELECT 1 FROM sessions s WHERE NOT EXISTS(SELECT 1 FROM tasks t WHERE t.id=s.task_id))",
        [], |row| row.get(0),
    )?;
    if invalid {
        return Err(DatabaseError::UnsupportedTaskDatabase);
    }
    for table in [
        "migrations",
        "projects",
        "tasks",
        "worktrees",
        "sessions",
        "agents",
        "skills",
        "workflows",
        "workflow_snapshots",
        "workflow_runs",
        "workflow_node_runs",
    ] {
        tx.execute_batch(&format!(
            "ALTER TABLE {table} RENAME TO legacy_task_{table};"
        ))?;
    }
    // SQLite index names are global, even after renaming their tables.
    tx.execute_batch(
        "DROP INDEX workflow_snapshots_active_version_unique;
        DROP INDEX idx_workflow_runs_workflow;
        DROP INDEX idx_workflow_node_runs_run;",
    )?;
    tx.execute_batch(create_history)?;
    for version in versions {
        let migration = catalog
            .migration(version)
            .ok_or(DatabaseError::UnsupportedTaskDatabase)?;
        let up = migration.up_sql();
        tx.execute_batch(&up)?;
        tx.execute(
            "INSERT INTO migrations(version,up_sql,down_sql,executed_at) VALUES(?,?,?,?)",
            params![
                version,
                up,
                migration.down_sql(),
                clock.current_timestamp_millis()
            ],
        )?;
    }
    tx.execute(
        "INSERT INTO workspace_locations(id,location_kind,locator_json,created_at,updated_at)
        SELECT id,'local_filesystem',json_object('path',?1 || id),created_at,updated_at
        FROM legacy_task_tasks WHERE worktree_id IS NOT NULL",
        [prefix],
    )?;
    tx.execute_batch(include_str!("legacy_tasks.sql"))?;
    if tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(DatabaseError::UnsupportedTaskDatabase);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
