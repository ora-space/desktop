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
    use super::{DOWN_STATEMENTS, UP_STATEMENTS};
    use pretty_assertions::assert_eq;
    use rusqlite::Connection;

    /// The session-owner lookup, as `SqliteSessionRepository::session_owner` issues it.
    const OWNER_LOOKUP: &str = "SELECT
         EXISTS(SELECT 1 FROM workflow_node_runs WHERE session_id = ?1),
         EXISTS(SELECT 1 FROM scheduled_runs WHERE session_id = ?1)";

    /// Returns the access paths SQLite plans for the owner lookup.
    fn owner_lookup_plan(connection: &Connection) -> Vec<String> {
        connection
            .prepare(&format!("EXPLAIN QUERY PLAN {OWNER_LOOKUP}"))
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

    /// The owner lookup searches both partial indexes after upgrade and scans again after rollback.
    #[test]
    fn the_owner_lookup_uses_the_session_indexes_and_rolls_back() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                r#"
                CREATE TABLE workflow_node_runs (id TEXT PRIMARY KEY, session_id TEXT);
                CREATE TABLE scheduled_runs (id TEXT PRIMARY KEY, session_id TEXT NULL);
                "#,
            )
            .unwrap();
        let before = owner_lookup_plan(&connection);

        for statement in UP_STATEMENTS {
            connection.execute_batch(statement).unwrap();
        }
        let upgraded = owner_lookup_plan(&connection);
        for statement in DOWN_STATEMENTS {
            connection.execute_batch(statement).unwrap();
        }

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
    }
}
