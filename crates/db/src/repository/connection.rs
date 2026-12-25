use std::time::Duration;

use r2d2::{ManageConnection, Pool};
use rusqlite::Connection;

use crate::{DatabaseError, DatabaseLocation};

const BUSY_TIMEOUT_MILLIS: u64 = 5_000;

/// Shares configured SQLite connections across repository adapters.
#[derive(Clone, Debug)]
pub struct RepositoryPool {
    inner: Pool<SqliteConnectionManager>,
}

impl RepositoryPool {
    /// Builds a repository pool for the selected SQLite storage mode.
    pub fn new(location: &DatabaseLocation) -> Result<Self, DatabaseError> {
        let manager = SqliteConnectionManager::new(location.clone());
        let builder = Pool::builder();
        // SQLite's anonymous in-memory databases belong to one connection. A single pooled
        // connection preserves the schema and data while still exercising the repository pool.
        let inner = if matches!(location, DatabaseLocation::InMemory) {
            builder.max_size(1).build(manager)?
        } else {
            builder.build(manager)?
        };

        Ok(Self { inner })
    }

    /// Holds a real pooled connection while a test controls when contention ends.
    #[cfg(feature = "test-support")]
    pub fn with_held_connection<T>(
        &self,
        operation: impl FnOnce() -> T,
    ) -> Result<T, DatabaseError> {
        self.with_connection(|_connection| Ok(operation()))
    }

    /// Records attempted table/column reads on this thread while a synchronous test operation runs.
    #[cfg(feature = "test-support")]
    pub fn observe_reads<T>(operation: impl FnOnce() -> T) -> (T, Vec<(String, String)>) {
        READ_ATTEMPTS.with(|attempts| {
            assert!(attempts.borrow().is_none(), "nested SQL read observation");
            *attempts.borrow_mut() = Some(Vec::new());
        });
        let guard = ReadObservation;
        let output = operation();
        let reads = READ_ATTEMPTS.with(|attempts| attempts.borrow_mut().take().unwrap_or_default());
        drop(guard);
        (output, reads)
    }

    /// Runs `operation` on this thread while invoking `hook` once when `table` is first read.
    #[cfg(feature = "test-support")]
    pub fn with_read_hook<T>(
        table: &'static str,
        hook: impl FnOnce() + 'static,
        operation: impl FnOnce() -> T,
    ) -> T {
        READ_HOOK.with(|slot| {
            assert!(slot.borrow().is_none(), "nested SQL read hook");
            *slot.borrow_mut() = Some((table, Box::new(hook)));
        });
        let guard = ReadHook;
        let output = operation();
        drop(guard);
        output
    }

    /// Runs one repository operation with a configured pooled SQLite connection.
    pub(crate) fn with_connection<T>(
        &self,
        operation: impl FnOnce(&Connection) -> Result<T, crate::DatabaseError>,
    ) -> Result<T, DatabaseError> {
        let connection = self.inner.get()?;

        #[cfg(feature = "test-support")]
        let observing = install_read_authorizer(&connection)?;
        let result = operation(&connection);
        #[cfg(feature = "test-support")]
        if observing {
            clear_read_authorizer(&connection)?;
        }
        result
    }

    /// Runs one repository operation that requires exclusive access to a pooled connection.
    ///
    /// Explicit transactions use a mutable borrow so rusqlite can reject nested transactions
    /// at compile time instead of relying on SQLite to detect them at runtime.
    pub(crate) fn with_connection_mut<T>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T, crate::DatabaseError>,
    ) -> Result<T, DatabaseError> {
        let mut connection = self.inner.get()?;

        #[cfg(feature = "test-support")]
        let observing = install_read_authorizer(&connection)?;
        let result = operation(&mut connection);
        #[cfg(feature = "test-support")]
        if observing {
            clear_read_authorizer(&connection)?;
        }
        result
    }
}

#[cfg(feature = "test-support")]
type ReadHookEntry = (&'static str, Box<dyn FnOnce()>);

#[cfg(feature = "test-support")]
thread_local! {
    static READ_ATTEMPTS: std::cell::RefCell<Option<Vec<(String, String)>>> = const { std::cell::RefCell::new(None) };
    static READ_HOOK: std::cell::RefCell<Option<ReadHookEntry>> = const { std::cell::RefCell::new(None) };
}

#[cfg(feature = "test-support")]
struct ReadObservation;

#[cfg(feature = "test-support")]
impl Drop for ReadObservation {
    fn drop(&mut self) {
        READ_ATTEMPTS.with(|attempts| {
            attempts.borrow_mut().take();
        });
    }
}

#[cfg(feature = "test-support")]
struct ReadHook;

#[cfg(feature = "test-support")]
impl Drop for ReadHook {
    fn drop(&mut self) {
        READ_HOOK.with(|slot| {
            slot.borrow_mut().take();
        });
    }
}

/// Reauthorize prepared statements on every observed checkout, including cached statements.
#[cfg(feature = "test-support")]
fn install_read_authorizer(connection: &Connection) -> rusqlite::Result<bool> {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    let observing = READ_ATTEMPTS.with(|attempts| attempts.borrow().is_some());
    let hook_armed = READ_HOOK.with(|hook| hook.borrow().is_some());
    if observing || hook_armed {
        connection.authorizer(Some(|context: AuthContext<'_>| {
            if let AuthAction::Read {
                table_name,
                column_name,
            } = context.action
            {
                if READ_ATTEMPTS.with(|attempts| attempts.borrow().is_some()) {
                    READ_ATTEMPTS.with(|attempts| {
                        if let Some(reads) = attempts.borrow_mut().as_mut() {
                            reads.push((table_name.to_owned(), column_name.to_owned()));
                        }
                    });
                }
                let hook = READ_HOOK.with(|slot| {
                    let matches = slot
                        .borrow()
                        .as_ref()
                        .is_some_and(|(table, _)| *table == table_name);
                    if matches {
                        slot.borrow_mut().take().map(|(_, hook)| hook)
                    } else {
                        None
                    }
                });
                if let Some(hook) = hook {
                    hook();
                }
            }
            Authorization::Allow
        }))?;
    }
    Ok(observing || hook_armed)
}

/// Removes the observer before returning the connection to the shared pool.
#[cfg(feature = "test-support")]
fn clear_read_authorizer(connection: &Connection) -> rusqlite::Result<()> {
    connection
        .authorizer(None::<fn(rusqlite::hooks::AuthContext<'_>) -> rusqlite::hooks::Authorization>)
}

/// Opens and validates SQLite connections for the repository pool.
#[derive(Clone, Debug)]
struct SqliteConnectionManager {
    location: DatabaseLocation,
}

impl SqliteConnectionManager {
    /// Captures the SQLite location used for pooled connections.
    fn new(location: DatabaseLocation) -> Self {
        Self { location }
    }
}

impl ManageConnection for SqliteConnectionManager {
    type Connection = Connection;
    type Error = rusqlite::Error;

    /// Opens a SQLite connection and applies the shared repository PRAGMAs.
    fn connect(&self) -> Result<Self::Connection, Self::Error> {
        let connection = self.location.open()?;

        configure_repository_connection(&connection)?;

        Ok(connection)
    }

    /// Verifies pooled SQLite connections can still execute a trivial query.
    fn is_valid(&self, connection: &mut Self::Connection) -> Result<(), Self::Error> {
        connection.execute_batch("SELECT 1;")
    }

    /// Treats pooled SQLite connections as healthy unless checkout already failed.
    fn has_broken(&self, _connection: &mut Self::Connection) -> bool {
        false
    }
}

/// Applies the SQLite runtime settings required by the repository adapters.
fn configure_repository_connection(connection: &Connection) -> Result<(), rusqlite::Error> {
    // These PRAGMAs are centralized here so every pooled connection uses the same
    // concurrency and durability profile instead of relying on repository call sites.
    // The pool opens connections concurrently. WAL locks are taken while applying
    // journal_mode, so the busy handler has to be installed first or a peer's
    // recovery lock fails the open instead of waiting.
    connection.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MILLIS))?;
    connection.pragma_update(/*schema_name*/ None, "journal_mode", "WAL")?;
    // WAL defers durability decisions to the `synchronous` setting: with NORMAL a
    // COMMIT only appends write-ahead frames to the OS page cache, so a power cut
    // rolls the database back to the last WAL sync — which, because auto-checkpoint
    // rarely triggers at Ora's write volume and the WAL is only reset on a clean
    // close, can span the whole session. Users experienced exactly that as projects
    // disappearing from the sidebar and every task/worktree of the surviving
    // projects vanishing after a power outage. FULL makes each COMMIT fsync the WAL
    // before reporting success, so power loss can lose at most the in-flight
    // transaction, never acknowledged writes. This matches the durability policy
    // every other SQLite owner in the workspace (node-db and controller) already
    // applies.
    connection.pragma_update(/*schema_name*/ None, "synchronous", "FULL")?;
    connection.pragma_update(/*schema_name*/ None, "foreign_keys", "ON")?;

    Ok(())
}

/// Encodes a Rust boolean into the integer representation used by the schema.
pub(crate) fn bool_to_sqlite(value: bool) -> i64 {
    i64::from(value)
}
