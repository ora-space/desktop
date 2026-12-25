use super::Migration;

const UP_STATEMENTS: &[&str] = &[
    // `host_confirmed` is kept apart from the key so that a key that went missing is noticed
    // instead of looking like a server nobody confirmed yet. Secrets are never stored here;
    // `credential_state` only says whether the secure store's entry may be used.
    r#"CREATE TABLE remote_connections (
    id               TEXT PRIMARY KEY,
    name             TEXT NOT NULL,
    host             TEXT NOT NULL,
    port             INTEGER CHECK (port BETWEEN 1 AND 65535),
    user_name        TEXT NOT NULL,
    login_method     TEXT NOT NULL CHECK (login_method IN ('password', 'automatic_key', 'key_file')),
    key_path         TEXT,
    ssh_program      TEXT,
    host_confirmed   INTEGER NOT NULL DEFAULT 0 CHECK (host_confirmed IN (0, 1)),
    host_key         TEXT,
    credential_state TEXT NOT NULL DEFAULT 'none'
        CHECK (credential_state IN ('none', 'saved', 'disabled')),
    known_epoch      INTEGER NOT NULL DEFAULT 0 CHECK (known_epoch >= 0),
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL,
    is_deleted       INTEGER NOT NULL DEFAULT 0 CHECK (is_deleted IN (0, 1)),
    CHECK ((login_method = 'key_file') = (key_path IS NOT NULL))
);"#,
    // One row: the name under which servers keep this installation's records apart from those of
    // other computers.
    r#"CREATE TABLE remote_computer (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    computer_id TEXT NOT NULL
);"#,
];

const DOWN_STATEMENTS: &[&str] = &[
    r#"DROP TABLE remote_computer;"#,
    r#"DROP TABLE remote_connections;"#,
];

/// Adds the saved logins to servers.
pub fn migration() -> Migration {
    Migration::new("0039", UP_STATEMENTS, DOWN_STATEMENTS)
}
