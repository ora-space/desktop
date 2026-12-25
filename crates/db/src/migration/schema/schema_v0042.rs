use super::Migration;

const UP_STATEMENTS: &[&str] = &[
    // Set while a server is being added: its login is already tested, but nobody has decided to
    // keep it. Whatever is still marked when Ora starts was left behind.
    r#"ALTER TABLE remote_connections
    ADD COLUMN is_draft INTEGER NOT NULL DEFAULT 0 CHECK (is_draft IN (0, 1));"#,
];

const DOWN_STATEMENTS: &[&str] = &[
    r#"DELETE FROM remote_connections WHERE is_draft = 1;"#,
    r#"ALTER TABLE remote_connections DROP COLUMN is_draft;"#,
];

/// Tells servers that are only being added from saved ones.
pub fn migration() -> Migration {
    Migration::new("0042", UP_STATEMENTS, DOWN_STATEMENTS)
}
