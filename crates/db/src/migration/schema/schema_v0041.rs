use super::Migration;

const UP: &[&str] = &[
    "ALTER TABLE sessions ADD COLUMN fork_turn INTEGER;",
    "ALTER TABLE sessions ADD COLUMN title_turn INTEGER;",
    "CREATE TABLE session_history_cleanup(session_id TEXT PRIMARY KEY);",
    "ALTER TABLE sessions ADD COLUMN entry_id TEXT;",
    "ALTER TABLE sessions ADD COLUMN edited_from_id TEXT;",
    "ALTER TABLE sessions ADD COLUMN branch_number INTEGER;",
    "ALTER TABLE sessions ADD COLUMN edit_accepted INTEGER;",
    "ALTER TABLE sessions ADD COLUMN manual_title TEXT;",
    "UPDATE sessions SET manual_title = title;",
    // Include tombstones. A deleted branch still reserves its number and makes
    // ancestry ambiguous for edits recorded without an initiating session.
    "WITH numbered AS MATERIALIZED (
        SELECT id, row_number() OVER (PARTITION BY root_session_id ORDER BY created_at,id) n
        FROM sessions WHERE fork_kind='after_turn'
    ) UPDATE sessions SET branch_number=(SELECT n FROM numbered WHERE numbered.id=sessions.id)
      WHERE fork_kind='after_turn';",
    "CREATE UNIQUE INDEX idx_branch_number ON sessions(root_session_id,branch_number)
        WHERE branch_number IS NOT NULL;",
    "CREATE INDEX idx_session_entry ON sessions(entry_id,is_deleted);",
    "WITH RECURSIVE known(id,root) AS (
        SELECT id,id FROM sessions s WHERE fork_kind IS NULL AND is_deleted=0
          AND NOT EXISTS(SELECT 1 FROM sessions b WHERE b.root_session_id=s.id AND b.fork_kind='after_turn')
        UNION
        SELECT e.id,k.root FROM sessions e JOIN known k ON k.id=e.parent_session_id
          WHERE e.fork_kind='edit' AND e.root_session_id=k.root AND e.is_deleted=0
    ) UPDATE sessions SET entry_id=(SELECT root FROM known WHERE known.id=sessions.id),
          edited_from_id=parent_session_id
      WHERE fork_kind='edit' AND id IN (SELECT id FROM known);",
    "UPDATE sessions SET entry_id=id WHERE fork_kind='edit' AND entry_id IS NULL;",
];

const DOWN: &[&str] = &[
    "ALTER TABLE sessions DROP COLUMN fork_turn;",
    "ALTER TABLE sessions DROP COLUMN title_turn;",
    "DROP TABLE session_history_cleanup;",
    "DROP INDEX idx_session_entry;",
    "DROP INDEX idx_branch_number;",
    "ALTER TABLE sessions DROP COLUMN manual_title;",
    "ALTER TABLE sessions DROP COLUMN edit_accepted;",
    "ALTER TABLE sessions DROP COLUMN branch_number;",
    "ALTER TABLE sessions DROP COLUMN edited_from_id;",
    "ALTER TABLE sessions DROP COLUMN entry_id;",
];

/// Separates the navigation entry from the immutable transcript origin.
pub fn migration() -> Migration {
    Migration::new("0041", UP, DOWN)
}

#[cfg(test)]
mod tests {
    #[test]
    fn session_entries_keep_ambiguous_edits_and_deleted_numbers() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE sessions(id TEXT PRIMARY KEY,root_session_id TEXT,parent_session_id TEXT,fork_kind TEXT,title TEXT,is_deleted INTEGER,created_at INTEGER);
        INSERT INTO sessions VALUES
          ('a',NULL,NULL,NULL,'name',0,1),
          ('b','a','a','edit',NULL,0,2),
          ('c','a','b','edit',NULL,0,3),
          ('d',NULL,NULL,NULL,NULL,0,4),
          ('e','d','d','edit',NULL,0,5),
          ('x','d','d','after_turn',NULL,1,6),
          ('y','d','d','after_turn',NULL,0,6),
          ('z','missing','missing','edit',NULL,0,7);").unwrap();
        for _ in 0..2 {
            for sql in super::UP {
                db.execute_batch(sql).unwrap();
            }
            let ids = db
                .prepare("SELECT entry_id FROM sessions WHERE fork_kind='edit' ORDER BY id")
                .unwrap()
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(ids, ["a", "a", "e", "z"]);
            assert_eq!(
                db.query_row("SELECT branch_number FROM sessions WHERE id='y'", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                2
            );
            assert_eq!(
                db.query_row("SELECT manual_title FROM sessions WHERE id='a'", [], |r| {
                    r.get::<_, String>(0)
                })
                .unwrap(),
                "name"
            );
            for sql in super::DOWN {
                db.execute_batch(sql).unwrap();
            }
        }
    }
}
