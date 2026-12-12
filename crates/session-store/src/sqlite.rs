//! Read-only SQLite access that never disturbs a running agent.
//!
//! OpenCode keeps its database in WAL mode while the CLI is running. Opening that file normally
//! would create `-shm` sidecars and could fail with `SQLITE_BUSY` across a WSL share. The
//! connection here is therefore opened with `immutable=1`, which takes no locks and writes
//! nothing, when there is no pending WAL; otherwise the database and its WAL are copied to a
//! private snapshot directory first, and that directory is removed as soon as the connection
//! closes so a read never leaves a copy of the user's database behind (root ADR D3).

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rusqlite::Connection;

use crate::{MAX_SNAPSHOT_BYTES, SessionStoreError};

/// An open read-only connection plus the temporary snapshot backing it, if one was taken.
///
/// `connection` is declared before `_snapshot` so SQLite closes its file handles before the
/// temporary directory can be removed on drop (required on Windows).
pub(super) struct UntouchedConnection {
    connection: Connection,
    /// Removed when dropped so snapshots never accumulate (root ADR D3).
    _snapshot: Option<tempfile::TempDir>,
}

/// Full consistency fingerprint of a live SQLite database plus its WAL.
///
/// Beyond sizes and modification times, this captures the SQLite main header's change counter
/// (`24..28`) and `version-valid-for` (`92..96`) as well as the 32-byte WAL header's magic
/// (`0..4`), checkpoint sequence (`12..16`), salt-1 (`16..20`), and salt-2 (`20..24`). A
/// checkpoint followed by a WAL restart can preserve `db_len`, `change_counter`, and `wal_len`,
/// so WAL salt and checkpoint sequence are essential to detect lost updates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SnapshotFingerprint {
    pub(super) db_len: u64,
    pub(super) db_modified: Option<SystemTime>,
    pub(super) db_change_counter: u32,
    pub(super) db_version_valid_for: u32,
    pub(super) wal_len: u64,
    pub(super) wal_modified: Option<SystemTime>,
    pub(super) wal_header_len: u8,
    pub(super) wal_magic: u32,
    pub(super) wal_checkpoint_seq: u32,
    pub(super) wal_salt1: u32,
    pub(super) wal_salt2: u32,
}

impl UntouchedConnection {
    /// Opens `path` without taking locks against the live database.
    pub(super) fn open(path: &Path) -> Result<Self, SessionStoreError> {
        let wal_path = wal_path(path);
        let metadata = symlink_checked_metadata(path)?;
        let wal_metadata = match fs::symlink_metadata(&wal_path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(SessionStoreError::UnsupportedLayout { path: wal_path });
            }
            Ok(meta) if meta.file_type().is_file() => Some(meta),
            Ok(_) => None,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(source) => {
                return Err(SessionStoreError::Io {
                    path: wal_path,
                    source,
                });
            }
        };
        let has_wal = wal_metadata.is_some_and(|meta| meta.len() > 0);
        if !has_wal {
            let connection = Self::open_immutable(path, metadata.len())?;
            return Ok(Self {
                connection,
                _snapshot: None,
            });
        }
        Self::open_snapshot(path, &wal_path)
    }

    /// Opens `path` with `immutable=1`: no locking, no shared-memory file.
    ///
    /// A zero-byte file means the agent created the database but has not written its schema
    /// yet, and a file that is not a SQLite database at all is a layout this crate does not
    /// know; both are reported as an unsupported layout so the caller shows the reason
    /// instead of an empty list or a read failure (root ADR D3).
    fn open_immutable(path: &Path, file_len: u64) -> Result<Connection, SessionStoreError> {
        if file_len == 0 {
            return Err(SessionStoreError::UnsupportedLayout {
                path: path.to_path_buf(),
            });
        }
        let uri = sqlite_immutable_uri(path);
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
            .map_err(|source| {
                unsupported_layout_error(path, &source).unwrap_or_else(|| {
                    SessionStoreError::Sqlite {
                        path: path.to_path_buf(),
                        source,
                    }
                })
            })?;
        Ok(connection)
    }

    /// Copies the database and its WAL into a private directory, then opens the copy.
    ///
    /// The private copy is read through this connection only, and its directory is removed when
    /// the connection drops, so no snapshot survives the read that needed it (root ADR D3).
    fn open_snapshot(path: &Path, wal_path: &Path) -> Result<Self, SessionStoreError> {
        let (snapshot, snapshot_db) = take_snapshot(path, wal_path, || {})?;
        Self::open_snapshot_copy(snapshot, &snapshot_db)
    }

    /// Snapshot copy with a test hook between the two file copies, so the consistency guard can
    /// be exercised against a source that changes mid-copy.
    #[cfg(test)]
    pub(super) fn open_snapshot_with_hook(
        path: &Path,
        wal_path: &Path,
        between_copies: impl FnOnce(),
    ) -> Result<Self, SessionStoreError> {
        let (snapshot, snapshot_db) = take_snapshot(path, wal_path, between_copies)?;
        Self::open_snapshot_copy(snapshot, &snapshot_db)
    }

    /// Opens the private copy; the snapshot directory stays owned by the returned connection.
    fn open_snapshot_copy(
        snapshot: tempfile::TempDir,
        snapshot_db: &Path,
    ) -> Result<Self, SessionStoreError> {
        let connection =
            Connection::open(snapshot_db).map_err(|source| SessionStoreError::Sqlite {
                path: snapshot_db.to_path_buf(),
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

    /// Returns the path of the private snapshot database when a snapshot backs this connection,
    /// or `None` when opened directly with `immutable=1`.
    #[cfg(test)]
    pub(super) fn snapshot_db_path(&self) -> Option<&Path> {
        self._snapshot.as_ref().map(tempfile::TempDir::path)
    }
}

/// Copies the live database and its WAL into a private temporary directory and verifies the
/// source fingerprint did not change mid-copy.
///
/// The two copies are not atomic: an external checkpoint or WAL restart between them could mix
/// generations, so both files are fingerprinted before and after and an inconsistent copy is
/// refused instead of served.
fn take_snapshot(
    path: &Path,
    wal_path: &Path,
    between_copies: impl FnOnce(),
) -> Result<(tempfile::TempDir, PathBuf), SessionStoreError> {
    let _ = symlink_checked_metadata(path)?;
    let _ = symlink_checked_metadata(wal_path)?;
    let before = snapshot_fingerprint(path, wal_path)?;
    if before.db_len.saturating_add(before.wal_len) > MAX_SNAPSHOT_BYTES {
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
    between_copies();
    if let Err(source) = fs::copy(wal_path, snapshot.path().join("opencode.db-wal")) {
        // The live agent checkpointed and removed its WAL between the two copies.
        if source.kind() == std::io::ErrorKind::NotFound {
            return Err(SessionStoreError::SnapshotInconsistent {
                path: path.to_path_buf(),
            });
        }
        return Err(SessionStoreError::Io {
            path: wal_path.to_path_buf(),
            source,
        });
    }
    let after = match snapshot_fingerprint(path, wal_path) {
        Ok(after) => after,
        Err(SessionStoreError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            return Err(SessionStoreError::SnapshotInconsistent {
                path: path.to_path_buf(),
            });
        }
        Err(error) => return Err(error),
    };
    if before != after {
        return Err(SessionStoreError::SnapshotInconsistent {
            path: path.to_path_buf(),
        });
    }
    Ok((snapshot, snapshot_db))
}

/// Returns file metadata after verifying `path` is a real regular file and not a symlink.
fn symlink_checked_metadata(path: &Path) -> Result<fs::Metadata, SessionStoreError> {
    let metadata = fs::symlink_metadata(path).map_err(|source| SessionStoreError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let file_type = metadata.file_type();
    if !is_regular_non_symlink(file_type.is_symlink(), file_type.is_file()) {
        return Err(SessionStoreError::UnsupportedLayout {
            path: path.to_path_buf(),
        });
    }
    Ok(metadata)
}

/// Reports whether a `symlink_metadata` entry is a plain regular file (never a symlink).
fn is_regular_non_symlink(is_symlink: bool, is_file: bool) -> bool {
    !is_symlink && is_file
}

/// SQLite names the WAL sidecar by appending `-wal` to the database's own file name, so
/// `opencode.sqlite` keeps `opencode.sqlite-wal`; replacing an extension would miss it.
fn wal_path(database: &Path) -> PathBuf {
    let mut wal = database.as_os_str().to_os_string();
    wal.push("-wal");
    PathBuf::from(wal)
}

/// Maps SQLite's `SQLITE_NOTADB` (the file is not a database) onto `unsupported_layout`.
fn unsupported_layout_error(path: &Path, source: &rusqlite::Error) -> Option<SessionStoreError> {
    match source {
        rusqlite::Error::SqliteFailure(error, _)
            if error.extended_code == rusqlite::ffi::SQLITE_NOTADB =>
        {
            Some(SessionStoreError::UnsupportedLayout {
                path: path.to_path_buf(),
            })
        }
        _ => None,
    }
}

/// Builds a percent-encoded SQLite URI with `mode=ro&immutable=1`.
fn sqlite_immutable_uri(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let encoded = encode_sqlite_uri_path(&raw, cfg!(windows));
    format!("file:{encoded}?mode=ro&immutable=1")
}

/// Encodes a filesystem path for a SQLite `file:` URI per SQLite URI filename rules:
/// `%` -> `%25`, `?` -> `%3F`, `#` -> `%23`. On Windows, backslashes become `/`, the `\\?\`
/// extended-length prefix is stripped, and a UNC path keeps four leading slashes
/// (`file:////server/share/…`): the bundled SQLite build is compiled without
/// `SQLITE_ALLOW_URI_AUTHORITY`, so `file://server/share/…` fails with `invalid uri authority`.
fn encode_sqlite_uri_path(raw: &str, windows: bool) -> String {
    let normalized = if windows {
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            format!("////{}", rest.replace('\\', "/"))
        } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
            rest.replace('\\', "/")
        } else if let Some(rest) = raw.strip_prefix(r"\\") {
            // A plain UNC path must not turn `server` into a URI authority either.
            format!("////{}", rest.replace('\\', "/"))
        } else {
            raw.replace('\\', "/")
        }
    } else {
        raw.to_owned()
    };
    let mut encoded = String::with_capacity(normalized.len());
    for ch in normalized.chars() {
        match ch {
            '%' => encoded.push_str("%25"),
            '?' => encoded.push_str("%3F"),
            '#' => encoded.push_str("%23"),
            other => encoded.push(other),
        }
    }
    encoded
}

/// Reads up to `buf.len()` bytes from `file`, looping past short reads until EOF or full.
fn read_header_bytes(file: &mut fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match file.read(&mut buf[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

/// Reads a big-endian `u32` from `bytes[offset..offset + 4]`.
fn be_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// Computes the full fingerprint of a live database plus its WAL to detect concurrent writes,
/// checkpoints, and WAL restarts while the snapshot copy is taken.
fn snapshot_fingerprint(
    path: &Path,
    wal_path: &Path,
) -> Result<SnapshotFingerprint, SessionStoreError> {
    let mut db_header = [0u8; 100];
    let mut db_file = fs::File::open(path).map_err(|source| SessionStoreError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let db_meta = db_file.metadata().map_err(|source| SessionStoreError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let _ = read_header_bytes(&mut db_file, &mut db_header);

    let mut wal_header = [0u8; 32];
    let mut wal_file = fs::File::open(wal_path).map_err(|source| SessionStoreError::Io {
        path: wal_path.to_path_buf(),
        source,
    })?;
    let wal_meta = wal_file
        .metadata()
        .map_err(|source| SessionStoreError::Io {
            path: wal_path.to_path_buf(),
            source,
        })?;
    let wal_header_len = read_header_bytes(&mut wal_file, &mut wal_header).unwrap_or(0) as u8;

    Ok(SnapshotFingerprint {
        db_len: db_meta.len(),
        db_modified: db_meta.modified().ok(),
        db_change_counter: be_u32(&db_header, 24),
        db_version_valid_for: be_u32(&db_header, 92),
        wal_len: wal_meta.len(),
        wal_modified: wal_meta.modified().ok(),
        wal_header_len,
        wal_magic: be_u32(&wal_header, 0),
        wal_checkpoint_seq: be_u32(&wal_header, 12),
        wal_salt1: be_u32(&wal_header, 16),
        wal_salt2: be_u32(&wal_header, 20),
    })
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

#[cfg(test)]
mod tests {
    use super::{
        UntouchedConnection, encode_sqlite_uri_path, snapshot_fingerprint, table_exists, wal_path,
    };
    use crate::SessionStoreError;
    use pretty_assertions::assert_eq;
    use rusqlite::Connection;

    /// SQLite URI encoding escapes `%`, `?`, and `#` in a single pass and converts backslashes on
    /// Windows while preserving them on POSIX.
    #[test]
    fn percent_encodes_sqlite_uri_paths() {
        assert_eq!(
            encode_sqlite_uri_path("/tmp/a?b#c%20d/opencode.db", /*windows*/ false),
            "/tmp/a%3Fb%23c%2520d/opencode.db"
        );
        // Backslashes are ordinary filename characters on POSIX and must not be rewritten.
        assert_eq!(
            encode_sqlite_uri_path(r"/tmp/dir\name#1/db", /*windows*/ false),
            r"/tmp/dir\name%231/db"
        );
        assert_eq!(
            encode_sqlite_uri_path(r"C:\Users\me\a#b\c%20d\opencode.db", /*windows*/ true),
            "C:/Users/me/a%23b/c%2520d/opencode.db"
        );
        assert_eq!(
            encode_sqlite_uri_path(r"\\?\C:\dir\a#1%2\opencode.db", /*windows*/ true),
            "C:/dir/a%231%252/opencode.db"
        );
    }

    /// A Windows UNC path becomes an authority-free `file:////server/share/…` URI. The bundled
    /// SQLite build rejects `file://server/share/…` with `invalid uri authority: server`, so the
    /// extra slashes are what keeps a network share readable.
    #[test]
    fn encodes_unc_paths_without_a_uri_authority() {
        for raw in [r"\\server\share\a#1\db", r"\\?\UNC\server\share\a#1\db"] {
            let encoded = encode_sqlite_uri_path(raw, /*windows*/ true);
            assert_eq!(encoded, "////server/share/a%231/db", "{raw}");
            assert_eq!(
                format!("file:{encoded}?mode=ro&immutable=1"),
                "file:////server/share/a%231/db?mode=ro&immutable=1",
                "{raw}"
            );
        }
    }

    /// Opening a real SQLite database whose path contains `#` and `%20` succeeds with
    /// `immutable=1` instead of truncating at `#` or misdecoding `%20` as a space.
    #[test]
    fn opens_immutable_database_under_path_with_hash_and_percent() {
        let root = tempfile::tempdir().unwrap();
        let tricky_dir = root.path().join("dir#1").join("sub%20folder");
        std::fs::create_dir_all(&tricky_dir).unwrap();
        let db = tricky_dir.join("open#code%25.db");
        Connection::open(&db)
            .unwrap()
            .execute_batch("CREATE TABLE session_v2 (id TEXT PRIMARY KEY);")
            .unwrap();

        let connection = UntouchedConnection::open(&db).unwrap();
        assert!(
            connection
                .with(|conn| Ok(table_exists(conn, "session_v2")))
                .unwrap()
        );
    }

    /// A checkpoint + WAL restart between the DB copy and the WAL copy changes the WAL header's
    /// checkpoint sequence and salts even when DB size, change counter, and WAL size stay
    /// unchanged. The snapshot guard must detect this and return `SnapshotInconsistent`.
    #[test]
    fn detects_wal_checkpoint_and_restart_with_unchanged_sizes() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("opencode.db");
        let writer = Connection::open(&db).unwrap();
        writer
            .pragma_update(/*schema_name*/ None, "journal_mode", "WAL")
            .unwrap();
        writer
            .execute_batch(
                "CREATE TABLE kv (k INTEGER PRIMARY KEY, v TEXT);
                 INSERT INTO kv VALUES (1, 'initial');
                 PRAGMA wal_checkpoint(TRUNCATE);",
            )
            .unwrap();
        // Write one uncheckpointed WAL transaction (same-sized value so WAL stays 1 frame).
        writer
            .execute("UPDATE kv SET v = 'wal_gen_1' WHERE k = 1", [])
            .unwrap();
        let wal = wal_path(&db);
        let before = snapshot_fingerprint(&db, &wal).unwrap();

        let result = UntouchedConnection::open_snapshot_with_hook(&db, &wal, || {
            // Checkpoint and restart the WAL with another identically sized transaction:
            // DB length, main header change counter, and WAL length stay equal, while WAL
            // checkpoint_seq and salt-1/salt-2 advance.
            writer
                .query_row("PRAGMA wal_checkpoint(RESTART)", [], |_| Ok(()))
                .unwrap();
            writer
                .execute("UPDATE kv SET v = 'wal_gen_2' WHERE k = 1", [])
                .unwrap();
        });
        let after = snapshot_fingerprint(&db, &wal).unwrap();

        assert_eq!(before.db_len, after.db_len);
        assert_eq!(before.db_change_counter, after.db_change_counter);
        assert_eq!(before.wal_len, after.wal_len);
        assert!(
            before.wal_checkpoint_seq != after.wal_checkpoint_seq
                || before.wal_salt1 != after.wal_salt1
                || before.wal_salt2 != after.wal_salt2,
            "checkpoint + restart must rotate WAL checkpoint_seq / salts"
        );
        assert!(matches!(
            result,
            Err(SessionStoreError::SnapshotInconsistent { .. })
        ));
    }

    /// Every read takes its own private snapshot and removes it when the connection drops, so a
    /// run never leaves copies of the user's database in the OS temp directory (root ADR D3).
    #[test]
    fn snapshot_is_private_per_read_and_removed_on_drop() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("opencode.db");
        let writer = Connection::open(&db).unwrap();
        writer
            .pragma_update(/*schema_name*/ None, "journal_mode", "WAL")
            .unwrap();
        writer
            .execute_batch(
                "CREATE TABLE items (id TEXT PRIMARY KEY);
                 PRAGMA wal_checkpoint(TRUNCATE);
                 INSERT INTO items VALUES ('one');",
            )
            .unwrap();

        let first = UntouchedConnection::open(&db).unwrap();
        let first_snapshot = first.snapshot_db_path().expect("snapshot").to_path_buf();
        let count_first: i64 = first
            .with(|conn| {
                conn.query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0))
                    .map_err(|source| SessionStoreError::Sqlite {
                        path: db.clone(),
                        source,
                    })
            })
            .unwrap();
        assert_eq!(count_first, 1);
        drop(first);
        assert!(
            !first_snapshot.exists(),
            "the snapshot must be removed as soon as its connection drops"
        );

        // A second read never reuses a snapshot: it copies the source again, so a WAL write
        // between reads can never be served from a stale copy.
        writer
            .execute("INSERT INTO items VALUES ('two')", [])
            .unwrap();
        let second = UntouchedConnection::open(&db).unwrap();
        let second_snapshot = second.snapshot_db_path().expect("snapshot").to_path_buf();
        assert_ne!(second_snapshot, first_snapshot);
        let count_second: i64 = second
            .with(|conn| {
                conn.query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0))
                    .map_err(|source| SessionStoreError::Sqlite {
                        path: db.clone(),
                        source,
                    })
            })
            .unwrap();
        assert_eq!(count_second, 2);
        drop(second);
        assert!(!second_snapshot.exists());
    }

    /// Symlinked database or WAL files (and non-regular paths) are refused rather than followed
    /// outside the store.
    #[test]
    fn refuses_symlinked_database_and_wal() {
        // Pure check covers the symlink predicate on hosts without symlink creation privilege.
        assert!(super::is_regular_non_symlink(
            /*is_symlink*/ false, /*is_file*/ true
        ));
        assert!(!super::is_regular_non_symlink(
            /*is_symlink*/ true, /*is_file*/ true
        ));
        assert!(!super::is_regular_non_symlink(
            /*is_symlink*/ false, /*is_file*/ false
        ));

        let root = tempfile::tempdir().unwrap();
        // A directory passed where a database file is expected is refused as unsupported layout.
        let dir_as_db = root.path().join("dir.db");
        std::fs::create_dir_all(&dir_as_db).unwrap();
        assert!(matches!(
            UntouchedConnection::open(&dir_as_db),
            Err(SessionStoreError::UnsupportedLayout { .. })
        ));

        let outside = tempfile::tempdir().unwrap();
        let real_db = outside.path().join("real.db");
        Connection::open(&real_db)
            .unwrap()
            .execute_batch("CREATE TABLE session_v2 (id TEXT PRIMARY KEY);")
            .unwrap();

        let link_db = root.path().join("opencode.db");
        if let Err(err) = create_file_symlink(&real_db, &link_db) {
            // Windows without Developer Mode or SeCreateSymbolicLinkPrivilege returns 1314.
            if err.kind() == std::io::ErrorKind::PermissionDenied
                || err.raw_os_error() == Some(1314)
            {
                return;
            }
            panic!("unexpected symlink error: {err}");
        }
        assert!(matches!(
            UntouchedConnection::open(&link_db),
            Err(SessionStoreError::UnsupportedLayout { .. })
        ));

        // Real database next to a symlinked WAL must also be refused.
        let local_db = root.path().join("local.db");
        std::fs::copy(&real_db, &local_db).unwrap();
        let outside_wal = outside.path().join("secret.txt");
        std::fs::write(&outside_wal, b"sensitive").unwrap();
        let link_wal = wal_path(&local_db);
        create_file_symlink(&outside_wal, &link_wal).unwrap();
        assert!(matches!(
            UntouchedConnection::open(&local_db),
            Err(SessionStoreError::UnsupportedLayout { .. })
        ));
    }

    /// Creates a filesystem symlink to `target` at `link` on the current platform.
    fn create_file_symlink(
        target: &std::path::Path,
        link: &std::path::Path,
    ) -> std::io::Result<()> {
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(target, link)
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link)
        }
    }
}
