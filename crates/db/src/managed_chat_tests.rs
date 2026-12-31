use crate::{
    DatabaseBootstrapper, DatabaseLocation, MigrationCatalog, SqliteSessionRepository,
    SqliteWorkspaceRepository, SystemTimestampSource, default_migration_catalog,
    migration::reconcile_database_versions,
};
use ora_application::SessionRepository;
use ora_domain::{
    AgentRef, AuditFields, Session, SessionId, SessionMcpSelection, SessionStatus, WorkspaceId,
};
use ora_logging::with_trace_logging;
use rusqlite::Connection;
use tempfile::TempDir;

fn old_catalog() -> MigrationCatalog {
    let all = default_migration_catalog().unwrap();
    MigrationCatalog::new(
        all.target_versions()
            .iter()
            .filter(|v| **v < "0042")
            .map(|v| all.migration(v).unwrap().clone())
            .collect(),
    )
    .unwrap()
}

fn migrate(db: &mut Connection, catalog: &MigrationCatalog) -> Result<(), crate::DatabaseError> {
    db.pragma_update(None, "foreign_keys", true)?;
    reconcile_database_versions(db, catalog, &SystemTimestampSource).map(|_| ())
}

#[test]
fn managed_chat_upgrade_preserves_references_and_rolls_back_interruption() {
    with_trace_logging(|| {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("old.sqlite");
        let mut db = Connection::open(&path).unwrap();
        let old = old_catalog();
        let latest = default_migration_catalog().unwrap();
        migrate(&mut db, &old).unwrap();
        db.execute_batch("
            INSERT INTO projects(id,name,created_at,updated_at) VALUES ('p','P',1,1);
            INSERT INTO workspace_locations(id,location_kind,locator_json,created_at,updated_at)
                VALUES('l','local_filesystem','{}',1,1), ('b','local_filesystem','{}',1,1);
            INSERT INTO workspaces VALUES ('main','p','main','l','active',1,1,0),
                ('dead','p','main','l','retiring',1,1,1), ('tree','p','isolated','b','active',1,1,0);
            INSERT INTO worktrees(workspace_id,created_at,updated_at) VALUES ('tree',1,1);
            INSERT INTO tasks(id,workspace_id,title,created_at,updated_at) VALUES ('t','tree','T',1,1);
            INSERT INTO sessions(id,workspace_id,agent_cli,agent_session_id,entry_id,created_at,updated_at)
                VALUES ('s','tree','ora-space.opencode','a','s',1,1),('edit','tree','ora-space.opencode','e','s',2,2);
            INSERT INTO workflows(id,name,created_at,updated_at) VALUES ('wf','WF',1,1);
            INSERT INTO workflow_snapshots(id,workflow_id,version,graph,created_at) VALUES ('snap','wf','1','{}',1);
            INSERT INTO workflow_runs(id,workflow_id,snapshot_id,workspace_id,name,run_status,created_at,updated_at)
                VALUES ('r','wf','snap','main','R',1,1,1);
            CREATE TEMP TRIGGER interrupt BEFORE INSERT ON migrations WHEN NEW.version='0042'
                BEGIN SELECT RAISE(ABORT,'interrupt before bookkeeping'); END;
        ").unwrap();
        let err = migrate(&mut db, &latest).unwrap_err();
        assert!(
            format!("{err:?}").contains("interrupt before bookkeeping"),
            "{err:?}"
        );
        drop(db);
        let mut db = Connection::open(&path).unwrap();
        assert_eq!(
            db.query_row("SELECT max(version) FROM migrations", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "0041"
        );
        assert!(db.prepare("SELECT * FROM managed_chats").is_err());
        migrate(&mut db, &latest).unwrap();
        drop(db);
        let mut db = Connection::open(&path).unwrap();
        migrate(&mut db, &latest).unwrap();
        assert!(
            !db.prepare("PRAGMA foreign_key_check")
                .unwrap()
                .exists([])
                .unwrap()
        );
        assert!(
            db.prepare(
                "SELECT 1 FROM workspaces w JOIN worktrees t ON t.workspace_id=w.id
            JOIN tasks a ON a.workspace_id=t.workspace_id JOIN sessions s ON s.workspace_id=w.id
            WHERE w.id='tree' AND w.location_id='b' AND s.entry_id='s' AND s.id='edit'"
            )
            .unwrap()
            .exists([])
            .unwrap()
        );
        assert!(
            db.prepare(
                "SELECT 1 FROM workspaces WHERE id='dead' AND is_deleted=1 AND lifecycle='retiring'"
            )
            .unwrap()
            .exists([])
            .unwrap()
        );
        assert!(
            db.prepare("SELECT 1 FROM workflow_runs WHERE workspace_id='main'")
                .unwrap()
                .exists([])
                .unwrap()
        );
        for values in [
            "'p','main'",
            "NULL,'main'",
            "NULL,'isolated'",
            "'p','managed'",
            "NULL,'fake'",
        ] {
            assert!(
                db.execute(
                    &format!("INSERT INTO workspaces VALUES('bad',{values},'l','active',1,1,0)"),
                    []
                )
                .is_err()
            );
        }
        migrate(&mut db, &old).unwrap();
        migrate(&mut db, &latest).unwrap();
        db.execute(
            "INSERT INTO workspaces VALUES('managed',NULL,'managed','l','active',1,1,0)",
            [],
        )
        .unwrap();
        assert!(migrate(&mut db, &old).is_err());
        assert!(
            db.prepare("SELECT 1 FROM workspaces WHERE id='managed'")
                .unwrap()
                .exists([])
                .unwrap()
        );
    });
}

fn session(id: &str, workspace: &str) -> Session {
    Session::new(
        SessionId::new(id),
        WorkspaceId::new(workspace),
        AgentRef::parse("ora-space.opencode").unwrap(),
        "old-agent",
        SessionStatus::Running,
        SessionMcpSelection::Automatic,
        AuditFields::new(20, 20, false),
    )
}

#[test]
fn managed_chat_intent_and_recovery_survive_reopen_and_deletion() {
    with_trace_logging(|| {
        let dir = TempDir::new().unwrap();
        let location = DatabaseLocation::path(dir.path().join("managed.sqlite"));
        let open = || {
            DatabaseBootstrapper::new(SystemTimestampSource)
                .bootstrap_repository_pool(&location, &default_migration_catalog().unwrap())
                .unwrap()
        };
        {
            let pool = open();
            let ws = SqliteWorkspaceRepository::new(pool.clone());
            let sessions = SqliteSessionRepository::new(pool);
            let first = ws.create_managed("intent", "w", "a/work", "first").unwrap();
            assert_eq!(first.delivery, "allocated");
            assert_eq!(
                ws.create_managed("intent", "other", "b/work", "second")
                    .unwrap(),
                first
            );
            assert!(ws.list_all_workspaces().unwrap().is_empty());
            assert!(ws.mark_managed_used("w", "wrong").is_err());
            ws.mark_managed_used("w", "first").unwrap();
            sessions.create_session(session("s", "w")).unwrap();
            assert!(sessions.create_session(session("extra", "w")).is_err());
            assert_eq!(ws.managed_session_ids("w").unwrap(), ["s"]);
            assert_eq!(
                ws.managed_for_intent("intent").unwrap().unwrap().delivery,
                "created"
            );
            assert!(!ws.mark_managed_sending("intent", "other").unwrap());
            assert!(ws.mark_managed_sending("intent", "s").unwrap());
        }
        let pool = open();
        let ws = SqliteWorkspaceRepository::new(pool.clone());
        let sessions = SqliteSessionRepository::new(pool);
        assert_eq!(ws.find_managed("w").unwrap().unwrap().delivery, "unknown");
        assert!(!ws.mark_managed_sending("intent", "s").unwrap());
        ws.mark_managed_accepted("intent", "s").unwrap();
        assert_eq!(ws.find_managed("w").unwrap().unwrap().delivery, "accepted");
        ws.replace_managed_location("w", "first", "a/work", "replacement")
            .unwrap();
        assert!(ws.managed_binding_stale("s").unwrap());
        let id = SessionId::new("s");
        sessions
            .update_session_status(&id, SessionStatus::Stopped, 30)
            .unwrap();
        assert!(ws.managed_binding_stale("s").unwrap());
        sessions
            .update_session_binding(
                &id,
                AgentRef::parse("ora-space.opencode").unwrap(),
                "old-agent",
                35,
            )
            .unwrap();
        assert!(!ws.managed_binding_stale("s").unwrap());
        assert!(
            ws.replace_managed_location("w", "first", "b/work", "new")
                .is_err()
        );
        ws.replace_managed_location("w", "replacement", "b/work", "new")
            .unwrap();
        assert!(
            ws.replace_managed_location("w", "new", "a/work", "again")
                .is_err()
        );
        assert_eq!(
            ws.find_managed("w").unwrap().unwrap().relative_path,
            "b/work"
        );
        assert!(ws.managed_binding_stale("s").unwrap());
        sessions
            .update_session_binding(
                &id,
                AgentRef::parse("ora-space.opencode").unwrap(),
                "new-agent",
                45,
            )
            .unwrap();
        assert!(!ws.managed_binding_stale("s").unwrap());
        sessions
            .update_session_status(&id, SessionStatus::Stopped, 50)
            .unwrap();
        assert!(
            sessions
                .delete_versions("s", &[("s".to_owned(), false)], 60)
                .unwrap()
        );
        assert!(ws.managed_session_ids("w").unwrap().is_empty());
        assert_eq!(ws.list_managed().unwrap()[0].delivery, "deleted");
        assert!(ws.mark_managed_accepted("intent", "s").is_err());
        assert!(sessions.create_session(session("retry", "w")).is_err());
    });
}

#[test]
fn managed_chat_acknowledgement_is_scoped_durable_and_never_replays_the_intent() {
    with_trace_logging(|| {
        let dir = TempDir::new().unwrap();
        let location = DatabaseLocation::path(dir.path().join("ack.sqlite"));
        let open = || {
            DatabaseBootstrapper::new(SystemTimestampSource)
                .bootstrap_repository_pool(&location, &default_migration_catalog().unwrap())
                .unwrap()
        };
        {
            let pool = open();
            let ws = SqliteWorkspaceRepository::new(pool.clone());
            let sessions = SqliteSessionRepository::new(pool);
            for (intent, workspace, id) in [
                ("one", "w1", "s1"),
                ("two", "w2", "s2"),
                ("three", "w3", "s3"),
            ] {
                ws.create_managed(intent, workspace, &format!("{workspace}/work"), workspace)
                    .unwrap();
                sessions.create_session(session(id, workspace)).unwrap();
                assert!(!ws.acknowledge_managed(intent, id).unwrap());
                assert!(!ws.release_managed_delivery(intent, id).unwrap());
                assert!(ws.mark_managed_sending(intent, id).unwrap());
            }
            assert!(!ws.release_managed_delivery("one", "s2").unwrap());
            assert!(!ws.release_managed_delivery("two", "s1").unwrap());
            assert!(ws.release_managed_delivery("one", "s1").unwrap());
            assert_eq!(ws.find_managed("w1").unwrap().unwrap().delivery, "created");
            assert!(!ws.release_managed_delivery("one", "s1").unwrap());
            assert!(ws.mark_managed_sending("one", "s1").unwrap());
            assert!(!ws.acknowledge_managed("one", "s2").unwrap());
            assert!(!ws.acknowledge_managed("two", "s1").unwrap());
            assert!(ws.acknowledge_managed("one", "s1").unwrap());
            assert!(!ws.acknowledge_managed("one", "s1").unwrap());
            assert!(
                sessions
                    .soft_delete_session(&SessionId::new("s2"), 60)
                    .unwrap()
            );
            assert!(!ws.acknowledge_managed("two", "s2").unwrap());
            assert!(!ws.release_managed_delivery("two", "s2").unwrap());
            ws.mark_managed_accepted("three", "s3").unwrap();
            assert!(!ws.acknowledge_managed("three", "s3").unwrap());
            assert!(!ws.release_managed_delivery("three", "s3").unwrap());
        }
        let ws = SqliteWorkspaceRepository::new(open());
        assert_eq!(
            ws.managed_for_intent("one").unwrap().unwrap().delivery,
            "acknowledged"
        );
        assert!(!ws.mark_managed_sending("one", "s1").unwrap());
        assert!(!ws.release_managed_delivery("one", "s1").unwrap());
        assert!(ws.mark_managed_accepted("one", "s1").is_err());
        assert_eq!(
            ws.find_managed("w1").unwrap().unwrap().delivery,
            "acknowledged"
        );
    });
}

#[test]
fn managed_chat_branches_keep_their_directory_and_never_reclassify_a_deleted_project() {
    use ora_domain::{SessionForkKind, SessionForkMode, SessionLineage};
    with_trace_logging(|| {
        let pool = DatabaseBootstrapper::new(SystemTimestampSource)
            .bootstrap_repository_pool(
                &DatabaseLocation::InMemory,
                &default_migration_catalog().unwrap(),
            )
            .unwrap();
        let ws = SqliteWorkspaceRepository::new(pool.clone());
        let sessions = SqliteSessionRepository::new(pool.clone());
        pool.with_connection(|db| {
            db.execute_batch(
                "
                INSERT INTO projects(id,name,created_at,updated_at) VALUES ('p','P',1,1);
                INSERT INTO workspace_locations(id,location_kind,locator_json,created_at,updated_at)
                    VALUES('l','local_filesystem','{}',1,1);
                INSERT INTO workspaces VALUES ('project','p','main','l','active',1,1,0);
            ",
            )?;
            Ok(())
        })
        .unwrap();
        let original = sessions
            .create_session(session("original", "project"))
            .unwrap();
        pool.with_connection(|db| {
            db.execute("UPDATE projects SET is_deleted=1 WHERE id='p'", [])?;
            Ok(())
        })
        .unwrap();
        assert!(ws.find_managed("project").unwrap().is_none());
        assert!(sessions.find_session(&original.id).unwrap().is_none());
        assert!(sessions.create_session(session("new", "project")).is_err());
        assert!(
            sessions
                .update_session_status(&original.id, SessionStatus::Running, 55)
                .is_err()
        );
        assert!(
            sessions
                .update_session_binding(&original.id, original.agent_ref, "new", 56)
                .is_err()
        );
        ws.create_managed("intent", "w", "a/work", "first").unwrap();
        sessions.create_session(session("root", "w")).unwrap();
        let branch = |parent: &str| {
            session("branch", "w").with_lineage(SessionLineage {
                root_session_id: parent.to_owned(),
                parent_session_id: parent.to_owned(),
                fork_turn: None,
                title_turn: None,
                fork_from_seq: 1,
                cutoff_seq: 1,
                fork_mode: SessionForkMode::TranscriptRebuild,
                fork_kind: SessionForkKind::AfterTurn,
                source_ranges: vec![],
            })
        };
        assert!(sessions.create_session(branch("original")).is_err());
        sessions.create_session(branch("root")).unwrap();
        assert_eq!(ws.managed_session_ids("w").unwrap(), ["branch", "root"]);
        assert!(
            sessions
                .delete_versions("root", &[("root".into(), false)], 65)
                .unwrap()
        );
        assert_eq!(ws.managed_session_ids("w").unwrap(), ["branch"]);
        ws.replace_managed_location("w", "first", "b/work", "second")
            .unwrap();
        assert!(ws.managed_binding_stale("branch").unwrap());
        assert!(!ws.managed_binding_stale("root").unwrap());
        assert_eq!(
            sessions.list_standalone_sessions().unwrap()[0].workspace_id,
            WorkspaceId::new("w")
        );
    });
}
