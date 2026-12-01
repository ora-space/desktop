//! Read-only SQLite access that never disturbs a running agent.
//!
//! OpenCode keeps its database in WAL mode while the CLI is running. Opening that file normally
//! would create `-shm` sidecars and could fail with `SQLITE_BUSY` across a WSL share. The
//! connection here is therefore opened with `immutable=1`, which takes no locks and writes
//! nothing, when there is no pending WAL; otherwise the database and its WAL are copied to a
//! private snapshot directory first.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::{MAX_SNAPSHOT_BYTES, SessionStoreError};

/// An open read-only connection plus the temporary snapshot backing it, if one was taken.
pub(super) struct UntouchedConnection {
    connection: Connection,
    /// Removed when dropped so snapshots never accumulate.
    _snapshot: Option<tempfile::TempDir>,
}

impl UntouchedConnection {
    /// Opens `path` without taking locks against the live database.
    pub(super) fn open(path: &Path) -> Result<Self, SessionStoreError> {
        // SQLite's WAL sidecar is named after the database's own file name.
        let wal_path = PathBuf::from(path).with_extension("db-wal");
        let metadata = fs::metadata(path).map_err(|source| SessionStoreError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let has_wal = wal_path.metadata().is_ok_and(|meta| meta.len() > 0);
        if !has_wal {
            let connection = Self::open_immutable(path, metadata.len())?;
            return Ok(Self {
                connection,
                _snapshot: None,
            });
        }
        Self::open_snapshot(path, &wal_path)
    }

    /// Opens the database with `immutable=1`: no locking, no shared-memory file.
    ///
    /// A zero-byte file means the agent created the database but has not written its schema
    /// yet; SQLite cannot open that as a database, so it is reported as an unsupported layout
    /// and the caller shows no sessions instead of an error.
    fn open_immutable(path: &Path, file_len: u64) -> Result<Connection, SessionStoreError> {
        if file_len == 0 {
            return Err(SessionStoreError::UnsupportedLayout {
                path: path.to_path_buf(),
            });
        }
        let uri = format!("file:{}?mode=ro&immutable=1", path.display());
        let connection = Connection::open_with_flags(
            &uri,
            rusqlite::OpenFlags::SQLITE_OPEN_URI | rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(|source| SessionStoreError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
        // Opening is lazy; probe the schema so a malformed file fails here, where the caller
        // can treat it as "nothing to read yet".
        connection
            .query_row("SELECT COUNT(*) FROM sqlite_master", [], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(|source| SessionStoreError::Sqlite {
                path: path.to_path_buf(),
                source,
            })?;
        Ok(connection)
    }

    /// Copies the database and its WAL into a private directory, then opens the copy.
    ///
    /// The combined size is capped (root ADR D6): an oversized store is refused without
    /// copying or opening anything, so a huge live database can never stall the browser.
    fn open_snapshot(path: &Path, wal_path: &Path) -> Result<Self, SessionStoreError> {
        let db_len = fs::metadata(path)
            .map_err(|source| SessionStoreError::Io {
                path: path.to_path_buf(),
                source,
            })?
            .len();
        let wal_len = wal_path
            .metadata()
            .map_err(|source| SessionStoreError::Io {
                path: wal_path.to_path_buf(),
                source,
            })?
            .len();
        if db_len.saturating_add(wal_len) > MAX_SNAPSHOT_BYTES {
            return Err(SessionStoreError::StoreTooLarge {
                path: path.to_path_buf(),
                limit_bytes: MAX_SNAPSHOT_BYTES,
            });
        }
        let snapshot = tempfile::tempdir().map_err(|source| SessionStoreError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let snapshot_db = snapshot.path().join("opencode.db");
        fs::copy(path, &snapshot_db).map_err(|source| SessionStoreError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        fs::copy(wal_path, snapshot.path().join("opencode.db-wal")).map_err(|source| {
            SessionStoreError::Io {
                path: wal_path.to_path_buf(),
                source,
            }
        })?;
        let connection =
            Connection::open(&snapshot_db).map_err(|source| SessionStoreError::Sqlite {
                path: snapshot_db.clone(),
                source,
            })?;
        Ok(Self {
            connection,
            _snapshot: Some(snapshot),
        })
    }

    /// Runs a closure with the read-only connection.
    pub(super) fn with<T>(
        &self,
        operation: impl FnOnce(&Connection) -> Result<T, SessionStoreError>,
    ) -> Result<T, SessionStoreError> {
        operation(&self.connection)
    }
}

/// Reports whether a table exists, used to tell OpenCode 1.x and 2.x layouts apart.
pub(super) fn table_exists(connection: &Connection, name: &str) -> bool {
    connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |row| row.get::<_, i64>(0),
        )
        .is_ok_and(|count| count > 0)
}
