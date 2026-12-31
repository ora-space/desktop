use crate::{
    DatabaseError, SystemTimestampSource, default_migration_catalog,
    migration::reconcile_database_versions,
};
use rusqlite::Connection;
use tempfile::TempDir;

/// Build the task-era schema without copying any personal session data.
fn fixture(dir: &TempDir) -> Connection {
    let db = Connection::open(dir.path().join("ora.sqlite3")).unwrap();
    db.execute_batch("
        PRAGMA foreign_keys=ON;
        CREATE TABLE migrations(version TEXT PRIMARY KEY,executed_at INTEGER NOT NULL);
        CREATE TABLE projects(id,name,root_path,created_at,updated_at,is_deleted);
        CREATE TABLE tasks(id,project_id,title,status,worktree_id,created_at,updated_at,is_deleted,type,workflow_run_id);
        CREATE TABLE worktrees(id,task_id,branch_name,is_active,created_at,updated_at,is_deleted,base_commit_id);
        CREATE TABLE sessions(id,task_id,agent_cli,agent_session_id,status,created_at,updated_at,is_deleted,history_degraded_reason,title);
        CREATE TABLE agents(id,name,description,created_at,updated_at,is_deleted,content);
        CREATE TABLE skills(id,name,description,created_at,updated_at,is_deleted);
        CREATE TABLE workflows(id,name,published_snapshot_id,created_at,updated_at,is_deleted);
        CREATE TABLE workflow_snapshots(id,workflow_id,version,graph,created_at,updated_at,is_deleted);
        CREATE UNIQUE INDEX workflow_snapshots_active_version_unique ON workflow_snapshots(workflow_id,version);
        CREATE TABLE workflow_runs(id,workflow_id,snapshot_id,run_status,state,input,output,error,payload,started_at,finished_at,created_at,updated_at,is_deleted);
        CREATE INDEX idx_workflow_runs_workflow ON workflow_runs(workflow_id);
        CREATE TABLE workflow_node_runs(id,run_id,node_id,node_type,session_id,status,input,output,error,payload,started_at,finished_at,created_at,updated_at,is_deleted);
        CREATE INDEX idx_workflow_node_runs_run ON workflow_node_runs(run_id);
        INSERT INTO projects VALUES ('p','project','/repo',1,2,0);
        INSERT INTO tasks VALUES ('00000000-0000-0000-0000-000000000001','p','title',0,'w',1,2,0,1,'run');
        INSERT INTO worktrees SELECT 'w',id,'branch',1,1,2,0,NULL FROM tasks;
        INSERT INTO sessions SELECT 's',id,'provider','remote',1,1,2,0,NULL,NULL FROM tasks;
        INSERT INTO workflows VALUES ('flow','workflow','snapshot',1,2,0);
        INSERT INTO workflow_snapshots VALUES ('snapshot','flow','1','{}',1,2,0);
        INSERT INTO workflow_runs VALUES ('run','flow','snapshot',2,'{}',NULL,NULL,NULL,NULL,1,2,1,2,0);
        INSERT INTO workflow_node_runs VALUES ('node','run','agent','agent','s',2,NULL,NULL,NULL,NULL,1,2,1,2,0);
    ").unwrap();
    for i in 1..=9 {
        db.execute("INSERT INTO migrations VALUES (?,1)", [format!("{i:04}")])
            .unwrap();
    }
    db
}

/// Reopening must not duplicate sessions or detach a node from its scope.
#[test]
fn preserves_history_on_upgrade_and_reopen() {
    let dir = TempDir::new().unwrap();
    let mut db = fixture(&dir);
    let catalog = default_migration_catalog().unwrap();
    for _ in 0..2 {
        reconcile_database_versions(&mut db, &catalog, &SystemTimestampSource).unwrap();
        let n: i64 = db
            .query_row(
                "SELECT count(*) FROM sessions s JOIN workflow_node_runs n ON n.session_id=s.id
            JOIN workflow_runs r ON r.id=n.run_id AND r.workspace_id=s.workspace_id
            JOIN workflow_run_root_scopes q ON q.scope_id=n.scope_id AND q.run_id=r.id
            JOIN tasks t ON t.workspace_id=s.workspace_id WHERE t.title='title' AND s.id='s'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }
}

/// A failed projection must leave the legacy database intact for recovery.
#[test]
fn rolls_back_invalid_projection_and_rejects_unknown_versions() {
    let dir = TempDir::new().unwrap();
    let mut db = fixture(&dir);
    let catalog = default_migration_catalog().unwrap();
    db.execute("UPDATE sessions SET agent_cli=NULL", [])
        .unwrap();
    assert!(reconcile_database_versions(&mut db, &catalog, &SystemTimestampSource).is_err());
    assert!(db.prepare("SELECT task_id FROM sessions").is_ok());
    assert!(db.prepare("SELECT * FROM legacy_task_sessions").is_err());
    db.execute("INSERT INTO migrations VALUES ('0010',1)", [])
        .unwrap();
    assert!(matches!(
        reconcile_database_versions(&mut db, &catalog, &SystemTimestampSource),
        Err(DatabaseError::UnsupportedTaskDatabase)
    ));
}

/// Existing local definitions retain their IDs and spelling even when a suffix was already taken.
#[test]
fn disambiguates_legacy_names_and_maps_provider_ids() {
    let dir = TempDir::new().unwrap();
    let mut db = fixture(&dir);
    db.execute_batch("UPDATE workflows SET name='Review';
 INSERT INTO workflows VALUES ('b','review',NULL,2,2,0),('c','Review (2)',NULL,3,3,0),('d','Review',NULL,1,2,1);
 UPDATE sessions SET agent_cli='ora-space.opencode';").unwrap();
    reconcile_database_versions(
        &mut db,
        &default_migration_catalog().unwrap(),
        &SystemTimestampSource,
    )
    .unwrap();
    let names = db
        .prepare("SELECT name FROM workflows WHERE id IN ('flow','b','c','d') ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(names, ["review (3)", "Review (2)", "Review", "Review"]);
    let provider: String = db
        .query_row("SELECT agent_cli FROM sessions WHERE id='s'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(provider, "official/ora-space.opencode");
}

/// A linked checkout can live outside the app data directory after a user moves the root.
#[test]
fn restores_the_registered_branch_checkout() {
    let dir = TempDir::new().unwrap();
    let project = dir.path().join("project");
    let checkout = dir.path().join("custom root").join("checkout");
    std::fs::create_dir_all(&project).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(&project)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
    };
    git(&["init", "-b", "main"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "commit.gpgSign=false",
        "commit",
        "--allow-empty",
        "-m",
        "seed",
    ]);
    git(&[
        "worktree",
        "add",
        "-b",
        "branch",
        checkout.to_str().unwrap(),
    ]);
    let mut db = fixture(&dir);
    db.execute(
        "UPDATE projects SET root_path=?",
        [project.to_str().unwrap()],
    )
    .unwrap();
    // A temporarily unreadable Git repository must leave the task database retryable.
    let git_dir = project.join(".git");
    let saved = project.join(".git-saved");
    std::fs::rename(&git_dir, &saved).unwrap();
    std::fs::write(&git_dir, "gitdir: missing").unwrap();
    let catalog = default_migration_catalog().unwrap();
    assert!(matches!(
        reconcile_database_versions(&mut db, &catalog, &SystemTimestampSource),
        Err(DatabaseError::LegacyWorktrees(_))
    ));
    assert!(db.prepare("SELECT task_id FROM sessions").is_ok());
    assert!(db.prepare("SELECT * FROM legacy_task_sessions").is_err());
    std::fs::remove_file(&git_dir).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(project.join("offline"), &git_dir).unwrap();
        assert!(matches!(
            reconcile_database_versions(&mut db, &catalog, &SystemTimestampSource),
            Err(DatabaseError::LegacyRepository(_))
        ));
        assert!(db.prepare("SELECT task_id FROM sessions").is_ok());
        assert!(db.prepare("SELECT * FROM legacy_task_sessions").is_err());
        std::fs::remove_file(&git_dir).unwrap();
    }
    std::fs::rename(saved, git_dir).unwrap();
    db.execute("UPDATE sessions SET agent_cli='ora-space.codeagentcli'", [])
        .unwrap();
    reconcile_database_versions(&mut db, &catalog, &SystemTimestampSource).unwrap();
    let provider: String = db
        .query_row("SELECT agent_cli FROM sessions WHERE id='s'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(provider, "official/ora-space.codeagent");
    let actual:String=db.query_row("SELECT json_extract(locator_json,'$.path') FROM workspace_locations l JOIN tasks t ON t.workspace_id=l.id",[],|r|r.get(0)).unwrap();
    assert_eq!(
        std::fs::canonicalize(actual).unwrap(),
        std::fs::canonicalize(checkout).unwrap()
    );
}
