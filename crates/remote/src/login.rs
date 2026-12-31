//! One login: from the person's SSH configuration to an authenticated `ssh` process.

mod desk;
mod explain;

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, MutexGuard, Once, PoisonError};
use std::time::Duration;

use ora_process::{
    ManagedProcess as _, ProcessSpawner as _, ProcessSpec, ProcessStdio, TokioManagedProcess,
    TokioProcessSpawner,
};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, BufReader};
use tokio::process::ChildStdin;
use tokio::sync::watch;

pub use desk::{Answer, Answers, Question, QuestionKind};
use desk::{AnswerLog, Desk, Stop};

use crate::askpass::wire::{ADDRESS_VARIABLE, TOKEN_VARIABLE};
use crate::askpass::{AskpassChannel, AskpassProgram};
use crate::failure::{LoginFailure, UnusableKey};
use crate::host_key::{HostKey, HostTrust};
use crate::private_dir::{PrivateDirectory, remove_leftovers};
use crate::secret::Secret;
use crate::ssh_config::{AttemptTrust, ResolvedConfig};
use crate::target::{KeySource, LoginMethod, SshTarget};
use crate::transcript::Transcript;

/// How long `ssh -G` may take; a `Match exec` in the configuration can hang.
const RESOLVE_LIMIT: Duration = Duration::from_secs(10);
/// How long an attempt may take before the login succeeds, not counting the time a person is
/// typing. `ssh` itself gives up on an unreachable address after 15 seconds.
const LOGIN_LIMIT: Duration = Duration::from_secs(45);
/// Marks the directories of single attempts.
const DIRECTORY_PREFIX: &str = "ora-ssh-";

/// Starts the system's `ssh` for this computer's connections.
#[derive(Debug, Clone)]
pub struct SshClient {
    askpass: AskpassProgram,
    user_config: Option<PathBuf>,
    /// The first login removes what attempts of a crashed Ora left behind.
    cleanup: Arc<Once>,
}

/// One attempt to log in.
#[derive(Debug)]
pub struct LoginRequest<'a> {
    pub target: &'a SshTarget,
    /// The `ssh` to run; `None` uses the one the system provides.
    pub program: Option<&'a Path>,
    pub trust: &'a HostTrust,
    /// The remembered password or passphrase, used at most once and only for its own prompt.
    pub saved: Option<Secret>,
    /// Runs on the server in place of a login shell.
    pub remote_command: &'a str,
}

/// What the attempt showed about the remembered credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavedCredential {
    Unused,
    Accepted,
    /// Refused, or possibly refused behind another verification step. Must not be used again.
    Rejected,
    /// It was sent, but the attempt ended for another reason before the server decided.
    Undecided,
}

/// Everything an attempt established, whether or not it succeeded.
#[derive(Debug)]
pub struct LoginReport {
    /// The host key the person confirmed during this attempt. It stands even if the login failed
    /// afterwards.
    pub confirmed: Option<HostKey>,
    /// The server proved to be the confirmed machine, before or during this attempt.
    pub identified: bool,
    pub saved: SavedCredential,
    /// A typed secret the person wants kept; present only after a successful login.
    pub to_remember: Option<Secret>,
    pub outcome: Result<SshSession, LoginFailure>,
}

/// An authenticated `ssh` and the two ends of its data stream.
pub struct SshSession {
    pub process: SshProcess,
    pub stdin: ChildStdin,
    pub stdout: SshOutput,
}

impl std::fmt::Debug for SshSession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SshSession")
            .field("process", &self.process)
            .finish_non_exhaustive()
    }
}

/// What the remote side writes.
pub type SshOutput = Box<dyn AsyncRead + Unpin + Send>;

/// A logged-in `ssh` process. Dropping it ends the process and with it the connection.
pub struct SshProcess {
    process: TokioManagedProcess,
    transcript: Arc<Mutex<Transcript>>,
}

impl std::fmt::Debug for SshProcess {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("SshProcess")
            .field(&self.process.id())
            .finish()
    }
}

impl SshProcess {
    /// The operating system's id of the process.
    pub fn id(&self) -> Option<u32> {
        self.process.id()
    }

    /// The latest messages of `ssh` and the remote side's error output, oldest first.
    pub fn messages(&self) -> Vec<String> {
        lock(&self.transcript).messages.clone()
    }

    /// Waits for `ssh` to end.
    pub async fn wait(&self) -> io::Result<ExitStatus> {
        self.process.wait().await
    }

    /// Ends `ssh` and with it the connection.
    pub async fn kill(&self) -> io::Result<()> {
        self.process.kill().await
    }
}

/// Reads shared facts even if a holder panicked: every update leaves them consistent.
pub(crate) fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SshClient {
    pub fn new(askpass: AskpassProgram) -> Self {
        Self {
            askpass,
            user_config: None,
            cleanup: Arc::new(Once::new()),
        }
    }

    /// Reads this configuration instead of the user's and the system's.
    pub fn with_user_config(mut self, path: PathBuf) -> Self {
        self.user_config = Some(path);
        self
    }

    /// Logs in once. Questions go to `answers`; dropping the future ends the attempt.
    pub async fn login<A: Answers>(&self, request: LoginRequest<'_>, answers: &A) -> LoginReport {
        let not_started = |failure| LoginReport {
            confirmed: None,
            identified: false,
            saved: SavedCredential::Unused,
            to_remember: None,
            outcome: Err(failure),
        };
        if *request.trust == HostTrust::Lost {
            return not_started(LoginFailure::HostKeyLost);
        }
        if let LoginMethod::Key(KeySource::File(path)) = request.target.method()
            && !tokio::fs::metadata(path)
                .await
                .is_ok_and(|metadata| metadata.is_file())
        {
            return not_started(LoginFailure::KeyUnusable(UnusableKey::NotFound));
        }
        let program = request
            .program
            .map_or_else(default_program, |path| path.as_os_str().to_owned());
        let config = match self.resolve(&program, request.target).await {
            Ok(config) => config,
            Err(failure) => return not_started(failure),
        };
        let (askpass, cleanup) = (self.askpass.clone(), Arc::clone(&self.cleanup));
        let ready = tokio::task::spawn_blocking(move || {
            cleanup.call_once(|| {
                for base in attempt_bases() {
                    remove_leftovers(&base, DIRECTORY_PREFIX);
                }
            });
            askpass.ready()
        })
        .await;
        let askpass = match ready {
            Ok(Ok(path)) => path,
            Ok(Err(error)) => return not_started(error.into()),
            Err(error) => return not_started(internal(error)),
        };
        match Attempt::start(&program, &askpass, &config, &request) {
            Ok(attempt) => attempt.run(config, request, answers).await,
            Err(failure) => not_started(failure),
        }
    }

    /// Asks `ssh` which settings apply to the target, without contacting anything.
    async fn resolve(
        &self,
        program: &OsString,
        target: &SshTarget,
    ) -> Result<ResolvedConfig, LoginFailure> {
        let mut spec = ProcessSpec::new(program)
            .args(["-G", "-T", "-l", target.user()])
            .stdin(ProcessStdio::Null)
            .skip_reaper_registration();
        if let Some(port) = target.port() {
            spec = spec.arg("-p").arg(port.to_string());
        }
        if let Some(path) = &self.user_config {
            spec = spec.arg("-F").arg(path);
        }
        let spec = spec.arg("--").arg(target.host());
        let spawner = TokioProcessSpawner::new();
        let (process, mut stdout, mut stderr) = spawner
            .spawn_with_cancellable_output(spec)
            .await
            .map_err(|error| LoginFailure::SshUnavailable {
            detail: error.to_string(),
        })?;
        let (mut settings, mut errors) = (Vec::new(), Vec::new());
        let finished = tokio::time::timeout(RESOLVE_LIMIT, async {
            tokio::try_join!(
                stdout.read_to_end(&mut settings),
                stderr.read_to_end(&mut errors)
            )?;
            process.wait().await
        })
        .await;
        let unreadable = |detail: String| LoginFailure::ConfigUnreadable { detail };
        match finished {
            Ok(Ok(status)) if status.success() => {
                ResolvedConfig::parse(&String::from_utf8_lossy(&settings))
                    .map_err(LoginFailure::ProxyConfigured)
            }
            Ok(Ok(_)) => Err(unreadable(
                String::from_utf8_lossy(&errors).trim().to_owned(),
            )),
            Ok(Err(error)) => Err(unreadable(error.to_string())),
            Err(_) => Err(unreadable(
                "evaluating the configuration took too long".to_owned(),
            )),
        }
    }
}

/// The `ssh` to run when the connection names none.
///
/// Windows ships one outside the search path of some installations; it is also the one that works
/// with the system's `ssh-agent` service.
fn default_program() -> OsString {
    if cfg!(windows)
        && let Some(root) = std::env::var_os("SystemRoot")
    {
        let bundled = Path::new(&root)
            .join("System32")
            .join("OpenSSH")
            .join("ssh.exe");
        if bundled.is_file() {
            return bundled.into();
        }
    }
    "ssh".into()
}

/// A failure of Ora's own preparation, which says nothing about the server or the credential.
fn internal(error: impl std::fmt::Display) -> LoginFailure {
    LoginFailure::Internal {
        detail: error.to_string(),
    }
}

/// A started `ssh` and the private files it runs with.
struct Attempt {
    process: TokioManagedProcess,
    channel: AskpassChannel,
    record: PathBuf,
    /// Holds the configuration, the key record and the socket until the login is decided.
    _directory: PrivateDirectory,
}

impl Attempt {
    /// Writes the attempt's private files and starts `ssh` with them.
    fn start(
        program: &OsString,
        askpass: &Path,
        config: &ResolvedConfig,
        request: &LoginRequest<'_>,
    ) -> Result<Self, LoginFailure> {
        let target = request.target;
        let directory = private_directory().map_err(internal)?;
        let record = directory.path().join("known_hosts");
        let trust = match request.trust {
            HostTrust::Unconfirmed => AttemptTrust::AskOnce { record: &record },
            HostTrust::Confirmed(key) => {
                std::fs::write(&record, key.known_hosts_line(&target.host_key_alias()))
                    .map_err(internal)?;
                AttemptTrust::Only {
                    key,
                    record: &record,
                }
            }
            HostTrust::Lost => return Err(LoginFailure::HostKeyLost),
        };
        let config_path = directory.path().join("config");
        std::fs::write(&config_path, config.render(target, &trust)).map_err(internal)?;
        let channel = AskpassChannel::open(directory.path()).map_err(internal)?;
        let mut spec = ProcessSpec::new(program)
            .arg("-F")
            .arg(&config_path)
            .args(["-T", "--", target.host(), request.remote_command])
            .env("SSH_ASKPASS", askpass)
            // Always use the program, even if Ora itself was started from a terminal.
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env(ADDRESS_VARIABLE, channel.address())
            .env(TOKEN_VARIABLE, channel.token())
            .kill_on_drop();
        if std::env::var_os("DISPLAY").is_none() {
            // Versions before 8.4 do not know the variable above and look for a display instead.
            spec = spec.env("DISPLAY", "ora:0");
        }
        let process = TokioProcessSpawner::new().spawn(spec).map_err(|error| {
            LoginFailure::SshUnavailable {
                detail: error.to_string(),
            }
        })?;
        Ok(Self {
            process,
            channel,
            record,
            _directory: directory,
        })
    }

    /// Follows the attempt until the login is decided.
    async fn run<A: Answers>(
        mut self,
        config: ResolvedConfig,
        request: LoginRequest<'_>,
        answers: &A,
    ) -> LoginReport {
        let target = request.target;
        let transcript = Arc::new(Mutex::new(Transcript::default()));
        let (authenticated_tx, mut authenticated) = watch::channel(false);
        let pipes = (
            self.process.take_stdin(),
            self.process.take_stdout(),
            self.process.take_stderr(),
        );
        let (Some(stdin), Some(stdout), Some(stderr)) = pipes else {
            return LoginReport {
                confirmed: None,
                identified: false,
                saved: SavedCredential::Unused,
                to_remember: None,
                outcome: Err(internal("ssh started without its standard streams")),
            };
        };
        let reader = tokio::spawn(read_messages(
            stderr,
            Arc::clone(&transcript),
            authenticated_tx,
        ));
        let desk = Desk::new(
            target,
            request.trust,
            request.saved.clone(),
            answers,
            Arc::clone(&transcript),
        );
        let stop = tokio::select! {
            biased;
            _ = authenticated.wait_for(|authenticated| *authenticated) => None,
            stop = desk.serve(&mut self.channel) => Some(stop),
            _ = self.process.wait() => None,
            () = desk.unattended_for(LOGIN_LIMIT) => Some(Stop::TimedOut),
        };
        let log = desk.into_log();
        if stop.is_some() {
            let _ = self.process.kill().await;
        }
        let logged_in = stop.is_none() && {
            // When `ssh` already ended, its last messages may still be on their way.
            if !*authenticated.borrow() {
                let _ = tokio::time::timeout(Duration::from_secs(2), reader).await;
            }
            lock(&transcript).authenticated
        };
        let confirmed = self.confirmed_key(target, &log).await;
        let facts = lock(&transcript).clone();
        let outcome = if logged_in {
            Ok(SshSession {
                process: SshProcess {
                    process: self.process,
                    transcript,
                },
                stdin,
                stdout: Box::new(stdout),
            })
        } else {
            Err(explain::explain(
                target,
                &config.address(),
                stop,
                &facts,
                &log,
            ))
        };
        LoginReport {
            identified: confirmed.is_some() || facts.host_matched,
            confirmed,
            saved: explain::judge_saved(&log, &facts, outcome.as_ref().err()),
            to_remember: log.to_remember.filter(|_| outcome.is_ok()),
            outcome,
        }
    }

    /// The key `ssh` recorded after the person confirmed it. A record that does not carry the
    /// confirmed fingerprint is not taken over.
    async fn confirmed_key(&self, target: &SshTarget, log: &AnswerLog) -> Option<HostKey> {
        let fingerprint = log.confirmed_fingerprint.as_ref()?;
        let record = tokio::fs::read_to_string(&self.record).await.ok()?;
        HostKey::from_known_hosts(&record, &target.host_key_alias())
            .filter(|key| key.fingerprint() == *fingerprint)
    }
}

/// Where attempts may keep their files, best place first. A Unix socket path may not exceed about
/// 100 bytes, which a configured temporary directory can use up on its own.
fn attempt_bases() -> Vec<PathBuf> {
    const LONGEST_BASE: usize = 70;
    let configured = std::env::temp_dir();
    let mut bases = Vec::new();
    if cfg!(windows) || configured.as_os_str().len() <= LONGEST_BASE {
        bases.push(configured);
    }
    let system = PathBuf::from("/tmp");
    if cfg!(unix) && !bases.contains(&system) {
        bases.push(system);
    }
    bases
}

/// Creates the attempt's directory in the first place that keeps other users out.
fn private_directory() -> io::Result<PrivateDirectory> {
    let mut failure = io::Error::other("there is no temporary directory");
    for base in attempt_bases() {
        match PrivateDirectory::create(&base, DIRECTORY_PREFIX) {
            Ok(directory) => return Ok(directory),
            Err(error) => failure = error,
        }
    }
    Err(failure)
}

/// Feeds every line `ssh` writes into the transcript for as long as the process lives, so its
/// error pipe never fills up.
async fn read_messages(
    stderr: impl AsyncRead + Unpin,
    transcript: Arc<Mutex<Transcript>>,
    authenticated: watch::Sender<bool>,
) {
    /// A remote program may print without ever ending the line.
    const LONGEST_LINE: u64 = 16 * 1024;
    let mut stderr = BufReader::new(stderr);
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut stderr)
            .take(LONGEST_LINE)
            .read_until(b'\n', &mut line)
            .await
        {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let now = {
            let mut transcript = lock(&transcript);
            transcript.observe(&String::from_utf8_lossy(&line));
            transcript.authenticated
        };
        authenticated.send_if_modified(|seen| std::mem::replace(seen, now) != now);
    }
}
