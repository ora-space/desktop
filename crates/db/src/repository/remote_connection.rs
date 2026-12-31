use ora_domain::{
    AuditFields, ProjectId, RemoteAddress, RemoteConnection, RemoteConnectionDependent,
    RemoteConnectionId, RemoteCredential, RemoteHostKey, RemoteLogin, SessionId,
};
use rusqlite::{Connection, OptionalExtension as _, Row, Transaction, TransactionBehavior, params};

use crate::DatabaseError;
use crate::repository::RepositoryPool;

/// Persists saved server logins. Secrets are never part of a row.
///
/// Each change writes only its own columns: a login that confirms a key must not undo a rename
/// made while it was waiting for the person.
#[derive(Clone, Debug)]
pub struct SqliteRemoteConnectionRepository {
    pool: RepositoryPool,
}

/// The result of asking for a connection to be deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteRemoteConnection {
    Deleted {
        /// An entry in the secure store may still exist and has to be removed.
        had_credential: bool,
    },
    NotFound,
    /// Nothing was changed because these use the connection and it was not to be deleted then.
    InUse(Vec<RemoteConnectionDependent>),
}

const SELECT: &str = "SELECT id, name, host, port, user_name, login_method, key_path, ssh_program,
        host_confirmed, host_key, credential_state, known_epoch, is_draft, created_at, updated_at, is_deleted
     FROM remote_connections";

impl SqliteRemoteConnectionRepository {
    /// Builds the repository from the shared pool.
    pub fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Lists every connection in the order they were added, drafts included.
    pub fn list(&self) -> Result<Vec<RemoteConnection>, DatabaseError> {
        self.pool.with_connection(|connection| {
            let mut statement = connection.prepare(&format!(
                "{SELECT} WHERE is_deleted = 0 ORDER BY created_at, id"
            ))?;
            let mut rows = statement.query([])?;
            let mut connections = Vec::new();
            while let Some(row) = rows.next()? {
                connections.push(map_row(row)?);
            }
            Ok(connections)
        })
    }

    /// Loads one connection.
    pub fn find(&self, id: &RemoteConnectionId) -> Result<Option<RemoteConnection>, DatabaseError> {
        self.pool.with_connection(|connection| {
            let mut statement =
                connection.prepare(&format!("{SELECT} WHERE id = ?1 AND is_deleted = 0"))?;
            let mut rows = statement.query(params![id.as_ref()])?;
            rows.next()?.map(map_row).transpose()
        })
    }

    /// Adds a connection nobody has logged in with yet.
    pub fn insert(&self, connection: &RemoteConnection) -> Result<(), DatabaseError> {
        let (confirmed, host_key) = host_key_columns(&connection.host_key);
        self.pool.with_connection(|database| {
            database.execute(
                "INSERT INTO remote_connections (id, name, host, port, user_name, login_method,
                    key_path, ssh_program, host_confirmed, host_key, credential_state,
                    known_epoch, is_draft, created_at, updated_at, is_deleted)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, 0)",
                params![
                    connection.id.as_ref(),
                    connection.name,
                    connection.address.host,
                    connection.address.port,
                    connection.user,
                    connection.login.database_value(),
                    connection.login.key_path(),
                    connection.ssh_program,
                    confirmed,
                    host_key,
                    connection.credential.database_value(),
                    connection.known_epoch as i64,
                    connection.is_draft,
                    connection.audit_fields.created_at,
                    connection.audit_fields.updated_at,
                ],
            )?;
            Ok(())
        })
    }

    /// Makes a draft a saved connection, and tells whether there was one.
    pub fn keep(&self, id: &RemoteConnectionId, now: i64) -> Result<bool, DatabaseError> {
        self.pool.with_connection(|connection| {
            let changed = connection.execute(
                "UPDATE remote_connections SET is_draft = 0, updated_at = ?2
                 WHERE id = ?1 AND is_draft = 1 AND is_deleted = 0",
                params![id.as_ref(), now],
            )?;
            Ok(changed > 0)
        })
    }

    /// Changes the shown name.
    pub fn rename(
        &self,
        id: &RemoteConnectionId,
        name: &str,
        now: i64,
    ) -> Result<(), DatabaseError> {
        self.update(id, now, "name = ?3", params![name])
    }

    /// Moves the connection to another address of the same machine.
    pub fn set_address(
        &self,
        id: &RemoteConnectionId,
        address: &RemoteAddress,
        now: i64,
    ) -> Result<(), DatabaseError> {
        self.update(
            id,
            now,
            "host = ?3, port = ?4",
            params![address.host, address.port],
        )
    }

    /// Changes how the connection logs in and which program it uses.
    pub fn set_login(
        &self,
        id: &RemoteConnectionId,
        login: &RemoteLogin,
        ssh_program: Option<&str>,
        now: i64,
    ) -> Result<(), DatabaseError> {
        self.update(
            id,
            now,
            "login_method = ?3, key_path = ?4, ssh_program = ?5",
            params![login.database_value(), login.key_path(), ssh_program],
        )
    }

    /// Records the key the person confirmed.
    pub fn confirm_host_key(
        &self,
        id: &RemoteConnectionId,
        host_key: &str,
        now: i64,
    ) -> Result<(), DatabaseError> {
        self.update(
            id,
            now,
            "host_confirmed = 1, host_key = ?3",
            params![host_key],
        )
    }

    /// Records whether the secure store's entry may be used.
    pub fn set_credential(
        &self,
        id: &RemoteConnectionId,
        state: RemoteCredential,
        now: i64,
    ) -> Result<(), DatabaseError> {
        self.update(
            id,
            now,
            "credential_state = ?3",
            params![state.database_value()],
        )
    }

    /// Remembers a takeover number; an older one never replaces a newer one.
    pub fn raise_known_epoch(
        &self,
        id: &RemoteConnectionId,
        epoch: u64,
        now: i64,
    ) -> Result<(), DatabaseError> {
        self.update(
            id,
            now,
            "known_epoch = MAX(known_epoch, ?3)",
            params![epoch as i64],
        )
    }

    /// The stable name of this installation towards servers. `candidate` becomes it on first use.
    pub fn computer_id(&self, candidate: &str) -> Result<String, DatabaseError> {
        self.pool.with_connection(|connection| {
            connection.execute(
                "INSERT OR IGNORE INTO remote_computer (id, computer_id) VALUES (1, ?1)",
                params![candidate],
            )?;
            Ok(connection.query_row(
                "SELECT computer_id FROM remote_computer WHERE id = 1",
                [],
                |row| row.get(0),
            )?)
        })
    }

    /// Connections whose secure store entry is no longer used but may still exist, deleted
    /// connections included.
    pub fn leftover_credentials(&self) -> Result<Vec<RemoteConnectionId>, DatabaseError> {
        self.pool.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT id FROM remote_connections WHERE credential_state = 'disabled' ORDER BY id",
            )?;
            let mut rows = statement.query([])?;
            let mut ids = Vec::new();
            while let Some(row) = rows.next()? {
                ids.push(RemoteConnectionId::new(row.get::<_, String>(0)?));
            }
            Ok(ids)
        })
    }

    /// Whether the entry of the connection, if there still is one, is out of use: the state of a
    /// row listed by [`Self::leftover_credentials`]. Nothing can use the entry of a row that is
    /// gone either.
    pub fn is_credential_unused(&self, id: &RemoteConnectionId) -> Result<bool, DatabaseError> {
        self.pool.with_connection(|connection| {
            let is_unused = connection
                .query_row(
                    "SELECT credential_state = 'disabled' FROM remote_connections WHERE id = ?1",
                    params![id.as_ref()],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(is_unused.unwrap_or(true))
        })
    }

    /// Records that an entry which was no longer used is gone. An entry saved anew meanwhile stays
    /// in use.
    pub fn credential_removed(&self, id: &RemoteConnectionId) -> Result<(), DatabaseError> {
        self.pool.with_connection(|connection| {
            connection.execute(
                "UPDATE remote_connections SET credential_state = 'none'
                 WHERE id = ?1 AND credential_state = 'disabled'",
                params![id.as_ref()],
            )?;
            Ok(())
        })
    }

    /// Lists the projects and sessions that use the connection.
    pub fn dependents(
        &self,
        id: &RemoteConnectionId,
    ) -> Result<Vec<RemoteConnectionDependent>, DatabaseError> {
        self.pool
            .with_connection(|connection| dependents(connection, id))
    }

    /// Deletes the connection. One that projects or sessions use is deleted only with
    /// `even_if_in_use`; they keep pointing at it and can do nothing any more. The check and the
    /// change share one write transaction, so nothing can start using the connection in between.
    /// A remembered credential is out of use from then on and listed by
    /// [`Self::leftover_credentials`].
    pub fn delete(
        &self,
        id: &RemoteConnectionId,
        now: i64,
        even_if_in_use: bool,
    ) -> Result<DeleteRemoteConnection, DatabaseError> {
        self.pool.with_connection_mut(|connection| {
            let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
            if !even_if_in_use {
                let dependents = dependents(&transaction, id)?;
                if !dependents.is_empty() {
                    return Ok(DeleteRemoteConnection::InUse(dependents));
                }
            }
            let had_credential = transaction
                .query_row(
                    "SELECT credential_state <> 'none' FROM remote_connections
                     WHERE id = ?1 AND is_deleted = 0",
                    params![id.as_ref()],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(had_credential) = had_credential else {
                return Ok(DeleteRemoteConnection::NotFound);
            };
            transaction.execute(
                "UPDATE remote_connections SET is_deleted = 1, updated_at = ?2,
                    credential_state = CASE credential_state
                        WHEN 'none' THEN 'none' ELSE 'disabled' END
                 WHERE id = ?1 AND is_deleted = 0",
                params![id.as_ref(), now],
            )?;
            transaction.commit()?;
            Ok(DeleteRemoteConnection::Deleted { had_credential })
        })
    }

    /// Writes some columns of one visible row. `assignments` numbers its values from `?3`.
    fn update(
        &self,
        id: &RemoteConnectionId,
        now: i64,
        assignments: &str,
        values: &[&dyn rusqlite::ToSql],
    ) -> Result<(), DatabaseError> {
        self.pool.with_connection(|connection| {
            let id = id.as_ref();
            let mut parameters: Vec<&dyn rusqlite::ToSql> = vec![&id, &now];
            parameters.extend_from_slice(values);
            let changed = connection.execute(
                &format!(
                    "UPDATE remote_connections SET {assignments}, updated_at = ?2
                     WHERE id = ?1 AND is_deleted = 0"
                ),
                parameters.as_slice(),
            )?;
            if changed == 0 {
                return Err(rusqlite::Error::QueryReturnedNoRows.into());
            }
            Ok(())
        })
    }
}

/// Collects projects first, then sessions, each in creation order.
fn dependents(
    connection: &Connection,
    id: &RemoteConnectionId,
) -> Result<Vec<RemoteConnectionDependent>, DatabaseError> {
    const USES_CONNECTION: &str = "FROM workspaces w
         JOIN workspace_locations l ON l.id = w.location_id
         JOIN projects p ON p.id = w.project_id";
    const CONDITION: &str = "w.is_deleted = 0 AND p.is_deleted = 0 AND l.location_kind = 'ssh'
         AND json_extract(l.locator_json, '$.connection_ref') = ?1";
    let mut found = Vec::new();
    let mut projects = connection.prepare(&format!(
        "SELECT p.id, p.name {USES_CONNECTION} WHERE {CONDITION}
         GROUP BY p.id ORDER BY p.created_at, p.id"
    ))?;
    let mut rows = projects.query(params![id.as_ref()])?;
    while let Some(row) = rows.next()? {
        found.push(RemoteConnectionDependent::Project {
            id: ProjectId::new(row.get::<_, String>(0)?),
            name: row.get(1)?,
        });
    }
    let mut sessions = connection.prepare(&format!(
        "SELECT s.id, s.title, p.id, p.name {USES_CONNECTION}
         JOIN sessions s ON s.workspace_id = w.id AND s.is_deleted = 0
         WHERE {CONDITION} ORDER BY s.created_at, s.id"
    ))?;
    let mut rows = sessions.query(params![id.as_ref()])?;
    while let Some(row) = rows.next()? {
        found.push(RemoteConnectionDependent::Session {
            id: SessionId::new(row.get::<_, String>(0)?),
            title: row.get(1)?,
            project_id: ProjectId::new(row.get::<_, String>(2)?),
            project_name: row.get(3)?,
        });
    }
    Ok(found)
}

/// Splits the host key into its two columns.
fn host_key_columns(host_key: &RemoteHostKey) -> (i64, Option<&str>) {
    match host_key {
        RemoteHostKey::Unconfirmed => (0, None),
        RemoteHostKey::Confirmed(key) => (1, Some(key)),
        RemoteHostKey::Lost => (1, None),
    }
}

/// Reads one row. A confirmed connection without its key is reported as such, not as new.
fn map_row(row: &Row<'_>) -> Result<RemoteConnection, DatabaseError> {
    let confirmed = row.get::<_, i64>("host_confirmed")? != 0;
    let host_key = match (confirmed, row.get::<_, Option<String>>("host_key")?) {
        (false, _) => RemoteHostKey::Unconfirmed,
        (true, Some(key)) => RemoteHostKey::Confirmed(key),
        (true, None) => RemoteHostKey::Lost,
    };
    Ok(RemoteConnection {
        id: RemoteConnectionId::new(row.get::<_, String>("id")?),
        name: row.get("name")?,
        address: RemoteAddress {
            host: row.get("host")?,
            port: row.get("port")?,
        },
        user: row.get("user_name")?,
        login: RemoteLogin::from_database_values(
            &row.get::<_, String>("login_method")?,
            row.get("key_path")?,
        )?,
        ssh_program: row.get("ssh_program")?,
        host_key,
        credential: RemoteCredential::from_database_value(
            &row.get::<_, String>("credential_state")?,
        )?,
        known_epoch: row.get::<_, i64>("known_epoch")?.unsigned_abs(),
        is_draft: row.get("is_draft")?,
        audit_fields: AuditFields::new(
            row.get("created_at")?,
            row.get("updated_at")?,
            row.get::<_, i64>("is_deleted")? != 0,
        ),
    })
}

#[cfg(test)]
#[path = "remote_connection_tests.rs"]
mod tests;
