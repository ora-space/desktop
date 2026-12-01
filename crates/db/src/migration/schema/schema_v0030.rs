use super::Migration;

// A downgrade can spend days on 0026–0028 before crossing the destructive 0026
// boundary. Keep the packed evidence current while those older writers still own it.
// SQLite removes the source table's triggers when the persisted 0026 down SQL drops it.
macro_rules! mirror {
    ($table:literal, $key:literal, $old_key:literal) => {
        concat!(
            "CREATE TABLE debug_archive_",
            $table,
            " AS SELECT * FROM workflow_debug_",
            $table,
            ";",
            "CREATE UNIQUE INDEX debug_archive_key_",
            $table,
            " ON debug_archive_",
            $table,
            "(",
            $key,
            ");",
            "CREATE TRIGGER debug_archive_insert_",
            $table,
            " AFTER INSERT ON workflow_debug_",
            $table,
            " BEGIN INSERT OR REPLACE INTO debug_archive_",
            $table,
            " SELECT * FROM workflow_debug_",
            $table,
            " WHERE rowid=NEW.rowid; END;",
            "CREATE TRIGGER debug_archive_update_",
            $table,
            " AFTER UPDATE ON workflow_debug_",
            $table,
            " BEGIN DELETE FROM debug_archive_",
            $table,
            " WHERE ",
            $old_key,
            ";",
            " INSERT OR REPLACE INTO debug_archive_",
            $table,
            " SELECT * FROM workflow_debug_",
            $table,
            " WHERE rowid=NEW.rowid; END;",
            "CREATE TRIGGER debug_archive_delete_",
            $table,
            " AFTER DELETE ON workflow_debug_",
            $table,
            " BEGIN DELETE FROM debug_archive_",
            $table,
            " WHERE ",
            $old_key,
            "; END;"
        )
    };
}

// A first installation and a shallow return have no detached generation to import.
macro_rules! archive_shape {
    ($table:literal) => {
        concat!(
            "CREATE TABLE IF NOT EXISTS debug_archive_",
            $table,
            " AS SELECT * FROM workflow_debug_",
            $table,
            " WHERE 0;"
        )
    };
}

macro_rules! discard {
    ($table:literal) => {
        concat!(
            "DROP TRIGGER IF EXISTS debug_archive_insert_",
            $table,
            ";",
            "DROP TRIGGER IF EXISTS debug_archive_update_",
            $table,
            ";",
            "DROP TRIGGER IF EXISTS debug_archive_delete_",
            $table,
            ";",
            "DROP TABLE IF EXISTS debug_archive_",
            $table,
            ";"
        )
    };
}

/// Packages an archive in the downgrade snapshot so even older executables can preserve history.
pub fn migration() -> Migration {
    Migration::new(
        "0030",
        &[
            archive_shape!("dispatch"),
            archive_shape!("operations"),
            archive_shape!("baselines"),
            archive_shape!("attempts"),
            archive_shape!("documents"),
            archive_shape!("outcomes"),
            archive_shape!("first_attempts"),
            archive_shape!("retired_attempts"),
            include_str!("workflow_debug_restore.sql"),
            "DROP TRIGGER IF EXISTS debug_archive_guard;
             DROP TRIGGER IF EXISTS debug_archive_crossed;
             DROP TABLE debug_archive_boundary;
             DROP TRIGGER IF EXISTS debug_archive_accepted;
             DROP TRIGGER IF EXISTS debug_archive_snapshot_switch;
             DROP TABLE IF EXISTS debug_archive_switched_runs;
             DROP TABLE IF EXISTS debug_archive_previews;",
            "DROP TRIGGER IF EXISTS debug_archive_end_dispatch;",
            discard!("dispatch"),
            discard!("operations"),
            discard!("baselines"),
            discard!("attempts"),
            discard!("documents"),
            discard!("outcomes"),
            discard!("first_attempts"),
            discard!("retired_attempts"),
        ],
        &[
            mirror!("dispatch", "run_id", "run_id=OLD.run_id"),
            // A build at 0026 can finish and restart the run while its pointer table is absent.
            "CREATE TRIGGER debug_archive_end_dispatch AFTER UPDATE OF run_status ON workflow_runs
             WHEN NEW.run_status <> 1 BEGIN DELETE FROM debug_archive_dispatch WHERE run_id=NEW.id; END;",
            mirror!("operations", "id", "id=OLD.id"),
            mirror!(
                "baselines",
                "run_id,revision",
                "run_id=OLD.run_id AND revision=OLD.revision"
            ),
            mirror!("attempts", "node_run_id", "node_run_id=OLD.node_run_id"),
            mirror!(
                "documents",
                "node_run_id,kind",
                "node_run_id=OLD.node_run_id AND kind=OLD.kind"
            ),
            mirror!("outcomes", "id", "id=OLD.id"),
            mirror!(
                "first_attempts",
                "operation_id",
                "operation_id=OLD.operation_id"
            ),
            mirror!(
                "retired_attempts",
                "node_run_id",
                "node_run_id=OLD.node_run_id"
            ),
            include_str!("workflow_debug_archive.sql"),
        ],
    )
}
