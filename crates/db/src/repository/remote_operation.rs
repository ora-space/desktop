use ora_domain::{
    RemoteConnectionId, RemoteOperation, RemoteOperationId, RemoteOperationKind,
    RemoteOperationPhase, RemoteRegistration, RemoteStop, RemoteStopRequester, SessionId,
};
use rusqlite::{Connection, Row, ToSql, Transaction, TransactionBehavior, params};

use crate::DatabaseError;
use crate::repository::RepositoryPool;
use crate::repository::connection::bool_to_sqlite;

/// Persists writes and commands on servers. Rows are inserted before anything is sent.
#[derive(Clone, Debug)]
pub struct SqliteRemoteOperationRepository {
    pool: RepositoryPool,
}

const COLUMNS: &str = "id, connection_id, session_id, turn_id, kind, subject, record_id,
    registered_epoch, registered_number, phase, outcome, is_unknown, processes, acknowledged,
    stop_by, stop_pending, discarded, told, created_at, updated_at, finished_at";
const VALUES: &str = "?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
    ?18, ?19, ?20, ?21";

/// Must stay the condition of the index `remote_operations_open`.
const OPEN: &str = "(phase <> 'finished' OR processes IS NOT NULL OR acknowledged = 0
    OR stop_pending = 1)";

impl SqliteRemoteOperationRepository {
    /// Builds the repository from the shared pool.
    pub fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Adds an operation. The id must be new.
    pub fn insert(&self, operation: &RemoteOperation) -> Result<(), DatabaseError> {
        self.pool.with_connection(|connection| {
            write(
                connection,
                &format!("INSERT INTO remote_operations ({COLUMNS}) VALUES ({VALUES})"),
                operation,
            )?;
            Ok(())
        })
    }

    /// Loads one operation.
    pub fn find(&self, id: &RemoteOperationId) -> Result<Option<RemoteOperation>, DatabaseError> {
        self.pool
            .with_connection(|connection| find(connection, id.as_ref()))
    }

    /// Everything a session started, the oldest first.
    pub fn of_session(&self, id: &SessionId) -> Result<Vec<RemoteOperation>, DatabaseError> {
        self.select("session_id = ?1", &[&id.as_ref()])
    }

    /// What a login still has to look at: no outcome yet, not acknowledged, processes left, or a
    /// stop that is not confirmed.
    pub fn open(&self, id: &RemoteConnectionId) -> Result<Vec<RemoteOperation>, DatabaseError> {
        self.select(&format!("connection_id = ?1 AND {OPEN}"), &[&id.as_ref()])
    }

    /// Operations of a session that ended in an unknown way without the agent knowing it.
    pub fn untold_unknown(&self, id: &SessionId) -> Result<Vec<RemoteOperation>, DatabaseError> {
        self.select(
            "session_id = ?1 AND is_unknown = 1 AND told = 0",
            &[&id.as_ref()],
        )
    }

    /// The same for all sessions of a connection that still exist.
    pub fn untold_unknown_on(
        &self,
        id: &RemoteConnectionId,
    ) -> Result<Vec<RemoteOperation>, DatabaseError> {
        self.select(
            "connection_id = ?1 AND session_id IS NOT NULL AND discarded = 0
             AND is_unknown = 1 AND told = 0",
            &[&id.as_ref()],
        )
    }

    /// Counts them as untold again, since the agent that knew them is gone.
    pub fn untell_unknown(&self, id: &SessionId, now: i64) -> Result<(), DatabaseError> {
        self.pool.with_connection(|connection| {
            connection.execute(
                "UPDATE remote_operations SET told = 0, updated_at = ?2
                 WHERE session_id = ?1 AND is_unknown = 1 AND told = 1",
                params![id.as_ref(), now],
            )?;
            Ok(())
        })
    }

    /// The operation the server registered last in one of its records, as far as it said so.
    /// A record without it went back to an older state. Among those of a helper that did not
    /// count, the one sent last is the best guess.
    pub fn last_registered(
        &self,
        connection: &RemoteConnectionId,
        record_id: &str,
    ) -> Result<Option<RemoteOperation>, DatabaseError> {
        self.pool.with_connection(|database| {
            let mut statement = database.prepare(&format!(
                "SELECT {COLUMNS} FROM remote_operations
                 WHERE connection_id = ?1 AND record_id = ?2 AND registered_epoch IS NOT NULL
                 ORDER BY registered_epoch DESC, registered_number DESC, rowid DESC LIMIT 1"
            ))?;
            let mut rows = statement.query(params![connection.as_ref(), record_id])?;
            rows.next()?.map(map_row).transpose()
        })
    }

    /// Stops using the operations of a server record as evidence, except the given ones.
    pub fn forget_registrations(
        &self,
        connection: &RemoteConnectionId,
        record_id: &str,
        except: &[RemoteOperationId],
    ) -> Result<(), DatabaseError> {
        let except: Vec<_> = except.iter().map(AsRef::as_ref).collect();
        let except = serde_json::Value::from(except).to_string();
        self.pool.with_connection(|database| {
            database.execute(
                "UPDATE remote_operations SET registered_epoch = NULL, registered_number = NULL
                 WHERE connection_id = ?1 AND record_id = ?2 AND registered_epoch IS NOT NULL
                   AND id NOT IN (SELECT value FROM json_each(?3))",
                params![connection.as_ref(), record_id, except],
            )?;
            Ok(())
        })
    }

    /// Changes several operations in one transaction, so either all of them change or none does.
    /// Returns them as they are afterwards; ids without a row are left out.
    pub fn update(
        &self,
        ids: &[RemoteOperationId],
        now: i64,
        mut change: impl FnMut(&mut RemoteOperation),
    ) -> Result<Vec<RemoteOperation>, DatabaseError> {
        self.pool.with_connection_mut(|connection| {
            let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
            let mut updated = Vec::new();
            for id in ids {
                let Some(before) = find(&transaction, id.as_ref())? else {
                    continue;
                };
                let mut operation = before.clone();
                change(&mut operation);
                if operation != before {
                    operation.updated_at = now;
                    write(
                        &transaction,
                        &format!(
                            "UPDATE remote_operations SET ({COLUMNS}) = ({VALUES}) WHERE id = ?1"
                        ),
                        &operation,
                    )?;
                }
                updated.push(operation);
            }
            transaction.commit()?;
            Ok(updated)
        })
    }

    /// Removes operations of deleted sessions that need nothing any more.
    pub fn remove_discarded(&self, id: &RemoteConnectionId) -> Result<(), DatabaseError> {
        self.pool.with_connection(|connection| {
            connection.execute(
                &format!(
                    "DELETE FROM remote_operations
                     WHERE connection_id = ?1 AND discarded = 1 AND NOT {OPEN}"
                ),
                params![id.as_ref()],
            )?;
            Ok(())
        })
    }

    /// Removes everything recorded for a connection that no longer exists.
    pub fn remove_connection(&self, id: &RemoteConnectionId) -> Result<(), DatabaseError> {
        self.pool.with_connection(|connection| {
            connection.execute(
                "DELETE FROM remote_operations WHERE connection_id = ?1",
                params![id.as_ref()],
            )?;
            Ok(())
        })
    }

    fn select(
        &self,
        condition: &str,
        values: &[&dyn ToSql],
    ) -> Result<Vec<RemoteOperation>, DatabaseError> {
        self.pool.with_connection(|connection| {
            let mut statement = connection.prepare(&format!(
                "SELECT {COLUMNS} FROM remote_operations WHERE {condition}
                 ORDER BY created_at, rowid"
            ))?;
            let mut rows = statement.query(values)?;
            let mut operations = Vec::new();
            while let Some(row) = rows.next()? {
                operations.push(map_row(row)?);
            }
            Ok(operations)
        })
    }
}

fn find(connection: &Connection, id: &str) -> Result<Option<RemoteOperation>, DatabaseError> {
    let mut statement = connection.prepare(&format!(
        "SELECT {COLUMNS} FROM remote_operations WHERE id = ?1"
    ))?;
    let mut rows = statement.query(params![id])?;
    rows.next()?.map(map_row).transpose()
}

/// Runs a statement whose parameters are the values of [`COLUMNS`].
fn write(
    connection: &Connection,
    statement: &str,
    operation: &RemoteOperation,
) -> Result<(), rusqlite::Error> {
    connection.execute(
        statement,
        params![
            operation.id.as_ref(),
            operation.connection_id.as_ref(),
            operation.session_id.as_ref().map(AsRef::as_ref),
            operation.turn_id,
            operation.kind.database_value(),
            operation.subject,
            operation.record_id,
            operation
                .registration
                .map(|registration| registration.epoch),
            operation
                .registration
                .map(|registration| registration.number),
            operation.phase.database_value(),
            operation.outcome,
            bool_to_sqlite(operation.is_unknown),
            operation.processes,
            bool_to_sqlite(operation.acknowledged),
            operation.stop.map(|stop| stop.by.database_value()),
            bool_to_sqlite(operation.stop.is_some_and(|stop| stop.pending)),
            bool_to_sqlite(operation.discarded),
            bool_to_sqlite(operation.told),
            operation.created_at,
            operation.updated_at,
            operation.finished_at,
        ],
    )?;
    Ok(())
}

fn map_row(row: &Row<'_>) -> Result<RemoteOperation, DatabaseError> {
    let flag = |column: &str| row.get::<_, i64>(column).map(|value| value != 0);
    let stop_pending = flag("stop_pending")?;
    let stop = row
        .get::<_, Option<String>>("stop_by")?
        .map(|by| {
            RemoteStopRequester::from_database_value(&by).map(|by| RemoteStop {
                by,
                pending: stop_pending,
            })
        })
        .transpose()?;
    let registration = match (row.get("registered_epoch")?, row.get("registered_number")?) {
        (Some(epoch), Some(number)) => Some(RemoteRegistration { epoch, number }),
        _ => None,
    };
    Ok(RemoteOperation {
        id: RemoteOperationId::new(row.get::<_, String>("id")?),
        connection_id: RemoteConnectionId::new(row.get::<_, String>("connection_id")?),
        session_id: row
            .get::<_, Option<String>>("session_id")?
            .map(SessionId::new),
        turn_id: row.get("turn_id")?,
        kind: RemoteOperationKind::from_database_value(&row.get::<_, String>("kind")?)?,
        subject: row.get("subject")?,
        record_id: row.get("record_id")?,
        registration,
        phase: RemoteOperationPhase::from_database_value(&row.get::<_, String>("phase")?)?,
        outcome: row.get("outcome")?,
        is_unknown: flag("is_unknown")?,
        processes: row.get("processes")?,
        acknowledged: flag("acknowledged")?,
        stop,
        discarded: flag("discarded")?,
        told: flag("told")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
        finished_at: row.get("finished_at")?,
    })
}

#[cfg(test)]
#[path = "remote_operation_tests.rs"]
mod tests;
