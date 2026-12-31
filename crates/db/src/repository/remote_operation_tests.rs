use ora_domain::{
    RemoteConnectionId, RemoteOperation, RemoteOperationId, RemoteOperationKind,
    RemoteOperationPhase, RemoteRegistration, RemoteStop, RemoteStopRequester, SessionId,
};
use pretty_assertions::assert_eq;

use super::SqliteRemoteOperationRepository;
use crate::test_clock::TestClock;
use crate::{DatabaseBootstrapper, DatabaseLocation, default_migration_catalog};

fn repository() -> SqliteRemoteOperationRepository {
    let pool = ora_logging::with_trace_logging(|| {
        DatabaseBootstrapper::new(TestClock::new(1))
            .bootstrap_repository_pool(
                &DatabaseLocation::InMemory,
                &default_migration_catalog().expect("catalog"),
            )
            .expect("database")
    });
    SqliteRemoteOperationRepository::new(pool)
}

fn operation(id: &str) -> RemoteOperation {
    RemoteOperation {
        id: RemoteOperationId::new(id),
        connection_id: RemoteConnectionId::new("c1"),
        session_id: Some(SessionId::new("s1")),
        turn_id: Some("t1".to_owned()),
        kind: RemoteOperationKind::ForegroundCommand,
        subject: "{}".to_owned(),
        record_id: "r1".to_owned(),
        registration: None,
        phase: RemoteOperationPhase::Dispatched,
        outcome: None,
        is_unknown: false,
        processes: None,
        acknowledged: false,
        stop: None,
        discarded: false,
        told: false,
        created_at: 1,
        updated_at: 1,
        finished_at: None,
    }
}

fn registration(epoch: i64, number: i64) -> Option<RemoteRegistration> {
    Some(RemoteRegistration { epoch, number })
}

/// Ends the operation so that nothing about it is open.
fn settle(operation: &mut RemoteOperation) {
    operation.phase = RemoteOperationPhase::Finished;
    operation.outcome = Some("{}".to_owned());
    operation.finished_at = Some(5);
    operation.processes = None;
    operation.acknowledged = true;
}

fn ids(operations: Vec<RemoteOperation>) -> Vec<String> {
    operations
        .into_iter()
        .map(|operation| operation.id.to_string())
        .collect()
}

/// Every column survives a round trip, and changes keep the order in which operations began.
#[test]
fn stores_every_column() {
    let repository = repository();
    let (first, second) = (operation("b"), operation("a"));
    repository.insert(&first).expect("insert");
    repository.insert(&second).expect("insert");
    assert!(repository.insert(&first).is_err(), "an id is used once");

    let mut expected = RemoteOperation {
        registration: registration(7, 3),
        phase: RemoteOperationPhase::Finished,
        outcome: Some(r#"{"unknown":{}}"#.to_owned()),
        is_unknown: true,
        processes: Some("[]".to_owned()),
        acknowledged: true,
        stop: Some(RemoteStop {
            by: RemoteStopRequester::User,
            pending: true,
        }),
        discarded: true,
        told: true,
        finished_at: Some(9),
        ..first.clone()
    };
    let missing = RemoteOperationId::new("missing");
    let changed = repository
        .update(&[first.id.clone(), missing], 20, |operation| {
            *operation = expected.clone();
        })
        .expect("update");
    expected.updated_at = 20;
    assert_eq!(changed, std::slice::from_ref(&expected));
    assert_eq!(
        repository.find(&first.id).expect("find"),
        Some(expected.clone())
    );
    let session = SessionId::new("s1");
    assert_eq!(
        repository.of_session(&session).expect("session"),
        [expected, second]
    );
}

/// One change that cannot be stored undoes the others as well.
#[test]
fn changes_together_or_not_at_all() {
    let repository = repository();
    let operations = [operation("a"), operation("b")];
    for operation in &operations {
        repository.insert(operation).expect("insert");
    }
    let result = repository.update(
        &operations.clone().map(|operation| operation.id),
        2,
        |operation| {
            operation.phase = RemoteOperationPhase::Finished;
            // The outcome of "b" is missing, which the table refuses.
            if operation.id.as_ref() == "a" {
                settle(operation);
            }
        },
    );
    assert!(result.is_err());
    let session = SessionId::new("s1");
    assert_eq!(
        repository.of_session(&session).expect("session"),
        operations
    );
}

#[test]
fn finds_what_is_still_open() {
    let repository = repository();
    let connection = RemoteConnectionId::new("c1");
    let mut settled = operation("settled");
    settle(&mut settled);
    let mut processes = settled.clone();
    processes.id = RemoteOperationId::new("processes");
    processes.processes = Some("[]".to_owned());
    let mut unacknowledged = settled.clone();
    unacknowledged.id = RemoteOperationId::new("unacknowledged");
    unacknowledged.acknowledged = false;
    unacknowledged.is_unknown = true;
    let mut stopping = settled.clone();
    stopping.id = RemoteOperationId::new("stopping");
    stopping.stop = Some(RemoteStop {
        by: RemoteStopRequester::Agent,
        pending: true,
    });
    let mut elsewhere = operation("elsewhere");
    elsewhere.connection_id = RemoteConnectionId::new("c2");
    elsewhere.session_id = Some(SessionId::new("s2"));
    let running = operation("running");
    for operation in [
        &settled,
        &processes,
        &unacknowledged,
        &stopping,
        &elsewhere,
        &running,
    ] {
        repository.insert(operation).expect("insert");
    }
    assert_eq!(
        ids(repository.open(&connection).expect("open")),
        ["processes", "unacknowledged", "stopping", "running"]
    );
    let session = SessionId::new("s1");
    assert_eq!(
        ids(repository.untold_unknown(&session).expect("unknown")),
        ["unacknowledged"]
    );
    let untold = || ids(repository.untold_unknown_on(&connection).expect("unknown"));
    assert_eq!(untold(), ["unacknowledged"]);

    repository
        .update(&[settled.id.clone(), running.id.clone()], 3, |operation| {
            operation.discarded = true
        })
        .expect("discard");
    repository.remove_discarded(&connection).expect("remove");
    assert_eq!(repository.find(&settled.id).expect("find"), None);
    assert!(repository.find(&running.id).expect("find").is_some());

    repository.remove_connection(&connection).expect("remove");
    assert!(repository.open(&connection).expect("open").is_empty());
    assert!(repository.find(&elsewhere.id).expect("find").is_some());
}

/// The witness is chosen by the server's own order, and only within one of its records.
#[test]
fn finds_the_operation_the_server_registered_last() {
    let repository = repository();
    for (id, record, registration) in [
        ("previous", "r1", registration(4, 9)),
        ("latest", "r1", registration(5, 2)),
        ("old", "r1", registration(5, 1)),
        ("silent", "r1", None),
        ("other", "r2", registration(6, 1)),
        // From a helper that does not count.
        ("sent first", "r4", registration(1, 0)),
        ("sent last", "r4", registration(1, 0)),
    ] {
        let mut operation = operation(id);
        operation.record_id = record.to_owned();
        operation.registration = registration;
        repository.insert(&operation).expect("insert");
    }
    let last = |record: &str| {
        repository
            .last_registered(&RemoteConnectionId::new("c1"), record)
            .expect("query")
            .map(|operation| operation.id.to_string())
    };
    assert_eq!(last("r1").as_deref(), Some("latest"));
    assert_eq!(last("r3"), None);
    assert_eq!(last("r4").as_deref(), Some("sent last"));

    let connection = RemoteConnectionId::new("c1");
    repository
        .forget_registrations(&connection, "r1", &[RemoteOperationId::new("old")])
        .expect("forget");
    assert_eq!(last("r1").as_deref(), Some("old"));
    assert_eq!(last("r2").as_deref(), Some("other"));
}
