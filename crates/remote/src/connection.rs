//! A saved connection while Ora runs: at most one `ssh`, shared by everybody who uses it, and one
//! state that everybody sees.
//!
//! A task per connection owns the attempt or the stream and works through commands one after
//! another, so no order of clicks, failures and reconnections can start a second login.

mod attempt;
mod status;

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

pub use attempt::ConnectFailure;
use attempt::{Attempt, attempt, not_stored};
pub use status::{ConnectionState, ConnectionStatus, LoginDemand};
use status::{Desk, StatusBoard};

use crate::failure::{LoginFailure, LoginStep};
use crate::helper_package::HelperPackages;
use crate::link::{Heartbeat, HelperLink};
use crate::login::{Answers, SshClient, lock};
use crate::sign_in::{ConnectionRecords, Keeper};
use crate::target::SshAddress;

/// Intervals without a sign of life before a line counts as broken.
const SILENT_HEARTBEATS: u32 = 4;
/// Automatic logins in a row that may send the remembered password without learning whether it is
/// right. A server that counts them as wrong locks the account sooner or later.
const UNJUDGED_LOGINS: u32 = 3;

/// Paces of a connection. They are first values that may be tuned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// From the login to a working helper, not counting the upload.
    pub preparation: Duration,
    pub heartbeat: Duration,
    /// Pause before the first attempt to reconnect. It doubles up to `longest_pause`.
    pub first_pause: Duration,
    pub longest_pause: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            preparation: Duration::from_secs(30),
            heartbeat: ora_remote_protocol::limits::HEARTBEAT_INTERVAL,
            first_pause: Duration::from_secs(1),
            longest_pause: Duration::from_secs(30),
        }
    }
}

impl Timing {
    fn heartbeat(&self) -> Heartbeat {
        Heartbeat {
            interval: self.heartbeat,
            tolerated: SILENT_HEARTBEATS,
        }
    }

    /// Doubles the pause and varies it by a fifth, so that many connections to one server do not
    /// come back at the same moment.
    fn pause(&self, failures: u32) -> Duration {
        let doubled = self
            .first_pause
            .saturating_mul(1_u32.checked_shl(failures.min(16)).unwrap_or(u32::MAX))
            .min(self.longest_pause);
        let percent = 80 + uuid::Uuid::new_v4().as_bytes()[0] % 41;
        doubled * u32::from(percent) / 100
    }
}

/// Result of an attempt somebody waits for.
type Outcome = Result<HelperLink, ConnectFailure>;

enum Command<A> {
    /// Connect without asking anybody anything, unless an earlier attempt already failed.
    Open,
    /// Retry a lost connection at once.
    Hurry,
    Connect {
        answers: A,
        done: oneshot::Sender<Outcome>,
    },
    ChangeAddress {
        address: SshAddress,
        answers: A,
        done: oneshot::Sender<Result<Outcome, AddressKept>>,
    },
    Disconnect {
        done: oneshot::Sender<()>,
    },
}

/// The attempt ended before the server at the new address proved to be the same machine, so the
/// connection keeps its old address.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
#[error("the address was not changed: {0}")]
pub struct AddressKept(pub ConnectFailure);

/// Handle of one connection. The connection ends when the last handle is dropped.
#[derive(Debug)]
pub struct Connection<A> {
    commands: mpsc::UnboundedSender<Command<A>>,
    status: watch::Receiver<ConnectionStatus>,
}

impl<A> Clone for Connection<A> {
    fn clone(&self) -> Self {
        Self {
            commands: self.commands.clone(),
            status: self.status.clone(),
        }
    }
}

impl<A: Answers + Clone + 'static> Connection<A> {
    /// Prepares the connection without contacting anything.
    pub fn new<R: ConnectionRecords>(
        client: SshClient,
        packages: Arc<HelperPackages>,
        timing: Timing,
        records: Arc<R>,
    ) -> Self {
        let (commands, received) = mpsc::unbounded_channel();
        let board = StatusBoard::default();
        let status = board.subscribe();
        let worker = Worker {
            client,
            packages,
            timing,
            keeper: Keeper::new(records),
            board,
            person: Arc::default(),
            phase: Phase::Idle,
            failures: 0,
            unjudged: 0,
        };
        tokio::spawn(worker.run(received));
        Self { commands, status }
    }

    pub fn status(&self) -> ConnectionStatus {
        self.status.borrow().clone()
    }

    /// Every later change of the state.
    pub fn subscribe(&self) -> watch::Receiver<ConnectionStatus> {
        self.status.clone()
    }

    /// The stream, if the connection is up. Asking for it while the connection is being restored
    /// starts the next attempt at once; the caller is told right away that there is none yet.
    pub fn link(&self) -> Option<HelperLink> {
        let state = self.status.borrow().state.clone();
        match state {
            ConnectionState::Connected(link) => Some(link),
            ConnectionState::Reconnecting { .. } => {
                let _ = self.commands.send(Command::Hurry);
                None
            }
            _ => None,
        }
    }

    /// Connects because a project or chat is being opened. It never asks anything: where a person
    /// is needed, the state says so.
    ///
    /// It starts something only in `Disconnected`. In `Failed` and `LoginRequired` it does nothing,
    /// so opening one chat after another never repeats a login that already failed; only
    /// [`Self::connect`], [`Self::change_address`] and [`Self::disconnect`] lead out of them.
    pub fn open(&self) {
        let _ = self.commands.send(Command::Open);
    }

    /// Connects because the person asked for it; questions go to `answers`. A connection that is
    /// up is only checked.
    pub async fn connect(&self, answers: A) -> Result<HelperLink, ConnectFailure> {
        let (done, outcome) = oneshot::channel();
        let _ = self.commands.send(Command::Connect { answers, done });
        outcome.await.unwrap_or_else(|_| Err(cancelled()))
    }

    /// Moves the connection to another address of the same machine. The outer error means that the
    /// old address was kept; otherwise the new one is stored, whether or not the login succeeded.
    pub async fn change_address(
        &self,
        address: SshAddress,
        answers: A,
    ) -> Result<Result<HelperLink, ConnectFailure>, AddressKept> {
        let (done, outcome) = oneshot::channel();
        let _ = self.commands.send(Command::ChangeAddress {
            address,
            answers,
            done,
        });
        outcome
            .await
            .unwrap_or_else(|_| Err(AddressKept(cancelled())))
    }

    /// Ends the connection or the attempt. Afterwards nothing of it is still being stored.
    pub async fn disconnect(&self) {
        let (done, ended) = oneshot::channel();
        let _ = self.commands.send(Command::Disconnect { done });
        let _ = ended.await;
    }
}

/// The attempt was ended from outside.
fn cancelled() -> ConnectFailure {
    LoginFailure::Cancelled {
        at: LoginStep::CheckConfig,
    }
    .into()
}

/// Why an attempt was started, which decides what its failure leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Connect,
    /// The connection was up before, so a broken network is waited out.
    Restore,
}

/// Who waits for the attempt.
enum Waiter {
    Connect(oneshot::Sender<Outcome>),
    ChangeAddress {
        done: oneshot::Sender<Result<Outcome, AddressKept>>,
        /// The connection was up, or being restored, at the old address.
        was_up: bool,
    },
}

enum Phase {
    Idle,
    Attempting {
        purpose: Purpose,
        waiters: Vec<Waiter>,
        attempt: Pin<Box<dyn Future<Output = Attempt> + Send>>,
    },
    Pausing {
        until: Instant,
    },
    Up {
        link: HelperLink,
        since: Instant,
    },
}

/// What happened without a command.
enum Event {
    Finished(Attempt),
    PauseOver,
    Lost(String),
}

impl Phase {
    /// Whether the connection was up, or being restored, at the stored address. An unfinished
    /// change of the address has interrupted that, so it passes on what it found.
    fn was_up(&self) -> bool {
        match self {
            Self::Idle => false,
            Self::Up { .. } | Self::Pausing { .. } => true,
            Self::Attempting {
                purpose, waiters, ..
            } => {
                *purpose == Purpose::Restore
                    || waiters
                        .iter()
                        .any(|waiter| matches!(waiter, Waiter::ChangeAddress { was_up: true, .. }))
            }
        }
    }

    /// Waits for the phase to end by itself. Can be dropped and called again.
    async fn next(&mut self) -> Event {
        match self {
            Self::Idle => std::future::pending().await,
            Self::Attempting { attempt, .. } => Event::Finished(attempt.await),
            Self::Pausing { until } => {
                tokio::time::sleep_until(*until).await;
                Event::PauseOver
            }
            Self::Up { link, .. } => Event::Lost(link.lost().await),
        }
    }
}

struct Worker<R, A> {
    client: SshClient,
    packages: Arc<HelperPackages>,
    timing: Timing,
    keeper: Keeper<R>,
    board: StatusBoard,
    /// The person who may be asked during the current attempt.
    person: Arc<Mutex<Option<A>>>,
    phase: Phase,
    /// Attempts to restore the connection that failed in a row.
    failures: u32,
    /// Automatic logins since the last successful one that sent the remembered password and got no
    /// verdict. Failures before the password was sent neither count nor start over.
    unjudged: u32,
}

impl<R: ConnectionRecords, A: Answers + Clone + 'static> Worker<R, A> {
    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command<A>>) {
        loop {
            tokio::select! {
                biased;
                command = commands.recv() => match command {
                    Some(command) => self.obey(command).await,
                    None => {
                        self.stop().await;
                        return;
                    }
                },
                event = self.phase.next() => self.react(event),
            }
        }
    }

    async fn obey(&mut self, command: Command<A>) {
        match command {
            Command::Open => {
                if matches!(self.phase, Phase::Idle)
                    && self.board.state() == ConnectionState::Disconnected
                {
                    self.start(Purpose::Connect, None, Vec::new());
                }
            }
            Command::Hurry => {
                if matches!(self.phase, Phase::Pausing { .. }) {
                    self.start(Purpose::Restore, None, Vec::new());
                }
            }
            Command::Connect { answers, done } => self.connect(answers, done),
            Command::ChangeAddress {
                address,
                answers,
                done,
            } => {
                let was_up = self.phase.was_up();
                self.stop().await;
                self.person = Arc::new(Mutex::new(Some(answers)));
                let waiter = Waiter::ChangeAddress { done, was_up };
                self.start(Purpose::Connect, Some(address), vec![waiter]);
            }
            Command::Disconnect { done } => {
                self.stop().await;
                self.board.set(ConnectionState::Disconnected);
                let _ = done.send(());
            }
        }
    }

    /// Joins what is going on where that leads to the same result.
    fn connect(&mut self, answers: A, done: oneshot::Sender<Outcome>) {
        match &mut self.phase {
            Phase::Up { link, .. } => {
                let _ = done.send(Ok(link.clone()));
            }
            Phase::Attempting { waiters, .. } => {
                // An attempt nobody was watching may ask from now on.
                lock(&self.person).get_or_insert(answers);
                self.board.join();
                waiters.push(Waiter::Connect(done));
            }
            Phase::Pausing { .. } => {
                self.person = Arc::new(Mutex::new(Some(answers)));
                self.start(Purpose::Restore, None, vec![Waiter::Connect(done)]);
            }
            Phase::Idle => {
                self.person = Arc::new(Mutex::new(Some(answers)));
                self.start(Purpose::Connect, None, vec![Waiter::Connect(done)]);
            }
        }
    }

    /// Ends whatever runs and waits until it is gone and nothing is being stored any more.
    async fn stop(&mut self) {
        let phase = std::mem::replace(&mut self.phase, Phase::Idle);
        if let Phase::Up { link, .. } = &phase {
            link.close().await;
        }
        // Dropping an attempt ends its `ssh`; dropping its waiters tells them it was cancelled.
        drop(phase);
        self.keeper.settled().await;
        self.failures = 0;
        self.unjudged = 0;
        self.forget_person();
    }

    fn forget_person(&mut self) {
        self.person = Arc::default();
    }

    /// Starts an attempt at the stored address or at `address`.
    fn start(&mut self, purpose: Purpose, address: Option<SshAddress>, waiters: Vec<Waiter>) {
        let by_person = lock(&self.person).is_some();
        self.board.begin(by_person, purpose == Purpose::Connect);
        let (client, packages, timing) =
            (self.client.clone(), Arc::clone(&self.packages), self.timing);
        let (keeper, board) = (self.keeper.clone(), self.board.clone());
        let desk = Desk::new(Arc::clone(&self.person), board.clone());
        let attempt = Box::pin(async move {
            let stored = keeper.run(R::profile).await;
            let mut profile = match stored.and_then(|stored| stored) {
                Ok(profile) => profile,
                Err(error) => return Attempt::failed(not_stored(&error)),
            };
            if let Some(address) = address {
                profile.target = profile.target.at(address);
            }
            let logged_in = || board.advance(ConnectionState::Preparing);
            attempt(
                &client, &packages, timing, &keeper, &profile, &desk, logged_in,
            )
            .await
        });
        self.phase = Phase::Attempting {
            purpose,
            waiters,
            attempt,
        };
    }

    fn react(&mut self, event: Event) {
        match event {
            Event::PauseOver => self.start(Purpose::Restore, None, Vec::new()),
            Event::Lost(detail) => {
                // A connection that breaks right away must not be restored without a pause.
                if let Phase::Up { since, .. } = &self.phase
                    && since.elapsed() >= self.timing.longest_pause
                {
                    self.failures = 0;
                }
                let lost = LoginFailure::Interrupted {
                    at: LoginStep::Reach,
                    detail,
                };
                self.pause(Some(lost.into()));
            }
            Event::Finished(attempt) => self.finish(attempt),
        }
    }

    fn pause(&mut self, last: Option<ConnectFailure>) {
        let until = Instant::now() + self.timing.pause(self.failures);
        self.failures = self.failures.saturating_add(1);
        self.phase = Phase::Pausing { until };
        self.board.set(ConnectionState::Reconnecting { last });
    }

    /// Draws the consequences of a finished attempt.
    fn finish(&mut self, attempt: Attempt) {
        let Phase::Attempting {
            purpose, waiters, ..
        } = std::mem::replace(&mut self.phase, Phase::Idle)
        else {
            return;
        };
        self.forget_person();
        if attempt.is_unjudged {
            self.unjudged += 1;
        } else if attempt.has_logged_in() {
            self.unjudged = 0;
        }
        self.board.notice(attempt.notice);
        let address_kept = attempt.outcome.is_err() && !attempt.identified;
        let give_back = waiters.iter().find_map(|waiter| match waiter {
            Waiter::ChangeAddress { was_up, .. } => address_kept.then_some(*was_up),
            Waiter::Connect(_) => None,
        });
        let outcome = match attempt.outcome {
            Err(ConnectFailure::Login(LoginFailure::Interrupted { detail, .. }))
                if purpose == Purpose::Restore && self.unjudged >= UNJUDGED_LOGINS =>
            {
                Err(LoginFailure::PasswordUnjudged { detail }.into())
            }
            outcome => outcome,
        };
        match (outcome.clone(), give_back) {
            (Ok(link), _) => {
                self.board.set(ConnectionState::Connected(link.clone()));
                self.phase = Phase::Up {
                    link,
                    since: Instant::now(),
                };
            }
            // The old address still stands: go back to it, or to nothing if nothing was up.
            (Err(_), Some(true)) => {
                self.board.set(ConnectionState::Reconnecting { last: None });
                self.start(Purpose::Restore, None, Vec::new());
            }
            (Err(_), Some(false)) => self.board.set(ConnectionState::Disconnected),
            (Err(failure), None) => {
                if purpose == Purpose::Restore && failure.is_temporary() {
                    self.pause(Some(failure));
                } else {
                    self.failures = 0;
                    self.unjudged = 0;
                    self.board.set(ConnectionState::after(failure));
                }
            }
        }
        // Last, so whoever gets the result already sees the state it led to.
        for waiter in waiters {
            match waiter {
                Waiter::Connect(done) => {
                    let _ = done.send(outcome.clone());
                }
                Waiter::ChangeAddress { done, .. } => {
                    let _ = done.send(match &outcome {
                        Err(failure) if address_kept => Err(AddressKept(failure.clone())),
                        outcome => Ok(outcome.clone()),
                    });
                }
            }
        }
    }
}
