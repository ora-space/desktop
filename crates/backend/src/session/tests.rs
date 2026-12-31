use super::{Sessions, SkillsFrom};
use crate::workspace::execution_tests::{seed_project, ssh_location};
use crate::{AppEventHub, Backend, test_backend::backend_paths};
use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use ora_application::SessionRepository;
use ora_contracts::*;
use ora_db::{
    DatabaseBootstrapper, DatabaseLocation, SqliteSessionRepository, default_migration_catalog,
};
use ora_domain::{
    AgentRef, AuditFields, Session, SessionId, WorkspaceId, WorkspaceLifecycle, WorkspaceLocation,
};
use pretty_assertions::assert_eq;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::TempDir;

#[path = "binding_tests.rs"]
mod binding_tests;
#[path = "scoped_interactive_turns_tests.rs"]
mod scoped_interactive_turns_tests;

struct Fixture {
    sessions: Arc<Sessions>,
    plugins: crate::Plugins,
    runs: Arc<crate::WorkflowRuns>,
    events: Arc<AppEventHub>,
    database: PathBuf,
    _temporary: TempDir,
}

impl Fixture {
    /// Seeds an ordinary stopped session with no actor, retaining only the consumer interfaces.
    fn stopped() -> Self {
        let temporary = TempDir::new().expect("session fixture");
        let backend =
            Backend::open(backend_paths(temporary.path(), temporary.path())).expect("backend");
        backend
            .projects()
            .create(CreateProjectRequest {
                name: "Session fixture".to_string(),
                main_workspace_path: temporary.path().to_string_lossy().into_owned(),
            })
            .expect("project");
        let workspace_id = backend
            .workspaces()
            .list(ListWorkspacesRequest {})
            .expect("workspaces")
            .workspaces
            .remove(0)
            .id;
        let database = temporary.path().join("ora.sqlite3");
        let pool = DatabaseBootstrapper::system()
            .bootstrap_repository_pool(
                &DatabaseLocation::path(&database),
                &default_migration_catalog().expect("catalog"),
            )
            .expect("fixture connection to the composed database");
        SqliteSessionRepository::new(pool)
            .create_session(Session::new(
                SessionId::new("session-1"),
                WorkspaceId::new(workspace_id),
                AgentRef::parse("ora-space.fixture").expect("agent identity"),
                "provider-session",
                ora_domain::SessionStatus::Stopped,
                ora_domain::SessionMcpSelection::Automatic,
                AuditFields::new(1, 1, /*is_deleted*/ false),
            ))
            .expect("session row");
        Self {
            sessions: backend.sessions(),
            plugins: backend.plugins(),
            runs: backend.workflow_runs(),
            events: backend.app_events(),
            database,
            _temporary: temporary,
        }
    }

    /// Seeds another stopped session, in a project of its own.
    fn add_session(&self, id: &str, location: WorkspaceLocation) {
        let pool = DatabaseBootstrapper::system()
            .bootstrap_repository_pool(
                &DatabaseLocation::path(&self.database),
                &default_migration_catalog().expect("catalog"),
            )
            .expect("connection to the composed database");
        let workspace = seed_project(&pool, id, location);
        SqliteSessionRepository::new(pool)
            .create_session(Session::new(
                SessionId::new(id),
                workspace,
                AgentRef::parse("ora-space.fixture").expect("agent identity"),
                "provider-session",
                ora_domain::SessionStatus::Stopped,
                ora_domain::SessionMcpSelection::Automatic,
                AuditFields::new(1, 1, /*is_deleted*/ false),
            ))
            .expect("session row");
    }
}

/// Includes repository setup and every emitting operation in the same scoped TRACE subscriber.
fn run_test(test: impl std::future::Future<Output = ()>) {
    ora_logging::with_trace_logging(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(test);
    });
}

/// A missing actor does not roll back a persisted user title, and subscribers can read it as soon
/// as its notification arrives through the shared application event source.
#[test]
fn rename_without_an_actor_commits_before_notifying_subscribers() {
    run_test(async {
        let fixture = Fixture::stopped();
        let mut events = fixture.events.subscribe();
        assert_eq!(
            events.recv().await.transpose().expect("ready"),
            Some(AppEvent::Ready)
        );
        let response = fixture
            .sessions
            .rename(RenameSessionRequest {
                session_id: "session-1".to_string(),
                title: "User title".to_string(),
            })
            .await
            .expect("rename without live actor");
        assert_eq!(
            events.recv().await.transpose().expect("title notification"),
            Some(AppEvent::SessionTitleUpdated {
                session_id: "session-1".to_string()
            })
        );
        assert_eq!(
            fixture
                .sessions
                .get(GetSessionRequest {
                    session_id: "session-1".to_string()
                })
                .expect("renamed session"),
            GetSessionResponse {
                session: response.session.clone()
            }
        );
        assert_eq!(
            fixture
                .sessions
                .list(ListSessionsRequest {})
                .expect("ordinary session list"),
            ListSessionsResponse {
                sessions: vec![response.session]
            }
        );
    });
}

/// A real SQLite title write failure preserves the row and emits no misleading invalidation.
#[test]
fn failed_rename_preserves_the_session_and_does_not_publish_success() {
    run_test(async {
        let fixture = Fixture::stopped();
        let before = fixture
            .sessions
            .get(GetSessionRequest {
                session_id: "session-1".to_string(),
            })
            .expect("original session");
        let mut events = fixture.events.subscribe();
        assert_eq!(
            events.recv().await.transpose().expect("ready"),
            Some(AppEvent::Ready)
        );
        rusqlite::Connection::open(&fixture.database).expect("fault injection connection").execute_batch(
            "CREATE TRIGGER reject_session_title BEFORE UPDATE ON sessions BEGIN SELECT RAISE(FAIL, 'fixture write failure'); END;",
        ).expect("inject write failure");
        let error = fixture
            .sessions
            .rename(RenameSessionRequest {
                session_id: "session-1".to_string(),
                title: "Rejected title".to_string(),
            })
            .await
            .expect_err("rename must fail");
        assert_eq!(
            error.public_error(),
            &PublicError::InternalError(Box::default())
        );
        assert_eq!(
            fixture
                .sessions
                .get(GetSessionRequest {
                    session_id: "session-1".to_string()
                })
                .expect("unchanged session"),
            before
        );
        assert!(
            events.try_recv().is_none(),
            "failed write has no success notification"
        );
    });
}

/// An ordinary chat exports with its id, history location and the default policy; a malformed id
/// and an id with no session fail as invalid requests instead of yielding a package without it.
#[test]
fn export_context_resolves_a_chat_and_refuses_bad_or_unknown_ids() {
    run_test(async {
        let fixture = Fixture::stopped();

        let context = fixture
            .sessions
            .export_context("session-1")
            .await
            .expect("an existing chat");
        let refused = [
            fixture.sessions.export_context("../escape").await,
            fixture.sessions.export_context("a/b").await,
            fixture.sessions.export_context("").await,
            fixture.sessions.export_context("missing-session").await,
        ]
        .map(|result| result.map_err(|error| error.classification()));

        assert_eq!(
            (
                context.session_id.as_str(),
                context.prompt_inactivity,
                context.history_path.ends_with("session-1.jsonl")
            ),
            (
                "session-1",
                super::SessionPromptInactivity::Known(ora_domain::PromptInactivityPolicy::Timeout),
                true
            )
        );
        assert_eq!(
            refused.map(|result| result.err()),
            [Some(crate::error::ErrorClassification::InvalidRequest); 4]
        );
    });
}

/// Where the session's project is decides how its agent gets at a picked Skill.
#[test]
fn picked_skills_come_from_the_tool_only_in_a_project_on_a_server() {
    let fixture = Fixture::stopped();
    fixture.add_session("session-on-server", ssh_location("/srv/app"));
    let found: Vec<_> = ["session-1", "session-on-server", "gone"]
        .map(|id| {
            fixture
                .sessions
                .skills_from(&SessionId::new(id))
                .expect("where skills come from")
        })
        .into();
    assert_eq!(
        found,
        [
            SkillsFrom::ThisComputer,
            SkillsFrom::RemoteTool,
            SkillsFrom::ThisComputer
        ]
    );
}

/// A chat without a project has no project that could be on a server.
#[test]
fn picked_skills_of_a_chat_without_a_project_come_from_this_computer() {
    let fixture = Fixture::stopped();
    let sessions = &fixture.sessions;
    let (path, identity) =
        crate::managed_chat::allocate(&sessions.managed.root).expect("a directory for the chat");
    let workspace = uuid::Uuid::new_v4().to_string();
    sessions
        .managed_repo()
        .create_managed("intent", &workspace, &path, &identity)
        .expect("the chat");
    sessions
        .repository
        .create_session(Session::new(
            SessionId::new("chat"),
            WorkspaceId::new(workspace),
            AgentRef::parse("ora-space.fixture").expect("agent identity"),
            "provider-session",
            ora_domain::SessionStatus::Stopped,
            ora_domain::SessionMcpSelection::Automatic,
            AuditFields::new(1, 1, /*is_deleted*/ false),
        ))
        .expect("session row");

    let found = sessions
        .skills_from(&SessionId::new("chat"))
        .expect("where skills come from");

    assert_eq!(found, SkillsFrom::ThisComputer);
}

/// A session of a workspace that is no longer in use takes no message: it is not found. Picking a
/// Skill asks for the workspace as well, and must not be what makes the difference.
#[test]
fn a_picked_skill_does_not_change_which_sessions_take_messages() {
    run_test(async {
        let fixture = Fixture::stopped();
        rusqlite::Connection::open(&fixture.database)
            .expect("open the database")
            .execute(
                "UPDATE workspaces SET lifecycle = ?1",
                [WorkspaceLifecycle::Retiring.database_value()],
            )
            .expect("retire the workspace");
        let picked = SelectedSkill {
            skill_id: "review".to_string(),
            name: "review".to_string(),
        };
        let mut refusals = Vec::new();
        for selected_skills in [Vec::new(), vec![picked]] {
            let request = PromptSessionRequest {
                message_id: None,
                queued: false,
                managed_intent_id: None,
                session_id: "session-1".to_string(),
                prompt: vec![ContentBlock::Text(TextContent::new("[skill 1: review]"))],
                model: None,
                record_prompt: None,
                selected_skills,
            };
            let refusal = fixture.sessions.prompt(request).await.err();
            refusals.push(refusal.map(|error| error.public_error().clone()));
        }
        let not_found = PublicError::SessionNotFound(EmptyErrorParams {});
        assert_eq!(refusals, [Some(not_found.clone()), Some(not_found)]);
    });
}

#[test]
fn managed_chat_recovery_keeps_workspace_and_rejects_stale_identity_and_busy_directory() {
    run_test(async {
        use crate::managed_chat::{allocate, lock, verified};
        let temp = TempDir::new().expect("managed fixture");
        let paths = backend_paths(temp.path(), temp.path());
        let generations = paths.app_data_directory.join("reaper-generations");
        let backend = Backend::open(paths).expect("backend");
        let sessions = backend.sessions();
        let repo = sessions.managed_repo();
        let root = &sessions.managed.root;
        let (path, identity) = allocate(root).expect("allocate");
        let id = uuid::Uuid::new_v4().to_string();
        let chat = repo
            .create_managed("intent", &id, &path, &identity)
            .expect("register");
        let original = verified(root, &chat).expect("verified");
        assert!(
            backend
                .workspaces()
                .list(ListWorkspacesRequest {})
                .expect("list")
                .workspaces
                .is_empty()
        );
        assert_eq!(
            backend.workspaces().resolve_managed_cwd(&id).expect("cwd"),
            original
        );
        sessions
            .repository
            .create_session(Session::new(
                SessionId::new("m"),
                WorkspaceId::new(id.clone()),
                AgentRef::parse("ora-space.fixture").expect("agent"),
                "provider",
                ora_domain::SessionStatus::Stopped,
                ora_domain::SessionMcpSelection::Automatic,
                AuditFields::new(1, 1, false),
            ))
            .expect("session");
        std::fs::write(original.join("report"), "keep").expect("report");
        std::fs::rename(&original, temp.path().join("old")).expect("move");
        let recover = |identity| {
            sessions.recover_managed(RecoverManagedRequest {
                workspace_id: id.clone(),
                identity,
            })
        };
        let lease = lock(root, &id, false).expect("in-flight provider");
        assert!(recover(None).await.is_err());
        drop(lease);
        let restored = recover(None).await.expect("replace missing");
        assert_eq!(restored.workspace_id, id);
        assert_ne!(restored.relative_path, path);
        assert!(repo.managed_binding_stale("m").expect("binding"));
        let current = backend
            .workspaces()
            .resolve_managed_cwd(&id)
            .expect("new cwd");
        std::fs::rename(&current, temp.path().join("second")).expect("move again");
        std::fs::create_dir(&current).expect("user replacement");
        assert!(recover(Some(identity)).await.is_err());
        let preview = sessions
            .list_managed(ListManagedRequest { measure: None })
            .await
            .expect("preview")
            .chats
            .remove(0);
        assert_eq!(preview.state, ManagedDirectoryState::Changed);
        let confirmed = recover(preview.identity).await.expect("adopt");
        assert_eq!(confirmed.workspace_id, id);
        assert_eq!(confirmed.state, ManagedDirectoryState::Available);
        std::fs::write(current.join("retained"), "keep").expect("user file");
        std::fs::create_dir_all(&generations).unwrap();
        let prior = ora_utils::fs::ExclusiveFileLock::try_acquire(
            &generations.join("generation-prior.lock"),
        )
        .unwrap();
        for expected_versions in [None, Some(vec![("m".into(), false)])] {
            assert!(
                sessions
                    .delete(DeleteSessionRequest {
                        session_id: "m".into(),
                        expected_versions,
                    })
                    .await
                    .is_err()
            );
        }
        // Reopening an entry automatically discards idle, unaccepted edits.
        // A prior generation may still be writing even without a local actor.
        let mut edit = sessions
            .repository
            .find_session(&SessionId::new("m"))
            .unwrap()
            .unwrap();
        edit.id = SessionId::new("edit");
        edit.agent_session_id = "provider-edit".into();
        edit.entry_id = Some("m".into());
        edit.edited_from_id = Some("m".into());
        edit.edit_accepted = Some(false);
        edit.lineage = Some(ora_domain::SessionLineage {
            fork_turn: None,
            title_turn: None,
            root_session_id: "m".into(),
            parent_session_id: "m".into(),
            fork_from_seq: 1,
            cutoff_seq: 1,
            fork_mode: ora_domain::SessionForkMode::TranscriptRebuild,
            fork_kind: ora_domain::SessionForkKind::Edit,
            source_ranges: vec![],
        });
        sessions.repository.create_session(edit).unwrap();
        let history = ora_history::history_path(&sessions.sessions_root, "edit").unwrap();
        std::fs::create_dir_all(history.parent().unwrap()).unwrap();
        std::fs::write(&history, b"").unwrap();
        let discard = || {
            sessions.discard_unaccepted_branch(DiscardUnacceptedBranchRequest {
                session_id: "edit".into(),
            })
        };
        assert!(discard().await.is_err());
        assert!(history.exists());
        std::fs::write(current.join("retained"), "late").expect("old writer");
        drop(prior);
        assert!(discard().await.unwrap().discarded);
        assert!(!history.exists());
        sessions
            .delete(DeleteSessionRequest {
                session_id: "m".into(),
                expected_versions: Some(vec![("m".into(), false)]),
            })
            .await
            .expect("delete");
        let inventory = sessions
            .list_managed(ListManagedRequest {
                measure: Some(true),
            })
            .await
            .expect("inventory");
        assert_eq!(inventory.chats[0].delivery, "deleted");
        assert_eq!(inventory.chats[0].size, Some(4));
        assert_eq!(
            std::fs::read(temp.path().join("old/report")).expect("original"),
            b"keep"
        );
        assert_eq!(
            std::fs::read(current.join("retained")).expect("retained"),
            b"late"
        );
    });
}
