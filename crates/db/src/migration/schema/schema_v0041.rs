use super::Migration;

const UP_STATEMENTS: &[&str] = &[
    // Calls of an agent that were not carried out because the server could not be used. The agent
    // gets to know when it can try again, also after Ora was restarted. `key` identifies the tool
    // with its arguments, so asking for the same thing again does not count twice.
    r#"CREATE TABLE remote_missed_calls (
    session_id    TEXT NOT NULL,
    key           TEXT NOT NULL,
    connection_id TEXT NOT NULL,
    tool          TEXT NOT NULL,
    subject       TEXT NOT NULL,
    missed_at     INTEGER NOT NULL,
    PRIMARY KEY (session_id, key)
) WITHOUT ROWID;"#,
];

const DOWN_STATEMENTS: &[&str] = &[r#"DROP TABLE remote_missed_calls;"#];

/// Adds the calls on servers that an agent has to hear about once the server can be used again.
pub fn migration() -> Migration {
    Migration::new("0041", UP_STATEMENTS, DOWN_STATEMENTS)
}
