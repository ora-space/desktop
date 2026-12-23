use ora_domain::{RemoteConnectionId, RemoteMissedCall, SessionId};
use rusqlite::params;

use crate::DatabaseError;
use crate::repository::RepositoryPool;

/// Persists calls on servers that were not carried out and that their agent has to hear about.
#[derive(Clone, Debug)]
pub struct SqliteRemoteMissedCallRepository {
    pool: RepositoryPool,
}

impl SqliteRemoteMissedCallRepository {
    /// Builds the repository from the shared pool.
    pub fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Everything a session's agent has missed, the oldest first.
    pub fn of_session(&self, id: &SessionId) -> Result<Vec<RemoteMissedCall>, DatabaseError> {
        self.pool.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT key, connection_id, tool, subject, missed_at FROM remote_missed_calls
                 WHERE session_id = ?1 ORDER BY missed_at, key",
            )?;
            let calls = statement
                .query_map([id.as_ref()], |row| {
                    Ok(RemoteMissedCall {
                        key: row.get(0)?,
                        connection_id: RemoteConnectionId::new(row.get::<_, String>(1)?),
                        tool: row.get(2)?,
                        subject: row.get(3)?,
                        missed_at: row.get(4)?,
                    })
                })?
                .collect::<Result<_, _>>()?;
            Ok(calls)
        })
    }

    /// Replaces everything a session's agent has missed, in one transaction.
    pub fn replace(&self, id: &SessionId, calls: &[RemoteMissedCall]) -> Result<(), DatabaseError> {
        self.pool.with_connection_mut(|connection| {
            let transaction = connection.transaction()?;
            transaction.execute(
                "DELETE FROM remote_missed_calls WHERE session_id = ?1",
                [id.as_ref()],
            )?;
            for call in calls {
                transaction.execute(
                    "INSERT INTO remote_missed_calls
                         (session_id, key, connection_id, tool, subject, missed_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        id.as_ref(),
                        call.key,
                        call.connection_id.as_ref(),
                        call.tool,
                        call.subject,
                        call.missed_at
                    ],
                )?;
            }
            transaction.commit()?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::test_clock::TestClock;
    use crate::{DatabaseBootstrapper, DatabaseLocation, default_migration_catalog};

    fn call(key: &str, missed_at: i64) -> RemoteMissedCall {
        RemoteMissedCall {
            key: key.to_owned(),
            connection_id: RemoteConnectionId::new("c1"),
            tool: "remote_read".to_owned(),
            subject: "/srv/app/main.rs".to_owned(),
            missed_at,
        }
    }

    #[test]
    fn each_session_has_its_own_calls() {
        let pool = ora_logging::with_trace_logging(|| {
            DatabaseBootstrapper::new(TestClock::new(1))
                .bootstrap_repository_pool(
                    &DatabaseLocation::InMemory,
                    &default_migration_catalog().expect("catalog"),
                )
                .expect("database")
        });
        let repository = SqliteRemoteMissedCallRepository::new(pool);
        let (one, other) = (SessionId::new("s1"), SessionId::new("s2"));
        repository
            .replace(&one, &[call("b", 2), call("a", 3)])
            .expect("store");
        repository.replace(&other, &[call("a", 1)]).expect("store");
        repository.replace(&one, &[call("a", 3)]).expect("store");
        assert_eq!(repository.of_session(&one).expect("load"), [call("a", 3)]);
        assert_eq!(repository.of_session(&other).expect("load"), [call("a", 1)]);
        repository.replace(&other, &[]).expect("store");
        assert_eq!(repository.of_session(&other).expect("load"), []);
    }
}
