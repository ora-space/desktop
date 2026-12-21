use super::Migration;

const UP_STATEMENTS: &[&str] = &[
    r#"PRAGMA defer_foreign_keys = ON;"#,
    r#"CREATE TABLE sessions_new (
    id                      TEXT PRIMARY KEY,
    workspace_id            TEXT NOT NULL REFERENCES workspaces(id),
    title                   TEXT,
    agent_cli               TEXT NOT NULL,
    agent_session_id        TEXT NOT NULL,
    history_degraded_reason TEXT,
    status                  INTEGER NOT NULL DEFAULT 0,
    created_at              INTEGER NOT NULL,
    updated_at              INTEGER NOT NULL,
    is_deleted              INTEGER NOT NULL DEFAULT 0 CHECK (is_deleted IN (0, 1)),
    mcp_selection           TEXT NOT NULL
        DEFAULT '{"mode":"explicit","pluginIds":[]}' CHECK (json_valid(mcp_selection)),
    host_capabilities       TEXT NOT NULL DEFAULT 'none'
        CHECK (host_capabilities IN ('none', 'workflow_completion', 'workflow_handoff',
                                     'workflow_completion,workflow_handoff'))
);"#,
    r#"INSERT INTO sessions_new (id, workspace_id, title, agent_cli, agent_session_id, history_degraded_reason, status, created_at, updated_at, is_deleted, mcp_selection, host_capabilities)
SELECT id, workspace_id, title, agent_cli, agent_session_id, history_degraded_reason, status, created_at, updated_at, is_deleted, mcp_selection, host_capabilities
FROM sessions;"#,
    r#"DROP TABLE sessions;"#,
    r#"ALTER TABLE sessions_new RENAME TO sessions;"#,
    r#"CREATE INDEX idx_sessions_workspace ON sessions(workspace_id, created_at, id);"#,
];

const DOWN_STATEMENTS: &[&str] = &[
    r#"PRAGMA defer_foreign_keys = ON;"#,
    r#"CREATE TABLE sessions_old (
    id                      TEXT PRIMARY KEY,
    workspace_id            TEXT NOT NULL REFERENCES workspaces(id),
    title                   TEXT,
    agent_cli               TEXT NOT NULL,
    agent_session_id        TEXT NOT NULL,
    history_degraded_reason TEXT,
    status                  INTEGER NOT NULL DEFAULT 0,
    created_at              INTEGER NOT NULL,
    updated_at              INTEGER NOT NULL,
    is_deleted              INTEGER NOT NULL DEFAULT 0 CHECK (is_deleted IN (0, 1)),
    mcp_selection           TEXT NOT NULL
        DEFAULT '{"mode":"explicit","pluginIds":[]}' CHECK (json_valid(mcp_selection)),
    host_capabilities       TEXT NOT NULL DEFAULT 'none'
        CHECK (host_capabilities IN ('none', 'workflow_completion'))
);"#,
    r#"INSERT INTO sessions_old (id, workspace_id, title, agent_cli, agent_session_id,
        history_degraded_reason, status, created_at, updated_at, is_deleted, mcp_selection,
        host_capabilities)
SELECT id, workspace_id, title, agent_cli, agent_session_id, history_degraded_reason, status,
       created_at, updated_at, is_deleted, mcp_selection,
       CASE
           WHEN host_capabilities IN ('workflow_completion', 'workflow_completion,workflow_handoff')
               THEN 'workflow_completion'
           ELSE 'none'
       END
FROM sessions;"#,
    r#"DROP TABLE sessions;"#,
    r#"ALTER TABLE sessions_old RENAME TO sessions;"#,
    r#"CREATE INDEX idx_sessions_workspace ON sessions(workspace_id, created_at, id);"#,
];

/// Extends the persisted session host capabilities to the composable v6 set.
///
/// Existing `'none'` and `'workflow_completion'` rows keep their meaning. The downgrade mapping
/// preserves the completion capability of composite values and normalizes handoff-only values
/// to `'none'` so an older build can open the database without encountering an unknown value.
pub fn migration() -> Migration {
    Migration::new("0037", UP_STATEMENTS, DOWN_STATEMENTS)
}

#[cfg(test)]
mod tests {
    use super::{DOWN_STATEMENTS, UP_STATEMENTS};
    use pretty_assertions::assert_eq;
    use rusqlite::Connection;

    fn legacy_database() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                r#"
            PRAGMA foreign_keys = ON;
            CREATE TABLE workspaces (id TEXT PRIMARY KEY);
            INSERT INTO workspaces VALUES ('workspace-1');
            CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                workspace_id TEXT NOT NULL REFERENCES workspaces(id),
                title TEXT,
                agent_cli TEXT NOT NULL,
                agent_session_id TEXT NOT NULL,
                history_degraded_reason TEXT,
                status INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                is_deleted INTEGER NOT NULL DEFAULT 0 CHECK (is_deleted IN (0, 1)),
                mcp_selection TEXT NOT NULL
                    DEFAULT '{"mode":"explicit","pluginIds":[]}' CHECK (json_valid(mcp_selection)),
                host_capabilities TEXT NOT NULL DEFAULT 'none'
                    CHECK (host_capabilities IN ('none', 'workflow_completion'))
            );
            CREATE INDEX idx_sessions_workspace ON sessions(workspace_id, created_at, id);
            INSERT INTO sessions (id, workspace_id, agent_cli, agent_session_id, created_at, updated_at, host_capabilities)
            VALUES ('ordinary', 'workspace-1', 'agent', 'a1', 1, 1, 'none'),
                   ('workflow', 'workspace-1', 'agent', 'a2', 2, 2, 'workflow_completion');
        "#,
            )
            .unwrap();
        connection
    }

    /// Old rows survive, every new combination is accepted and unknown values stay rejected.
    #[test]
    fn upgrade_preserves_old_rows_and_extends_the_check() {
        let connection = legacy_database();
        for statement in UP_STATEMENTS {
            connection.execute_batch(statement).unwrap();
        }
        connection
            .execute_batch(
                r#"
                INSERT INTO sessions (id, workspace_id, agent_cli, agent_session_id, created_at, updated_at, host_capabilities)
                VALUES ('handoff', 'workspace-1', 'agent', 'a3', 3, 3, 'workflow_handoff'),
                       ('both', 'workspace-1', 'agent', 'a4', 4, 4, 'workflow_completion,workflow_handoff');
            "#,
            )
            .unwrap();
        let rows = connection
            .prepare("SELECT id, host_capabilities FROM sessions ORDER BY id")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                (
                    "both".to_string(),
                    "workflow_completion,workflow_handoff".to_string()
                ),
                ("handoff".to_string(), "workflow_handoff".to_string()),
                ("ordinary".to_string(), "none".to_string()),
                ("workflow".to_string(), "workflow_completion".to_string()),
            ]
        );
        assert!(
            connection
                .execute_batch(
                    "UPDATE sessions SET host_capabilities = 'workflow_task_verdict' WHERE id = 'ordinary'"
                )
                .is_err()
        );
    }

    /// Downgrade preserves completion and maps handoff-only rows to `none`.
    #[test]
    fn downgrade_maps_new_combinations_to_values_old_builds_understand() {
        let connection = legacy_database();
        for statement in UP_STATEMENTS {
            connection.execute_batch(statement).unwrap();
        }
        connection
            .execute_batch(
                r#"
                INSERT INTO sessions (id, workspace_id, agent_cli, agent_session_id, created_at, updated_at, host_capabilities)
                VALUES ('handoff', 'workspace-1', 'agent', 'a3', 3, 3, 'workflow_handoff'),
                       ('both', 'workspace-1', 'agent', 'a4', 4, 4, 'workflow_completion,workflow_handoff');
            "#,
            )
            .unwrap();
        for statement in DOWN_STATEMENTS {
            connection.execute_batch(statement).unwrap();
        }
        let rows = connection
            .prepare("SELECT id, host_capabilities FROM sessions ORDER BY id")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                ("both".to_string(), "workflow_completion".to_string()),
                ("handoff".to_string(), "none".to_string()),
                ("ordinary".to_string(), "none".to_string()),
                ("workflow".to_string(), "workflow_completion".to_string()),
            ]
        );
        assert!(
            connection
                .execute_batch(
                    "UPDATE sessions SET host_capabilities = 'workflow_handoff' WHERE id = 'ordinary'"
                )
                .is_err()
        );
    }
}
