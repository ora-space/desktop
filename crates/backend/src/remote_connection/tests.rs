use std::sync::Arc;
use std::sync::atomic::Ordering;

use ora_application::ProjectRepository as _;
use ora_contracts::{
    AnswerRemotePromptRequest, AppEvent, ChangeRemoteAddressRequest, ChangeRemoteAddressResponse,
    DeleteRemoteConnectionRequest, DeleteRemoteConnectionResponse, DraftRemoteConnectionRequest,
    ListRemoteConnectionsResponse, RemoteConnection, RemoteConnectionDependent,
    RemoteConnectionState, RemoteConnectionStep, RemoteFailureReason, RemoteLoginMethod,
    RemotePromptAnswer, RemotePromptKind, RemoteTestOutcome, SetRemoteLoginRequest,
};
use ora_db::{
    DatabaseBootstrapper, DatabaseLocation, RepositoryPool, SqliteProjectRepository,
    SqliteRemoteConnectionRepository, default_migration_catalog,
};
use ora_domain::{
    AuditFields, Project, ProjectId, RemoteConnectionId, RemoteCredential, RemoteHostKey,
    WorkspaceLocation,
};
use ora_remote::{
    Answer, Answers as _, AskpassProgram, ConnectionState, ConnectionStatus, HelperPackages,
    Question, QuestionKind, Secret, SshClient, Timing,
};
use pretty_assertions::assert_eq;

use super::fake_store::FakeStore;
use super::{RemoteConnectionSetup, RemoteConnections};
use crate::AppEventHub;

/// Saved connections whose logins always fail before anything is contacted. Real logins are tested
/// in `ora-remote`; here only what surrounds them matters.
struct Fixture {
    pool: RepositoryPool,
    store: Arc<FakeStore>,
    events: AppEventHub,
    connections: RemoteConnections,
}

fn open(pool: &RepositoryPool, store: &Arc<FakeStore>, events: &AppEventHub) -> RemoteConnections {
    let client = SshClient::new(AskpassProgram::new(b"", Vec::new()));
    RemoteConnections::open(
        pool.clone(),
        events.publisher(),
        RemoteConnectionSetup {
            credential_store: store.clone(),
            client,
            packages: HelperPackages::default(),
            timing: Timing::default(),
        },
    )
}

impl Fixture {
    fn new() -> Self {
        let pool = ora_logging::with_trace_logging(|| {
            DatabaseBootstrapper::new(crate::test_clock::TestClock)
                .bootstrap_repository_pool(
                    &DatabaseLocation::InMemory,
                    &default_migration_catalog().expect("catalog"),
                )
                .expect("database")
        });
        let (store, events) = (Arc::default(), AppEventHub::new());
        let connections = open(&pool, &store, &events);
        Self {
            pool,
            store,
            events,
            connections,
        }
    }

    async fn create(&self) -> String {
        let draft = self
            .connections
            .draft(request("build.invalid", RemoteLoginMethod::Password))
            .await
            .expect("draft");
        let kept = self.connections.keep_draft(&draft.id).await;
        kept.expect("keep").id
    }

    /// Pretends that the person has confirmed whose server it is.
    fn confirm(&self, id: &str) {
        SqliteRemoteConnectionRepository::new(self.pool.clone())
            .confirm_host_key(&RemoteConnectionId::new(id), "ssh-ed25519 AAAA", 1)
            .expect("confirm");
    }

    fn host_key(&self, id: &str) -> RemoteHostKey {
        SqliteRemoteConnectionRepository::new(self.pool.clone())
            .find(&RemoteConnectionId::new(id))
            .expect("read")
            .expect("connection")
            .host_key
    }

    /// The saved connections and those being added.
    async fn listed(&self) -> (Vec<RemoteConnection>, Vec<RemoteConnection>) {
        let ListRemoteConnectionsResponse {
            connections,
            drafts,
        } = self.connections.list().await.expect("list");
        (connections, drafts)
    }

    /// Pretends that a login has remembered its password.
    fn remember(&self, id: &str) {
        use super::CredentialStore as _;
        self.store
            .save(id, &Secret::new("secret".to_owned()))
            .expect("save");
        SqliteRemoteConnectionRepository::new(self.pool.clone())
            .set_credential(&RemoteConnectionId::new(id), RemoteCredential::Saved, 1)
            .expect("state");
    }

    /// Stores a project whose files are on the server.
    fn use_in_project(&self, id: &str) {
        SqliteProjectRepository::new(self.pool.clone())
            .create_project(
                Project::new(ProjectId::new("p"), "App", AuditFields::new(1, 1, false)),
                WorkspaceLocation::Ssh {
                    connection_id: RemoteConnectionId::new(id),
                    path: ora_domain::RemotePath::parse("/srv/app").expect("server path"),
                },
            )
            .expect("project");
    }

    fn is_stored(&self, id: &str) -> bool {
        self.store.entries.lock().expect("entries").contains_key(id)
    }

    async fn is_saved(&self, id: &str) -> bool {
        let connection = self.connections.get(id).await.expect("connection");
        connection.credential_saved
    }
}

fn request(host: &str, login: RemoteLoginMethod) -> DraftRemoteConnectionRequest {
    DraftRemoteConnectionRequest {
        replaces: None,
        name: " Build ".to_owned(),
        host: host.to_owned(),
        port: None,
        user: "alice".to_owned(),
        login,
        ssh_program: Some(" ".to_owned()),
    }
}

#[tokio::test]
async fn saves_only_what_a_login_could_use() {
    let fixture = Fixture::new();
    let mut events = fixture.events.subscribe();
    assert!(matches!(events.recv().await, Some(Ok(AppEvent::Ready))));
    let created = fixture
        .connections
        .draft(request("build.invalid", RemoteLoginMethod::AutomaticKey))
        .await
        .expect("create");
    assert_eq!(
        (created.name.as_str(), &created.ssh_program, &created.state),
        ("Build", &None, &RemoteConnectionState::Disconnected)
    );
    assert_eq!(fixture.listed().await, (vec![], vec![created.clone()]));
    assert!(matches!(
        events.recv().await,
        Some(Ok(AppEvent::RemoteConnectionChanged { connection_id })) if connection_id == created.id
    ));

    for (host, login) in [
        ("-oProxyCommand=x", RemoteLoginMethod::Password),
        ("a b", RemoteLoginMethod::Password),
        (
            "build",
            RemoteLoginMethod::KeyFile {
                path: "relative".to_owned(),
            },
        ),
    ] {
        assert!(
            fixture
                .connections
                .draft(request(host, login))
                .await
                .is_err()
        );
    }
    // A home directory may be written the short way.
    let key = fixture
        .connections
        .draft(request(
            "build",
            RemoteLoginMethod::KeyFile {
                path: "~/.ssh/id".to_owned(),
            },
        ))
        .await
        .expect("create");
    let RemoteLoginMethod::KeyFile { path } = key.login else {
        panic!("key file");
    };
    assert!(std::path::Path::new(&path).is_absolute(), "{path}");
}

/// A server is confirmed once per address: a corrected password or user name does not ask again,
/// another host or port always does.
#[tokio::test]
async fn a_draft_takes_over_the_confirmed_server_only_for_the_same_address() {
    let fixture = Fixture::new();
    let first = fixture
        .connections
        .draft(request("build.invalid", RemoteLoginMethod::Password))
        .await
        .expect("draft");
    fixture.confirm(&first.id);
    let confirmed = fixture.host_key(&first.id);
    let mut previous = first.id;
    for (host, port, user, is_taken_over) in [
        ("build.invalid", None, "alice", true),
        ("build.invalid", None, "bob", true),
        ("build.invalid", Some(22), "bob", false),
        ("other.invalid", Some(22), "bob", false),
    ] {
        fixture.confirm(&previous);
        fixture.remember(&previous);
        let draft = fixture
            .connections
            .draft(DraftRemoteConnectionRequest {
                replaces: Some(previous.clone()),
                port,
                user: user.to_owned(),
                ..request(host, RemoteLoginMethod::Password)
            })
            .await
            .expect("draft");
        let expected = if is_taken_over {
            confirmed.clone()
        } else {
            RemoteHostKey::Unconfirmed
        };
        assert_eq!(
            fixture.host_key(&draft.id),
            expected,
            "{user}@{host}:{port:?}"
        );
        // Only the new one is left, without the password of the previous one.
        assert!(!draft.credential_saved && !fixture.is_stored(&previous));
        assert_eq!(fixture.listed().await, (vec![], vec![draft.clone()]));
        previous = draft.id;
    }
}

/// Input that is refused changes nothing, and a saved connection is no draft.
#[tokio::test]
async fn only_drafts_are_replaced_and_discarded() {
    let fixture = Fixture::new();
    let saved = fixture.create().await;
    let connections = &fixture.connections;
    let replacing = |id: &str, host: &str| DraftRemoteConnectionRequest {
        replaces: Some(id.to_owned()),
        ..request(host, RemoteLoginMethod::Password)
    };
    fixture.confirm(&saved);
    connections.discard_draft(&saved).await.expect("no draft");
    assert!(connections.keep_draft(&saved).await.is_err());
    let draft = connections
        .draft(replacing(&saved, "build.invalid"))
        .await
        .expect("draft");
    assert_eq!(fixture.host_key(&draft.id), RemoteHostKey::Unconfirmed);
    assert!(
        connections
            .draft(replacing(&draft.id, "a b"))
            .await
            .is_err()
    );
    let (listed, drafts) = fixture.listed().await;
    assert_eq!((listed.len(), drafts), (1, vec![draft.clone()]));

    connections.discard_draft(&draft.id).await.expect("discard");
    connections.discard_draft(&draft.id).await.expect("again");
    let (listed, drafts) = fixture.listed().await;
    assert_eq!((listed.len(), drafts), (1, vec![]));
}

/// What was being added when Ora ended is gone at the next start; what is being added since stays.
#[tokio::test]
async fn drafts_of_an_earlier_run_are_removed() {
    let fixture = Fixture::new();
    let saved = fixture.create().await;
    let draft = || request("new.invalid", RemoteLoginMethod::Password);
    let left = fixture.connections.draft(draft()).await.expect("draft");
    fixture.remember(&left.id);

    let restarted = open(&fixture.pool, &fixture.store, &fixture.events);
    let new = restarted.draft(draft()).await.expect("draft");
    restarted.remove_leftovers().await.expect("clean up");
    let (listed, drafts) = fixture.listed().await;
    assert_eq!((listed[0].id.as_str(), listed.len()), (saved.as_str(), 1));
    assert_eq!(drafts, vec![new]);
    assert!(!fixture.is_stored(&left.id));

    // An orderly end leaves none.
    restarted.shut_down().await;
    assert_eq!(fixture.listed().await.1, vec![]);
}

/// Saving and leaving at the same moment: whichever comes first counts, also for what the person is
/// told.
#[tokio::test]
async fn a_draft_is_either_saved_or_discarded() {
    let fixture = Fixture::new();
    let connections = &fixture.connections;
    let repository = SqliteRemoteConnectionRepository::new(fixture.pool.clone());
    let draft = || request("new.invalid", RemoteLoginMethod::Password);
    let soon = std::time::Duration::from_millis(100);

    // Discarding has seen the draft when it is saved.
    let saved = connections.draft(draft()).await.expect("draft").id;
    let id = RemoteConnectionId::new(&saved);
    fixture.remember(&saved);
    let other = connections.active(&id).editing.lock_owned().await;
    let (discarded, ()) = tokio::join!(connections.discard_draft(&saved), async {
        tokio::time::sleep(soon).await;
        assert!(repository.keep(&id, 2).expect("keep"));
        drop(other);
    });
    discarded.expect("nothing to do");
    assert_eq!(fixture.listed().await.0.len(), 1);
    assert!(fixture.is_saved(&saved).await && fixture.is_stored(&saved));

    // Saving has seen the draft when it is discarded.
    let discarded = connections.draft(draft()).await.expect("draft").id;
    let id = RemoteConnectionId::new(&discarded);
    let other = connections.active(&id).editing.lock_owned().await;
    let (kept, ()) = tokio::join!(connections.keep_draft(&discarded), async {
        tokio::time::sleep(soon).await;
        repository.delete(&id, 2, false).expect("delete");
        drop(other);
    });
    assert!(kept.is_err());
    let (listed, drafts) = fixture.listed().await;
    assert_eq!((listed.len(), drafts), (1, vec![]));

    // Both for real, in either order.
    for _ in 0..20 {
        let id = connections.draft(draft()).await.expect("draft").id;
        let (kept, discarded) =
            tokio::join!(connections.keep_draft(&id), connections.discard_draft(&id));
        discarded.expect("discard");
        assert_eq!(kept.is_ok(), connections.get(&id).await.is_ok());
    }
}

/// Nothing lets a project use a draft, but one that does keeps its connection and its password.
#[tokio::test]
async fn a_draft_in_use_is_not_discarded() {
    let fixture = Fixture::new();
    let draft = fixture
        .connections
        .draft(request("new.invalid", RemoteLoginMethod::Password))
        .await
        .expect("draft");
    fixture.remember(&draft.id);
    fixture.use_in_project(&draft.id);
    fixture
        .connections
        .discard_draft(&draft.id)
        .await
        .expect("nothing to do");
    let (_, drafts) = fixture.listed().await;
    assert_eq!(drafts.len(), 1);
    assert!(fixture.is_stored(&draft.id) && fixture.is_saved(&draft.id).await);
}

/// Trouble with the stored connections must not keep Ora from starting.
#[tokio::test]
async fn opening_does_not_touch_what_is_stored() {
    let fixture = Fixture::new();
    let (_, reads) =
        RepositoryPool::observe_reads(|| open(&fixture.pool, &fixture.store, &fixture.events));
    assert_eq!(reads, vec![]);
}

/// The step that failed is named, and later ones are not claimed to have passed.
#[tokio::test]
async fn test_reports_every_step() {
    let fixture = Fixture::new();
    let id = fixture.create().await;
    let report = fixture.connections.test(&id).await.expect("test");
    let failure = report.failure.expect("failure");
    assert_eq!(
        (failure.step, failure.reason, failure.temporary),
        (
            RemoteConnectionStep::CheckConfig,
            RemoteFailureReason::AskpassUnavailable,
            false
        )
    );
    let outcomes: Vec<_> = report.steps.iter().map(|step| step.outcome).collect();
    let mut expected = vec![RemoteTestOutcome::NotReached; 6];
    expected[0] = RemoteTestOutcome::Failed;
    assert_eq!(outcomes, expected);
    assert_eq!(report.server, None);
    assert!(matches!(
        fixture
            .connections
            .get(&id)
            .await
            .expect("connection")
            .state,
        RemoteConnectionState::Failed { .. }
    ));

    let kept = fixture
        .connections
        .change_address(ChangeRemoteAddressRequest {
            id: id.clone(),
            host: "other.invalid".to_owned(),
            port: Some(2222),
        })
        .await
        .expect("answer");
    assert!(matches!(kept, ChangeRemoteAddressResponse::Kept { .. }));
    let connection = fixture.connections.get(&id).await.expect("connection");
    assert_eq!(
        (connection.host.as_str(), connection.port, connection.state),
        ("build.invalid", None, RemoteConnectionState::Disconnected)
    );
}

#[tokio::test]
async fn changing_the_login_drops_what_no_longer_applies() {
    let fixture = Fixture::new();
    let id = fixture.create().await;
    fixture.remember(&id);
    let change = |login, program: &str| SetRemoteLoginRequest {
        id: id.clone(),
        login,
        ssh_program: Some(program.to_owned()),
    };
    let removed = fixture
        .connections
        .set_login(change(RemoteLoginMethod::Password, "/opt/ssh"))
        .await
        .expect("change the program");
    assert!(removed);
    assert!(fixture.is_saved(&id).await, "still the same password");
    let removed = fixture
        .connections
        .set_login(change(RemoteLoginMethod::AutomaticKey, "/opt/ssh"))
        .await
        .expect("change the login");
    assert!(removed && !fixture.is_saved(&id).await && !fixture.is_stored(&id));

    // One the store keeps is reported, and the new login applies all the same.
    fixture.remember(&id);
    fixture
        .store
        .refuses_deletion
        .store(true, Ordering::Relaxed);
    let removed = fixture
        .connections
        .set_login(change(RemoteLoginMethod::Password, "/opt/ssh"))
        .await
        .expect("change the login");
    assert!(!removed && !fixture.is_saved(&id).await && fixture.is_stored(&id));
    let connection = fixture.connections.get(&id).await.expect("connection");
    assert_eq!(connection.login, RemoteLoginMethod::Password);
}

/// Leaves the server as it is.
fn deletion(id: &str) -> DeleteRemoteConnectionRequest {
    DeleteRemoteConnectionRequest {
        id: id.to_owned(),
        clean_server: false,
        even_if_in_use: false,
    }
}

#[tokio::test]
async fn connection_in_use_is_deleted_only_when_told_to() {
    let fixture = Fixture::new();
    let id = fixture.create().await;
    fixture.remember(&id);
    fixture.use_in_project(&id);
    let dependents = vec![RemoteConnectionDependent::Project {
        id: "p".to_owned(),
        name: "App".to_owned(),
    }];
    assert_eq!(
        fixture
            .connections
            .delete(deletion(&id))
            .await
            .expect("answer"),
        DeleteRemoteConnectionResponse::InUse {
            dependents: dependents.clone()
        }
    );
    assert!(fixture.is_saved(&id).await);

    // Told to, it goes with its secret. The project stays and is still listed as using it.
    let request = DeleteRemoteConnectionRequest {
        even_if_in_use: true,
        ..deletion(&id)
    };
    assert_eq!(
        fixture.connections.delete(request).await.expect("answer"),
        DeleteRemoteConnectionResponse::Deleted {
            credential_removed: true,
            may_run: Vec::new()
        }
    );
    assert!(fixture.connections.get(&id).await.is_err());
    assert!(!fixture.is_stored(&id));
    assert_eq!(
        fixture.connections.dependents(&id).await.expect("list"),
        dependents
    );
}

/// A secret the store does not let go is reported, never used again, and removed later.
#[tokio::test]
async fn deleting_leaves_no_secret_behind() {
    let fixture = Fixture::new();
    let (first, second) = (fixture.create().await, fixture.create().await);
    let without = fixture.create().await;
    fixture.remember(&first);
    fixture.remember(&second);
    assert_eq!(
        fixture
            .connections
            .delete(deletion(&first))
            .await
            .expect("delete"),
        DeleteRemoteConnectionResponse::Deleted {
            credential_removed: true,
            may_run: Vec::new(),
        }
    );
    assert!(!fixture.is_stored(&first));

    fixture
        .store
        .refuses_deletion
        .store(true, Ordering::Relaxed);
    assert_eq!(
        fixture
            .connections
            .delete(deletion(&second))
            .await
            .expect("delete"),
        DeleteRemoteConnectionResponse::Deleted {
            credential_removed: false,
            may_run: Vec::new(),
        }
    );
    // Where nothing was remembered, the store is not asked and nothing is reported.
    assert_eq!(
        fixture
            .connections
            .delete(deletion(&without))
            .await
            .expect("delete"),
        DeleteRemoteConnectionResponse::Deleted {
            credential_removed: true,
            may_run: Vec::new(),
        }
    );
    assert_eq!(fixture.listed().await, (vec![], vec![]));
    assert!(fixture.is_stored(&second));
    fixture
        .store
        .refuses_deletion
        .store(false, Ordering::Relaxed);
    let restarted = open(&fixture.pool, &fixture.store, &fixture.events);
    restarted.remove_leftovers().await.expect("clean up");
    assert!(!fixture.is_stored(&second));
}

/// Looking at a connection starts nothing, and whoever looks learns that it was deleted.
#[tokio::test]
async fn status_can_be_followed() {
    let fixture = Fixture::new();
    let id = RemoteConnectionId::new(fixture.create().await);
    let mut status = fixture.connections.status(&id).await.expect("status");
    assert_eq!(*status.borrow(), ConnectionStatus::default());
    fixture.connections.open_for_use(&id).await.expect("open");
    let failed = status
        .wait_for(|status| matches!(status.state, ConnectionState::Failed(_)))
        .await
        .expect("the connection exists")
        .clone();
    assert!(!failed.by_person && failed.person_turns > 0);
    fixture
        .connections
        .delete(deletion(id.as_ref()))
        .await
        .expect("delete");
    while status.changed().await.is_ok() {}
    assert!(fixture.connections.status(&id).await.is_err());
}

/// The question is part of the connection for as long as it is open.
#[tokio::test]
async fn question_waits_for_its_answer() {
    let fixture = Fixture::new();
    let id = fixture.create().await;
    let person = fixture
        .connections
        .active(&RemoteConnectionId::new(id.as_str()))
        .person;
    let ask = |kind| {
        person.ask(Question {
            kind,
            text: "alice@build's password: ".to_owned(),
        })
    };
    let reply = async {
        let prompt = loop {
            let connection = fixture.connections.get(&id).await.expect("connection");
            if let Some(prompt) = connection.prompt {
                break prompt;
            }
            tokio::task::yield_now().await;
        };
        assert_eq!(prompt.kind, RemotePromptKind::Password);
        assert!(prompt.can_remember);
        let answer = |prompt_id: &str, value: &str| AnswerRemotePromptRequest {
            connection_id: id.clone(),
            prompt_id: prompt_id.to_owned(),
            answer: RemotePromptAnswer::Text {
                value: value.to_owned(),
                remember: true,
            },
        };
        assert!(!format!("{:?}", answer("", "typed")).contains("typed"));
        fixture.connections.answer(answer("another", "wrong"));
        fixture.connections.answer(answer(&prompt.id, "typed"));
    };
    let (answer, ()) = tokio::join!(ask(QuestionKind::Password), reply);
    assert_eq!(
        answer,
        Answer::Text {
            secret: Secret::new("typed".to_owned()),
            remember: true
        }
    );
    let connection = fixture.connections.get(&id).await.expect("connection");
    assert_eq!(connection.prompt, None);

    // Without a working secure store there is nothing to offer.
    fixture.store.is_broken.store(true, Ordering::Relaxed);
    let look = async {
        loop {
            if let Some(question) = person.open_question() {
                break question.can_remember;
            }
            tokio::task::yield_now().await;
        }
    };
    let can_remember = tokio::select! {
        _ = ask(QuestionKind::Password) => panic!("nobody answers"),
        can_remember = look => can_remember,
    };
    assert!(!can_remember);
    assert_eq!(person.open_question(), None, "taken back with the login");
}
