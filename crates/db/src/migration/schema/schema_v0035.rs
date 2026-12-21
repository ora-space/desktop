use super::Migration;

const UP_STATEMENTS: &[&str] = &[
    "DROP TRIGGER IF EXISTS workflow_debug_admit;",
    r#"
CREATE TRIGGER workflow_debug_admit AFTER INSERT ON workflow_node_runs
BEGIN
    INSERT INTO workflow_debug_document_input(node_run_id,run_id,kind,body)
    SELECT NEW.id,r.id,'run',
        CASE WHEN json_type(CASE WHEN json_valid(r.payload) THEN r.payload END,'$.iterationLedger')='object'
             THEN json_remove(r.payload,'$.iterationLedger') ELSE r.payload END
    FROM workflow_runs r WHERE r.id=NEW.run_id AND NEW.node_type IN ('agent','condition','loop','iteration','script')
    UNION ALL SELECT NEW.id,NEW.run_id,'scope',state FROM workflow_execution_scopes
    WHERE id=NEW.scope_id AND state IS NOT NULL AND NEW.node_type IN ('agent','condition','loop','iteration','script');
    -- Pack the run/scope documents first: each document consumes its own buffered refs.
    INSERT INTO workflow_debug_value_input(run_id,owner,key,outcome,digest)
    WITH ledger(owner,key,outcome) AS (
        SELECT owner.key,item.key,item.value FROM workflow_runs r
        CROSS JOIN json_each(CASE WHEN json_valid(r.payload) THEN r.payload END,'$.iterationLedger') owner
        LEFT JOIN json_each(owner.value) item ON true
        WHERE r.id=NEW.run_id AND NEW.node_type IN ('agent','condition','loop','iteration','script')
        -- Prevent flattening so SQLite yields each extracted value without spooling the ledger.
        LIMIT -1 OFFSET 0
    )
    SELECT NEW.run_id,owner,key,outcome,CASE WHEN outcome IS NOT NULL THEN ora_debug_hash(outcome) END
    FROM ledger
    UNION ALL
    SELECT id,NULL,NULL,input,ora_debug_hash(input) FROM workflow_runs
    WHERE id=NEW.run_id AND input IS NOT NULL AND NEW.node_type IN ('agent','condition','loop','iteration','script');
    INSERT INTO workflow_debug_attempts(node_run_id, snapshot_id, revision, container_attempt, entry_state)
    SELECT NEW.id, r.snapshot_id,
           COALESCE((SELECT MAX(revision) FROM workflow_debug_revisions WHERE run_id = r.id), 0),
           COALESCE(s.parent_loop_node_run_id, (
               SELECT owner.id FROM json_each(CASE WHEN json_valid(snap.graph) THEN snap.graph END, '$.nodes') n
               JOIN workflow_node_runs owner ON owner.run_id = r.id AND owner.scope_id = NEW.scope_id
                   AND owner.node_id = COALESCE(json_extract(n.value,'$.parentId'), json_extract(n.value,'$.data.containerId'))
                   AND owner.node_type = 'iteration' AND owner.is_deleted = 0
               WHERE NEW.iteration IS NOT NULL AND json_extract(n.value,'$.id') = NEW.node_id
           )),
           CASE WHEN NEW.node_type IN ('agent','condition','loop','iteration','script') THEN
               json_object('inputRef',(SELECT outcome_id FROM workflow_debug_pending_refs WHERE owner IS NULL),
                   'ledgerRefs', CASE WHEN json_type(CASE WHEN json_valid(r.payload) THEN r.payload END,'$.iterationLedger')='object'
                       THEN (SELECT json_group_object(owner,json(refs)) FROM (
                           SELECT owner,json_group_object(key,outcome_id) FILTER (WHERE outcome_id IS NOT NULL) AS refs
                           FROM workflow_debug_pending_refs WHERE owner IS NOT NULL GROUP BY owner
                       )) END,
                       'scopeId', NEW.scope_id, 'round', s.round_index, 'index', NEW.iteration,
                       'completedAttempts', (SELECT json_group_array(id) FROM workflow_node_runs
                            WHERE run_id = r.id AND scope_id = NEW.scope_id AND is_deleted = 0 AND status = 2)) END
    FROM workflow_runs r JOIN workflow_snapshots snap ON snap.id = r.snapshot_id
    LEFT JOIN workflow_execution_scopes s ON s.id = NEW.scope_id
    WHERE r.id = NEW.run_id;
    DELETE FROM workflow_debug_pending_refs;
    -- Bind the first attempt of a confirmed logical position to the operation that scheduled it.
    INSERT INTO workflow_debug_first_attempts(operation_id,node_run_id)
    SELECT op.id,NEW.id FROM workflow_debug_operations op
    JOIN workflow_debug_previews p ON p.id=op.preview_id
    JOIN workflow_debug_attempts a ON a.node_run_id=NEW.id AND a.snapshot_id=p.snapshot_id
    WHERE op.run_id=NEW.run_id
      AND op.revision>COALESCE((SELECT MAX(revision) FROM workflow_debug_baselines WHERE run_id=op.run_id),0)
      AND json_extract(p.plan,'$.target.nodeRunId') IS NULL
      AND json_extract(p.plan,'$.target.scopeId')=NEW.scope_id
      AND json_extract(p.plan,'$.target.nodeId')=NEW.node_id
      AND json_extract(p.plan,'$.target.containerNodeRunId') IS a.container_attempt
      AND json_extract(p.plan,'$.target.index') IS NEW.iteration
      AND NOT EXISTS(SELECT 1 FROM workflow_debug_first_attempts bound
          WHERE bound.operation_id=op.id);
END;
"#,
];

const DOWN_STATEMENTS: &[&str] = &[
    // Self-cleaning conditional downgrade gate (ADR 20261216-debug-script-configuration D5):
    // aborts downgrade when any non-deleted resumable run has an unfinished script debug operation
    // or an applied script debug patch after its latest snapshot baseline, and leaves zero
    // placeholder rows in `migrations` or leftover temp triggers when allowing downgrade.
    "CREATE TEMP VIEW _ora_downgrade_gate_0035(x) AS SELECT 1 WHERE 0;",
    r#"
CREATE TEMP TRIGGER _ora_downgrade_gate_0035_check
INSTEAD OF INSERT ON _ora_downgrade_gate_0035
WHEN EXISTS (
    SELECT 1
    FROM workflow_debug_operations op
    JOIN workflow_debug_previews p ON p.id = op.preview_id
    JOIN workflow_runs r ON r.id = op.run_id
    WHERE r.is_deleted = 0
      AND p.node_type = 'script'
      AND (
          op.state = 'stopping'
          OR (op.state = 'stop_failed' AND op.released = 0)
          OR (
              op.state = 'applied'
              AND op.revision > COALESCE(
                  (SELECT MAX(b.revision) FROM workflow_debug_baselines b WHERE b.run_id = op.run_id),
                  0
              )
          )
      )
)
BEGIN
    SELECT RAISE(
        ABORT,
        'Cannot downgrade past migration 0035 while resumable workflow runs have unfinished script debug operations or active script debug patches; settle/delete those runs or switch them to a new published snapshot baseline first.'
    );
END;
"#,
    "INSERT INTO _ora_downgrade_gate_0035 VALUES (1);",
    "DROP TRIGGER _ora_downgrade_gate_0035_check;",
    "DROP VIEW _ora_downgrade_gate_0035;",
    "DROP TRIGGER IF EXISTS workflow_debug_admit;",
    r#"
CREATE TRIGGER workflow_debug_admit AFTER INSERT ON workflow_node_runs
BEGIN
    INSERT INTO workflow_debug_document_input(node_run_id,run_id,kind,body)
    SELECT NEW.id,r.id,'run',
        CASE WHEN json_type(CASE WHEN json_valid(r.payload) THEN r.payload END,'$.iterationLedger')='object'
             THEN json_remove(r.payload,'$.iterationLedger') ELSE r.payload END
    FROM workflow_runs r WHERE r.id=NEW.run_id AND NEW.node_type IN ('agent','condition','loop','iteration')
    UNION ALL SELECT NEW.id,NEW.run_id,'scope',state FROM workflow_execution_scopes
    WHERE id=NEW.scope_id AND state IS NOT NULL AND NEW.node_type IN ('agent','condition','loop','iteration');
    -- Pack the run/scope documents first: each document consumes its own buffered refs.
    INSERT INTO workflow_debug_value_input(run_id,owner,key,outcome,digest)
    WITH ledger(owner,key,outcome) AS (
        SELECT owner.key,item.key,item.value FROM workflow_runs r
        CROSS JOIN json_each(CASE WHEN json_valid(r.payload) THEN r.payload END,'$.iterationLedger') owner
        LEFT JOIN json_each(owner.value) item ON true
        WHERE r.id=NEW.run_id AND NEW.node_type IN ('agent','condition','loop','iteration')
        -- Prevent flattening so SQLite yields each extracted value without spooling the ledger.
        LIMIT -1 OFFSET 0
    )
    SELECT NEW.run_id,owner,key,outcome,CASE WHEN outcome IS NOT NULL THEN ora_debug_hash(outcome) END
    FROM ledger
    UNION ALL
    SELECT id,NULL,NULL,input,ora_debug_hash(input) FROM workflow_runs
    WHERE id=NEW.run_id AND input IS NOT NULL AND NEW.node_type IN ('agent','condition','loop','iteration');
    INSERT INTO workflow_debug_attempts(node_run_id, snapshot_id, revision, container_attempt, entry_state)
    SELECT NEW.id, r.snapshot_id,
           COALESCE((SELECT MAX(revision) FROM workflow_debug_revisions WHERE run_id = r.id), 0),
           COALESCE(s.parent_loop_node_run_id, (
               SELECT owner.id FROM json_each(CASE WHEN json_valid(snap.graph) THEN snap.graph END, '$.nodes') n
               JOIN workflow_node_runs owner ON owner.run_id = r.id AND owner.scope_id = NEW.scope_id
                   AND owner.node_id = COALESCE(json_extract(n.value,'$.parentId'), json_extract(n.value,'$.data.containerId'))
                   AND owner.node_type = 'iteration' AND owner.is_deleted = 0
               WHERE NEW.iteration IS NOT NULL AND json_extract(n.value,'$.id') = NEW.node_id
           )),
           CASE WHEN NEW.node_type IN ('agent','condition','loop','iteration') THEN
               json_object('inputRef',(SELECT outcome_id FROM workflow_debug_pending_refs WHERE owner IS NULL),
                   'ledgerRefs', CASE WHEN json_type(CASE WHEN json_valid(r.payload) THEN r.payload END,'$.iterationLedger')='object'
                       THEN (SELECT json_group_object(owner,json(refs)) FROM (
                           SELECT owner,json_group_object(key,outcome_id) FILTER (WHERE outcome_id IS NOT NULL) AS refs
                           FROM workflow_debug_pending_refs WHERE owner IS NOT NULL GROUP BY owner
                       )) END,
                       'scopeId', NEW.scope_id, 'round', s.round_index, 'index', NEW.iteration,
                       'completedAttempts', (SELECT json_group_array(id) FROM workflow_node_runs
                            WHERE run_id = r.id AND scope_id = NEW.scope_id AND is_deleted = 0 AND status = 2)) END
    FROM workflow_runs r JOIN workflow_snapshots snap ON snap.id = r.snapshot_id
    LEFT JOIN workflow_execution_scopes s ON s.id = NEW.scope_id
    WHERE r.id = NEW.run_id;
    DELETE FROM workflow_debug_pending_refs;
    -- Bind the first attempt of a confirmed logical position to the operation that scheduled it.
    INSERT INTO workflow_debug_first_attempts(operation_id,node_run_id)
    SELECT op.id,NEW.id FROM workflow_debug_operations op
    JOIN workflow_debug_previews p ON p.id=op.preview_id
    JOIN workflow_debug_attempts a ON a.node_run_id=NEW.id AND a.snapshot_id=p.snapshot_id
    WHERE op.run_id=NEW.run_id
      AND op.revision>COALESCE((SELECT MAX(revision) FROM workflow_debug_baselines WHERE run_id=op.run_id),0)
      AND json_extract(p.plan,'$.target.nodeRunId') IS NULL
      AND json_extract(p.plan,'$.target.scopeId')=NEW.scope_id
      AND json_extract(p.plan,'$.target.nodeId')=NEW.node_id
      AND json_extract(p.plan,'$.target.containerNodeRunId') IS a.container_attempt
      AND json_extract(p.plan,'$.target.index') IS NEW.iteration
      AND NOT EXISTS(SELECT 1 FROM workflow_debug_first_attempts bound
          WHERE bound.operation_id=op.id);
END;
"#,
];

/// Enables workflow debug entry-state capture for `script` nodes and adds the independent
/// downgrade gate protecting resumable runs with active script debug edits.
pub fn migration() -> Migration {
    Migration::new("0035", UP_STATEMENTS, DOWN_STATEMENTS)
}

#[cfg(test)]
mod tests {
    use crate::migration::{MigrationCatalog, reconcile_database_versions};
    use crate::test_clock::TestClock;
    use pretty_assertions::assert_eq;
    use rusqlite::{Connection, params};

    fn catalog_through(last: &str) -> MigrationCatalog {
        MigrationCatalog::new(
            super::super::migrations()
                .into_iter()
                .take_while(|migration| migration.version() <= last)
                .collect(),
        )
        .unwrap()
    }

    fn seed_run(db: &Connection, run_id: &str, run_status: i64) {
        db.execute(
            "INSERT OR IGNORE INTO projects(id, name, created_at, updated_at, is_deleted)
             VALUES ('proj-1', 'Project', 1, 1, 0)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT OR IGNORE INTO workspace_locations(id, location_kind, locator_version, locator_json, created_at, updated_at)
             VALUES ('loc-1', 'local_filesystem', 1, '{\"path\":\"/tmp/ws\"}', 1, 1)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT OR IGNORE INTO workspaces(id, project_id, workspace_kind, location_id, lifecycle, created_at, updated_at, is_deleted)
             VALUES ('ws-1', 'proj-1', 'main', 'loc-1', 'active', 1, 1, 0)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT OR IGNORE INTO workflows(id, name, created_at, updated_at)
             VALUES ('wf-1', 'Workflow', 1, 1)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT OR IGNORE INTO workflow_snapshots(id, workflow_id, version, graph, created_at)
             VALUES ('snap-1', 'wf-1', '1', '{\"nodes\":[],\"edges\":[]}', 1)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO workflow_runs(id, workflow_id, snapshot_id, workspace_id, name, run_status, created_at, updated_at)
             VALUES (?1, 'wf-1', 'snap-1', 'ws-1', 'Run', ?2, 1, 1)",
            params![run_id, run_status],
        )
        .unwrap();
        db.execute(
            "INSERT INTO workflow_execution_scopes(id, run_id, created_at, updated_at)
             VALUES (?1, ?2, 1, 1)",
            params![format!("scope-{run_id}"), run_id],
        )
        .unwrap();
    }

    fn insert_script_operation(
        db: &Connection,
        run_id: &str,
        preview_id: &str,
        request_id: &str,
        state: &str,
        revision: Option<i64>,
        failure: Option<&str>,
        released: i64,
    ) {
        db.execute(
            "INSERT INTO workflow_debug_previews(
                id, run_id, snapshot_id, root_scope, node_type, read_nodes, read_facts, base_revision, patch, plan
            ) VALUES (?1, ?2, 'snap-1', ?3, 'script', '[]', '[]', 0, '[]', '{}')",
            params![preview_id, run_id, format!("scope-{run_id}")],
        )
        .unwrap();
        db.execute(
            "INSERT INTO workflow_debug_operations(
                run_id, request_id, preview_id, state, revision, failure, prior_status, released
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7)",
            params![
                run_id, request_id, preview_id, state, revision, failure, released
            ],
        )
        .unwrap();
    }

    /// Downgrade aborts when an unfinished script debug operation (stopping or unreleased
    /// stop_failed) exists, preserving all rows so the newer version can reopen cleanly.
    #[test]
    fn downgrade_aborts_on_unfinished_script_debug_operations_and_preserves_data() {
        for (state, failure, released) in
            [("stopping", None, 0), ("stop_failed", Some("timeout"), 0)]
        {
            let mut db = Connection::open_in_memory().unwrap();
            let previous = catalog_through("0034");
            let target = catalog_through("0035");
            reconcile_database_versions(&mut db, &target, &TestClock::new(1)).unwrap();
            seed_run(&db, "run-1", 1);
            insert_script_operation(
                &db, "run-1", "prev-1", "req-1", state, None, failure, released,
            );

            let err = reconcile_database_versions(&mut db, &previous, &TestClock::new(2))
                .expect_err("downgrade must abort while unfinished script debug op exists");
            assert!(
                err.to_string().contains("0035"),
                "unexpected downgrade error: {err}"
            );

            // Original rows and migration record stay intact; newer version reopens cleanly.
            let op_count: i64 = db
                .query_row("SELECT COUNT(*) FROM workflow_debug_operations", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(op_count, 1);
            reconcile_database_versions(&mut db, &target, &TestClock::new(3)).unwrap();
        }
    }

    /// Downgrade aborts for any non-deleted run (Running, Failed, Cancelled, Succeeded) that has
    /// an applied script patch after its latest baseline.
    #[test]
    fn downgrade_aborts_on_applied_script_patches_for_every_resumable_status() {
        for status in [1_i64, 2, 3, 4] {
            let mut db = Connection::open_in_memory().unwrap();
            let previous = catalog_through("0034");
            let target = catalog_through("0035");
            reconcile_database_versions(&mut db, &target, &TestClock::new(1)).unwrap();
            seed_run(&db, "run-1", status);
            insert_script_operation(&db, "run-1", "prev-1", "req-1", "applied", Some(1), None, 0);

            let err = reconcile_database_versions(&mut db, &previous, &TestClock::new(2))
                .expect_err("downgrade must abort on active script patch");
            assert!(
                err.to_string().contains("0035"),
                "status {status}: unexpected error {err}"
            );
        }
    }

    /// A nonzero baseline must not hide subsequent applied script revisions.
    #[test]
    fn downgrade_aborts_for_script_patch_after_nonzero_baseline() {
        let mut db = Connection::open_in_memory().unwrap();
        let previous = catalog_through("0034");
        let target = catalog_through("0035");
        reconcile_database_versions(&mut db, &target, &TestClock::new(1)).unwrap();
        seed_run(&db, "run-1", 2);
        db.execute(
            "INSERT INTO workflow_debug_baselines(run_id, revision, snapshot_id)
             VALUES ('run-1', 2, 'snap-1')",
            [],
        )
        .unwrap();
        insert_script_operation(&db, "run-1", "prev-1", "req-1", "applied", Some(3), None, 0);

        let err = reconcile_database_versions(&mut db, &previous, &TestClock::new(2))
            .expect_err("a script patch after the baseline must prevent downgrade");
        assert!(err.to_string().contains("0035"), "unexpected error: {err}");
        let revision: i64 = db
            .query_row(
                "SELECT revision FROM workflow_debug_operations WHERE request_id = 'req-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(revision, 3);
        reconcile_database_versions(&mut db, &target, &TestClock::new(3)).unwrap();
    }

    /// Downgrade succeeds once affected runs are deleted or switched to a newer baseline, leaves
    /// no placeholder rows in `migrations` or leftover temp triggers, and allows old version
    /// restart.
    #[test]
    fn downgrade_passes_after_delete_or_baseline_switch_without_artifacts() {
        let mut db = Connection::open_in_memory().unwrap();
        let previous = catalog_through("0034");
        let target = catalog_through("0035");
        reconcile_database_versions(&mut db, &target, &TestClock::new(1)).unwrap();

        // Run 1: soft-deleted with an applied script patch.
        seed_run(&db, "run-deleted", 2);
        insert_script_operation(
            &db,
            "run-deleted",
            "prev-1",
            "req-1",
            "applied",
            Some(1),
            None,
            0,
        );
        db.execute(
            "UPDATE workflow_runs SET is_deleted = 1 WHERE id = 'run-deleted'",
            [],
        )
        .unwrap();

        // Run 2: script patch at rev 1, then switched to a newer baseline at rev 2.
        seed_run(&db, "run-switched", 2);
        insert_script_operation(
            &db,
            "run-switched",
            "prev-2",
            "req-2",
            "applied",
            Some(1),
            None,
            0,
        );
        db.execute(
            "INSERT INTO workflow_debug_baselines(run_id, revision, snapshot_id)
             VALUES ('run-switched', 2, 'snap-1')",
            [],
        )
        .unwrap();

        // Equality is inactive too: the baseline owns its own revision.
        seed_run(&db, "run-at-baseline", 2);
        insert_script_operation(
            &db,
            "run-at-baseline",
            "prev-baseline",
            "req-baseline",
            "applied",
            Some(1),
            None,
            0,
        );
        db.execute(
            "INSERT INTO workflow_debug_baselines(run_id, revision, snapshot_id)
             VALUES ('run-at-baseline', 1, 'snap-1')",
            [],
        )
        .unwrap();

        // Run 3: released stop_failed script operation (no active fence).
        seed_run(&db, "run-released", 1);
        insert_script_operation(
            &db,
            "run-released",
            "prev-3",
            "req-3",
            "stop_failed",
            None,
            Some("stopped"),
            1,
        );

        reconcile_database_versions(&mut db, &previous, &TestClock::new(2)).unwrap();

        // No placeholder rows in migrations and no leftover temp objects.
        let empty_versions: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM migrations WHERE version = '' OR version = '0035'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(empty_versions, 0);
        let temp_objects: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_temp_master WHERE name LIKE '_ora_downgrade_gate_0035%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(temp_objects, 0);

        // Old version can start up again cleanly.
        reconcile_database_versions(&mut db, &previous, &TestClock::new(3)).unwrap();
    }
    /// The startup bootstrapper can downgrade a persistent database whose old script edits are
    /// entirely historical, close it, and reopen it using the previous catalog.
    #[test]
    fn historical_script_baseline_allows_two_previous_catalog_startups() {
        let temp = tempfile::TempDir::new().unwrap();
        let location = crate::DatabaseLocation::path(temp.path().join("downgrade.sqlite3"));
        let previous = catalog_through("0034");
        let target = catalog_through("0035");
        let pool = crate::DatabaseBootstrapper::new(TestClock::new(1))
            .bootstrap_repository_pool(&location, &target)
            .unwrap();
        pool.with_connection(|db| {
            seed_run(db, "run-1", 2);
            insert_script_operation(db, "run-1", "prev-1", "req-1", "applied", Some(1), None, 0);
            db.execute("INSERT INTO workflow_debug_baselines(run_id, revision, snapshot_id) VALUES ('run-1',2,'snap-1')", [])?;
            Ok(())
        }).unwrap();
        drop(pool);
        for now in [2, 3] {
            let pool = crate::DatabaseBootstrapper::new(TestClock::new(now))
                .bootstrap_repository_pool(&location, &previous)
                .unwrap();
            pool.with_connection(|db| {
                let versions: i64 = db.query_row("SELECT COUNT(*) FROM migrations WHERE version='' OR version='0035'", [], |row| row.get(0))?;
                let historical: i64 = db.query_row("SELECT revision FROM workflow_debug_operations WHERE run_id='run-1'", [], |row| row.get(0))?;
                let temp_objects: i64 = db.query_row("SELECT COUNT(*) FROM sqlite_temp_master WHERE name LIKE '_ora_downgrade_gate_0035%'", [], |row| row.get(0))?;
                assert_eq!((versions,historical,temp_objects), (0,1,0));
                Ok(())
            }).unwrap();
            drop(pool);
        }
    }
}
