use super::Migration;

const UP_STATEMENTS: &[&str] = &[r#"
CREATE TABLE pack_installation_member_new (
    pack_id            TEXT NOT NULL REFERENCES pack_installation(pack_id) ON DELETE CASCADE,
    member_id          TEXT NOT NULL,
    version_at_install TEXT NOT NULL,
    ownership          TEXT NOT NULL CHECK (ownership IN ('managed_by_pack', 'pre_existing', 'adopted')),
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    PRIMARY KEY (pack_id, member_id)
);
INSERT INTO pack_installation_member_new
SELECT pack_id, member_id, version_at_install, ownership, created_at, updated_at
FROM pack_installation_member;
DROP TABLE pack_installation_member;
ALTER TABLE pack_installation_member_new RENAME TO pack_installation_member;
"#];

const DOWN_STATEMENTS: &[&str] = &[r#"
CREATE TABLE pack_installation_member_old (
    pack_id            TEXT NOT NULL REFERENCES pack_installation(pack_id) ON DELETE CASCADE,
    member_id          TEXT NOT NULL,
    version_at_install TEXT NOT NULL,
    ownership          TEXT NOT NULL CHECK (ownership IN ('managed_by_pack', 'pre_existing')),
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    PRIMARY KEY (pack_id, member_id)
);
INSERT INTO pack_installation_member_old
SELECT pack_id, member_id, version_at_install,
       CASE ownership WHEN 'adopted' THEN 'pre_existing' ELSE ownership END,
       created_at, updated_at
FROM pack_installation_member;
DROP TABLE pack_installation_member;
ALTER TABLE pack_installation_member_old RENAME TO pack_installation_member;
"#];

/// Allows a surviving pack to inherit reclamation rights without rewriting install history.
/// Downgrade conservatively preserves these members because old clients cannot read adopted.
pub fn migration() -> Migration {
    Migration::new("0036", UP_STATEMENTS, DOWN_STATEMENTS)
}

#[cfg(test)]
mod tests {
    use super::{DOWN_STATEMENTS, UP_STATEMENTS};
    use pretty_assertions::assert_eq;
    use rusqlite::Connection;

    /// Existing ownership and timestamps survive the round trip; adopted downgrades safely.
    #[test]
    fn ownership_migration_preserves_rows_and_downgrades_adopted() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                r#"
            PRAGMA foreign_keys = ON;
            CREATE TABLE pack_installation (pack_id TEXT PRIMARY KEY);
            CREATE TABLE pack_installation_member (
                pack_id TEXT NOT NULL REFERENCES pack_installation(pack_id) ON DELETE CASCADE,
                member_id TEXT NOT NULL,
                version_at_install TEXT NOT NULL,
                ownership TEXT NOT NULL CHECK (ownership IN ('managed_by_pack', 'pre_existing')),
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (pack_id, member_id)
            );
            INSERT INTO pack_installation VALUES ('pack');
            INSERT INTO pack_installation_member VALUES
                ('pack', 'managed', '1', 'managed_by_pack', 11, 21),
                ('pack', 'existing', '2', 'pre_existing', 12, 22);
        "#,
            )
            .unwrap();

        for statement in UP_STATEMENTS {
            connection.execute_batch(statement).unwrap();
        }
        connection
            .execute_batch(
                "
            INSERT INTO pack_installation_member VALUES ('pack', 'adopted', '3', 'adopted', 13, 23);
        ",
            )
            .unwrap();
        for statement in DOWN_STATEMENTS {
            connection.execute_batch(statement).unwrap();
        }

        let rows = connection
            .prepare(
                "SELECT member_id, version_at_install, ownership, created_at, updated_at
             FROM pack_installation_member ORDER BY member_id",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                ("adopted".into(), "3".into(), "pre_existing".into(), 13, 23),
                ("existing".into(), "2".into(), "pre_existing".into(), 12, 22),
                (
                    "managed".into(),
                    "1".into(),
                    "managed_by_pack".into(),
                    11,
                    21
                ),
            ]
        );
        assert!(
            connection
                .execute_batch("UPDATE pack_installation_member SET ownership = 'adopted'")
                .is_err()
        );
        connection
            .execute_batch("DELETE FROM pack_installation")
            .unwrap();
        let remaining: i64 = connection
            .query_row("SELECT COUNT(*) FROM pack_installation_member", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(remaining, 0);
    }
}
