use ora_application::ProjectRepository as _;
use ora_domain::{
    AuditFields, Project, ProjectId, RemoteAddress, RemoteConnection, RemoteConnectionDependent,
    RemoteConnectionId, RemoteCredential, RemoteHostKey, RemoteLogin, SessionId, WorkspaceLocation,
};
use pretty_assertions::assert_eq;

use super::{DeleteRemoteConnection, SqliteRemoteConnectionRepository};
use crate::test_clock::TestClock;
use crate::{
    DatabaseBootstrapper, DatabaseLocation, RepositoryPool, SqliteCascadeRepository,
    SqliteProjectRepository, default_migration_catalog,
};

fn pool() -> RepositoryPool {
    ora_logging::with_trace_logging(|| {
        DatabaseBootstrapper::new(TestClock::new(1))
            .bootstrap_repository_pool(
                &DatabaseLocation::InMemory,
                &default_migration_catalog().expect("catalog"),
            )
            .expect("database")
    })
}

fn connection(id: &str) -> RemoteConnection {
    RemoteConnection {
        id: RemoteConnectionId::new(id),
        name: "Build server".to_owned(),
        address: RemoteAddress {
            host: "build".to_owned(),
            port: None,
        },
        user: "alice".to_owned(),
        login: RemoteLogin::Password,
        ssh_program: None,
        host_key: RemoteHostKey::Unconfirmed,
        credential: RemoteCredential::None,
        known_epoch: 0,
        is_draft: false,
        audit_fields: AuditFields::new(1, 1, false),
    }
}

/// What is only being added is told apart until it is kept.
#[test]
fn a_draft_becomes_a_saved_connection() {
    let repository = SqliteRemoteConnectionRepository::new(pool());
    let mut expected = connection("c1");
    expected.is_draft = true;
    repository.insert(&expected).expect("insert");
    assert_eq!(repository.list().expect("list"), vec![expected.clone()]);
    assert!(repository.keep(&expected.id, 2).expect("keep"));
    expected.is_draft = false;
    expected.audit_fields.updated_at = 2;
    assert_eq!(repository.list().expect("list"), vec![expected.clone()]);
    // Neither a saved connection nor a deleted draft can be kept.
    assert!(!repository.keep(&expected.id, 3).expect("saved"));
    assert_eq!(repository.list().expect("list"), vec![expected]);
    let mut deleted = connection("c2");
    deleted.is_draft = true;
    repository.insert(&deleted).expect("insert");
    repository.delete(&deleted.id, 4, false).expect("delete");
    assert!(!repository.keep(&deleted.id, 5).expect("deleted"));
}

/// Every change survives a round trip and leaves the other columns alone.
#[test]
fn stores_each_change_on_its_own() {
    let repository = SqliteRemoteConnectionRepository::new(pool());
    let mut expected = connection("c1");
    repository.insert(&expected).expect("insert");
    let id = expected.id.clone();
    let login = RemoteLogin::KeyFile {
        path: "/home/张三/my keys/id".to_owned(),
    };
    let address = RemoteAddress {
        host: "10.0.0.2".to_owned(),
        port: Some(2222),
    };
    repository.rename(&id, "Renamed", 2).expect("rename");
    repository.set_address(&id, &address, 3).expect("address");
    repository
        .set_login(&id, &login, Some("/opt/ssh"), 4)
        .expect("login");
    repository
        .confirm_host_key(&id, "ssh-ed25519 AAAA", 5)
        .expect("host key");
    repository
        .set_credential(&id, RemoteCredential::Disabled, 6)
        .expect("credential");
    repository.raise_known_epoch(&id, 7, 7).expect("epoch");
    repository.raise_known_epoch(&id, 3, 8).expect("old epoch");
    expected.name = "Renamed".to_owned();
    expected.address = address;
    expected.login = login;
    expected.ssh_program = Some("/opt/ssh".to_owned());
    expected.host_key = RemoteHostKey::Confirmed("ssh-ed25519 AAAA".to_owned());
    expected.credential = RemoteCredential::Disabled;
    expected.known_epoch = 7;
    expected.audit_fields.updated_at = 8;
    assert_eq!(repository.list().expect("list"), vec![expected]);
}

/// A confirmed connection whose key went missing is not mistaken for a new one.
#[test]
fn notices_a_missing_host_key() {
    let pool = pool();
    let repository = SqliteRemoteConnectionRepository::new(pool.clone());
    let mut lost = connection("c1");
    repository.insert(&lost).expect("insert");
    repository
        .confirm_host_key(&lost.id, "ssh-ed25519 AAAA", 1)
        .expect("host key");
    pool.with_connection(|connection| {
        connection.execute("UPDATE remote_connections SET host_key = NULL", [])?;
        Ok(())
    })
    .expect("damage the record");
    lost.host_key = RemoteHostKey::Lost;
    assert_eq!(repository.find(&lost.id).expect("find"), Some(lost));
}

/// A connection stays until the last project and session using it are gone.
#[test]
fn refuses_to_delete_a_connection_in_use() {
    let pool = pool();
    let repository = SqliteRemoteConnectionRepository::new(pool.clone());
    for id in ["c1", "c2"] {
        repository.insert(&connection(id)).expect("insert");
    }
    let (used, unused) = (RemoteConnectionId::new("c1"), RemoteConnectionId::new("c2"));
    let project = Project::new(ProjectId::new("p"), "Remote", AuditFields::new(1, 1, false));
    SqliteProjectRepository::new(pool.clone())
        .create_project(
            project.clone(),
            WorkspaceLocation::Ssh {
                connection_id: RemoteConnectionId::new("c1"),
                path: ora_domain::RemotePath::parse("/srv/app").expect("server path"),
            },
        )
        .expect("project");
    pool.with_connection(|connection| {
        connection.execute(
            "INSERT INTO sessions (id, workspace_id, title, agent_cli, agent_session_id,
                status, created_at, updated_at)
             SELECT 's', id, 'Fix the build', 'official/claude', 'a', 1, 1, 1 FROM workspaces",
            [],
        )?;
        Ok(())
    })
    .expect("session");
    let dependents = vec![
        RemoteConnectionDependent::Project {
            id: project.id.clone(),
            name: "Remote".to_owned(),
        },
        RemoteConnectionDependent::Session {
            id: SessionId::new("s"),
            title: Some("Fix the build".to_owned()),
            project_id: project.id.clone(),
            project_name: "Remote".to_owned(),
        },
    ];
    assert_eq!(repository.dependents(&used).expect("list"), dependents);
    assert_eq!(
        repository.delete(&used, 2, false).expect("delete"),
        DeleteRemoteConnection::InUse(dependents)
    );
    assert_eq!(
        repository.delete(&unused, 2, false).expect("delete"),
        DeleteRemoteConnection::Deleted {
            had_credential: false
        }
    );
    SqliteCascadeRepository::new(pool)
        .delete_project(&project.id, 3)
        .expect("delete the project");
    assert_eq!(
        repository.delete(&used, 4, false).expect("delete"),
        DeleteRemoteConnection::Deleted {
            had_credential: false
        }
    );
    assert_eq!(
        repository.delete(&used, 5, false).expect("delete"),
        DeleteRemoteConnection::NotFound
    );
    assert_eq!(repository.list().expect("list"), vec![]);
}

/// Told to, a connection goes although a project uses it. The project stays and still names it.
#[test]
fn deletes_a_connection_in_use_when_told_to() {
    let pool = pool();
    let repository = SqliteRemoteConnectionRepository::new(pool.clone());
    repository.insert(&connection("c1")).expect("insert");
    let used = RemoteConnectionId::new("c1");
    let project = Project::new(ProjectId::new("p"), "Remote", AuditFields::new(1, 1, false));
    let projects = SqliteProjectRepository::new(pool);
    projects
        .create_project(
            project.clone(),
            WorkspaceLocation::Ssh {
                connection_id: used.clone(),
                path: ora_domain::RemotePath::parse("/srv/app").expect("server path"),
            },
        )
        .expect("project");
    assert_eq!(
        repository.delete(&used, 2, true).expect("delete"),
        DeleteRemoteConnection::Deleted {
            had_credential: false
        }
    );
    assert_eq!(repository.find(&used).expect("find"), None);
    assert_eq!(
        repository.dependents(&used).expect("list"),
        vec![RemoteConnectionDependent::Project {
            id: project.id.clone(),
            name: "Remote".to_owned(),
        }]
    );
    assert!(
        projects
            .find_project(&project.id)
            .expect("find the project")
            .is_some()
    );
}

/// Servers keep this computer's records under its name, so it never changes once given.
#[test]
fn keeps_the_first_computer_id() {
    let repository = SqliteRemoteConnectionRepository::new(pool());
    let ids = ["first", "second"].map(|id| repository.computer_id(id).expect("id"));
    assert_eq!(ids, ["first".to_owned(), "first".to_owned()]);
}

/// An unused secret stays listed until it is gone, also after its connection was deleted.
#[test]
fn lists_credentials_that_are_out_of_use() {
    let repository = SqliteRemoteConnectionRepository::new(pool());
    for id in ["c1", "c2"] {
        repository.insert(&connection(id)).expect("insert");
    }
    let (deleted, kept) = (RemoteConnectionId::new("c1"), RemoteConnectionId::new("c2"));
    for id in [&deleted, &kept] {
        repository
            .set_credential(id, RemoteCredential::Saved, 1)
            .expect("save");
    }
    assert_eq!(repository.leftover_credentials().expect("list"), vec![]);
    repository.delete(&deleted, 2, false).expect("delete");
    assert_eq!(
        repository.leftover_credentials().expect("list"),
        vec![deleted.clone()]
    );
    let gone = RemoteConnectionId::new("never-stored");
    assert_eq!(
        [&deleted, &kept, &gone].map(|id| repository.is_credential_unused(id).expect("state")),
        [true, false, true]
    );
    for id in [&deleted, &kept] {
        repository.credential_removed(id).expect("record");
    }
    assert_eq!(repository.leftover_credentials().expect("list"), vec![]);
    let kept = repository.find(&kept).expect("find").expect("connection");
    assert_eq!(kept.credential, RemoteCredential::Saved);
}
