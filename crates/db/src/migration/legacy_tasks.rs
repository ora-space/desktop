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
    import_locations(tx, &prefix)?;
    import_names(tx)?;
    tx.create_scalar_function(
        "legacy_provider",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            Ok(ora_domain::AgentRef::legacy_identity(
                &ctx.get::<String>(0)?,
            ))
        },
    )?;
    let projection = tx.execute_batch(include_str!("legacy_tasks.sql"));
    tx.remove_function("legacy_provider", 1)?;
    projection?;
    tx.execute_batch("DROP TABLE temp.legacy_import_names;")?;
    if tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(DatabaseError::UnsupportedTaskDatabase);
    }
    Ok(())
}

/// A dangling link is an inaccessible repository, not proof that no checkout exists.
/// Inspect the entry before following it so an offline target leaves migration retryable.
fn has_git_entry(root: &std::path::Path) -> Result<bool, DatabaseError> {
    let entry = root.join(".git");
    match entry.symlink_metadata() {
        Ok(_) => {
            entry.metadata().map_err(DatabaseError::LegacyRepository)?;
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if root.is_symlink() {
                root.metadata().map_err(DatabaseError::LegacyRepository)?;
            }
            Ok(false)
        }
        Err(error) => Err(DatabaseError::LegacyRepository(error)),
    }
}

/// A project's configured root may have moved since the task was created.
/// Git retains the authoritative path for each linked branch.
fn import_locations(tx: &Transaction<'_>, prefix: &str) -> Result<(), DatabaseError> {
    let mut query = tx.prepare(
        "SELECT t.id,p.root_path,w.branch_name,t.created_at,t.updated_at,t.is_deleted
        FROM legacy_task_tasks t JOIN legacy_task_projects p ON p.id=t.project_id
        JOIN legacy_task_worktrees w ON w.id=t.worktree_id",
    )?;
    let mut rows = query.query([])?;
    let mut projects = std::collections::HashMap::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let root = std::path::PathBuf::from(row.get::<_, String>(1)?);
        let branch: Option<String> = row.get(2)?;
        let mut path = std::path::PathBuf::from(format!("{prefix}{id}"));
        if !row.get::<_, bool>(5)? && root.is_absolute() && has_git_entry(&root)? {
            let checkouts = match projects.entry(root.clone()) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let paths = ora_application::GitTaskWorktreeProvisioner::new(root)
                        .linked_checkout_paths()
                        .map_err(DatabaseError::LegacyWorktrees)?;
                    entry.insert(paths)
                }
            };
            if let Some(existing) = branch.as_ref().and_then(|name| checkouts.get(name)) {
                path = existing.clone();
            }
        }
        tx.execute(
            "INSERT INTO workspace_locations(id,location_kind,locator_json,created_at,updated_at)
        VALUES (?1,'local_filesystem',json_object('path',?2),?3,?4)",
            params![
                id,
                path.to_string_lossy(),
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?
            ],
        )?;
    }
    Ok(())
}

/// Reserve original spellings before allocating suffixes. SQLite NOCASE folds ASCII only.
fn import_names(tx: &Transaction<'_>) -> Result<(), DatabaseError> {
    tx.execute_batch(
        "CREATE TEMP TABLE legacy_import_names(id TEXT PRIMARY KEY,import_name TEXT NOT NULL);",
    )?;
    let mut stmt =
        tx.prepare("SELECT id,name,is_deleted FROM legacy_task_workflows ORDER BY created_at,id")?;
    let definitions = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut reserved: std::collections::HashSet<_> = definitions
        .iter()
        .filter(|d| !d.2)
        .map(|d| d.1.to_ascii_lowercase())
        .collect();
    let mut seen = std::collections::HashSet::new();
    for (id, name, deleted) in definitions {
        let mut chosen = name.clone();
        if !deleted && !seen.insert(name.to_ascii_lowercase()) {
            let mut suffix = 2;
            loop {
                chosen = format!("{name} ({suffix})");
                if reserved.insert(chosen.to_ascii_lowercase()) {
                    break;
                }
                suffix += 1;
            }
        }
        tx.execute(
            "INSERT INTO legacy_import_names VALUES(?,?)",
            params![id, chosen],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
