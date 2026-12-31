use super::Migration;

const UP_STATEMENTS: &[&str] = &[
    r#"ALTER TABLE sessions ADD COLUMN root_session_id TEXT;"#,
    r#"ALTER TABLE sessions ADD COLUMN parent_session_id TEXT;"#,
    r#"ALTER TABLE sessions ADD COLUMN fork_from_seq INTEGER;"#,
    r#"ALTER TABLE sessions ADD COLUMN cutoff_seq INTEGER;"#,
    r#"ALTER TABLE sessions ADD COLUMN fork_mode TEXT CHECK (fork_mode IS NULL OR fork_mode IN ('transcript_rebuild', 'native_fork'));"#,
    r#"ALTER TABLE sessions ADD COLUMN fork_kind TEXT CHECK (fork_kind IS NULL OR fork_kind IN ('edit', 'after_turn'));"#,
    r#"CREATE TABLE session_source_ranges (
        child_session_id TEXT NOT NULL,
        start_seq INTEGER NOT NULL,
        end_seq INTEGER NOT NULL,
        source_session_id TEXT NOT NULL,
        PRIMARY KEY (child_session_id, start_seq),
        CHECK (start_seq >= 0 AND end_seq > start_seq)
    );"#,
    r#"CREATE INDEX idx_sessions_root ON sessions(workspace_id, root_session_id, updated_at, id);"#,
    r#"CREATE INDEX idx_sessions_sibling ON sessions(root_session_id, parent_session_id, fork_from_seq, fork_kind, created_at, id);"#,
];

const DOWN_STATEMENTS: &[&str] = &[
    r#"DROP INDEX IF EXISTS idx_sessions_sibling;"#,
    r#"DROP INDEX IF EXISTS idx_sessions_root;"#,
    r#"DROP TABLE IF EXISTS session_source_ranges;"#,
    r#"ALTER TABLE sessions DROP COLUMN fork_kind;"#,
    r#"ALTER TABLE sessions DROP COLUMN fork_mode;"#,
    r#"ALTER TABLE sessions DROP COLUMN cutoff_seq;"#,
    r#"ALTER TABLE sessions DROP COLUMN fork_from_seq;"#,
    r#"ALTER TABLE sessions DROP COLUMN parent_session_id;"#,
    r#"ALTER TABLE sessions DROP COLUMN root_session_id;"#,
];

/// Adds persistent lineage metadata, independent source ranges, and branch indexes.
pub fn migration() -> Migration {
    Migration::new("0039", UP_STATEMENTS, DOWN_STATEMENTS)
}

#[cfg(test)]
mod tests {
    use super::{DOWN_STATEMENTS, UP_STATEMENTS};
    use rusqlite::Connection;

    #[test]
    fn session_lineage_columns_and_source_ranges_round_trip_with_constraints() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                r#"
                CREATE TABLE sessions (
                    id TEXT PRIMARY KEY,
                    workspace_id TEXT NOT NULL,
                    title TEXT,
                    agent_cli TEXT NOT NULL,
                    agent_session_id TEXT NOT NULL,
                    created_at INTEGER NOT NULL DEFAULT 0,
                    updated_at INTEGER NOT NULL DEFAULT 0,
                    is_deleted INTEGER NOT NULL DEFAULT 0
                );
                INSERT INTO sessions (id, workspace_id, agent_cli, agent_session_id)
                VALUES ('root', 'ws', 'agent', 'provider');
                "#,
            )
            .unwrap();
        for statement in UP_STATEMENTS {
            connection.execute_batch(statement).unwrap();
        }
        connection
            .execute(
                "UPDATE sessions
                 SET root_session_id = 'root', parent_session_id = 'root',
                     fork_from_seq = 4, cutoff_seq = 5, fork_mode = 'transcript_rebuild',
                     fork_kind = 'edit'
                 WHERE id = 'root'",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO session_source_ranges
                 (child_session_id, start_seq, end_seq, source_session_id)
                 VALUES ('root', 1, 4, 'root')",
                [],
            )
            .unwrap();
        assert!(
            connection
                .execute(
                    "UPDATE sessions SET fork_mode = 'unknown' WHERE id = 'root'",
                    [],
                )
                .is_err()
        );
        assert!(
            connection
                .execute(
                    "UPDATE sessions SET fork_kind = 'branch' WHERE id = 'root'",
                    [],
                )
                .is_err()
        );
        assert!(
            connection
                .execute(
                    "INSERT INTO session_source_ranges
                     (child_session_id, start_seq, end_seq, source_session_id)
                     VALUES ('root', 5, 5, 'root')",
                    [],
                )
                .is_err()
        );
        for statement in DOWN_STATEMENTS {
            connection.execute_batch(statement).unwrap();
        }
        let columns: Vec<String> = connection
            .prepare("PRAGMA table_info(sessions)")
            .unwrap()
            .query_map([], |row| row.get(1))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            columns,
            vec![
                "id",
                "workspace_id",
                "title",
                "agent_cli",
                "agent_session_id",
                "created_at",
                "updated_at",
                "is_deleted"
            ]
        );
    }
}
