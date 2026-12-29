use crate::{Backend, test_backend::backend_paths};
use ora_application::SessionRepository;
use ora_contracts::{
    CreateProjectRequest, GetSessionRequest, ListWorkspacesRequest, SessionSourceRange,
};
use ora_db::{
    DatabaseBootstrapper, DatabaseLocation, RepositoryPool, SqliteSessionRepository,
    default_migration_catalog,
};
use ora_domain::{
    AgentRef, AuditFields, Session, SessionForkKind, SessionForkMode, SessionId, SessionLineage,
    SessionMcpSelection, WorkspaceId,
};
use ora_history::history_path;
use pretty_assertions::assert_eq;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const COMMITTED_BRANCH: &str = "aaaaaaaa-1111-4111-8111-111111111111";
const COMMITTED_PLAIN: &str = "11111111-1111-4111-8111-111111111111";
const ORPHAN_BRANCH: &str = "bbbbbbbb-2222-4222-8222-222222222222";
const ORPHAN_TEMP: &str = "cccccccc-3333-4333-8333-333333333333";
const DELETED_BRANCH: &str = "dddddddd-4444-4444-8444-444444444444";
const UNMARKED_ORPHAN: &str = "eeeeeeee-5555-4555-8555-555555555555";
const OLDER_DATABASE_SESSION: &str = "12121212-1212-4212-8212-121212121212";
const NEWER_DATABASE_SESSION: &str = "23232323-2323-4232-8232-232323232323";

struct Fixture {
    _temporary: TempDir,
    app_data: PathBuf,
    home: PathBuf,
    workspace_id: String,
}

fn new_fixture_paths() -> (TempDir, PathBuf, PathBuf) {
    let temporary = TempDir::new().expect("create backend fixture");
    let app_data = temporary.path().join("app-data");
    let home = temporary.path().join("ora-home");
    fs::create_dir_all(&app_data).expect("create app data directory");
    fs::create_dir_all(&home).expect("create home directory");
    (temporary, app_data, home)
}

fn seed_backend() -> Fixture {
    let (temporary, app_data, home) = new_fixture_paths();
    let repository = temporary.path().join("repository");
    fs::create_dir_all(&repository).expect("create project checkout");
    let backend = Backend::open(backend_paths(&app_data, &home)).expect("open seed backend");
    backend
        .projects()
        .create(CreateProjectRequest {
            name: "Branch cleanup".to_string(),
            main_workspace_path: repository.to_string_lossy().into_owned(),
        })
        .expect("create project");
    let workspace_id = backend
        .workspaces()
        .list(ListWorkspacesRequest {})
        .expect("list workspaces")
        .workspaces
        .remove(0)
        .id;
    drop(backend);
    Fixture {
        _temporary: temporary,
        app_data,
        home,
        workspace_id,
    }
}

/// Creates the latest schema and one workspace row without starting a full backend composition,
/// so the database file can be moved or replaced before the restart under test.
fn seed_workspace_database(app_data: &Path) -> String {
    drop(bootstrap_pool(app_data));
    let database_path = app_data.join("ora.sqlite3");
    let connection = rusqlite::Connection::open(&database_path).expect("open migrated database");
    connection
        .execute_batch(
            "INSERT INTO projects (id, name, created_at, updated_at, is_deleted) \
                 VALUES ('project-1', 'Branch cleanup', 1, 1, 0); \
             INSERT INTO workspace_locations (id, location_kind, locator_version, locator_json, created_at, updated_at) \
                 VALUES ('location-1', 'local_filesystem', 1, '{}', 1, 1); \
             INSERT INTO workspaces (id, project_id, workspace_kind, location_id, lifecycle, created_at, updated_at, is_deleted) \
                 VALUES ('workspace-1', 'project-1', 'main', 'location-1', 'active', 1, 1, 0);",
        )
        .expect("insert workspace fixture");
    drop(connection);
    "workspace-1".to_string()
}

fn bootstrap_pool(app_data: &Path) -> RepositoryPool {
    let database_path = app_data.join("ora.sqlite3");
    DatabaseBootstrapper::system()
        .bootstrap_repository_pool(
            &DatabaseLocation::path(&database_path),
            &default_migration_catalog().expect("migration catalog"),
        )
        .expect("open fixture repository")
}

fn plain_session(id: &str, workspace_id: &str) -> Session {
    Session::new(
        SessionId::new(id),
        WorkspaceId::new(workspace_id.to_string()),
        AgentRef::parse("official/ora-space.fixture").expect("agent ref"),
        format!("provider-{id}"),
        ora_domain::SessionStatus::Stopped,
        SessionMcpSelection::Automatic,
        AuditFields::new(1, 1, false),
    )
}

fn write_history(path: &Path) {
    fs::create_dir_all(path.parent().expect("history parent")).expect("create history shard");
    fs::write(path, b"{\"type\":\"meta\"}\n").expect("write history fixture");
}

fn pending_path(root: &Path, session_id: &str) -> PathBuf {
    history_path(root, session_id)
        .expect("derived history path")
        .with_extension("jsonl.pending")
}

/// Removes SQLite WAL sidecars so a moved or replaced database is not replayed from stale state.
fn remove_sqlite_sidecars(database_path: &Path) {
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = database_path.as_os_str().to_os_string();
        sidecar.push(suffix);
        match fs::remove_file(PathBuf::from(sidecar)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("failed to remove SQLite sidecar: {error}"),
        }
    }
}

/// Startup removes interrupted pending branch artifacts while preserving committed histories.
#[test]
fn startup_removes_interrupted_branch_artifacts_and_keeps_committed_snapshots() {
    ora_logging::with_trace_logging(|| {
        let fixture = seed_backend();
        let pool = bootstrap_pool(&fixture.app_data);
        let sessions = SqliteSessionRepository::new(pool);
        let committed_branch =
            plain_session(COMMITTED_BRANCH, &fixture.workspace_id).with_lineage(SessionLineage {
                fork_turn: None,
                title_turn: None,
                root_session_id: COMMITTED_BRANCH.to_string(),
                parent_session_id: "parent-session".to_string(),
                fork_from_seq: 4,
                cutoff_seq: 4,
                fork_mode: SessionForkMode::TranscriptRebuild,
                fork_kind: SessionForkKind::AfterTurn,
                source_ranges: vec![ora_domain::SessionSourceRange {
                    source_session_id: "parent-session".to_string(),
                    start_seq: 1,
                    end_seq: 4,
                }],
            });
        sessions
            .create_session(committed_branch)
            .expect("insert committed branch row");
        sessions
            .create_session(plain_session(COMMITTED_PLAIN, &fixture.workspace_id))
            .expect("insert committed plain row");
        let deleted = sessions
            .create_session(plain_session(DELETED_BRANCH, &fixture.workspace_id))
            .expect("insert deleted session row");
        assert!(
            sessions
                .soft_delete_session(&deleted.id, 2)
                .expect("soft delete session")
        );
        drop(sessions);

        let sessions_root = fixture.app_data.join("sessions");
        let committed = history_path(&sessions_root, COMMITTED_BRANCH).expect("committed path");
        let committed_marker = pending_path(&sessions_root, COMMITTED_BRANCH);
        let committed_plain =
            history_path(&sessions_root, COMMITTED_PLAIN).expect("committed plain path");
        let orphan = history_path(&sessions_root, ORPHAN_BRANCH).expect("orphan path");
        let orphan_marker = pending_path(&sessions_root, ORPHAN_BRANCH);
        let orphan_temp = history_path(&sessions_root, ORPHAN_TEMP)
            .expect("orphan temp path")
            .with_extension("jsonl.tmp");
        let deleted_path = history_path(&sessions_root, DELETED_BRANCH).expect("deleted path");
        let unmarked_orphan =
            history_path(&sessions_root, UNMARKED_ORPHAN).expect("unmarked orphan path");
        let baseline = sessions_root
            .join("node-baselines")
            .join("aa")
            .join("bb")
            .join("keep.jsonl");
        for path in [
            &committed,
            &committed_marker,
            &committed_plain,
            &orphan,
            &orphan_marker,
            &orphan_temp,
            &deleted_path,
            &unmarked_orphan,
            &baseline,
        ] {
            write_history(path);
        }
        let committed_before = fs::read(&committed).expect("read committed snapshot");

        let restarted =
            Backend::open(backend_paths(&fixture.app_data, &fixture.home)).expect("reopen backend");

        assert_eq!(
            fs::read(&committed).expect("committed snapshot survives restart"),
            committed_before
        );
        assert!(
            !committed_marker.exists(),
            "stale marker after commit must be removed"
        );
        assert!(
            committed_plain.is_file(),
            "committed history without a marker must survive"
        );
        assert!(!orphan.exists(), "pending snapshot must be removed");
        assert!(
            !orphan_marker.exists(),
            "pending marker must be removed with its snapshot"
        );
        assert!(!orphan_temp.exists(), "orphan staging file must be removed");
        assert!(
            deleted_path.is_file(),
            "history without a pending marker must survive even when its session row is not visible"
        );
        assert!(
            unmarked_orphan.is_file(),
            "history without a pending marker must never be removed"
        );
        assert!(
            baseline.is_file(),
            "unrelated sessions-root files must survive"
        );
        let branch = restarted
            .sessions()
            .get(GetSessionRequest {
                session_id: COMMITTED_BRANCH.to_string(),
            })
            .expect("committed branch survives restart")
            .session;
        assert_eq!(branch.parent_session_id.as_deref(), Some("parent-session"));
        assert_eq!(
            branch.source_ranges,
            vec![SessionSourceRange {
                source_session_id: "parent-session".to_string(),
                start_seq: 1,
                end_seq: 4,
            }]
        );
    });
}

/// A missing database must not be mistaken for proof that every history file is uncommitted.
#[test]
fn startup_keeps_committed_history_when_database_is_moved_away() {
    ora_logging::with_trace_logging(|| {
        let (_temporary, app_data, home) = new_fixture_paths();
        let workspace_id = seed_workspace_database(&app_data);
        {
            let pool = bootstrap_pool(&app_data);
            let sessions = SqliteSessionRepository::new(pool);
            sessions
                .create_session(plain_session(COMMITTED_PLAIN, &workspace_id))
                .expect("insert session row");
        }
        let sessions_root = app_data.join("sessions");
        let history = history_path(&sessions_root, COMMITTED_PLAIN).expect("history path");
        write_history(&history);

        let database_path = app_data.join("ora.sqlite3");
        let moved_database = app_data.join("ora.sqlite3.moved");
        fs::rename(&database_path, &moved_database).expect("move database away");
        remove_sqlite_sidecars(&database_path);

        let _restarted = Backend::open(backend_paths(&app_data, &home))
            .expect("reopen backend without database");

        assert!(
            history.is_file(),
            "history must survive reopening after the database is moved away"
        );
    });
}

/// Restoring an older database backup must not delete histories created after that backup.
#[test]
fn startup_keeps_newer_history_when_database_is_replaced_by_older_copy() {
    ora_logging::with_trace_logging(|| {
        let (_temporary, app_data, home) = new_fixture_paths();
        let workspace_id = seed_workspace_database(&app_data);
        let database_path = app_data.join("ora.sqlite3");
        {
            let pool = bootstrap_pool(&app_data);
            let sessions = SqliteSessionRepository::new(pool);
            sessions
                .create_session(plain_session(OLDER_DATABASE_SESSION, &workspace_id))
                .expect("insert older database session row");
        }
        let backup_path = app_data.join("older.sqlite3");
        let backup_target = backup_path.to_string_lossy().into_owned();
        let connection = rusqlite::Connection::open(&database_path).expect("open database");
        connection
            .execute("VACUUM INTO ?1", [backup_target])
            .expect("snapshot older database");
        drop(connection);
        {
            let pool = bootstrap_pool(&app_data);
            let sessions = SqliteSessionRepository::new(pool);
            sessions
                .create_session(plain_session(NEWER_DATABASE_SESSION, &workspace_id))
                .expect("insert newer database session row");
        }
        let sessions_root = app_data.join("sessions");
        let older_history =
            history_path(&sessions_root, OLDER_DATABASE_SESSION).expect("older history path");
        let newer_history =
            history_path(&sessions_root, NEWER_DATABASE_SESSION).expect("newer history path");
        write_history(&older_history);
        write_history(&newer_history);

        fs::remove_file(&database_path).expect("remove current database");
        remove_sqlite_sidecars(&database_path);
        fs::rename(&backup_path, &database_path).expect("restore older database");
        remove_sqlite_sidecars(&database_path);

        let _restarted = Backend::open(backend_paths(&app_data, &home))
            .expect("reopen backend with older database");

        assert!(
            older_history.is_file(),
            "older database history must survive"
        );
        assert!(
            newer_history.is_file(),
            "history created after the backup must survive restoring the older database"
        );
    });
}

/// If the visible session set cannot be read, cleanup must not delete any artifact.
#[test]
fn startup_removes_nothing_when_sessions_cannot_be_read() {
    ora_logging::with_trace_logging(|| {
        let temporary = TempDir::new().expect("create fixture");
        let sessions_root = temporary.path().join("sessions");
        let orphan = history_path(&sessions_root, ORPHAN_BRANCH).expect("orphan path");
        let marker = pending_path(&sessions_root, ORPHAN_BRANCH);
        write_history(&orphan);
        write_history(&marker);
        let database_path = temporary.path().join("unreadable.sqlite3");
        drop(rusqlite::Connection::open(&database_path).expect("create empty database"));
        let pool = RepositoryPool::new(&DatabaseLocation::path(&database_path)).expect("open pool");

        crate::session_history::cleanup_uncommitted_session_history(&pool, &sessions_root);

        assert!(
            orphan.is_file(),
            "pending snapshot must survive when sessions cannot be read"
        );
        assert!(
            marker.is_file(),
            "pending marker must survive when sessions cannot be read"
        );
    });
}

#[test]
fn startup_retries_failed_entry_cleanup_after_commit() {
    ora_logging::with_trace_logging(|| {
        let fixture = seed_backend();
        let root = fixture.app_data.join("sessions");
        let path = history_path(&root, DELETED_BRANCH).unwrap();
        let repo = SqliteSessionRepository::new(bootstrap_pool(&fixture.app_data));
        repo.create_session(plain_session(DELETED_BRANCH, &fixture.workspace_id))
            .unwrap();
        assert!(
            repo.delete_versions(DELETED_BRANCH, &[(DELETED_BRANCH.to_string(), false)], 2)
                .unwrap()
        );
        drop(repo);
        // A directory at the file path makes file removal fail even as root.
        fs::create_dir_all(&path).unwrap();
        let pool = bootstrap_pool(&fixture.app_data);
        crate::session_history::cleanup_uncommitted_session_history(&pool, &root);
        assert_eq!(
            SqliteSessionRepository::new(pool)
                .pending_history_cleanup()
                .unwrap(),
            vec![DELETED_BRANCH.to_string()]
        );
        fs::remove_dir(&path).unwrap();
        write_history(&path);
        let pool = bootstrap_pool(&fixture.app_data);
        crate::session_history::cleanup_uncommitted_session_history(&pool, &root);
        assert!(!path.exists());
        assert!(
            SqliteSessionRepository::new(pool)
                .pending_history_cleanup()
                .unwrap()
                .is_empty()
        );
    });
}
