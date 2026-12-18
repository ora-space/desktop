use super::Migration;

/// Persists the downgrade check before any writer can store v3 workflow documents.
pub fn migration() -> Migration {
    Migration::new(
        "0034",
        &[include_str!("workflow_debug_v3.up.sql")],
        &[
            "CREATE TEMP VIEW _ora_check_workflow_v3_downgrade AS SELECT 1 AS check_guard;",
            "CREATE TEMP TRIGGER _ora_reject_workflow_v3_downgrade
             INSTEAD OF INSERT ON _ora_check_workflow_v3_downgrade
             WHEN EXISTS (
                 SELECT 1 FROM main.workflow_snapshots
                 WHERE is_deleted = 0
                   AND CASE WHEN json_valid(graph)
                            THEN json_extract(graph, '$.schemaVersion') = 3
                            ELSE 0 END
             )
             BEGIN
                 SELECT RAISE(ABORT, 'Cannot downgrade while v3 workflow snapshots are in use');
             END;",
            "INSERT INTO _ora_check_workflow_v3_downgrade VALUES (1);",
            "DROP TRIGGER _ora_reject_workflow_v3_downgrade;",
            "DROP VIEW _ora_check_workflow_v3_downgrade;",
            "DROP TRIGGER workflow_debug_bind_v3_attempt;",
        ],
    )
}

#[cfg(test)]
mod tests {
    use crate::migration::{MigrationCatalog, reconcile_database_versions};
    use crate::test_clock::TestClock;
    use pretty_assertions::assert_eq;
    use rusqlite::Connection;

    /// A binary with the earlier catalog executes the guard stored by the newer catalog.
    #[test]
    fn persisted_guard_blocks_only_live_v3_snapshots_and_leaves_no_temporary_objects() {
        let database = tempfile::NamedTempFile::new().unwrap();
        let mut db = Connection::open(database.path()).unwrap();
        let migrations = super::super::migrations();
        let previous = MigrationCatalog::new(
            migrations
                .iter()
                .filter(|migration| migration.version() < "0034")
                .cloned()
                .collect(),
        )
        .unwrap();
        let current = MigrationCatalog::new(migrations).unwrap();
        let clock = TestClock::new(1);
        reconcile_database_versions(&mut db, &current, &clock).unwrap();
        db.execute_batch(
            r#"INSERT INTO workflows (id, name, created_at, updated_at)
               VALUES ('wf', 'Workflow', 1, 1);
               INSERT INTO workflow_snapshots (id, workflow_id, version, graph, created_at)
               VALUES ('broken', 'wf', '6', 'invalid JSON', 1),
                      ('v3', 'wf', '7', '{"schemaVersion":3,"graph":{"nodes":[],"edges":[]}}', 1);"#,
        )
        .unwrap();

        let error = reconcile_database_versions(&mut db, &previous, &clock).unwrap_err();
        assert!(
            format!("{error:?}")
                .contains("Cannot downgrade while v3 workflow snapshots are in use")
        );
        let snapshots: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM workflow_snapshots WHERE is_deleted = 0",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(snapshots, 2);
        reconcile_database_versions(&mut db, &current, &clock).unwrap();

        db.execute(
            "UPDATE workflow_snapshots SET is_deleted = 1 WHERE id = 'v3'",
            [],
        )
        .unwrap();
        reconcile_database_versions(&mut db, &previous, &clock).unwrap();
        let residues: (i64, i64) = db
            .query_row(
                "SELECT (SELECT COUNT(*) FROM migrations WHERE version >= '0034' OR version = ''),
                        (SELECT COUNT(*) FROM sqlite_temp_master WHERE name LIKE '_ora_%')",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(residues, (0, 0));
        drop(db);
        let mut reopened = Connection::open(database.path()).unwrap();
        reconcile_database_versions(&mut reopened, &previous, &clock).unwrap();
        reconcile_database_versions(&mut reopened, &current, &clock).unwrap();
    }
}
