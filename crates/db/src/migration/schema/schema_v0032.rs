use super::Migration;

const UP_STATEMENTS: &[&str] = &[
    r#"
CREATE INDEX IF NOT EXISTS idx_workflow_node_runs_session
    ON workflow_node_runs(session_id) WHERE session_id IS NOT NULL;
"#,
    r#"
CREATE INDEX IF NOT EXISTS idx_scheduled_runs_session
    ON scheduled_runs(session_id) WHERE session_id IS NOT NULL;
"#,
];

const DOWN_STATEMENTS: &[&str] = &[
    "DROP INDEX IF EXISTS idx_scheduled_runs_session;",
    "DROP INDEX IF EXISTS idx_workflow_node_runs_session;",
];

/// Indexes the session bindings that decide which feature owns a session.
///
/// Every settled chat turn asks both tables whether they own its session before announcing it
/// (desktop notification ADR D2). Without an index each lookup scans every node run ever recorded,
/// which grows without bound. The indexes are partial because most node runs and every
/// not-yet-started scheduled run carry no session, and an equality lookup implies the column is
/// not null, so SQLite can still use them.
pub fn migration() -> Migration {
    Migration::new("0032", UP_STATEMENTS, DOWN_STATEMENTS)
}

#[cfg(test)]
mod tests {
    use crate::migration::reconcile_database_versions;
    use crate::repository::SESSION_OWNER_SQL;
    use crate::{MigrationCatalog, default_migration_catalog, test_clock::TestClock};
    use ora_logging::with_trace_logging;
    use pretty_assertions::assert_eq;
    use rusqlite::Connection;

    /// Returns the access paths SQLite plans for the production owner lookup.
    fn owner_lookup_plan(connection: &Connection) -> Vec<String> {
        connection
            .prepare(&format!("EXPLAIN QUERY PLAN {SESSION_OWNER_SQL}"))
            .unwrap()
            .query_map(["session-1"], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .into_iter()
            // The outer SELECT plans as a constant row; only the two table accesses matter.
            .filter(|detail| detail.contains("_runs"))
            .collect()
    }

    /// On the production schema, the owner lookup searches both partial indexes once 0032 is
    /// applied and scans again after rolling it back.
    #[test]
    fn the_owner_lookup_uses_the_session_indexes_and_rolls_back() {
        with_trace_logging(|| {
            let latest = default_migration_catalog().unwrap();
            let previous = MigrationCatalog::new(
                latest
                    .target_versions()
                    .iter()
                    .filter(|version| **version < "0032")
                    .map(|version| latest.migration(version).unwrap().clone())
                    .collect(),
            )
            .unwrap();
            let mut connection = Connection::open_in_memory().unwrap();

            reconcile_database_versions(&mut connection, &previous, &TestClock::new(1)).unwrap();
            let before = owner_lookup_plan(&connection);
            reconcile_database_versions(&mut connection, &latest, &TestClock::new(2)).unwrap();
            let upgraded = owner_lookup_plan(&connection);
            reconcile_database_versions(&mut connection, &previous, &TestClock::new(3)).unwrap();

            assert_eq!(
                (before, upgraded, owner_lookup_plan(&connection)),
                (
                    vec![
                        "SCAN workflow_node_runs".to_string(),
                        "SCAN scheduled_runs".to_string(),
                    ],
                    vec![
                        "SEARCH workflow_node_runs USING COVERING INDEX idx_workflow_node_runs_session (session_id=?)".to_string(),
                        "SEARCH scheduled_runs USING COVERING INDEX idx_scheduled_runs_session (session_id=?)".to_string(),
                    ],
                    vec![
                        "SCAN workflow_node_runs".to_string(),
                        "SCAN scheduled_runs".to_string(),
                    ],
                )
            );
        });
    }
}
