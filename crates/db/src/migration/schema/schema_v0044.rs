use super::Migration;

const UP_STATEMENTS: &[&str] = &[
    // Written before an operation is sent. There is no foreign key to sessions or connections:
    // a deleted session's commands still have to be ended after the next login. `subject`,
    // `outcome` and `processes` are JSON owned by `ora-remote-operations`.
    r#"CREATE TABLE remote_operations (
    id            TEXT PRIMARY KEY,
    connection_id TEXT NOT NULL,
    session_id    TEXT,
    turn_id       TEXT,
    kind          TEXT NOT NULL
        CHECK (kind IN ('edit', 'write', 'foreground_command', 'background_command')),
    subject       TEXT NOT NULL,
    record_id     TEXT NOT NULL,
    registered_epoch  INTEGER,
    registered_number INTEGER,
    phase         TEXT NOT NULL CHECK (phase IN ('dispatched', 'started', 'finished')),
    outcome       TEXT,
    is_unknown    INTEGER NOT NULL DEFAULT 0 CHECK (is_unknown IN (0, 1)),
    processes     TEXT,
    acknowledged  INTEGER NOT NULL DEFAULT 0 CHECK (acknowledged IN (0, 1)),
    stop_by       TEXT CHECK (stop_by IN ('agent', 'user')),
    stop_pending  INTEGER NOT NULL DEFAULT 0 CHECK (stop_pending IN (0, 1)),
    discarded     INTEGER NOT NULL DEFAULT 0 CHECK (discarded IN (0, 1)),
    told          INTEGER NOT NULL DEFAULT 0 CHECK (told IN (0, 1)),
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    finished_at   INTEGER,
    CHECK ((registered_epoch IS NULL) = (registered_number IS NULL)),
    CHECK ((phase = 'finished') = (outcome IS NOT NULL)),
    CHECK ((phase = 'finished') = (finished_at IS NOT NULL)),
    CHECK (is_unknown = 0 OR phase = 'finished'),
    CHECK (stop_pending = 0 OR stop_by IS NOT NULL)
);"#,
    r#"CREATE INDEX remote_operations_by_session
    ON remote_operations (session_id, created_at);"#,
    // Only what a login has to look at; finished operations are the vast majority.
    r#"CREATE INDEX remote_operations_open
    ON remote_operations (connection_id)
    WHERE phase <> 'finished' OR processes IS NOT NULL OR acknowledged = 0 OR stop_pending = 1;"#,
    r#"CREATE INDEX remote_operations_by_registration
    ON remote_operations (connection_id, record_id, registered_epoch, registered_number)
    WHERE registered_epoch IS NOT NULL;"#,
];

const DOWN_STATEMENTS: &[&str] = &[r#"DROP TABLE remote_operations;"#];

/// Adds this computer's record of writes and commands on servers.
pub fn migration() -> Migration {
    Migration::new("0044", UP_STATEMENTS, DOWN_STATEMENTS)
}
