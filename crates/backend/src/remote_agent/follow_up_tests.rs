use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use futures::future::BoxFuture;
use ora_agent_runtime::{PromptEndCause, TurnOrigin};
use ora_db::{RepositoryPool, SqliteRemoteOperationRepository};
use ora_domain::{
    RemoteConnectionId, RemoteMissedCall, RemoteOperation, RemoteOperationId, RemoteOperationKind,
    RemoteOperationPhase, RemoteStop, RemoteStopRequester, SessionId,
};
use ora_remote_operations::{Outcome, RemoteOperations, UnknownOutcome};
use ora_remote_protocol::{EndStatus, OperationId};
use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::TempDir;

use super::{FollowUps, MissedCalls, StartError, Surroundings, Unsaid, Usable};
use crate::workspace::execution_tests::seeding_pool;

type Admit = Box<dyn FnOnce() -> bool + Send + Sync>;

/// Accepts every turn that is still wanted, or fails like an agent that cannot be started.
#[derive(Clone)]
struct Turns {
    begun: Arc<Mutex<usize>>,
    is_broken: bool,
    is_occupied: bool,
    /// The server can be used.
    is_usable: Arc<AtomicBool>,
    /// The count of the person's turns, now and when the server could last be used.
    turns: Arc<AtomicU64>,
    last_usable: Arc<AtomicU64>,
}

impl Default for Turns {
    fn default() -> Self {
        Self {
            begun: Arc::default(),
            is_broken: false,
            is_occupied: false,
            is_usable: Arc::new(AtomicBool::new(true)),
            turns: Arc::default(),
            last_usable: Arc::default(),
        }
    }
}

impl Turns {
    fn now(&self) -> Option<Usable> {
        let turns = self.turns.load(Ordering::Relaxed);
        self.is_usable.load(Ordering::Relaxed).then(|| Usable {
            turns,
            needed_person: self.last_usable.load(Ordering::Relaxed) != turns,
        })
    }
}

impl Surroundings for Turns {
    fn is_usable(&self, _: &RemoteConnectionId) -> bool {
        self.is_usable.load(Ordering::Relaxed)
    }

    fn usable(&self, _: &RemoteConnectionId) -> BoxFuture<'static, Option<Usable>> {
        Box::pin(std::future::ready(self.now()))
    }

    fn start(&self, _: SessionId, admit: Admit) -> BoxFuture<'static, Result<(), StartError>> {
        let this = self.clone();
        Box::pin(async move {
            if this.is_broken {
                let error = std::io::Error::other("no agent");
                return Err(StartError::Failed(crate::BackendError::internal(
                    "gone", error,
                )));
            }
            if this.is_occupied || !admit() {
                return Err(StartError::Busy);
            }
            *this.begun.lock().expect("lock") += 1;
            Ok(())
        })
    }
}

/// One session with its record of operations.
struct Case {
    follow_ups: FollowUps,
    operations: RemoteOperations,
    turns: Turns,
    pool: RepositoryPool,
    session: SessionId,
    _directory: TempDir,
}

impl Case {
    fn new(turns: Turns) -> Self {
        let directory = TempDir::new().expect("create directory");
        let pool = seeding_pool(directory.path());
        let operations = RemoteOperations::new(pool.clone());
        Self {
            follow_ups: FollowUps::new(
                operations.clone(),
                MissedCalls::new(pool.clone()),
                turns.clone(),
            ),
            operations,
            turns,
            pool,
            session: SessionId::new("s1"),
            _directory: directory,
        }
    }

    /// Puts a finished command on record that the agent has not been told about.
    fn finished(&self, id: &str, outcome: &Outcome, stop: Option<RemoteStopRequester>) {
        SqliteRemoteOperationRepository::new(self.pool.clone())
            .insert(&RemoteOperation {
                id: RemoteOperationId::new(id),
                connection_id: RemoteConnectionId::new("c1"),
                session_id: Some(self.session.clone()),
                turn_id: None,
                kind: RemoteOperationKind::BackgroundCommand,
                subject: json!({
                    "command": { "command": "make", "directory": "/srv", "mode": "background" }
                })
                .to_string(),
                record_id: "r1".to_owned(),
                registered_at: None,
                phase: RemoteOperationPhase::Finished,
                outcome: Some(serde_json::to_string(outcome).expect("outcome")),
                is_unknown: matches!(outcome, Outcome::Unknown(_)),
                processes: None,
                acknowledged: true,
                stop: stop.map(|by| RemoteStop { by, pending: false }),
                discarded: false,
                told: false,
                created_at: 1,
                updated_at: 1,
                finished_at: Some(2),
            })
            .expect("store operation");
    }

    fn exited(&self, id: &str) {
        self.finished(id, &Outcome::Exited(EndStatus::Code(0)), None);
    }

    fn begin(&self, name: &str, origin: TurnOrigin) {
        let connection = RemoteConnectionId::new("c1");
        self.follow_ups
            .turn_began(&self.session, connection, name, origin);
    }

    async fn end(&self, name: &str, cause: PromptEndCause) {
        self.follow_ups
            .turn_ended(&self.session, name, Some(cause))
            .await;
    }

    /// A turn of the user that ends well.
    async fn talk(&self) {
        self.begin("user", TurnOrigin::Message);
        self.end("user", PromptEndCause::Settled).await;
    }

    async fn result_came_in(&self) {
        self.follow_ups.go_on_if_due(&self.session).await;
    }

    /// The agent asks for a file while the server is away.
    async fn missed(&self, path: &str, turns: Option<u64>) {
        self.went_away();
        self.follow_ups.missed(&self.session, call(path), turns);
        self.follow_ups.settle_missed(&self.session).await;
    }

    fn went_away(&self) {
        self.turns.is_usable.store(false, Ordering::Relaxed);
    }

    /// The server is connected again and what became of earlier operations is known, but nobody
    /// has been told so.
    fn is_ready(&self, turns: u64) {
        self.turns.turns.store(turns, Ordering::Relaxed);
        self.turns.is_usable.store(true, Ordering::Relaxed);
    }

    /// The server can be used again after so many turns of the person.
    async fn came_back(&self, turns: u64) {
        self.is_ready(turns);
        let usable = self.turns.now().expect("usable");
        self.follow_ups.came_back(&self.session, usable).await;
        self.turns.last_usable.store(turns, Ordering::Relaxed);
        self.follow_ups.go_on_if_due(&self.session).await;
    }

    async fn unsaid(&self) -> Vec<RemoteMissedCall> {
        self.follow_ups.unsaid(&self.session).await.missed
    }

    fn begun(&self) -> usize {
        *self.turns.begun.lock().expect("lock")
    }

    async fn waits_for_user(&self) -> bool {
        let operations = self.operations.list(&self.session).await.expect("list");
        self.follow_ups
            .waits_for_user(&self.session, &operations)
            .await
    }
}

fn call(path: &str) -> RemoteMissedCall {
    RemoteMissedCall {
        key: path.to_owned(),
        connection_id: RemoteConnectionId::new("c1"),
        tool: "remote_read".to_owned(),
        subject: path.to_owned(),
        missed_at: 1,
    }
}

fn id(id: &str) -> OperationId {
    OperationId::new(id).expect("id")
}

/// Results that come in while the agent is busy wait for the end of its turn, and then share one.
#[tokio::test]
async fn several_results_begin_one_turn_when_the_agent_is_free() {
    let case = Case::new(Turns::default());
    case.begin("user", TurnOrigin::Message);
    case.exited("a");
    case.exited("b");
    case.result_came_in().await;
    assert_eq!(case.begun(), 0);
    case.end("user", PromptEndCause::Settled).await;
    assert_eq!(case.begun(), 1);
    // A third one while the turn is still being set up.
    case.exited("c");
    case.result_came_in().await;
    assert_eq!(case.begun(), 1);

    case.begin("ora", TurnOrigin::Host);
    let told = vec![id("a"), id("b"), id("c")];
    case.follow_ups
        .carries(&case.session, "ora", told, Vec::new());
    case.end("ora", PromptEndCause::Settled).await;
    assert_eq!(case.begun(), 1, "everything has been told");
}

/// After a stop, a crash or a restart somebody has to want the agent to go on.
#[tokio::test]
async fn the_user_decides_after_an_interruption() {
    for cause in [
        None,
        Some(PromptEndCause::UserStopped),
        Some(PromptEndCause::SessionCrashed),
    ] {
        let case = Case::new(Turns::default());
        if let Some(cause) = cause {
            case.begin("user", TurnOrigin::Message);
            case.end("user", cause).await;
        }
        case.exited("a");
        case.result_came_in().await;
        assert_eq!(
            (case.begun(), case.waits_for_user().await),
            (0, true),
            "{cause:?}"
        );

        case.follow_ups.go_on(&case.session).await.expect("go on");
        assert_eq!(
            (case.begun(), case.waits_for_user().await),
            (1, false),
            "{cause:?}"
        );
    }
}

/// A message of the user lifts every restriction, too.
#[tokio::test]
async fn a_message_lets_later_results_through() {
    let case = Case::new(Turns::default());
    case.begin("user", TurnOrigin::Message);
    case.end("user", PromptEndCause::UserStopped).await;
    case.talk().await;
    case.exited("a");
    case.result_came_in().await;
    assert_eq!(case.begun(), 1);
}

/// A result is not lost with the turn that carried it, and not sent over and over either.
#[tokio::test]
async fn a_failed_turn_keeps_its_results_and_is_not_repeated() {
    let case = Case::new(Turns::default());
    case.talk().await;
    case.exited("a");
    case.result_came_in().await;
    case.begin("ora", TurnOrigin::Host);
    case.follow_ups
        .carries(&case.session, "ora", vec![id("a")], Vec::new());
    case.end("ora", PromptEndCause::InactivityTimeout).await;
    assert_eq!((case.begun(), case.waits_for_user().await), (1, true));
    assert_eq!(
        case.follow_ups.unsaid(&case.session).await,
        Unsaid {
            origin: TurnOrigin::Message,
            again: vec![id("a")],
            missed: Vec::new(),
        }
    );

    let broken = Turns {
        is_broken: true,
        ..Turns::default()
    };
    let occupied = Turns {
        is_occupied: true,
        ..Turns::default()
    };
    for turns in [broken, occupied] {
        let case = Case::new(turns);
        case.talk().await;
        case.exited("a");
        case.result_came_in().await;
        assert!(case.waits_for_user().await, "somebody has to know");
    }
}

/// What the user stopped, or what may have been half done, is no reason to begin.
#[tokio::test]
async fn some_results_only_come_along() {
    let case = Case::new(Turns::default());
    case.talk().await;
    let ended = Outcome::Exited(EndStatus::Signal(15));
    case.finished("a", &ended, Some(RemoteStopRequester::User));
    case.result_came_in().await;
    assert_eq!((case.begun(), case.waits_for_user().await), (0, false));

    let unknown = Outcome::Unknown(UnknownOutcome::RecordsLost);
    case.finished("b", &unknown, None);
    case.finished("c", &ended, Some(RemoteStopRequester::Agent));
    case.result_came_in().await;
    assert_eq!((case.begun(), case.waits_for_user().await), (0, true));

    case.operations
        .mark_told(&case.session, &[id("b")])
        .await
        .expect("told");
    case.result_came_in().await;
    assert_eq!(
        case.begun(),
        1,
        "the agent asked for this stop and wants to know"
    );
}

/// If both begin at the same time, only the turn of the user runs.
#[tokio::test]
async fn the_user_is_faster() {
    let case = Case::new(Turns::default());
    case.talk().await;
    case.exited("a");
    let attempt = case.follow_ups.with(&case.session, super::Follow::begin);
    case.begin("user", TurnOrigin::Message);
    let started = case.follow_ups.start(&case.session, attempt).await;
    assert!(matches!(started, Err(StartError::Busy)));
    assert_eq!(case.begun(), 0);
    case.end("user", PromptEndCause::Settled).await;
    assert_eq!(case.begun(), 1, "the message did not carry the result");
}

/// The agent goes on once per recovery, and only if nobody had to help in between.
#[tokio::test]
async fn a_connection_that_came_back_by_itself_lets_the_agent_go_on() {
    for (turns, begun, waits) in [(4, 1, false), (6, 0, true)] {
        let case = Case::new(Turns::default());
        case.came_back(4).await;
        case.begin("user", TurnOrigin::Message);
        case.missed("a", Some(4)).await;
        case.missed("b", Some(4)).await;
        case.end("user", PromptEndCause::Settled).await;
        assert_eq!(case.begun(), 0, "the server is still away");
        assert!(!case.waits_for_user().await, "nobody can go on yet");
        case.came_back(turns).await;
        assert_eq!((case.begun(), case.waits_for_user().await), (begun, waits));
    }
    // The agent was told to wait for the user, whatever happens to the connection.
    let case = Case::new(Turns::default());
    case.begin("user", TurnOrigin::Message);
    case.missed("a", None).await;
    case.end("user", PromptEndCause::Settled).await;
    case.came_back(0).await;
    assert_eq!((case.begun(), case.waits_for_user().await), (0, true));
}

/// A result whose connection the user had to bring back waits, too. One that comes in later on a
/// connection that stays up does not.
#[tokio::test]
async fn results_wait_after_the_person_had_to_connect() {
    // Whoever notices the result first: while it is looked up, or just before all is settled.
    for is_ready in [false, true] {
        let case = Case::new(Turns::default());
        case.talk().await;
        case.went_away();
        case.exited("a");
        if is_ready {
            case.is_ready(2);
        }
        case.result_came_in().await;
        assert_eq!(case.begun(), 0, "ready: {is_ready}");
        case.came_back(2).await;
        case.result_came_in().await;
        assert_eq!(
            (case.begun(), case.waits_for_user().await),
            (0, true),
            "ready: {is_ready}"
        );
    }

    let case = Case::new(Turns::default());
    case.talk().await;
    case.came_back(2).await;
    case.exited("a");
    case.result_came_in().await;
    assert_eq!(case.begun(), 1);
}

/// After a login results come in one by one. The agent gets them together with what it missed, in
/// one turn that begins when it can work again, and not at all if one of them is unknown.
#[tokio::test]
async fn one_recovery_begins_one_turn_and_not_before_it_is_complete() {
    let case = Case::new(Turns::default());
    case.begin("user", TurnOrigin::Message);
    case.missed("a", Some(0)).await;
    case.end("user", PromptEndCause::Settled).await;
    for id in ["a", "b"] {
        case.exited(id);
        case.result_came_in().await;
        assert_eq!(case.begun(), 0, "the look-up still goes on");
    }
    case.came_back(0).await;
    case.result_came_in().await;
    assert_eq!(case.begun(), 1);

    let case = Case::new(Turns::default());
    case.talk().await;
    case.went_away();
    case.exited("a");
    case.result_came_in().await;
    let unknown = Outcome::Unknown(UnknownOutcome::RecordsLost);
    case.finished("b", &unknown, None);
    case.came_back(0).await;
    assert_eq!((case.begun(), case.waits_for_user().await), (0, true));
}

/// What the agent did by itself in the meantime is not brought up any more.
#[tokio::test]
async fn a_call_that_succeeded_since_is_forgotten() {
    let case = Case::new(Turns::default());
    case.begin("user", TurnOrigin::Message);
    assert_eq!(case.unsaid().await, []);
    case.missed("a", Some(0)).await;
    case.came_back(0).await;
    assert!(case.follow_ups.made(&case.session, "a"));
    case.follow_ups.settle_missed(&case.session).await;
    case.end("user", PromptEndCause::Settled).await;
    assert_eq!(case.begun(), 0);
}

/// The agent is reminded until a turn that said it can go on has ended well, across restarts.
#[tokio::test]
async fn missed_calls_are_kept_until_the_agent_knows() {
    let case = Case::new(Turns::default());
    case.begin("user", TurnOrigin::Message);
    assert_eq!(case.unsaid().await, []);
    case.missed("a", Some(0)).await;
    case.end("user", PromptEndCause::Settled).await;

    // Another Ora on the same record. Nobody has used the session since, so it waits.
    let later = Case {
        follow_ups: FollowUps::new(
            case.operations.clone(),
            MissedCalls::new(case.pool.clone()),
            case.turns.clone(),
        ),
        ..case
    };
    assert_eq!(later.unsaid().await, [call("a")]);
    later.came_back(0).await;
    assert_eq!((later.begun(), later.waits_for_user().await), (0, true));

    let carried = || vec!["a".to_owned()];
    for (cause, left) in [
        (PromptEndCause::InactivityTimeout, vec![call("a")]),
        (PromptEndCause::Settled, Vec::new()),
    ] {
        later.begin("user", TurnOrigin::Message);
        later
            .follow_ups
            .carries(&later.session, "user", Vec::new(), carried());
        later.turns.is_usable.store(false, Ordering::Relaxed);
        later.end("user", cause).await;
        assert_eq!(later.unsaid().await, left, "{cause:?}");
    }
    let stored = MissedCalls::new(later.pool.clone());
    assert_eq!(stored.load(&later.session).await, Some(Vec::new()));
}
