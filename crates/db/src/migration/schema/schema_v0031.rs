use super::Migration;

/// Adds host-written provenance (`origin`) to workflows and their snapshots.
///
/// Pre-existing rows backfill as `'unknown'`, which the script execution gate treats as untrusted
/// just like any non-local origin.
pub fn migration() -> Migration {
    Migration::new(
        "0031",
        &[
            "ALTER TABLE workflows ADD COLUMN origin TEXT NOT NULL DEFAULT 'unknown';",
            "ALTER TABLE workflow_snapshots ADD COLUMN origin TEXT NOT NULL DEFAULT 'unknown';",
        ],
        &[
            "ALTER TABLE workflow_snapshots DROP COLUMN origin;",
            "ALTER TABLE workflows DROP COLUMN origin;",
        ],
    )
}
