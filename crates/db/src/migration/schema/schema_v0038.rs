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
                                     'workflow_completion,workflow_handoff', 'workflow_task_verdict',
                                     'workflow_completion,workflow_task_verdict', 'workflow_handoff,workflow_task_verdict',
                                     'workflow_completion,workflow_handoff,workflow_task_verdict'))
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
        CHECK (host_capabilities IN ('none', 'workflow_completion', 'workflow_handoff',
                                     'workflow_completion,workflow_handoff'))
);"#,
    r#"INSERT INTO sessions_old (id, workspace_id, title, agent_cli, agent_session_id,
        history_degraded_reason, status, created_at, updated_at, is_deleted, mcp_selection,
        host_capabilities)
SELECT id, workspace_id, title, agent_cli, agent_session_id, history_degraded_reason, status,
       created_at, updated_at, is_deleted, mcp_selection,
       CASE
           WHEN instr(host_capabilities, 'workflow_task_verdict') > 0 THEN 'none'
           WHEN host_capabilities IN ('workflow_completion', 'workflow_completion,workflow_handoff')
               THEN 'workflow_completion'
           ELSE 'none'
       END
FROM sessions;"#,
    r#"DROP TABLE sessions;"#,
    r#"ALTER TABLE sessions_old RENAME TO sessions;"#,
    r#"CREATE INDEX idx_sessions_workspace ON sessions(workspace_id, created_at, id);"#,
];

/// Extends the persisted host capability set with the interactive task verdict member.
pub fn migration() -> Migration {
    Migration::new("0038", UP_STATEMENTS, DOWN_STATEMENTS)
}

#[cfg(test)]
mod tests {
    use super::{DOWN_STATEMENTS, UP_STATEMENTS};
    use rusqlite::Connection;

    #[test]
    fn all_capability_sets_round_trip_and_verdict_downgrade_fails_closed() {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(r#"
            PRAGMA foreign_keys = ON;
            CREATE TABLE workspaces (id TEXT PRIMARY KEY);
            INSERT INTO workspaces VALUES ('workspace');
            CREATE TABLE sessions (
                id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL REFERENCES workspaces(id),
                title TEXT, agent_cli TEXT NOT NULL, agent_session_id TEXT NOT NULL,
                history_degraded_reason TEXT, status INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
                is_deleted INTEGER NOT NULL DEFAULT 0 CHECK (is_deleted IN (0, 1)),
                mcp_selection TEXT NOT NULL DEFAULT '{"mode":"explicit","pluginIds":[]}',
                host_capabilities TEXT NOT NULL CHECK (host_capabilities IN (
                    'none', 'workflow_completion', 'workflow_handoff', 'workflow_completion,workflow_handoff'))
            );
            CREATE INDEX idx_sessions_workspace ON sessions(workspace_id, created_at, id);
        "#).unwrap();
        let values = [
            "none",
            "workflow_completion",
            "workflow_handoff",
            "workflow_completion,workflow_handoff",
            "workflow_task_verdict",
            "workflow_completion,workflow_task_verdict",
            "workflow_handoff,workflow_task_verdict",
            "workflow_completion,workflow_handoff,workflow_task_verdict",
        ];
        let insert = |id: usize, value: &str| {
            connection.execute(
            "INSERT INTO sessions (id,workspace_id,agent_cli,agent_session_id,created_at,updated_at,host_capabilities)
             VALUES (?1,'workspace','agent','session',1,1,?2)",
            (id.to_string(), value),
        )
        };
        for (id, value) in values[..4].iter().enumerate() {
            insert(id, value).unwrap();
        }
        for statement in UP_STATEMENTS {
            connection.execute_batch(statement).unwrap();
        }
        for (id, value) in values.iter().enumerate().skip(4) {
            insert(id, value).unwrap();
        }
        assert!(insert(8, "workflow_task_verdict,workflow_completion").is_err());
        let read = || {
            connection
                .prepare("SELECT host_capabilities FROM sessions ORDER BY id")
                .unwrap()
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        assert_eq!(read(), values);
        for statement in DOWN_STATEMENTS {
            connection.execute_batch(statement).unwrap();
        }
        assert_eq!(
            read(),
            [
                "none",
                "workflow_completion",
                "none",
                "workflow_completion",
                "none",
                "none",
                "none",
                "none"
            ]
        );
        assert!(insert(8, "workflow_task_verdict").is_err());
    }
}
