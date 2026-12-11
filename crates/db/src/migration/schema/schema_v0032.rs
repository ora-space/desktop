use super::Migration;

/// Persists explicit user confirmations for script nodes in non-local workflows.
///
/// Each row binds `(workflow_id, node_id, fingerprint)` where `fingerprint` digests the exact
/// script content (`inline` code or `workspaceFile` path + file bytes) and execution config
/// (`runtime`, `args`, `inputs`, `workingDir`, `env`, `timeoutMs`, `retry`, `executionProfile`).
/// Any change to content or config produces a new fingerprint, automatically invalidating prior
/// confirmations without mutating historical rows.
pub fn migration() -> Migration {
    Migration::new(
        "0032",
        &[
            "CREATE TABLE workflow_script_confirmations (
                workflow_id TEXT NOT NULL,
                node_id TEXT NOT NULL,
                fingerprint TEXT NOT NULL,
                confirmed_at INTEGER NOT NULL,
                PRIMARY KEY (workflow_id, node_id, fingerprint)
            );",
            "CREATE INDEX idx_workflow_script_confirmations_workflow
                ON workflow_script_confirmations (workflow_id);",
        ],
        &[
            "DROP INDEX IF EXISTS idx_workflow_script_confirmations_workflow;",
            "DROP TABLE IF EXISTS workflow_script_confirmations;",
        ],
    )
}

#[cfg(test)]
mod tests {
    use crate::migration::{MigrationCatalog, reconcile_database_versions};
    use crate::test_clock::TestClock;
    use pretty_assertions::assert_eq;
    use rusqlite::Connection;

    /// Upgrading adds a confirmation store without existing approvals. Downgrading removes it.
    #[test]
    fn script_confirmation_migration_adds_and_removes_the_store() {
        let mut db = Connection::open_in_memory().unwrap();
        let catalog = |last: &str| {
            MigrationCatalog::new(
                super::super::migrations()
                    .into_iter()
                    .take_while(|migration| migration.version() <= last)
                    .collect(),
            )
            .unwrap()
        };
        let row_count = |db: &Connection| {
            db.query_row(
                "SELECT COUNT(*) FROM workflow_script_confirmations",
                [],
                |row| row.get::<_, i64>(0),
            )
        };
        let previous = catalog("0031");
        let target = catalog("0032");
        reconcile_database_versions(&mut db, &previous, &TestClock::new(1)).unwrap();
        assert!(row_count(&db).is_err());
        reconcile_database_versions(&mut db, &target, &TestClock::new(2)).unwrap();
        assert_eq!(row_count(&db).unwrap(), 0);
        db.execute(
            "INSERT INTO workflow_script_confirmations VALUES ('wf', 'script', 'fingerprint', 3)",
            [],
        )
        .unwrap();
        reconcile_database_versions(&mut db, &previous, &TestClock::new(4)).unwrap();
        assert!(row_count(&db).is_err());
        reconcile_database_versions(&mut db, &target, &TestClock::new(5)).unwrap();
        assert_eq!(row_count(&db).unwrap(), 0);
    }
}
