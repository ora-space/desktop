use super::Migration;

// Insert *into the final parent table*. Renaming an already populated replacement
// leaves SQLite's deferred FK counter nonzero at COMMIT even with identical IDs.
// This keeps FK enforcement on throughout, including the migration bookkeeping.
const SAVE: &str = "
    PRAGMA defer_foreign_keys = ON;
    CREATE TEMP TABLE saved_workspaces AS SELECT * FROM workspaces;
    DROP TABLE workspaces;
";

const RESTORE: &str = "
    INSERT INTO workspaces SELECT * FROM saved_workspaces;
    DROP TABLE temp.saved_workspaces;
    CREATE UNIQUE INDEX workspaces_active_project_main_unique ON workspaces(project_id)
        WHERE workspace_kind = 'main' AND is_deleted = 0;
    CREATE INDEX idx_workspaces_project ON workspaces(project_id, created_at, id);
    CREATE TEMP TABLE workspace_fk_guard (violations INTEGER CHECK(violations = 0));
    INSERT INTO workspace_fk_guard SELECT count(*) FROM pragma_foreign_key_check;
    DROP TABLE temp.workspace_fk_guard;
";

const UP: &[&str] = &[
    SAVE,
    "CREATE TABLE workspaces (
        id TEXT PRIMARY KEY,
        project_id TEXT REFERENCES projects(id),
        workspace_kind TEXT NOT NULL,
        location_id TEXT NOT NULL REFERENCES workspace_locations(id),
        lifecycle TEXT NOT NULL DEFAULT 'provisioning',
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        is_deleted INTEGER NOT NULL DEFAULT 0 CHECK (is_deleted IN (0, 1)),
        CHECK ((workspace_kind = 'managed' AND project_id IS NULL)
            OR (workspace_kind IN ('main', 'isolated') AND project_id IS NOT NULL))
    );",
    RESTORE,
    "CREATE TABLE managed_chats (
        workspace_id TEXT PRIMARY KEY NOT NULL REFERENCES workspaces(id),
        intent_id TEXT NOT NULL UNIQUE CHECK(length(intent_id) > 0),
        session_id TEXT UNIQUE REFERENCES sessions(id),
        delivery TEXT NOT NULL DEFAULT 'allocated'
            CHECK(delivery IN ('allocated', 'created', 'unknown', 'accepted', 'acknowledged')),
        CHECK ((delivery = 'allocated') = (session_id IS NULL))
    );
    CREATE TABLE managed_locations (
        location_id TEXT PRIMARY KEY NOT NULL REFERENCES workspace_locations(id),
        workspace_id TEXT NOT NULL REFERENCES managed_chats(workspace_id),
        relative_path TEXT NOT NULL CHECK(length(relative_path) > 0),
        identity TEXT NOT NULL CHECK(length(identity) > 0),
        used INTEGER NOT NULL DEFAULT 0 CHECK(used IN (0,1)),
        retained INTEGER NOT NULL DEFAULT 0 CHECK(retained IN (0,1)),
        retired_at INTEGER
    );
    CREATE UNIQUE INDEX managed_active_path ON managed_locations(relative_path)
        WHERE retired_at IS NULL;
    CREATE UNIQUE INDEX managed_active_identity ON managed_locations(identity)
        WHERE retired_at IS NULL;
    CREATE UNIQUE INDEX managed_active_workspace ON managed_locations(workspace_id)
        WHERE retired_at IS NULL;
    CREATE TABLE managed_stale_bindings (
        session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id)
    );
    -- A provider can reuse the same ID after rebuilding. The explicit binding
    -- write is the receipt; status and title updates never touch these columns.
    CREATE TRIGGER managed_binding_committed AFTER UPDATE OF agent_cli, agent_session_id ON sessions
    BEGIN
        DELETE FROM managed_stale_bindings WHERE session_id = NEW.id;
    END;",
];

const DOWN: &[&str] = &[
    // Fail before any destructive change, including when only retained files remain.
    "CREATE TEMP TABLE managed_downgrade_guard (managed_count INTEGER CHECK(managed_count = 0));
     INSERT INTO managed_downgrade_guard SELECT count(*) FROM workspaces WHERE workspace_kind='managed';
     DROP TABLE temp.managed_downgrade_guard;
     DROP TRIGGER managed_binding_committed;
     DROP TABLE managed_stale_bindings;
     DROP TABLE managed_locations;
     DROP TABLE managed_chats;",
    SAVE,
    "CREATE TABLE workspaces (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id),
        workspace_kind TEXT NOT NULL CHECK(workspace_kind IN ('main', 'isolated')),
        location_id TEXT NOT NULL REFERENCES workspace_locations(id),
        lifecycle TEXT NOT NULL DEFAULT 'provisioning',
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        is_deleted INTEGER NOT NULL DEFAULT 0 CHECK (is_deleted IN (0, 1))
    );",
    RESTORE,
];

/// Projectless chats are a distinct ownership type, never a missing project.
pub fn migration() -> Migration {
    Migration::new("0042", UP, DOWN)
}
