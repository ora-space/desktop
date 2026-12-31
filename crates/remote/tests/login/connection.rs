//! Whole connections: one login that prepares the server, restoring a lost line, and moving to
//! another address.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ora_remote::{
    AddressKept, Answer, ConnectFailure, Connection, ConnectionState, ConnectionStatus,
    HelperPackage, HelperPackages, LoginDemand, LoginFailure, LoginStep, PreparationFailure,
    RejectedAnswer, SshAddress, Timing, UnreachableReason,
};
use ora_remote_protocol::{Epoch, LogoutCleanup, Ping};
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::helper_server::{Behavior, HelperPlan, Network};
use crate::memory::Memory;
use crate::person::{Person, Shared, remembering, typed};
use crate::test_server::{Check, PASSWORD, TestServer};
use crate::{client, private_base};

const TIMING: Timing = Timing {
    preparation: Duration::from_secs(5),
    heartbeat: Duration::from_secs(10),
    first_pause: Duration::from_millis(50),
    longest_pause: Duration::from_millis(200),
};

/// A server, the line to it, and a connection saved for it.
struct Setup {
    helper: HelperPlan,
    server: TestServer,
    network: Network,
    memory: Arc<Memory>,
    connection: Connection<Shared>,
    base: TempDir,
}

impl Setup {
    async fn new(behaviors: impl IntoIterator<Item = Behavior>) -> Self {
        let base = private_base();
        let helper = HelperPlan::new(behaviors);
        let server = TestServer::with_helper(&helper).await;
        let network = Network::to(server.address).await;
        let memory = Arc::<Memory>::default();
        {
            let mut state = memory.state.lock().expect("state");
            state.host = Some("127.0.0.1".to_owned());
            state.port = Some(network.address.port());
        }
        let connection = connection(base.path(), &memory);
        Self {
            helper,
            server,
            network,
            memory,
            connection,
            base,
        }
    }

    /// Connects for the first time with the password remembered.
    async fn remembered(behaviors: impl IntoIterator<Item = Behavior>) -> Self {
        let setup = Self::new(behaviors).await;
        let person = person([Answer::Confirm, remembering(PASSWORD)]);
        setup.connection.connect(person).await.expect("connect");
        setup
    }

    async fn reaches(&self, wanted: impl Fn(&ConnectionState) -> bool) -> ConnectionState {
        self.status_when(wanted).await.state
    }

    async fn status_when(&self, wanted: impl Fn(&ConnectionState) -> bool) -> ConnectionStatus {
        let mut status = self.connection.subscribe();
        let reached = tokio::time::timeout(
            Duration::from_secs(20),
            status.wait_for(|status| wanted(&status.state)),
        )
        .await;
        match reached {
            Ok(status) => status.expect("the connection exists").clone(),
            Err(_) => panic!("stuck in {:?}", self.connection.status()),
        }
    }

    /// Opens the connection for a project and expects that no login follows.
    async fn opening_changes_nothing(&self) {
        let mut status = self.connection.subscribe();
        status.mark_unchanged();
        self.connection.open();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let changed = status.has_changed().expect("the connection exists");
        assert!(!changed, "{:?}", *status.borrow());
    }

    /// Breaks the line and lets the connection come back.
    async fn interrupt(&self) {
        self.network.cut();
        self.reaches(reconnecting).await;
        self.network.restore();
    }

    async fn is_up(&self) -> bool {
        match self.connection.link() {
            Some(link) => link.call(&Ping {}).await.is_ok(),
            None => false,
        }
    }
}

/// A connection as it is when Ora has just started.
fn connection(base: &Path, memory: &Arc<Memory>) -> Connection<Shared> {
    let program: Vec<u8> = (0..=255_u8).cycle().take(700_000).collect();
    let packages = HelperPackages::from_iter([HelperPackage::new("x86_64", "1", program)]);
    Connection::new(
        client(base, ""),
        Arc::new(packages),
        TIMING,
        Arc::clone(memory),
    )
}

fn person(replies: impl IntoIterator<Item = Answer>) -> Shared {
    Shared(Arc::new(Person::replying(replies)))
}

fn connected(state: &ConnectionState) -> bool {
    matches!(state, ConnectionState::Connected(_))
}

fn reconnecting(state: &ConnectionState) -> bool {
    matches!(state, ConnectionState::Reconnecting { .. })
}

/// One login does everything, and everybody who asks meanwhile or later shares it.
#[tokio::test(flavor = "multi_thread")]
async fn one_login_prepares_the_server_for_everybody() {
    let setup = Setup::new([Behavior::Ready]).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(setup.helper.logins(), 0, "nothing is contacted by itself");

    let person = person([Answer::Confirm, typed(PASSWORD)]);
    let (first, second) = tokio::join!(
        setup.connection.connect(person.clone()),
        setup.connection.connect(person.clone())
    );
    let link = first.expect("connect");
    assert_eq!(second, Ok(link.clone()));
    setup.connection.open();
    assert_eq!(
        setup.connection.connect(person.clone()).await,
        Ok(link.clone())
    );
    assert!(setup.is_up().await);

    assert_eq!(person.0.asked(), ["host key", "password"]);
    assert_eq!(setup.helper.logins(), 1);
    assert_eq!(setup.helper.uploads(), [700_000]);
    assert_eq!(link.login_output(), "Welcome to the test\n");
    assert_eq!(
        link.ready().server.logout_cleanup,
        LogoutCleanup::EndsProcesses
    );
    assert_eq!(setup.memory.state().epoch, Epoch::new(1));

    setup.connection.disconnect().await;
    assert_eq!(
        setup.connection.status().state,
        ConnectionState::Disconnected
    );
    assert!(link.call(&Ping {}).await.is_err());
}

/// The line comes back by itself, however long it was gone, and nobody is asked anything.
#[tokio::test(flavor = "multi_thread")]
async fn lost_line_is_restored() {
    let setup = Setup::remembered([Behavior::Ready]).await;
    setup.network.cut();
    setup.reaches(reconnecting).await;
    // Several attempts fail meanwhile; none of them is held against the password.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let state = setup.connection.status().state;
    assert!(
        matches!(&state, ConnectionState::Reconnecting { last: Some(failure) } if failure.is_temporary()),
        "{state:?}"
    );
    assert_eq!(setup.memory.state().secret.as_deref(), Some(PASSWORD));

    setup.network.restore();
    setup.reaches(connected).await;
    assert!(setup.is_up().await);
    assert_eq!(setup.memory.state().epoch, Epoch::new(2));
    assert_eq!(setup.helper.uploads().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn restoring_never_interrupts_the_person() {
    let setup = Setup::new([Behavior::Ready]).await;
    let first = person([Answer::Confirm, typed(PASSWORD)]);
    setup
        .connection
        .connect(first.clone())
        .await
        .expect("connect");
    let up = setup.connection.status();
    setup.network.cut();
    setup.reaches(reconnecting).await;
    setup.network.restore();
    let state = setup
        .reaches(|state| matches!(state, ConnectionState::LoginRequired(_)))
        .await;
    assert_eq!(state, ConnectionState::LoginRequired(LoginDemand::Input));
    assert_eq!(first.0.asked(), ["host key", "password"]);
    let waiting = setup.connection.status();
    assert!(!waiting.by_person);
    assert_ne!(waiting.person_turns, up.person_turns);

    // Opening a project does not even try, the click on "log in" does.
    setup.opening_changes_nothing().await;
    let again = person([typed(PASSWORD)]);
    setup
        .connection
        .connect(again.clone())
        .await
        .expect("connect");
    assert_eq!(again.0.asked(), ["password"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_password_stops_restoring() {
    let setup = Setup::remembered([Behavior::Ready]).await;
    setup.server.change_password();
    setup.network.cut();
    setup.reaches(reconnecting).await;
    setup.network.restore();
    let state = setup
        .reaches(|state| matches!(state, ConnectionState::LoginRequired(_)))
        .await;
    assert_eq!(
        state,
        ConnectionState::LoginRequired(LoginDemand::Rejected(RejectedAnswer::Password))
    );
    assert_eq!(setup.memory.state().secret, None);
    assert_eq!(setup.server.attempts().len(), 2, "tried once and no more");
}

/// A server that takes the password and hangs up may count it as wrong, so Ora stops before the
/// account is locked. A login that works in between starts the count again.
#[tokio::test(flavor = "multi_thread")]
async fn password_without_a_verdict_is_not_sent_for_ever() {
    let setup = Setup::remembered([Behavior::Ready]).await;
    for _ in 0..2 {
        setup.server.hang_up(2);
        setup.interrupt().await;
        setup.reaches(connected).await;
    }
    assert_eq!(setup.server.attempts().len(), 1 + 3 + 3);

    setup.server.hang_up(u32::MAX);
    setup.interrupt().await;
    let state = setup
        .reaches(|state| matches!(state, ConnectionState::Failed(_)))
        .await;
    assert!(
        matches!(
            &state,
            ConnectionState::Failed(ConnectFailure::Login(LoginFailure::PasswordUnjudged { .. }))
        ),
        "{state:?}"
    );
    assert_eq!(setup.server.attempts().len(), 7 + 3);
    setup.opening_changes_nothing().await;
    assert_eq!(setup.server.attempts().len(), 7 + 3);

    // The password may well be right, so the person can go on with it.
    assert_eq!(setup.memory.state().secret.as_deref(), Some(PASSWORD));
    setup.server.hang_up(0);
    let nobody = person([]);
    setup
        .connection
        .connect(nobody.clone())
        .await
        .expect("connect");
    assert_eq!(nobody.0.asked(), Vec::<&str>::new());
}

/// "Cannot take over yet" outlasts the preparation limit, passes while a line is being restored,
/// and is shown when somebody connects.
#[tokio::test(flavor = "multi_thread")]
async fn takeover_that_has_to_wait() {
    let busy = Behavior::Busy(Duration::from_secs(6));
    let setup = Setup::new([busy, Behavior::Ready]).await;
    let first = person([Answer::Confirm, remembering(PASSWORD)]);
    let failure = ConnectFailure::Preparation(PreparationFailure::TakeoverBusy);
    assert_eq!(setup.connection.connect(first).await, Err(failure.clone()));
    assert!(failure.is_temporary());
    assert_eq!(
        setup.connection.status().state,
        ConnectionState::Failed(failure)
    );
    assert_eq!(setup.helper.logins(), 1, "not repeated");
    assert_eq!(setup.memory.state().secret.as_deref(), Some(PASSWORD));

    let short = Behavior::Busy(Duration::from_millis(10));
    let setup = Setup::remembered([Behavior::Ready, short, short, Behavior::Ready]).await;
    setup.network.cut();
    setup.reaches(reconnecting).await;
    setup.network.restore();
    setup.reaches(connected).await;
    assert_eq!(setup.helper.logins(), 4);
}

/// The login worked, so neither the password nor the server's identity is blamed.
#[tokio::test(flavor = "multi_thread")]
async fn server_that_cannot_be_prepared() {
    for (behavior, expected) in [
        (
            Behavior::CannotLock,
            PreparationFailure::LockFailed {
                detail: "no locks".to_owned(),
            },
        ),
        (
            Behavior::Stuck,
            PreparationFailure::LoginScriptStuck {
                output: "Choose a team:\n".to_owned(),
            },
        ),
    ] {
        let setup = Setup::new([behavior]).await;
        let person = person([Answer::Confirm, remembering(PASSWORD)]);
        let failure = ConnectFailure::Preparation(expected);
        assert_eq!(setup.connection.connect(person).await, Err(failure.clone()));
        assert_eq!(
            setup.connection.status().state,
            ConnectionState::Failed(failure)
        );
        assert_eq!(setup.memory.state().secret.as_deref(), Some(PASSWORD));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(setup.helper.logins(), 1, "not repeated");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn first_connection_needs_the_network() {
    let setup = Setup::new([Behavior::Ready]).await;
    let nowhere = SshAddress::new("127.0.0.1", Some(1)).expect("address");
    setup.memory.state.lock().expect("state").port = nowhere.port();
    let result = setup.connection.connect(person([])).await;
    assert!(
        matches!(
            &result,
            Err(ConnectFailure::Login(LoginFailure::Unreachable {
                reason: UnreachableReason::Refused,
                ..
            }))
        ),
        "{result:?}"
    );
    assert!(matches!(
        setup.connection.status().state,
        ConnectionState::Failed(_)
    ));
    setup.opening_changes_nothing().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn moves_to_another_address_of_the_same_machine() {
    let setup = Setup::remembered([Behavior::Ready]).await;
    let moved = Network::to(setup.server.address).await;
    let address = SshAddress::new("127.0.0.1", Some(moved.address.port())).expect("address");
    let nobody = person([]);
    let link = setup
        .connection
        .change_address(address, nobody.clone())
        .await
        .expect("same machine")
        .expect("connected");
    assert!(link.call(&Ping {}).await.is_ok());
    assert_eq!(setup.memory.state().port, Some(moved.address.port()));
    assert_eq!(nobody.0.asked(), Vec::<&str>::new());
}

/// Another machine gets no password, and the connection goes back to where it was.
#[tokio::test(flavor = "multi_thread")]
async fn keeps_the_address_when_the_machine_differs() {
    let setup = Setup::remembered([Behavior::Ready]).await;
    let stranger = TestServer::start(Check::Password).await;
    let address = SshAddress::new("127.0.0.1", Some(stranger.address.port())).expect("address");
    let kept = Err(AddressKept(ConnectFailure::Login(
        LoginFailure::HostKeyChanged,
    )));
    let old_port = setup.memory.state().port;

    let result = setup
        .connection
        .change_address(address.clone(), person([]))
        .await;
    assert_eq!(result, kept);
    setup.reaches(connected).await;
    assert!(setup.is_up().await);
    assert_eq!(stranger.attempts(), Vec::<String>::new());
    assert_eq!(setup.memory.state().port, old_port);

    // Where nothing was up, nothing is started.
    setup.connection.disconnect().await;
    let result = setup.connection.change_address(address, person([])).await;
    assert_eq!(result, kept);
    assert_eq!(
        setup.connection.status().state,
        ConnectionState::Disconnected
    );
    assert_eq!(setup.memory.state().port, old_port);
}

/// A second address entered while the first one is still being tried does not make the connection
/// forget that it was up.
#[tokio::test(flavor = "multi_thread")]
async fn corrected_address_still_leads_back() {
    let setup = Setup::remembered([Behavior::Ready]).await;
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let stranger = TestServer::start(Check::Password).await;
    let at = |address: std::net::SocketAddr| {
        SshAddress::new("127.0.0.1", Some(address.port())).expect("address")
    };
    let first = setup
        .connection
        .change_address(at(silent.local_addr().expect("address")), person([]));
    let second = async {
        setup
            .reaches(|state| *state == ConnectionState::Connecting)
            .await;
        setup
            .connection
            .change_address(at(stranger.address), person([]))
            .await
    };
    let (first, second) = tokio::join!(first, second);
    assert!(matches!(
        first,
        Err(AddressKept(ConnectFailure::Login(
            LoginFailure::Cancelled { .. }
        )))
    ));
    assert_eq!(
        second,
        Err(AddressKept(ConnectFailure::Login(
            LoginFailure::HostKeyChanged
        )))
    );
    setup.reaches(connected).await;
    assert!(setup.is_up().await);
}

/// Whoever waits for a connection can tell whether it came back without the person, however short
/// their part was.
#[tokio::test(flavor = "multi_thread")]
async fn tells_whether_the_person_had_a_part_in_it() {
    let mut setup = Setup::remembered([Behavior::Ready]).await;
    let by_hand = setup.connection.status();
    assert!(by_hand.by_person && by_hand.person_turns > 0);

    // Lost and restored: nobody was needed.
    setup.interrupt().await;
    let restored = setup.status_when(connected).await;
    assert_eq!(
        (restored.by_person, restored.person_turns),
        (false, by_hand.person_turns)
    );

    // The person disconnects, and opening another project connects.
    setup.connection.disconnect().await;
    let disconnected = setup.connection.status();
    setup.connection.open();
    let reopened = setup.status_when(connected).await;
    assert!(!reopened.by_person);
    assert_ne!(disconnected.person_turns, restored.person_turns);
    assert_ne!(reopened.person_turns, restored.person_turns);
    assert_ne!(reopened.person_turns, disconnected.person_turns);

    // The person tries again while the line is being restored.
    setup.network.cut();
    setup.reaches(reconnecting).await;
    let retry = setup.connection.connect(person([]));
    let (_, joined) = tokio::join!(retry, async {
        let mut status = setup.connection.subscribe();
        let joined = status.wait_for(|status| status.by_person).await;
        joined.expect("the connection exists").clone()
    });
    assert!(reconnecting(&joined.state));
    assert_ne!(joined.person_turns, reopened.person_turns);
    setup.network.restore();
    let retried = setup.status_when(connected).await;
    assert_ne!(retried.person_turns, reopened.person_turns);

    // After a restart, opening a project connects without the person.
    setup.connection.disconnect().await;
    setup.connection = connection(setup.base.path(), &setup.memory);
    assert_eq!(setup.connection.status(), ConnectionStatus::default());
    setup.connection.open();
    let opened = setup.status_when(connected).await;
    assert_eq!((opened.by_person, opened.person_turns), (false, 0));
}

/// A change of the address is the person's doing until it has failed. Going back is not, but who
/// failed before that has to wait for the person.
#[tokio::test(flavor = "multi_thread")]
async fn going_back_to_the_old_address_is_automatic() {
    let setup = Setup::remembered([Behavior::Ready]).await;
    let before = setup.connection.status();
    let stranger = TestServer::start(Check::Password).await;
    let address = SshAddress::new("127.0.0.1", Some(stranger.address.port())).expect("address");
    let mut seen = Vec::new();
    let mut status = setup.connection.subscribe();
    status.mark_unchanged();
    let watch = async {
        loop {
            status.changed().await.expect("the connection exists");
            let now = status.borrow_and_update().clone();
            let is_back = !now.by_person && connected(&now.state);
            seen.push(now);
            if is_back {
                break;
            }
        }
    };
    let change = setup.connection.change_address(address, person([]));
    let (result, ()) = tokio::join!(change, watch);
    assert!(result.is_err());
    let phase = |wanted: fn(&ConnectionState) -> bool| {
        let status = seen.iter().find(|status| wanted(&status.state));
        status.expect("the state was shown").clone()
    };
    let changing = phase(|state| *state == ConnectionState::Connecting);
    let going_back = phase(reconnecting);
    let back = phase(connected);
    assert_eq!(
        (changing.by_person, going_back.by_person, back.by_person),
        (true, false, false)
    );
    assert_ne!(before.person_turns, back.person_turns);
    assert_ne!(changing.person_turns, back.person_turns);
    assert_eq!(going_back.person_turns, back.person_turns);
}

/// Closing the question and pressing "disconnect" while it is open both end the attempt.
#[tokio::test(flavor = "multi_thread")]
async fn attempt_can_be_given_up() {
    let setup = Setup::new([Behavior::Ready]).await;
    let cancelled = |at| Err(ConnectFailure::Login(LoginFailure::Cancelled { at }));
    let result = setup.connection.connect(person([Answer::Cancel])).await;
    assert_eq!(result, cancelled(LoginStep::HostKey));
    assert_eq!(
        setup.connection.status().state,
        ConnectionState::Disconnected
    );

    let stop = async {
        setup
            .reaches(|state| *state == ConnectionState::Connecting)
            .await;
        setup.connection.disconnect().await;
    };
    let (result, ()) = tokio::join!(setup.connection.connect(person([])), stop);
    assert_eq!(result, cancelled(LoginStep::CheckConfig));
    assert_eq!(
        setup.connection.status().state,
        ConnectionState::Disconnected
    );
}
