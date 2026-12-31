//! Durable first-send ownership. Only the host resolves a relative directory or
//! verifies its physical identity. Repository methods never open or delete files.
use super::SqliteWorkspaceRepository;
use crate::{DatabaseError, SystemTimestampSource, TimestampSource};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

/// One managed conversation directory, including retained directories after deletion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedChat {
    pub workspace_id: String,
    pub intent_id: String,
    pub relative_path: String,
    pub identity: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub session_id: Option<String>,
    pub delivery: String,
}

const SELECT: &str = "
    SELECT w.id, c.intent_id, l.relative_path, l.identity, w.created_at, w.updated_at,
           c.session_id, CASE WHEN s.is_deleted THEN 'deleted' ELSE c.delivery END
    FROM workspaces w
    JOIN managed_chats c ON c.workspace_id = w.id
    JOIN managed_locations l ON l.location_id = w.location_id AND l.workspace_id = w.id
    LEFT JOIN sessions s ON s.id = c.session_id
    WHERE w.workspace_kind = 'managed' AND w.project_id IS NULL AND w.is_deleted = 0
      AND w.lifecycle = 'active' AND l.retired_at IS NULL";

fn map_chat(row: &Row<'_>) -> rusqlite::Result<ManagedChat> {
    Ok(ManagedChat {
        workspace_id: row.get(0)?,
        intent_id: row.get(1)?,
        relative_path: row.get(2)?,
        identity: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
        session_id: row.get(6)?,
        delivery: row.get(7)?,
    })
}

fn lookup(db: &Connection, intent: &str) -> rusqlite::Result<Option<ManagedChat>> {
    db.query_row(&format!("{SELECT} AND c.intent_id=?1"), [intent], map_chat)
        .optional()
}

fn require_one(count: usize) -> Result<(), DatabaseError> {
    if count != 1 {
        return Err(rusqlite::Error::QueryReturnedNoRows.into());
    }
    Ok(())
}

fn new_location(db: &Connection, now: i64) -> rusqlite::Result<String> {
    // The managed locator has its own typed metadata, keyed by this location ID.
    db.query_row(
        "INSERT INTO workspace_locations(id,location_kind,locator_json,created_at,updated_at)
                  VALUES(lower(hex(randomblob(16))),'managed','{}',?1,?1) RETURNING id",
        [now],
        |row| row.get(0),
    )
}

fn attach_location(
    db: &Connection,
    workspace: &str,
    location: &str,
    path: &str,
    identity: &str,
    retained: bool,
) -> Result<(), DatabaseError> {
    // A retired path can only be retained in place during an explicit identity
    // change; a new allocation must never reclaim an archived directory.
    require_one(db.execute(
        "INSERT INTO managed_locations(location_id,workspace_id,relative_path,identity,retained)
         SELECT ?1,?2,?3,?4,?5
         WHERE (?5 OR NOT EXISTS(SELECT 1 FROM managed_locations WHERE relative_path=?3))
            AND NOT EXISTS(SELECT 1 FROM managed_locations WHERE identity=?4)",
        params![location, workspace, path, identity, retained],
    )?)
}

impl SqliteWorkspaceRepository {
    /// Reads the active location without falling back to a project or another workspace.
    pub fn find_managed(&self, workspace_id: &str) -> Result<Option<ManagedChat>, DatabaseError> {
        self.pool.with_connection(|db| {
            Ok(db
                .query_row(&format!("{SELECT} AND w.id=?1"), [workspace_id], map_chat)
                .optional()?)
        })
    }

    /// Identifies the original allocation after a lost response or process restart.
    pub fn managed_for_intent(
        &self,
        intent_id: &str,
    ) -> Result<Option<ManagedChat>, DatabaseError> {
        self.pool.with_connection(|db| Ok(lookup(db, intent_id)?))
    }

    /// Lists directories once, irrespective of the number of surviving versions.
    pub fn list_managed(&self) -> Result<Vec<ManagedChat>, DatabaseError> {
        self.pool.with_connection(|db| {
            let mut stmt = db.prepare(&format!("{SELECT} ORDER BY w.updated_at DESC, w.id"))?;
            Ok(stmt
                .query_map([], map_chat)?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// A concurrent replay returns the winner's directory, never a second allocation.
    pub fn create_managed(
        &self,
        intent_id: &str,
        workspace_id: &str,
        relative_path: &str,
        identity: &str,
    ) -> Result<ManagedChat, DatabaseError> {
        self.pool.with_connection_mut(|db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if let Some(existing) = lookup(&tx, intent_id)? {
                return Ok(existing);
            }
            let now = SystemTimestampSource.current_timestamp_millis();
            let location = new_location(&tx, now)?;
            tx.execute(
                "INSERT INTO workspaces(id,workspace_kind,location_id,lifecycle,created_at,updated_at)
                 VALUES(?1,'managed',?2,'active',?3,?3)",
                params![workspace_id, location, now],
            )?;
            tx.execute(
                "INSERT INTO managed_chats(workspace_id,intent_id) VALUES(?1,?2)",
                params![workspace_id, intent_id],
            )?;
            attach_location(&tx, workspace_id, &location, relative_path, identity, false)?;
            let chat = lookup(&tx, intent_id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
            tx.commit()?;
            Ok(chat)
        })
    }

    /// Must commit before passing the directory to an external agent.
    pub fn mark_managed_used(
        &self,
        workspace_id: &str,
        identity: &str,
    ) -> Result<(), DatabaseError> {
        self.pool.with_connection_mut(|db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            require_one(tx.execute(
                "UPDATE managed_locations SET used=1
                WHERE workspace_id=?1 AND identity=?2 AND retired_at IS NULL
                AND location_id=(SELECT location_id FROM workspaces WHERE id=?1
                    AND workspace_kind='managed' AND lifecycle='active' AND is_deleted=0)",
                params![workspace_id, identity],
            )?)?;
            tx.execute(
                "UPDATE workspaces SET updated_at=?2 WHERE id=?1",
                params![
                    workspace_id,
                    SystemTimestampSource.current_timestamp_millis()
                ],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Claim dispatch exactly once. A crash from here onward means unknown delivery.
    pub fn mark_managed_sending(
        &self,
        intent_id: &str,
        session_id: &str,
    ) -> Result<bool, DatabaseError> {
        self.pool.with_connection(|db| {
            Ok(db.execute(
                "UPDATE managed_chats SET delivery='unknown'
                 WHERE intent_id=?1 AND session_id=?2 AND delivery='created'
                 AND EXISTS(SELECT 1 FROM sessions WHERE id=?2 AND is_deleted=0)",
                params![intent_id, session_id],
            )? == 1)
        })
    }

    /// The user reviewed an ambiguous delivery and wants to continue with a new turn.
    /// This neither certifies receipt nor makes the original intent dispatchable again.
    pub fn acknowledge_managed(
        &self,
        intent: &str,
        session_id: &str,
    ) -> Result<bool, DatabaseError> {
        self.resolve_unknown_delivery(intent, session_id, "acknowledged")
    }

    /// Only the dispatch owner with proof that nothing reached the wire may
    /// restore an explicit retry on the original session and directory.
    pub fn release_managed_delivery(
        &self,
        intent: &str,
        session_id: &str,
    ) -> Result<bool, DatabaseError> {
        self.resolve_unknown_delivery(intent, session_id, "created")
    }

    fn resolve_unknown_delivery(
        &self,
        intent: &str,
        session_id: &str,
        delivery: &str,
    ) -> Result<bool, DatabaseError> {
        self.pool.with_connection(|db| {
            Ok(db.execute(
                "UPDATE managed_chats SET delivery=?3
                 WHERE intent_id=?1 AND session_id=?2 AND delivery='unknown'
                 AND EXISTS(SELECT 1 FROM sessions s WHERE s.id=?2 AND s.is_deleted=0
                            AND s.workspace_id=managed_chats.workspace_id)",
                params![intent, session_id, delivery],
            )? == 1)
        })
    }

    /// Only a positive receipt can turn an uncertain first delivery into acceptance.
    pub fn mark_managed_accepted(
        &self,
        intent_id: &str,
        session_id: &str,
    ) -> Result<(), DatabaseError> {
        self.pool.with_connection(|db| {
            require_one(db.execute(
                "UPDATE managed_chats SET delivery='accepted'
                 WHERE intent_id=?1 AND session_id=?2 AND delivery IN ('unknown','accepted')
                 AND EXISTS(SELECT 1 FROM sessions WHERE id=?2 AND is_deleted=0)",
                params![intent_id, session_id],
            )?)
        })
    }

    /// Includes hidden branches and unaccepted edit versions, never just sidebar rows.
    pub fn managed_session_ids(&self, workspace_id: &str) -> Result<Vec<String>, DatabaseError> {
        self.pool.with_connection(|db| {
            let mut stmt = db.prepare(
                "SELECT s.id FROM sessions s JOIN managed_chats c ON c.workspace_id=s.workspace_id
                WHERE s.workspace_id=?1 AND s.is_deleted=0 ORDER BY s.id",
            )?;
            Ok(stmt
                .query_map([workspace_id], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// A restored session must not load its old provider ID in the new directory.
    pub fn managed_binding_stale(&self, session_id: &str) -> Result<bool, DatabaseError> {
        self.pool.with_connection(|db| {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM managed_stale_bindings WHERE session_id=?1)",
                [session_id],
                |row| row.get(0),
            )?)
        })
    }

    /// Called under the host's exclusive permit, after rechecking physical identity.
    /// The workspace, session IDs and transcript metadata are never reassigned.
    pub fn replace_managed_location(
        &self,
        workspace_id: &str,
        previous_identity: &str,
        relative_path: &str,
        identity: &str,
    ) -> Result<(), DatabaseError> {
        self.pool.with_connection_mut(|db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let now = SystemTimestampSource.current_timestamp_millis();
            let retained: bool = tx.query_row(
                "SELECT relative_path=?2 FROM managed_locations
                 WHERE workspace_id=?1 AND retired_at IS NULL",
                params![workspace_id, relative_path],
                |row| row.get(0),
            )?;
            require_one(tx.execute(
                "UPDATE managed_locations SET retired_at=?3,retained=1 WHERE workspace_id=?1
                 AND identity=?2 AND retired_at IS NULL AND identity<>?4
                 AND location_id=(SELECT location_id FROM workspaces WHERE id=?1
                    AND workspace_kind='managed' AND lifecycle='active' AND is_deleted=0)",
                params![workspace_id, previous_identity, now, identity],
            )?)?;
            let location = new_location(&tx, now)?;
            attach_location(
                &tx,
                workspace_id,
                &location,
                relative_path,
                identity,
                retained,
            )?;
            tx.execute(
                "UPDATE workspaces SET location_id=?2,updated_at=?3 WHERE id=?1",
                params![workspace_id, location, now],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO managed_stale_bindings(session_id)
                 SELECT id FROM sessions WHERE workspace_id=?1 AND is_deleted=0",
                [workspace_id],
            )?;
            tx.commit()?;
            Ok(())
        })
    }
}
