use std::sync::{Arc, Mutex};

use futures::future::BoxFuture;
use ora_agent_runtime::{PromptEndCause, TurnOrigin};
use ora_db::{RepositoryPool, SqliteRemoteOperationRepository};
use ora_domain::{
    RemoteConnectionId, RemoteOperation, RemoteOperationId, RemoteOperationKind,
    RemoteOperationPhase, RemoteStop, RemoteStopRequester, SessionId,
};
use ora_remote_operations::{Outcome, RemoteOperations, UnknownOutcome};
use ora_remote_protocol::{EndStatus, OperationId};
use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::TempDir;

use super::{FollowUps, StartError, StartTurn};
use crate::workspace::execution_tests::seeding_pool;

type Admit = Box<dyn FnOnce() -> bool + Send + Sync>;

/// Accepts every turn that is still wanted, or fails like an agent that cannot be started.
#[derive(Clone, Default)]
struct Turns {
    begun: Arc<Mutex<usize>>,
    is_broken: bool,
    is_occupied: bool,
}

impl StartTurn for Turns {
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
            follow_ups: FollowUps::new(operations.clone(), turns.clone()),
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
        self.follow_ups.turn_began(&self.session, name, origin);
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

    fn begun(&self) -> usize {
        *self.turns.begun.lock().expect("lock")
    }

    async fn waits_for_user(&self) -> bool {
        let operations = self.operations.list(&self.session).await.expect("list");
        self.follow_ups.waits_for_user(&self.session, &operations)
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
    case.follow_ups.carries(&case.session, "ora", told);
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
    case.follow_ups.carries(&case.session, "ora", vec![id("a")]);
    case.end("ora", PromptEndCause::InactivityTimeout).await;
    assert_eq!((case.begun(), case.waits_for_user().await), (1, true));
    assert_eq!(
        case.follow_ups.message(&case.session),
        (TurnOrigin::Message, vec![id("a")])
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
