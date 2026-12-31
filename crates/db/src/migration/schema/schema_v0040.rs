use super::Migration;

const UP_STATEMENTS: &[&str] = &[
    r#"PRAGMA defer_foreign_keys = ON;"#,
    r#"DROP INDEX IF EXISTS idx_sessions_root;"#,
    r#"DROP INDEX IF EXISTS idx_sessions_sibling;"#,
    r#"DROP INDEX IF EXISTS idx_sessions_workspace;"#,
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
        CHECK (host_capabilities IN (
            'none', 'workflow_completion', 'workflow_handoff',
            'workflow_completion,workflow_handoff', 'workflow_task_verdict',
            'workflow_completion,workflow_task_verdict', 'workflow_handoff,workflow_task_verdict',
            'workflow_completion,workflow_handoff,workflow_task_verdict',
            'workflow_checklist', 'workflow_completion,workflow_checklist',
            'workflow_handoff,workflow_checklist',
            'workflow_completion,workflow_handoff,workflow_checklist',
            'workflow_task_verdict,workflow_checklist',
            'workflow_completion,workflow_task_verdict,workflow_checklist',
            'workflow_handoff,workflow_task_verdict,workflow_checklist',
            'workflow_completion,workflow_handoff,workflow_task_verdict,workflow_checklist')),
    root_session_id         TEXT,
    parent_session_id       TEXT,
    fork_from_seq           INTEGER,
    cutoff_seq              INTEGER,
    fork_mode               TEXT CHECK (fork_mode IS NULL OR fork_mode IN ('transcript_rebuild', 'native_fork')),
    fork_kind               TEXT CHECK (fork_kind IS NULL OR fork_kind IN ('edit', 'after_turn'))
);"#,
    r#"INSERT INTO sessions_new (id, workspace_id, title, agent_cli, agent_session_id,
        history_degraded_reason, status, created_at, updated_at, is_deleted, mcp_selection,
        host_capabilities, root_session_id, parent_session_id, fork_from_seq, cutoff_seq,
        fork_mode, fork_kind)
SELECT id, workspace_id, title, agent_cli, agent_session_id, history_degraded_reason, status,
       created_at, updated_at, is_deleted, mcp_selection, host_capabilities,
       root_session_id, parent_session_id, fork_from_seq, cutoff_seq, fork_mode, fork_kind
FROM sessions;"#,
    r#"DROP TABLE sessions;"#,
    r#"ALTER TABLE sessions_new RENAME TO sessions;"#,
    r#"CREATE INDEX idx_sessions_workspace ON sessions(workspace_id, created_at, id);"#,
    r#"CREATE INDEX idx_sessions_root ON sessions(workspace_id, root_session_id, updated_at, id);"#,
    r#"CREATE INDEX idx_sessions_sibling ON sessions(root_session_id, parent_session_id, fork_from_seq, fork_kind, created_at, id);"#,
];

const DOWN_STATEMENTS: &[&str] = &[
    r#"PRAGMA defer_foreign_keys = ON;"#,
    r#"DROP INDEX IF EXISTS idx_sessions_root;"#,
    r#"DROP INDEX IF EXISTS idx_sessions_sibling;"#,
    r#"DROP INDEX IF EXISTS idx_sessions_workspace;"#,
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
                                     'workflow_completion,workflow_handoff', 'workflow_task_verdict',
                                     'workflow_completion,workflow_task_verdict', 'workflow_handoff,workflow_task_verdict',
                                     'workflow_completion,workflow_handoff,workflow_task_verdict')),
    root_session_id         TEXT,
    parent_session_id       TEXT,
    fork_from_seq           INTEGER,
    cutoff_seq              INTEGER,
    fork_mode               TEXT CHECK (fork_mode IS NULL OR fork_mode IN ('transcript_rebuild', 'native_fork')),
    fork_kind               TEXT CHECK (fork_kind IS NULL OR fork_kind IN ('edit', 'after_turn'))
);"#,
    r#"INSERT INTO sessions_old (id, workspace_id, title, agent_cli, agent_session_id,
        history_degraded_reason, status, created_at, updated_at, is_deleted, mcp_selection,
        host_capabilities, root_session_id, parent_session_id, fork_from_seq, cutoff_seq,
        fork_mode, fork_kind)
SELECT id, workspace_id, title, agent_cli, agent_session_id, history_degraded_reason, status,
       created_at, updated_at, is_deleted, mcp_selection,
       CASE
           WHEN instr(host_capabilities, 'workflow_checklist') > 0 THEN 'none'
           WHEN instr(host_capabilities, 'workflow_task_verdict') > 0 THEN 'none'
           WHEN host_capabilities IN ('workflow_completion', 'workflow_completion,workflow_handoff')
               THEN 'workflow_completion'
           ELSE 'none'
       END,
       root_session_id, parent_session_id, fork_from_seq, cutoff_seq, fork_mode, fork_kind
FROM sessions;"#,
    r#"DROP TABLE sessions;"#,
    r#"ALTER TABLE sessions_old RENAME TO sessions;"#,
    r#"CREATE INDEX idx_sessions_workspace ON sessions(workspace_id, created_at, id);"#,
    r#"CREATE INDEX idx_sessions_root ON sessions(workspace_id, root_session_id, updated_at, id);"#,
    r#"CREATE INDEX idx_sessions_sibling ON sessions(root_session_id, parent_session_id, fork_from_seq, fork_kind, created_at, id);"#,
];

/// Extends the persisted host capability set with the runtime checklist member.
pub fn migration() -> Migration {
    Migration::new("0040", UP_STATEMENTS, DOWN_STATEMENTS)
}

#[cfg(test)]
mod tests {
    use super::{DOWN_STATEMENTS, UP_STATEMENTS};
    use ora_domain::SessionHostCapabilities;
    use pretty_assertions::assert_eq;
    use rusqlite::Connection;

    #[test]
    fn all_sixteen_capability_sets_round_trip_and_checklist_downgrade_fails_closed() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                r#"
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
                    'none', 'workflow_completion', 'workflow_handoff',
                    'workflow_completion,workflow_handoff', 'workflow_task_verdict',
                    'workflow_completion,workflow_task_verdict', 'workflow_handoff,workflow_task_verdict',
                    'workflow_completion,workflow_handoff,workflow_task_verdict')),
                root_session_id TEXT, parent_session_id TEXT, fork_from_seq INTEGER,
                cutoff_seq INTEGER, fork_mode TEXT, fork_kind TEXT
            );
            CREATE INDEX idx_sessions_workspace ON sessions(workspace_id, created_at, id);
            CREATE INDEX idx_sessions_root ON sessions(workspace_id, root_session_id, updated_at, id);
            CREATE INDEX idx_sessions_sibling ON sessions(root_session_id, parent_session_id, fork_from_seq, fork_kind, created_at, id);
        "#,
            )
            .unwrap();
        let values = [
            "none",
            "workflow_completion",
            "workflow_handoff",
            "workflow_completion,workflow_handoff",
            "workflow_task_verdict",
            "workflow_completion,workflow_task_verdict",
            "workflow_handoff,workflow_task_verdict",
            "workflow_completion,workflow_handoff,workflow_task_verdict",
            "workflow_checklist",
            "workflow_completion,workflow_checklist",
            "workflow_handoff,workflow_checklist",
            "workflow_completion,workflow_handoff,workflow_checklist",
            "workflow_task_verdict,workflow_checklist",
            "workflow_completion,workflow_task_verdict,workflow_checklist",
            "workflow_handoff,workflow_task_verdict,workflow_checklist",
            "workflow_completion,workflow_handoff,workflow_task_verdict,workflow_checklist",
        ];
        let insert = |id: usize, value: &str| {
            connection.execute(
                "INSERT INTO sessions (id,workspace_id,agent_cli,agent_session_id,created_at,updated_at,host_capabilities,root_session_id,fork_mode,fork_kind)
                 VALUES (?1,'workspace','agent','session',1,1,?2,'root','transcript_rebuild','edit')",
                (id.to_string(), value),
            )
        };
        for (id, value) in values[..8].iter().enumerate() {
            insert(id, value).unwrap();
        }
        for statement in UP_STATEMENTS {
            connection.execute_batch(statement).unwrap();
        }
        for (id, value) in values.iter().enumerate().skip(8) {
            insert(id, value).unwrap();
            assert_eq!(
                SessionHostCapabilities::from_database_value(value)
                    .unwrap()
                    .database_value(),
                *value
            );
        }
        assert!(insert(16, "workflow_checklist,workflow_completion").is_err());
        let read = || {
            connection
                .prepare("SELECT host_capabilities FROM sessions ORDER BY CAST(id AS INTEGER)")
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
                "none",
                "none",
                "none",
                "none",
                "none",
                "none",
                "none",
                "none",
                "none",
            ]
        );
        assert!(insert(16, "workflow_checklist").is_err());
    }
}
