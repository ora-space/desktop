use ora_application::{RepositoryError, SessionOwner, SessionRepository};
use ora_domain::{
    AgentRef, AuditFields, DomainModelError, HistoryState, Session, SessionForkKind,
    SessionForkMode, SessionHostCapabilities, SessionId, SessionLineage, SessionMcpSelection,
    SessionSourceRange, SessionStatus, SessionTitle, WorkspaceId,
};
use rusqlite::{Connection, Row, params};

use crate::repository::{RepositoryPool, connection::bool_to_sqlite};

/// Asks both owning features whether they bind a session; migration 0032 indexes both lookups.
pub(crate) const SESSION_OWNER_SQL: &str = "SELECT
     EXISTS(SELECT 1 FROM workflow_node_runs WHERE session_id = ?1),
     EXISTS(SELECT 1 FROM scheduled_runs WHERE session_id = ?1)";

/// A missing project never confers managed access. Both admission and subsequent
/// binding changes require a live owner, including the current managed location.
const ACTIVE_WORKSPACES: &str = "SELECT w.id FROM workspaces w
    WHERE w.is_deleted=0 AND w.lifecycle='active' AND (
        (w.workspace_kind IN ('main','isolated') AND EXISTS (
            SELECT 1 FROM projects p WHERE p.id=w.project_id AND p.is_deleted=0))
        OR (w.workspace_kind='managed' AND w.project_id IS NULL AND EXISTS (
            SELECT 1 FROM managed_chats c JOIN managed_locations l ON l.workspace_id=c.workspace_id
            WHERE c.workspace_id=w.id AND l.location_id=w.location_id AND l.retired_at IS NULL))
    )";

/// Canonical column order shared by every session lookup and RETURNING clause.
const SESSION_COLUMNS: &str = "id, workspace_id, agent_cli, agent_session_id, title, status, history_degraded_reason, mcp_selection, host_capabilities, created_at, updated_at, is_deleted, root_session_id, parent_session_id, fork_from_seq, cutoff_seq, fork_mode, fork_kind, entry_id, edited_from_id, branch_number, edit_accepted, manual_title, fork_turn, title_turn";

/// Persists session snapshots through SQLite while hiding storage details from handlers.
#[derive(Clone, Debug)]
pub struct SqliteSessionRepository {
    pool: RepositoryPool,
}

impl SqliteSessionRepository {
    /// Checks a v1 header against the archived session and its original task.
    /// A project-root task moved to its project's main workspace during import.
    pub fn owns_legacy_history(
        &self,
        session: &Session,
        task_id: &str,
    ) -> Result<bool, RepositoryError> {
        self.pool.with_connection(|db|{
            let imported:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='legacy_task_sessions')",[],|r|r.get(0))?;
            if !imported{return Ok(false);}
            Ok(db.query_row("SELECT EXISTS(
                 SELECT 1 FROM legacy_task_sessions s JOIN legacy_task_tasks t ON s.task_id=t.id
                 WHERE s.id=?1 AND t.id=?2 AND (CASE WHEN t.worktree_id IS NULL THEN t.project_id ELSE t.id END)=?3)",
                 params![session.id.as_ref(),task_id,session.workspace_id.as_ref()],|r|r.get(0))?)
        }).map_err(session_repository_error_from_database)
    }

    /// Compare the full confirmation snapshot in the same transaction as deletion.
    pub fn delete_versions(
        &self,
        entry: &str,
        expected: &[(String, bool)],
        now: i64,
    ) -> Result<bool, RepositoryError> {
        self.pool
            .with_connection_mut(|db| {
                let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let mut expected = expected.to_vec();
                expected.sort();
                let actual = tx
                    .prepare(
                        "SELECT id, coalesce(edit_accepted, 0) FROM sessions
                 WHERE coalesce(entry_id, id) = ?1 AND is_deleted = 0 ORDER BY id",
                    )?
                    .query_map([entry], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<Vec<(String, bool)>>>()?;
                if actual.is_empty() || actual != expected {
                    return Ok(false);
                }
                for (id, _) in actual {
                    tx.execute(
                        "INSERT INTO session_history_cleanup(session_id) VALUES (?1)",
                        [&id],
                    )?;
                    tx.execute(
                        "UPDATE sessions SET is_deleted = 1, updated_at = ?2 WHERE id = ?1",
                        params![id, now],
                    )?;
                }
                tx.commit()?;
                Ok(true)
            })
            .map_err(session_repository_error_from_database)
    }

    /// Retry only committed deletions, never arbitrary unreferenced files.
    pub fn pending_history_cleanup(&self) -> Result<Vec<String>, RepositoryError> {
        self.pool
            .with_connection(|db| {
                let mut stmt = db.prepare(
                    "SELECT session_id FROM session_history_cleanup
                 JOIN sessions ON id = session_id WHERE is_deleted = 1",
                )?;
                Ok(stmt
                    .query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<String>>>()?)
            })
            .map_err(session_repository_error_from_database)
    }

    /// Acknowledge a successfully removed file.
    pub fn finish_history_cleanup(&self, id: &str) -> Result<(), RepositoryError> {
        self.pool
            .with_connection(|db| {
                db.execute(
                    "DELETE FROM session_history_cleanup WHERE session_id=?1",
                    [id],
                )?;
                Ok(())
            })
            .map_err(session_repository_error_from_database)
    }

    /// Agent updates never replace a name supplied by the user.
    pub fn update_automatic_title(
        &self,
        session_id: &SessionId,
        title: &SessionTitle,
        now: i64,
    ) -> Result<Session, RepositoryError> {
        self.pool
            .with_connection(|connection| {
                let sql = format!(
                    "UPDATE sessions SET title = CASE WHEN manual_title IS NULL THEN ?2 ELSE title END, updated_at = ?3
                     WHERE id = ?1 AND is_deleted = 0
                     RETURNING {SESSION_COLUMNS}"
                );
                let mut statement = connection.prepare(&sql)?;
                let mut rows =
                    statement.query(params![session_id.as_ref(), title.as_str(), now])?;
                match rows.next()? {
                    Some(row) => map_session_row(connection, row),
                    None => Err(crate::DatabaseError::Sqlite(
                        rusqlite::Error::QueryReturnedNoRows,
                    )),
                }
            })
            .map_err(session_repository_error_from_database)
    }

    /// Persist acceptance independently of delivery of the UI event.
    pub fn accept_version(
        &self,
        id: &SessionId,
        title: Option<&SessionTitle>,
    ) -> Result<Session, RepositoryError> {
        self.pool
            .with_connection(|db| {
                let sql = format!(
                    "UPDATE sessions SET edit_accepted=1,
                title=coalesce(manual_title,title,?2)
                WHERE id=?1 AND is_deleted=0 RETURNING {SESSION_COLUMNS}"
                );
                let mut stmt = db.prepare(&sql)?;
                let mut rows = stmt.query(params![id.as_ref(), title.map(SessionTitle::as_str)])?;
                let row = rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
                map_session_row(db, row)
            })
            .map_err(session_repository_error_from_database)
    }

    /// Builds a session repository from the shared repository pool.
    pub fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }
}

impl SessionRepository for SqliteSessionRepository {
    /// Inserts a new session row and its independent source ranges atomically.
    fn create_session(&self, mut session: Session) -> Result<Session, RepositoryError> {
        let (root_session_id, parent_session_id, fork_from_seq, cutoff_seq, fork_mode, fork_kind) =
            match session.lineage.as_ref() {
                Some(lineage) => (
                    Some(lineage.root_session_id.clone()),
                    Some(lineage.parent_session_id.clone()),
                    Some(i64::from(lineage.fork_from_seq)),
                    Some(i64::from(lineage.cutoff_seq)),
                    Some(lineage.fork_mode.database_value()),
                    Some(lineage.fork_kind.database_value()),
                ),
                None => (None, None, None, None, None, None),
            };
        let source_ranges = session
            .lineage
            .as_ref()
            .map(|lineage| lineage.source_ranges.clone())
            .unwrap_or_default();
        self.pool
            .with_connection_mut(|connection| {
                let transaction = connection.transaction()?;
                let sql = format!(
                    "INSERT INTO sessions ({SESSION_COLUMNS})
                     SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
                            ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20,
                            CASE WHEN ?18='after_turn' THEN (SELECT coalesce(max(branch_number),0)+1 FROM sessions WHERE root_session_id=?13) END, ?21, ?22, ?23, ?24
                     WHERE EXISTS ({ACTIVE_WORKSPACES} AND w.id = ?2
                        AND (w.workspace_kind <> 'managed' OR (
                            ?9='none' AND (?14 IS NULL OR EXISTS (
                                SELECT 1 FROM sessions parent
                                WHERE parent.id=?14 AND parent.workspace_id=?2 AND parent.is_deleted=0
                            ))
                        )))"
                );
                let inserted_rows = transaction.execute(
                    &sql,
                    params![
                        session.id.as_ref(),
                        session.workspace_id.as_ref(),
                        session.agent_ref.as_str(),
                        session.agent_session_id,
                        session.title.as_ref().map(SessionTitle::as_str),
                        session.status.database_value(),
                        session.history_state.database_value(),
                        serde_json::to_string(&session.mcp_selection)
                            .map_err(crate::DatabaseError::CorruptSessionMcpSelection)?,
                        session.host_capabilities.database_value(),
                        session.audit_fields.created_at,
                        session.audit_fields.updated_at,
                        bool_to_sqlite(session.audit_fields.is_deleted),
                        root_session_id,
                        parent_session_id,
                        fork_from_seq,
                        cutoff_seq,
                        fork_mode,
                        fork_kind,
                        session.entry_id,
                        session.edited_from_id,
                        session.edit_accepted,
                        session.manual_title,
                        session.lineage.as_ref().and_then(|l| l.fork_turn),
                        session.lineage.as_ref().and_then(|l| l.title_turn),
                    ],
                )?;
                if inserted_rows == 0 {
                    return Err(crate::DatabaseError::Sqlite(
                        rusqlite::Error::QueryReturnedNoRows,
                    ));
                }
                // Claim the root atomically with insertion. A second start for
                // this intent cannot create another session, even after deletion.
                if session.lineage.is_none() {
                    let claimed = transaction.execute(
                        "UPDATE managed_chats SET session_id=?1, delivery='created'
                         WHERE workspace_id=?2 AND delivery='allocated'",
                        params![session.id.as_ref(), session.workspace_id.as_ref()],
                    )?;
                    if claimed == 0 && transaction.query_row(
                        "SELECT EXISTS(SELECT 1 FROM managed_chats WHERE workspace_id=?1)",
                        [session.workspace_id.as_ref()],
                        |row| row.get::<_, bool>(0),
                    )? {
                        return Err(rusqlite::Error::QueryReturnedNoRows.into());
                    }
                }
                for range in &source_ranges {
                    transaction.execute(
                        "INSERT INTO session_source_ranges
                         (child_session_id, start_seq, end_seq, source_session_id)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![
                            session.id.as_ref(),
                            i64::from(range.start_seq),
                            i64::from(range.end_seq),
                            range.source_session_id.as_str(),
                        ],
                    )?;
                }
                if fork_kind == Some("after_turn") {
                    session.branch_number = Some(transaction.query_row(
                        "SELECT branch_number FROM sessions WHERE id = ?1",
                        [session.id.as_ref()],
                        |r| r.get(0),
                    )?);
                }
                transaction.commit()?;
                Ok(session)
            })
            .map_err(session_repository_error_from_database)
    }

    /// Loads one visible session row by identifier.
    fn find_session(&self, session_id: &SessionId) -> Result<Option<Session>, RepositoryError> {
        self.pool
            .with_connection(|connection| {
                let sql = format!(
                    "SELECT {SESSION_COLUMNS}
                     FROM sessions
                     WHERE id = ?1 AND is_deleted = 0
                       AND EXISTS ({ACTIVE_WORKSPACES} AND w.id = sessions.workspace_id)"
                );
                let mut statement = connection.prepare(&sql)?;
                let mut rows = statement.query(params![session_id.as_ref()])?;
                match rows.next()? {
                    Some(row) => Ok(Some(map_session_row(connection, row)?)),
                    None => Ok(None),
                }
            })
            .map_err(session_repository_error_from_database)
    }

    /// Lists every visible session row in stable storage order.
    fn list_sessions(&self) -> Result<Vec<Session>, RepositoryError> {
        self.pool
            .with_connection(|connection| {
                let sql = format!(
                    "SELECT {SESSION_COLUMNS}
                     FROM sessions
                     WHERE is_deleted = 0
                       AND EXISTS ({ACTIVE_WORKSPACES} AND w.id = sessions.workspace_id)
                     ORDER BY created_at, id"
                );
                let mut statement = connection.prepare(&sql)?;
                let mut rows = statement.query([])?;
                let mut sessions = Vec::new();
                while let Some(row) = rows.next()? {
                    sessions.push(map_session_row(connection, row)?);
                }
                Ok(sessions)
            })
            .map_err(session_repository_error_from_database)
    }

    /// Lists visible sessions without workflow ownership, including retired node runs.
    fn list_standalone_sessions(&self) -> Result<Vec<Session>, RepositoryError> {
        // Restart soft-deletes node runs while retaining their conversations and ownership.
        // Filtering by node visibility would expose those historical sessions as ordinary chats.
        self.pool
            .with_connection(|connection| {
                let sql = format!(
                    "SELECT {SESSION_COLUMNS}
                     FROM sessions s
                     WHERE s.is_deleted = 0
                       AND EXISTS ({ACTIVE_WORKSPACES} AND w.id = s.workspace_id)
                       AND NOT EXISTS (
                           SELECT 1
                           FROM workflow_node_runs nr
                           WHERE nr.session_id = s.id
                       )
                     ORDER BY s.created_at, s.id"
                );
                let mut statement = connection.prepare(&sql)?;
                let mut rows = statement.query([])?;
                let mut sessions = Vec::new();
                while let Some(row) = rows.next()? {
                    sessions.push(map_session_row(connection, row)?);
                }
                Ok(sessions)
            })
            .map_err(session_repository_error_from_database)
    }

    fn session_owner(&self, session_id: &SessionId) -> Result<SessionOwner, RepositoryError> {
        // Node runs are matched whether or not they are soft-deleted, for the same reason as
        // `list_standalone_sessions`: restart retires node runs but keeps their conversations.
        self.pool
            .with_connection(|connection| {
                let (workflow_node, scheduled_run): (bool, bool) =
                    connection.query_row(SESSION_OWNER_SQL, [session_id.as_ref()], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })?;
                Ok(match (workflow_node, scheduled_run) {
                    (true, _) => SessionOwner::WorkflowNode,
                    (false, true) => SessionOwner::ScheduledRun,
                    (false, false) => SessionOwner::Standalone,
                })
            })
            .map_err(session_repository_error_from_database)
    }

    /// Updates only the title so lifecycle or binding changes cannot be overwritten by a stale snapshot.
    fn update_session_title(
        &self,
        session_id: &SessionId,
        title: &SessionTitle,
        now: i64,
    ) -> Result<Session, RepositoryError> {
        self.pool
            .with_connection(|connection| {
                connection.execute("UPDATE sessions SET title=?2,manual_title=?2,updated_at=?3
                    WHERE coalesce(entry_id,id)=(SELECT coalesce(entry_id,id) FROM sessions WHERE id=?1 AND is_deleted=0) AND is_deleted=0",params![session_id.as_ref(),title.as_str(),now])?;
                let mut statement=connection.prepare(&format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE id=?1 AND is_deleted=0"))?;
                let mut rows=statement.query([session_id.as_ref()])?;
                match rows.next()? {
                    Some(row) => map_session_row(connection, row),
                    None => Err(crate::DatabaseError::Sqlite(
                        rusqlite::Error::QueryReturnedNoRows,
                    )),
                }
            })
            .map_err(session_repository_error_from_database)
    }

    /// Updates only lifecycle status so unrelated session state remains authoritative.
    fn update_session_status(
        &self,
        session_id: &SessionId,
        status: SessionStatus,
        now: i64,
    ) -> Result<Session, RepositoryError> {
        self.pool
            .with_connection(|connection| {
                // The whole ownership chain must still be visible: admission racing
                // an aggregate deletion must fail here instead of resurrecting a
                // session row whose task or project rows are already soft-deleted.
                let sql = format!(
                    "UPDATE sessions SET status = ?2, updated_at = ?3
                     WHERE id = ?1 AND is_deleted = 0
                       AND EXISTS ({ACTIVE_WORKSPACES} AND w.id = sessions.workspace_id)
                     RETURNING {SESSION_COLUMNS}"
                );
                let mut statement = connection.prepare(&sql)?;
                let mut rows =
                    statement.query(params![session_id.as_ref(), status.database_value(), now])?;
                match rows.next()? {
                    Some(row) => map_session_row(connection, row),
                    None => Err(crate::DatabaseError::Sqlite(
                        rusqlite::Error::QueryReturnedNoRows,
                    )),
                }
            })
            .map_err(session_repository_error_from_database)
    }

    /// Updates only the provider binding while preserving title, lifecycle, and history state.
    fn update_session_binding(
        &self,
        session_id: &SessionId,
        agent_ref: AgentRef,
        agent_session_id: &str,
        now: i64,
    ) -> Result<Session, RepositoryError> {
        self.pool
            .with_connection(|connection| {
                let sql = format!(
                    "UPDATE sessions SET agent_cli = ?2, agent_session_id = ?3, updated_at = ?4
                     WHERE id = ?1 AND is_deleted = 0
                       AND EXISTS ({ACTIVE_WORKSPACES} AND w.id = sessions.workspace_id)
                     RETURNING {SESSION_COLUMNS}"
                );
                let mut statement = connection.prepare(&sql)?;
                let mut rows = statement.query(params![
                    session_id.as_ref(),
                    agent_ref.as_str(),
                    agent_session_id,
                    now
                ])?;
                match rows.next()? {
                    Some(row) => map_session_row(connection, row),
                    None => Err(crate::DatabaseError::Sqlite(
                        rusqlite::Error::QueryReturnedNoRows,
                    )),
                }
            })
            .map_err(session_repository_error_from_database)
    }

    /// Updates only the history state so a stale actor cannot erase a newer title.
    fn update_session_history_state(
        &self,
        session_id: &SessionId,
        history_state: &HistoryState,
        now: i64,
    ) -> Result<Session, RepositoryError> {
        self.pool
            .with_connection(|connection| {
                let sql = format!(
                    "UPDATE sessions SET history_degraded_reason = ?2, updated_at = ?3
                     WHERE id = ?1 AND is_deleted = 0
                     RETURNING {SESSION_COLUMNS}"
                );
                let mut statement = connection.prepare(&sql)?;
                let mut rows = statement.query(params![
                    session_id.as_ref(),
                    history_state.database_value(),
                    now
                ])?;
                match rows.next()? {
                    Some(row) => map_session_row(connection, row),
                    None => Err(crate::DatabaseError::Sqlite(
                        rusqlite::Error::QueryReturnedNoRows,
                    )),
                }
            })
            .map_err(session_repository_error_from_database)
    }

    /// Soft-deletes one visible session row and reports whether it existed.
    fn soft_delete_session(
        &self,
        session_id: &SessionId,
        deleted_at: i64,
    ) -> Result<bool, RepositoryError> {
        self.pool
            .with_connection(|connection| {
                let updated_rows = connection.execute(
                    "UPDATE sessions
                     SET updated_at = ?2, is_deleted = 1
                     WHERE id = ?1 AND is_deleted = 0",
                    params![session_id.as_ref(), deleted_at],
                )?;
                Ok(updated_rows > 0)
            })
            .map_err(session_repository_error_from_database)
    }
}

/// Reconstructs a domain session and hydrates its independent source ranges.
fn map_session_row(
    connection: &Connection,
    row: &Row<'_>,
) -> Result<Session, crate::DatabaseError> {
    let status = SessionStatus::from_database_value(row.get("status")?)?;
    let agent_ref = AgentRef::parse(row.get::<_, String>("agent_cli")?)?;
    let is_deleted = row.get::<_, i64>("is_deleted")? != 0;
    let title = row
        .get::<_, Option<String>>("title")?
        .map(|title| SessionTitle::parse(title).map_err(DomainModelError::from))
        .transpose()?;
    let history_state =
        HistoryState::from_database_value(row.get::<_, Option<String>>("history_degraded_reason")?);
    let mcp_selection =
        serde_json::from_str::<SessionMcpSelection>(&row.get::<_, String>("mcp_selection")?)
            .map_err(crate::DatabaseError::CorruptSessionMcpSelection)?;
    let host_capabilities =
        SessionHostCapabilities::from_database_value(&row.get::<_, String>("host_capabilities")?)?;
    let session_id = row.get::<_, String>("id")?;
    let workspace_id = row.get::<_, String>("workspace_id")?;
    let agent_session_id = row.get::<_, String>("agent_session_id")?;
    let created_at = row.get("created_at")?;
    let updated_at = row.get("updated_at")?;
    let mut lineage = map_session_lineage(row)?;
    if let Some(lineage) = lineage.as_mut() {
        lineage.source_ranges = load_source_ranges(connection, &session_id)?;
    }
    let mut session = Session::new(
        SessionId::new(session_id),
        WorkspaceId::new(workspace_id),
        agent_ref,
        agent_session_id,
        status,
        mcp_selection,
        AuditFields::new(created_at, updated_at, is_deleted),
    )
    .with_host_capabilities(host_capabilities)
    .with_title(title)
    .restoring_history_state(history_state);
    session.entry_id = row.get(18)?;
    session.edited_from_id = row.get(19)?;
    session.branch_number = row.get(20)?;
    session.edit_accepted = row.get(21)?;
    session.manual_title = row.get(22)?;
    if let Some(lineage) = lineage {
        session = session.with_lineage(lineage);
    }
    Ok(session)
}

fn load_source_ranges(
    connection: &Connection,
    child_session_id: &str,
) -> Result<Vec<SessionSourceRange>, crate::DatabaseError> {
    let mut statement = connection.prepare(
        "SELECT start_seq, end_seq, source_session_id
         FROM session_source_ranges
         WHERE child_session_id = ?1
         ORDER BY start_seq",
    )?;
    let rows = statement.query_map([child_session_id], |row| {
        let start_seq: i64 = row.get(0)?;
        let end_seq: i64 = row.get(1)?;
        let source_session_id: String = row.get(2)?;
        Ok((start_seq, end_seq, source_session_id))
    })?;
    let mut ranges = Vec::new();
    for row in rows {
        let (start_seq, end_seq, source_session_id) = row?;
        let start_seq = u32::try_from(start_seq).map_err(|_| {
            crate::DatabaseError::CorruptSessionLineage("start_seq overflow".into())
        })?;
        let end_seq = u32::try_from(end_seq)
            .map_err(|_| crate::DatabaseError::CorruptSessionLineage("end_seq overflow".into()))?;
        ranges.push(SessionSourceRange {
            source_session_id,
            start_seq,
            end_seq,
        });
    }
    Ok(ranges)
}

/// Decodes optional branch lineage columns, rejecting partial or malformed records.
fn map_session_lineage(row: &Row<'_>) -> Result<Option<SessionLineage>, crate::DatabaseError> {
    let root_session_id: Option<String> = row.get("root_session_id")?;
    let parent_session_id: Option<String> = row.get("parent_session_id")?;
    let fork_from_seq: Option<i64> = row.get("fork_from_seq")?;
    let cutoff_seq: Option<i64> = row.get("cutoff_seq")?;
    let fork_mode: Option<String> = row.get("fork_mode")?;
    let fork_kind: Option<String> = row.get("fork_kind")?;

    if root_session_id.is_none()
        && parent_session_id.is_none()
        && fork_from_seq.is_none()
        && cutoff_seq.is_none()
        && fork_mode.is_none()
        && fork_kind.is_none()
    {
        return Ok(None);
    }
    let (
        Some(root_session_id),
        Some(parent_session_id),
        Some(fork_from_seq),
        Some(cutoff_seq),
        Some(fork_mode),
        Some(fork_kind),
    ) = (
        root_session_id,
        parent_session_id,
        fork_from_seq,
        cutoff_seq,
        fork_mode,
        fork_kind,
    )
    else {
        return Err(crate::DatabaseError::CorruptSessionLineage(
            "partial branch lineage columns".to_string(),
        ));
    };
    let fork_from_seq = u32::try_from(fork_from_seq).map_err(|_| {
        crate::DatabaseError::CorruptSessionLineage("fork_from_seq overflow".into())
    })?;
    let cutoff_seq = u32::try_from(cutoff_seq)
        .map_err(|_| crate::DatabaseError::CorruptSessionLineage("cutoff_seq overflow".into()))?;
    Ok(Some(SessionLineage {
        fork_turn: row.get(23)?,
        title_turn: row.get(24)?,
        root_session_id,
        parent_session_id,
        fork_from_seq,
        cutoff_seq,
        fork_mode: SessionForkMode::from_database_value(&fork_mode)?,
        fork_kind: SessionForkKind::from_database_value(&fork_kind)?,
        source_ranges: Vec::new(),
    }))
}

/// Converts shared database-layer failures into session repository errors.
fn session_repository_error_from_database(error: crate::DatabaseError) -> RepositoryError {
    RepositoryError::new(error)
}
