use std::sync::Arc;
use std::sync::atomic::Ordering;

use ora_db::{
    DatabaseBootstrapper, DatabaseLocation, RepositoryPool, SqliteRemoteConnectionRepository,
    default_migration_catalog,
};
use ora_domain::{
    AuditFields, RemoteAddress, RemoteConnection, RemoteConnectionId, RemoteCredential,
    RemoteHostKey, RemoteLogin,
};
use ora_remote::{ConnectionRecords as _, HostKey, HostTrust, Profile, Records as _, Secret};
use pretty_assertions::assert_eq;

use super::{StoredConnection, profile};
use crate::clock::SystemClock;
use crate::remote_connection::fake_store::FakeStore;

const KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILoRqSr5jHUiCytbGuyWf0WHoi8TIlxnmhm2u3UDRm+v";
const OTHER_KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";

/// One stored connection. Opening its records again stands for a restart of Ora.
struct Fixture {
    pool: RepositoryPool,
    store: Arc<FakeStore>,
}

impl Fixture {
    fn new(login: RemoteLogin) -> Self {
        Self::at(&DatabaseLocation::InMemory, login)
    }

    fn at(location: &DatabaseLocation, login: RemoteLogin) -> Self {
        let pool = ora_logging::with_trace_logging(|| {
            DatabaseBootstrapper::new(crate::test_clock::TestClock)
                .bootstrap_repository_pool(location, &default_migration_catalog().expect("catalog"))
                .expect("database")
        });
        let fixture = Self {
            pool,
            store: Arc::default(),
        };
        fixture
            .repository()
            .insert(&RemoteConnection {
                id: RemoteConnectionId::new("c1"),
                name: "Build".to_owned(),
                address: RemoteAddress {
                    host: "build".to_owned(),
                    port: None,
                },
                user: "alice".to_owned(),
                login,
                ssh_program: None,
                host_key: RemoteHostKey::Confirmed(KEY.to_owned()),
                credential: RemoteCredential::None,
                known_epoch: 0,
                is_draft: false,
                audit_fields: AuditFields::new(1, 1, false),
            })
            .expect("insert");
        fixture
    }

    fn repository(&self) -> SqliteRemoteConnectionRepository {
        SqliteRemoteConnectionRepository::new(self.pool.clone())
    }

    fn records(&self) -> StoredConnection {
        StoredConnection::new(
            RemoteConnectionId::new("c1"),
            self.repository(),
            self.store.clone(),
            SystemClock,
        )
    }

    fn connection(&self) -> RemoteConnection {
        self.repository()
            .find(&RemoteConnectionId::new("c1"))
            .expect("find")
            .expect("connection")
    }

    fn profile(&self) -> Profile {
        profile(&self.connection()).expect("valid profile")
    }

    fn remember(&self, secret: &str) {
        let key = HostKey::parse(KEY).expect("key");
        self.records()
            .remember_credential(&self.profile(), &key, &Secret::new(secret.to_owned()))
            .expect("remember");
    }

    fn saved(&self) -> Option<String> {
        self.records()
            .saved_credential(&self.profile())
            .map(|secret| secret.expose().to_owned())
    }

    fn is_stored(&self) -> bool {
        !self.store.entries.lock().expect("entries").is_empty()
    }
}

/// A remembered password survives a restart, and only the secure store holds it.
#[test]
fn remembers_a_password_outside_the_database() {
    let fixture = Fixture::new(RemoteLogin::Password);
    assert_eq!(fixture.saved(), None);
    fixture.remember("hunter2");
    assert_eq!(fixture.saved().as_deref(), Some("hunter2"));
    assert!(!format!("{:?}", fixture.connection()).contains("hunter2"));
    fixture.records().discard_credential().expect("discard");
    assert_eq!(fixture.saved(), None);
    assert!(!fixture.is_stored());
    assert_eq!(fixture.connection().credential, RemoteCredential::None);
}

/// A refused password that cannot be deleted stays out of use after a restart, until a new one
/// replaces it.
#[test]
fn undeletable_credential_is_never_used_again() {
    let fixture = Fixture::new(RemoteLogin::Password);
    fixture.remember("old");
    fixture
        .store
        .refuses_deletion
        .store(true, Ordering::Relaxed);
    assert!(fixture.records().discard_credential().is_err());
    assert!(fixture.is_stored());
    assert_eq!(fixture.saved(), None);
    assert_eq!(fixture.connection().credential, RemoteCredential::Disabled);
    fixture.remember("new");
    assert_eq!(fixture.saved().as_deref(), Some("new"));
}

/// When the database fails after the secure store took the password, the password does not stay
/// there unnoticed: it goes at once, or stays listed for the next start.
#[test]
fn password_that_cannot_be_recorded_is_taken_back() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("ora.db");
    let fixture = Fixture::at(&DatabaseLocation::Path(path.clone()), RemoteLogin::Password);
    rusqlite::Connection::open(&path)
        .and_then(|database| {
            database.execute_batch(
                "CREATE TRIGGER full BEFORE UPDATE OF credential_state ON remote_connections
                 WHEN NEW.credential_state = 'saved'
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END",
            )
        })
        .expect("trigger");
    let remember = || {
        fixture.records().remember_credential(
            &fixture.profile(),
            &HostKey::parse(KEY).expect("key"),
            &Secret::new("hunter2".to_owned()),
        )
    };
    assert!(remember().is_err());
    assert!(!fixture.is_stored());
    assert_eq!(fixture.connection().credential, RemoteCredential::None);

    fixture
        .store
        .refuses_deletion
        .store(true, Ordering::Relaxed);
    assert!(remember().is_err());
    assert!(fixture.is_stored());
    assert_eq!(fixture.saved(), None);
    assert_eq!(
        fixture.repository().leftover_credentials().expect("list"),
        vec![RemoteConnectionId::new("c1")]
    );
}

/// A password belongs to one server key and a passphrase to one key file; for anything else the
/// entry is not returned and is removed.
#[test]
fn credential_applies_only_to_what_it_was_remembered_for() {
    let fixture = Fixture::new(RemoteLogin::Password);
    fixture.remember("hunter2");
    fixture
        .repository()
        .confirm_host_key(&RemoteConnectionId::new("c1"), OTHER_KEY, 2)
        .expect("another key");
    assert_eq!(fixture.saved(), None);
    assert!(!fixture.is_stored());

    let absolute = |name: &str| {
        std::env::temp_dir()
            .join(name)
            .to_string_lossy()
            .into_owned()
    };
    let key_file = |name| RemoteLogin::KeyFile {
        path: absolute(name),
    };
    let fixture = Fixture::new(key_file("one"));
    fixture.remember("open sesame");
    assert_eq!(fixture.saved().as_deref(), Some("open sesame"));
    fixture
        .repository()
        .set_login(&RemoteConnectionId::new("c1"), &key_file("two"), None, 2)
        .expect("another key file");
    assert_eq!(fixture.saved(), None);
    assert!(!fixture.is_stored());
}

/// Without a chosen key file no passphrase is kept.
#[test]
fn automatic_key_login_keeps_nothing() {
    let fixture = Fixture::new(RemoteLogin::AutomaticKey);
    fixture.remember("open sesame");
    assert!(!fixture.is_stored());
    assert_eq!(fixture.connection().credential, RemoteCredential::None);
}

/// Servers recognize this computer by the same name after a restart.
#[test]
fn introduces_itself_with_the_same_name() {
    let fixture = Fixture::new(RemoteLogin::Password);
    let first = fixture.records().introduction().expect("introduction");
    assert_eq!(fixture.records().introduction(), Ok(first));
}

/// A key that is missing or unreadable stops the connection instead of starting over.
#[test]
fn damaged_host_key_counts_as_lost() {
    let fixture = Fixture::new(RemoteLogin::Password);
    fixture
        .repository()
        .confirm_host_key(&RemoteConnectionId::new("c1"), "ssh-ed25519 ???", 2)
        .expect("damage");
    assert_eq!(fixture.profile().trust, HostTrust::Lost);
}
