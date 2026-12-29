use std::path::Path;

use ora_logging::with_trace_logging;
use pretty_assertions::assert_eq;
use rusqlite::{Connection, params};
use tempfile::TempDir;

use crate::{
    AppliedMigration, DatabaseBootstrapper, DatabaseError, DatabaseLocation, DatabaseOrigin,
    Migration, MigrationCatalog, MigrationDirection, TimestampSource, default_migration_catalog,
};

/// Supplies a deterministic migration timestamp without mutating process-wide clock state.
#[derive(Clone, Copy, Debug)]
struct FixedTimestampSource {
    now: i64,
}

impl TimestampSource for FixedTimestampSource {
    /// Returns the fixed timestamp selected by the schema test fixture.
    fn current_timestamp_millis(&self) -> i64 {
        self.now
    }
}

/// Verifies separate checkouts retain one anonymous in-memory database for the pool's lifetime.
#[test]
fn in_memory_repository_pool_preserves_data_across_checkouts() {
    let catalog = MigrationCatalog::new(vec![table_migration("0001", "checkout_records")])
        .expect("build migration catalog");
    let pool = with_trace_logging(|| {
        DatabaseBootstrapper::new(FixedTimestampSource { now: 1 })
            .bootstrap_repository_pool(&DatabaseLocation::in_memory(), &catalog)
            .expect("bootstrap database")
    });

    pool.with_connection(|connection| {
        connection.execute("INSERT INTO checkout_records (id) VALUES (7)", [])?;
        Ok(())
    })
    .expect("insert record through first checkout");

    assert_eq!(
        pool.with_connection(|connection| {
            connection
                .query_row("SELECT id FROM checkout_records", [], |row| {
                    row.get::<_, i64>(0)
                })
                .map_err(Into::into)
        })
        .expect("read record through second checkout"),
        7,
    );
}

/// Verifies runtime ownership columns point directly at workspaces and no longer encode task-run variants.
#[test]
fn runtime_tables_use_direct_workspace_ownership() {
    let pool = with_trace_logging(|| {
        DatabaseBootstrapper::new(FixedTimestampSource { now: 1 })
            .bootstrap_repository_pool(
                &DatabaseLocation::in_memory(),
                &default_migration_catalog().expect("build migration catalog"),
            )
            .expect("bootstrap database")
    });

    assert_eq!(
        pool.with_connection(|connection| Ok(load_table_column_names(connection, "sessions")))
            .expect("load session columns"),
        vec![
            "id",
            "workspace_id",
            "title",
            "agent_cli",
            "agent_session_id",
            "history_degraded_reason",
            "status",
            "created_at",
            "updated_at",
            "is_deleted",
            "mcp_selection",
            "host_capabilities",
            "root_session_id",
            "parent_session_id",
            "fork_from_seq",
            "cutoff_seq",
            "fork_mode",
            "fork_kind",
            "fork_turn",
            "title_turn",
            "entry_id",
            "edited_from_id",
            "branch_number",
            "edit_accepted",
            "manual_title",
        ],
    );
    assert_eq!(
        pool.with_connection(|connection| {
            Ok(load_table_column_names(connection, "workflow_runs"))
        })
        .expect("load workflow run columns"),
        vec![
            "id",
            "workspace_id",
            "workflow_id",
            "snapshot_id",
            "name",
            "run_status",
            "state",
            "input",
            "output",
            "error",
            "payload",
            "started_at",
            "finished_at",
            "created_at",
            "updated_at",
            "is_deleted",
        ],
    );
    assert_eq!(
        pool.with_connection(|connection| Ok(load_table_column_names(connection, "tasks")))
            .expect("load task columns"),
        vec![
            "id",
            "workspace_id",
            "title",
            "created_at",
            "updated_at",
            "is_deleted",
        ],
    );
    assert_eq!(
        pool.with_connection(|connection| Ok(load_table_column_names(connection, "worktrees")))
            .expect("load worktree columns"),
        vec![
            "workspace_id",
            "branch_name",
            "base_commit_id",
            "created_at",
            "updated_at",
            "is_deleted",
        ],
    );
    assert_eq!(
        pool.with_connection(|connection| {
            connection
                .query_row(
                    "SELECT pk FROM pragma_table_info('worktrees') WHERE name = 'workspace_id'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(Into::into)
        })
        .expect("load worktree workspace primary-key position"),
        1,
    );
}

/// Existing marketplace rows receive Direct HTTPS while future tagged variants remain extensible.
#[test]
fn marketplace_artifact_retrieval_migration_has_a_safe_default() {
    let pool = with_trace_logging(|| {
        DatabaseBootstrapper::new(FixedTimestampSource { now: 1 })
            .bootstrap_repository_pool(
                &DatabaseLocation::in_memory(),
                &default_migration_catalog().expect("build migration catalog"),
            )
            .expect("bootstrap database")
    });

    pool.with_connection(|connection| {
        connection.execute(
            "INSERT INTO plugin_marketplace_source (
                url, branch, use_proxy, enabled, position, created_at, updated_at
             ) VALUES ('https://example.com/marketplace', 'main', 0, 1, 0, 1, 1)",
            [],
        )?;
        Ok(())
    })
    .expect("insert source using migration default");

    assert_eq!(
        pool.with_connection(|connection| {
            connection
                .query_row(
                    "SELECT artifact_retrieval FROM plugin_marketplace_source",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .map_err(Into::into)
        })
        .expect("read retrieval default"),
        r#"{"type":"direct_https"}"#,
    );
    pool.with_connection(|connection| {
        connection.execute(
            "UPDATE plugin_marketplace_source
             SET artifact_retrieval = '{\"type\":\"future_retrieval\"}'",
            [],
        )?;
        Ok(())
    })
    .expect("accept future tagged retrieval variant");
    assert!(
        pool.with_connection(|connection| {
            connection.execute(
                "UPDATE plugin_marketplace_source SET artifact_retrieval = '{}'",
                [],
            )?;
            Ok(())
        })
        .is_err()
    );
}

/// First-install SQL runs after a new database reaches the requested migration target.
#[test]
fn first_install_sql_runs_after_new_database_migrations() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let database_path = temp_dir.path().join("first-install.sqlite3");
    let catalog = MigrationCatalog::new(vec![table_migration("0001", "alpha")])
        .expect("build migration catalog")
        .with_first_install_sql(&["INSERT INTO alpha (id) VALUES (7);"]);

    bootstrap_file_database(&database_path, &catalog, 100)
        .expect("bootstrap database with first-install data");

    let connection = Connection::open(database_path).expect("open database");
    assert_eq!(
        connection
            .query_row("SELECT id FROM alpha", [], |row| row.get::<_, i64>(0))
            .expect("read first-install row"),
        7,
    );
}

/// Adding distribution defaults later must not mutate an already initialized database.
#[test]
fn existing_database_does_not_run_first_install_sql() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let database_path = temp_dir.path().join("existing.sqlite3");
    let schema_only = MigrationCatalog::new(vec![table_migration("0001", "alpha")])
        .expect("build schema-only catalog");
    let with_defaults = MigrationCatalog::new(vec![table_migration("0001", "alpha")])
        .expect("build distribution catalog")
        .with_first_install_sql(&["INSERT INTO alpha (id) VALUES (7);"]);

    bootstrap_file_database(&database_path, &schema_only, 100)
        .expect("bootstrap existing database");
    bootstrap_file_database(&database_path, &with_defaults, 200)
        .expect("reopen with distribution defaults");

    let connection = Connection::open(database_path).expect("open database");
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM alpha", [], |row| row.get::<_, i64>(0))
            .expect("count first-install rows"),
        0,
    );
}

/// Only the process that initializes a database may treat it as a fresh installation, including
/// when an upgrade still has migrations to apply.
#[test]
fn database_origin_separates_a_new_database_from_a_reopened_or_upgraded_one() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let location = DatabaseLocation::path(temp_dir.path().join("origin.sqlite3"));
    let initial = MigrationCatalog::new(vec![table_migration("0001", "alpha")])
        .expect("build initial catalog");
    let upgraded = MigrationCatalog::new(vec![
        table_migration("0001", "alpha"),
        table_migration("0002", "beta"),
    ])
    .expect("build upgraded catalog");

    let origins = [&initial, &initial, &upgraded].map(|catalog| {
        with_trace_logging(|| {
            DatabaseBootstrapper::new(FixedTimestampSource { now: 100 })
                .bootstrap_database(&location, catalog)
                .expect("bootstrap database")
                .origin
        })
    });

    assert_eq!(
        origins,
        [
            DatabaseOrigin::Created,
            DatabaseOrigin::Existing,
            DatabaseOrigin::Existing,
        ],
    );
}

/// Explicit reconciliation applies first-install SQL for a database with no migration history.
#[test]
fn explicit_reconciliation_runs_first_install_sql_for_new_database() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let database_path = temp_dir.path().join("explicit-first-install.sqlite3");
    let catalog = MigrationCatalog::new(vec![table_migration("0001", "alpha")])
        .expect("build migration catalog")
        .with_first_install_sql(&["INSERT INTO alpha (id) VALUES (7);"]);

    reconcile_file_database(&database_path, &catalog, 100)
        .expect("reconcile new database with first-install data");

    let connection = Connection::open(database_path).expect("open database");
    assert_eq!(
        connection
            .query_row("SELECT id FROM alpha", [], |row| row.get::<_, i64>(0))
            .expect("read first-install row"),
        7,
    );
}

/// Catalog diagnostics expose only the first-install statement count, never their contents.
#[test]
fn migration_catalog_debug_redacts_first_install_sql() {
    let catalog = MigrationCatalog::new(vec![table_migration("0001", "alpha")])
        .expect("build migration catalog")
        .with_first_install_sql(&["INSERT INTO alpha (id) VALUES (8675309);"]);

    let rendered = format!("{catalog:?}");
    assert!(rendered.contains("first_install_statement_count: 1"));
    assert!(!rendered.contains("8675309"));
}

/// Verifies a database with a shorter valid prefix receives and snapshots only the missing tail.
#[test]
fn applies_missing_migrations_in_order() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let database_path = temp_dir.path().join("missing-tail.sqlite3");
    let migrations = test_migrations();
    let prefix = MigrationCatalog::with_target_versions(migrations.clone(), vec!["0001"])
        .expect("build prefix catalog");
    let full = MigrationCatalog::new(migrations).expect("build full catalog");

    bootstrap_file_database(&database_path, &prefix, 100).expect("apply prefix");
    bootstrap_file_database(&database_path, &full, 200).expect("apply missing tail");

    let connection = Connection::open(&database_path).expect("open database");
    assert_eq!(
        load_applied_migrations(&connection),
        vec![
            applied_from(&full, "0001", 100),
            applied_from(&full, "0002", 200),
            applied_from(&full, "0003", 200),
        ]
    );
}

/// Verifies application bootstrap rolls back versions introduced by a newer application.
#[test]
fn bootstrap_rolls_back_migrations_newer_than_the_catalog_in_reverse_order() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let database_path = temp_dir.path().join("newer-than-catalog.sqlite3");
    let migrations = vec![
        sql_migration(
            "0001",
            "CREATE TABLE alpha (id INTEGER PRIMARY KEY); CREATE TABLE rollback_order (version TEXT NOT NULL);",
            "DROP TABLE rollback_order; DROP TABLE alpha;",
        ),
        sql_migration(
            "0002",
            "CREATE TABLE beta (id INTEGER PRIMARY KEY);",
            "INSERT INTO rollback_order (version) VALUES ('0002'); DROP TABLE beta;",
        ),
        sql_migration(
            "0003",
            "CREATE TABLE gamma (id INTEGER PRIMARY KEY);",
            "INSERT INTO rollback_order (version) VALUES ('0003'); DROP TABLE gamma;",
        ),
    ];
    let older_catalog =
        MigrationCatalog::new(vec![migrations[0].clone()]).expect("build older catalog");
    let newer_catalog = MigrationCatalog::new(migrations).expect("build newer catalog");

    bootstrap_file_database(&database_path, &newer_catalog, 100).expect("apply newer catalog");
    bootstrap_file_database(&database_path, &older_catalog, 200)
        .expect("roll back versions absent from the older catalog");

    let connection = Connection::open(&database_path).expect("open database");
    assert_eq!(table_exists(&connection, "alpha"), true);
    assert_eq!(table_exists(&connection, "beta"), false);
    assert_eq!(table_exists(&connection, "gamma"), false);
    assert_eq!(
        load_text_column(
            &connection,
            "SELECT version FROM rollback_order ORDER BY rowid"
        ),
        vec!["0003".to_string(), "0002".to_string()]
    );
    assert_eq!(
        load_applied_migrations(&connection),
        vec![applied_from(&newer_catalog, "0001", 100)]
    );
}

/// Verifies matching SQL snapshots make reconciliation a no-op regardless of the new clock value.
#[test]
fn unchanged_migration_content_is_a_no_op() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let database_path = temp_dir.path().join("no-op.sqlite3");
    let catalog =
        MigrationCatalog::new(vec![table_migration("0001", "alpha")]).expect("build catalog");

    bootstrap_file_database(&database_path, &catalog, 100).expect("apply catalog");
    reconcile_file_database(&database_path, &catalog, 200).expect("reconcile unchanged catalog");

    let connection = Connection::open(&database_path).expect("open database");
    assert_eq!(
        load_applied_migrations(&connection),
        vec![applied_from(&catalog, "0001", 100)]
    );
}

/// Verifies execution timestamps are metadata and do not participate in SQL drift detection.
#[test]
fn differing_execution_time_does_not_rebuild_schema() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let database_path = temp_dir.path().join("timestamp.sqlite3");
    let catalog =
        MigrationCatalog::new(vec![table_migration("0001", "alpha")]).expect("build catalog");

    bootstrap_file_database(&database_path, &catalog, 100).expect("apply catalog");
    let connection = Connection::open(&database_path).expect("open database");
    connection
        .execute(
            "UPDATE migrations SET executed_at = 777 WHERE version = '0001'",
            [],
        )
        .expect("change timestamp metadata");
    drop(connection);
    reconcile_file_database(&database_path, &catalog, 200).expect("reconcile catalog");

    let connection = Connection::open(&database_path).expect("open database");
    assert_eq!(
        load_applied_migrations(&connection),
        vec![applied_from(&catalog, "0001", 777)]
    );
}

/// Verifies application bootstrap never rebuilds an applied migration whose SQL snapshot changed.
#[test]
fn bootstrap_ignores_changed_migration_sql() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let database_path = temp_dir.path().join("bootstrap-drift.sqlite3");
    let old_catalog = MigrationCatalog::new(vec![table_migration("0001", "old_alpha")])
        .expect("build old catalog");
    let rewritten_catalog = MigrationCatalog::new(vec![table_migration("0001", "new_alpha")])
        .expect("build rewritten catalog");

    bootstrap_file_database(&database_path, &old_catalog, 100).expect("apply old catalog");
    bootstrap_file_database(&database_path, &rewritten_catalog, 200)
        .expect("bootstrap without drift reconciliation");

    let connection = Connection::open(&database_path).expect("open database");
    assert_eq!(table_exists(&connection, "old_alpha"), true);
    assert_eq!(table_exists(&connection, "new_alpha"), false);
    assert_eq!(
        load_applied_migrations(&connection),
        vec![applied_from(&old_catalog, "0001", 100)]
    );
}

/// Verifies changing only rollback SQL still rebuilds and refreshes both snapshots.
#[test]
fn changed_down_sql_rebuilds_the_migration() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let database_path = temp_dir.path().join("down-rewrite.sqlite3");
    let old_catalog = MigrationCatalog::new(vec![sql_migration(
        "0001",
        "CREATE TABLE alpha (id INTEGER PRIMARY KEY);",
        "DROP TABLE alpha;",
    )])
    .expect("build old catalog");
    let rewritten_catalog = MigrationCatalog::new(vec![sql_migration(
        "0001",
        "CREATE TABLE alpha (id INTEGER PRIMARY KEY);",
        "DROP TABLE IF EXISTS alpha;",
    )])
    .expect("build rewritten catalog");

    bootstrap_file_database(&database_path, &old_catalog, 100).expect("apply old catalog");
    reconcile_file_database(&database_path, &rewritten_catalog, 200)
        .expect("rebuild changed rollback");

    let connection = Connection::open(&database_path).expect("open database");
    assert_eq!(table_exists(&connection, "alpha"), true);
    assert_eq!(
        load_applied_migrations(&connection),
        vec![applied_from(&rewritten_catalog, "0001", 200)]
    );
}

/// Verifies rewriting the latest migration uses its persisted rollback before applying new SQL.
#[test]
fn rebuilds_changed_latest_migration_with_persisted_down_sql() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let database_path = temp_dir.path().join("latest-rewrite.sqlite3");
    let old_catalog = MigrationCatalog::new(vec![
        table_migration("0001", "alpha"),
        sql_migration(
            "0002",
            "CREATE TABLE old_beta (id INTEGER PRIMARY KEY);",
            "DROP TABLE old_beta;",
        ),
    ])
    .expect("build old catalog");
    let rewritten_catalog = MigrationCatalog::new(vec![
        table_migration("0001", "alpha"),
        sql_migration(
            "0002",
            "CREATE TABLE new_beta (id INTEGER PRIMARY KEY);",
            "THIS CURRENT DOWN SQL MUST NOT RUN;",
        ),
    ])
    .expect("build rewritten catalog");

    bootstrap_file_database(&database_path, &old_catalog, 100).expect("apply old catalog");
    reconcile_file_database(&database_path, &rewritten_catalog, 200)
        .expect("rebuild latest migration");

    let connection = Connection::open(&database_path).expect("open database");
    assert_eq!(table_exists(&connection, "old_beta"), false);
    assert_eq!(table_exists(&connection, "new_beta"), true);
    assert_eq!(
        load_applied_migrations(&connection),
        vec![
            applied_from(&rewritten_catalog, "0001", 100),
            applied_from(&rewritten_catalog, "0002", 200),
        ]
    );
}

/// Verifies drift in an earlier migration rebuilds every applied migration after that position.
#[test]
fn rebuilds_the_entire_suffix_after_earlier_sql_changes() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let database_path = temp_dir.path().join("suffix-rewrite.sqlite3");
    let old_catalog = MigrationCatalog::new(vec![
        table_migration("0001", "alpha"),
        table_migration("0002", "old_beta"),
        table_migration("0003", "gamma"),
    ])
    .expect("build old catalog");
    let rewritten_catalog = MigrationCatalog::new(vec![
        table_migration("0001", "alpha"),
        table_migration("0002", "new_beta"),
        table_migration("0003", "gamma"),
    ])
    .expect("build rewritten catalog");

    bootstrap_file_database(&database_path, &old_catalog, 100).expect("apply old catalog");
    reconcile_file_database(&database_path, &rewritten_catalog, 200).expect("rebuild suffix");

    let connection = Connection::open(&database_path).expect("open database");
    assert_eq!(table_exists(&connection, "old_beta"), false);
    assert_eq!(table_exists(&connection, "new_beta"), true);
    assert_eq!(table_exists(&connection, "gamma"), true);
    assert_eq!(
        load_applied_migrations(&connection),
        vec![
            applied_from(&rewritten_catalog, "0001", 100),
            applied_from(&rewritten_catalog, "0002", 200),
            applied_from(&rewritten_catalog, "0003", 200),
        ]
    );
}

/// Verifies a failing persisted rollback keeps both its schema changes and bookkeeping row.
#[test]
fn failed_down_transaction_preserves_the_applied_migration() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let database_path = temp_dir.path().join("failed-down.sqlite3");
    let migrations = vec![
        table_migration("0001", "alpha"),
        sql_migration(
            "0002",
            "CREATE TABLE beta (id INTEGER PRIMARY KEY);",
            "DROP TABLE beta; THIS IS NOT SQL;",
        ),
    ];
    let full = MigrationCatalog::new(migrations.clone()).expect("build full catalog");
    let prefix = MigrationCatalog::with_target_versions(migrations, vec!["0001"])
        .expect("build prefix catalog");

    bootstrap_file_database(&database_path, &full, 100).expect("apply full catalog");
    let error =
        reconcile_file_database(&database_path, &prefix, 200).expect_err("rollback must fail");

    assert_migration_step_failed(&error, "0002", MigrationDirection::Down);
    let connection = Connection::open(&database_path).expect("open database");
    assert_eq!(table_exists(&connection, "beta"), true);
    assert_eq!(load_applied_migrations(&connection).len(), 2);
}

/// Verifies a failed rewritten up leaves the database at the successfully rolled-back prefix.
#[test]
fn failed_rebuild_up_stays_at_the_rolled_back_state() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let database_path = temp_dir.path().join("failed-rebuild-up.sqlite3");
    let old_catalog = MigrationCatalog::new(vec![
        table_migration("0001", "alpha"),
        table_migration("0002", "old_beta"),
    ])
    .expect("build old catalog");
    let rewritten_catalog = MigrationCatalog::new(vec![
        table_migration("0001", "alpha"),
        sql_migration(
            "0002",
            "CREATE TABLE new_beta (id INTEGER PRIMARY KEY); THIS IS NOT SQL;",
            "DROP TABLE new_beta;",
        ),
    ])
    .expect("build rewritten catalog");

    bootstrap_file_database(&database_path, &old_catalog, 100).expect("apply old catalog");
    let error = reconcile_file_database(&database_path, &rewritten_catalog, 200)
        .expect_err("rewritten up must fail");

    assert_migration_step_failed(&error, "0002", MigrationDirection::Up);
    let connection = Connection::open(&database_path).expect("open database");
    assert_eq!(table_exists(&connection, "old_beta"), false);
    assert_eq!(table_exists(&connection, "new_beta"), false);
    assert_eq!(
        load_applied_migrations(&connection),
        vec![applied_from(&rewritten_catalog, "0001", 100)]
    );
}

/// Verifies shortening the target performs the ordinary reverse-order tail rollback.
#[test]
fn shorter_target_rolls_back_the_applied_tail() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let database_path = temp_dir.path().join("short-target.sqlite3");
    let migrations = test_migrations();
    let full = MigrationCatalog::new(migrations.clone()).expect("build full catalog");
    let prefix = MigrationCatalog::with_target_versions(migrations, vec!["0001"])
        .expect("build prefix catalog");

    bootstrap_file_database(&database_path, &full, 100).expect("apply full catalog");
    reconcile_file_database(&database_path, &prefix, 200).expect("roll back tail");

    let connection = Connection::open(&database_path).expect("open database");
    assert_eq!(table_exists(&connection, "alpha"), true);
    assert_eq!(table_exists(&connection, "beta"), false);
    assert_eq!(table_exists(&connection, "gamma"), false);
    assert_eq!(
        load_applied_migrations(&connection),
        vec![applied_from(&full, "0001", 100)]
    );
}

/// Verifies reordered or unknown versions inside the shared target prefix stay errors.
#[test]
fn rejects_reordered_and_unknown_applied_versions() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let diverged_path = temp_dir.path().join("diverged.sqlite3");
    let diverged = MigrationCatalog::new(vec![
        table_migration("0001", "alpha"),
        table_migration("0003", "gamma"),
    ])
    .expect("build diverged catalog");
    let expected = MigrationCatalog::new(test_migrations()).expect("build expected catalog");
    bootstrap_file_database(&diverged_path, &diverged, 100).expect("apply diverged catalog");

    let error = bootstrap_file_database(&diverged_path, &expected, 200)
        .expect_err("reordered history must fail");
    assert_eq!(
        match error {
            DatabaseError::DivergedMigrationHistory {
                position,
                expected,
                found,
            } => Some((position, expected, found)),
            _ => None,
        },
        Some((1, "0002".to_string(), "0003".to_string()))
    );

    let unknown_path = temp_dir.path().join("unknown.sqlite3");
    let first_version = MigrationCatalog::new(vec![
        expected
            .migration("0001")
            .expect("find first migration")
            .clone(),
    ])
    .expect("build first-version catalog");
    bootstrap_file_database(&unknown_path, &first_version, 100).expect("apply first migration");
    let connection = Connection::open(&unknown_path).expect("open database");
    connection
        .execute(
            "INSERT INTO migrations (version, up_sql, down_sql, executed_at) VALUES ('9999', '', '', 100)",
            [],
        )
        .expect("insert unknown migration");
    drop(connection);

    let error = bootstrap_file_database(&unknown_path, &expected, 200)
        .expect_err("unknown history must fail");
    assert_eq!(
        match error {
            DatabaseError::UnknownAppliedMigrationVersion { version } => Some(version),
            _ => None,
        },
        Some("9999".to_string())
    );
}

/// Verifies multiple changed migrations roll back in reverse and reapply in forward order.
#[test]
fn rebuilds_multiple_changed_migrations_in_directional_order() {
    let temp_dir = TempDir::new().expect("create temporary directory");
    let database_path = temp_dir.path().join("ordered-rebuild.sqlite3");
    let foundation = sql_migration(
        "0001",
        "CREATE TABLE events (sequence INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL);",
        "DROP TABLE events;",
    );
    let old_catalog = MigrationCatalog::new(vec![
        foundation.clone(),
        sql_migration(
            "0002",
            "INSERT INTO events (name) VALUES ('old-2');",
            "DELETE FROM events WHERE name = 'old-2'; INSERT INTO events (name) VALUES ('down-2');",
        ),
        sql_migration(
            "0003",
            "INSERT INTO events (name) VALUES ('old-3');",
            "DELETE FROM events WHERE name = 'old-3'; INSERT INTO events (name) VALUES ('down-3');",
        ),
    ])
    .expect("build old catalog");
    let rewritten_catalog = MigrationCatalog::new(vec![
        foundation,
        sql_migration(
            "0002",
            "INSERT INTO events (name) VALUES ('up-2-new');",
            "DELETE FROM events WHERE name = 'up-2-new';",
        ),
        sql_migration(
            "0003",
            "INSERT INTO events (name) VALUES ('up-3-new');",
            "DELETE FROM events WHERE name = 'up-3-new';",
        ),
    ])
    .expect("build rewritten catalog");

    bootstrap_file_database(&database_path, &old_catalog, 100).expect("apply old catalog");
    reconcile_file_database(&database_path, &rewritten_catalog, 200)
        .expect("rebuild changed suffix");

    let connection = Connection::open(&database_path).expect("open database");
    assert_eq!(
        load_text_column(&connection, "SELECT name FROM events ORDER BY sequence"),
        vec!["down-3", "down-2", "up-2-new", "up-3-new"]
    );
}

/// Reads a table's declared columns without coupling the test to SQLite's SQL text formatting.
fn load_table_column_names(connection: &Connection, table_name: &str) -> Vec<String> {
    let statement = format!("PRAGMA table_info({table_name})");
    connection
        .prepare(&statement)
        .expect("prepare column query")
        .query_map([], |row| row.get(1))
        .expect("query column names")
        .collect::<Result<Vec<_>, _>>()
        .expect("read column names")
}

/// Loads migration bookkeeping rows for exact bootstrap assertions.
fn load_applied_migrations(connection: &Connection) -> Vec<AppliedMigration> {
    let mut statement = connection
        .prepare("SELECT version, up_sql, down_sql, executed_at FROM migrations ORDER BY version")
        .expect("prepare migration query");
    statement
        .query_map([], |row| {
            Ok(AppliedMigration::new(
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .expect("query migrations")
        .collect::<Result<Vec<_>, _>>()
        .expect("read migrations")
}

/// Builds an expected applied row from the current catalog SQL snapshot.
fn applied_from(catalog: &MigrationCatalog, version: &str, executed_at: i64) -> AppliedMigration {
    let migration = catalog.migration(version).expect("find migration");
    AppliedMigration::new(
        migration.version(),
        migration.up_sql(),
        migration.down_sql(),
        executed_at,
    )
}

/// Reconciles a file database while keeping logging scoped to this test operation.
fn bootstrap_file_database(
    path: &Path,
    catalog: &MigrationCatalog,
    now: i64,
) -> Result<(), DatabaseError> {
    with_trace_logging(|| {
        DatabaseBootstrapper::new(FixedTimestampSource { now })
            .bootstrap_repository_pool(&DatabaseLocation::path(path), catalog)
            .map(|_| ())
    })
}

/// Runs explicit migration drift reconciliation with a deterministic timestamp.
fn reconcile_file_database(
    path: &Path,
    catalog: &MigrationCatalog,
    now: i64,
) -> Result<(), DatabaseError> {
    with_trace_logging(|| {
        let mut connection = Connection::open(path)?;
        crate::migration::reconcile_database(
            &mut connection,
            catalog,
            &FixedTimestampSource { now },
        )
    })
}

/// Builds a reusable three-migration table catalog for prefix and ordering tests.
fn test_migrations() -> Vec<Migration> {
    vec![
        table_migration("0001", "alpha"),
        table_migration("0002", "beta"),
        table_migration("0003", "gamma"),
    ]
}

/// Builds a migration from explicit SQL used to exercise rewrite and failure semantics.
fn sql_migration(version: &'static str, up_sql: &'static str, down_sql: &'static str) -> Migration {
    let up_statements = Box::leak(vec![up_sql].into_boxed_slice());
    let down_statements = Box::leak(vec![down_sql].into_boxed_slice());
    Migration::new(version, up_statements, down_statements)
}

/// Builds a reversible single-table migration with leaked test-only SQL storage.
fn table_migration(version: &'static str, table_name: &'static str) -> Migration {
    let up_sql =
        Box::leak(format!("CREATE TABLE {table_name} (id INTEGER PRIMARY KEY);").into_boxed_str());
    let down_sql = Box::leak(format!("DROP TABLE {table_name};").into_boxed_str());
    sql_migration(version, up_sql, down_sql)
}

/// Reports whether a named table exists in the current SQLite schema.
fn table_exists(connection: &Connection, table_name: &str) -> bool {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
            params![table_name],
            |row| row.get::<_, bool>(0),
        )
        .expect("query table existence")
}

/// Loads a single text column for exact ordering assertions.
fn load_text_column(connection: &Connection, sql: &str) -> Vec<String> {
    connection
        .prepare(sql)
        .expect("prepare text query")
        .query_map([], |row| row.get(0))
        .expect("query text values")
        .collect::<Result<Vec<_>, _>>()
        .expect("read text values")
}

/// Verifies a migration failure reports the expected version and direction.
fn assert_migration_step_failed(
    error: &DatabaseError,
    expected_version: &str,
    expected_direction: MigrationDirection,
) {
    assert_eq!(
        match error {
            DatabaseError::MigrationStepFailed {
                version, direction, ..
            } => Some((version.as_str(), *direction)),
            _ => None,
        },
        Some((expected_version, expected_direction))
    );
}

/// Distribution data remains pending across a failure and is applied exactly once on recovery.
#[test]
fn failed_first_install_data_retries_after_schema_has_committed() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("retry-first-install.sqlite3");
    let catalog = MigrationCatalog::new(vec![table_migration("0001", "alpha")])
        .unwrap()
        .with_first_install_sql(&[
            "INSERT INTO alpha (id) VALUES (7); INSERT INTO recovery_gate (id) VALUES (1);",
        ]);
    assert!(bootstrap_file_database(&path, &catalog, 100).is_err());
    let connection = Connection::open(&path).unwrap();
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM alpha", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        0
    );
    connection
        .execute_batch("CREATE TABLE recovery_gate (id INTEGER PRIMARY KEY);")
        .unwrap();
    drop(connection);
    let resumed_origins = [200, 300].map(|now| {
        with_trace_logging(|| {
            DatabaseBootstrapper::new(FixedTimestampSource { now })
                .bootstrap_database(&DatabaseLocation::path(&path), &catalog)
                .unwrap()
                .origin
        })
    });
    assert_eq!(
        resumed_origins,
        [DatabaseOrigin::Existing, DatabaseOrigin::Existing]
    );
    let connection = Connection::open(path).unwrap();
    assert_eq!(
        (
            connection
                .query_row("SELECT id FROM alpha", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            connection
                .query_row("SELECT id FROM recovery_gate", [], |row| row
                    .get::<_, i64>(0))
                .unwrap()
        ),
        (7, 1)
    );
}
