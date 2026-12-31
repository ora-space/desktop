//! A server account, and an Ora that records operations in a database file.

use std::error::Error;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use ora_db::{
    DatabaseBootstrapper, DatabaseLocation, SqliteRemoteOperationRepository,
    default_migration_catalog,
};
use ora_domain::{RemoteConnectionId, RemoteOperationId, SessionId};
use ora_remote::{ConnectionState, ConnectionStatus, HelperLink, Introduction};
use ora_remote_operations::{
    Availability, CommandRequest, Operation, OperationEvent, OutputWanted, Owner, Progress,
    RemoteOperations, WriteRequest,
};
use ora_remote_protocol::{CommandMode, ComputerId, ConnectionId, Epoch, OperationId, RemotePath};
use tempfile::TempDir;
use tokio::process::{Child, Command};
use tokio::sync::watch;

pub type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// Longer than anything a test waits for on a busy machine.
pub const PATIENCE: Duration = Duration::from_secs(30);

/// One Ora and one server. The files of both outlive restarts of either.
pub struct World {
    root: TempDir,
    pub operations: RemoteOperations,
    /// The same record, for looking at it and changing it directly.
    pub stored: SqliteRemoteOperationRepository,
    status: watch::Sender<ConnectionStatus>,
    helper: Option<Child>,
    /// What Ora's connection record would hold.
    epoch: Epoch,
    /// Name of Ora's database file.
    database: String,
}

impl World {
    /// Starts without a connection.
    pub fn new() -> TestResult<Self> {
        let root = TempDir::new()?;
        std::fs::create_dir_all(root.path().join("home/project"))?;
        let database = "ora.sqlite".to_owned();
        let (operations, stored, status) = open(&root, &database)?;
        Ok(Self {
            root,
            operations,
            stored,
            status,
            helper: None,
            epoch: Epoch::default(),
            database,
        })
    }

    /// Starts connected, with the earlier operations looked up.
    pub async fn connected() -> TestResult<Self> {
        let mut world = Self::new()?;
        world.connect().await?;
        Ok(world)
    }

    /// Logs in and waits until writes and commands are accepted.
    pub async fn connect(&mut self) -> TestResult {
        let mut events = self.operations.subscribe();
        self.log_in(&[]).await?;
        // The state of the previous login may still be shown for a moment.
        Self::checked(&mut events).await?;
        self.ready().await
    }

    /// Logs in with additional environment variables, such as a fault to inject in the helper.
    pub async fn log_in(&mut self, environment: &[(&str, &str)]) -> TestResult {
        let link = self.open_stream(environment).await?;
        self.show(ConnectionState::Connected(link));
        Ok(())
    }

    /// Logs in to a helper that pauses at a named place. It creates the returned file there, and
    /// goes on once that is removed.
    pub async fn log_in_pausing(&mut self, place: &str) -> TestResult<PathBuf> {
        let reached = self.home()?.join(place);
        let fault = format!("{place}:pause:{}", reached.display());
        self.log_in(&[("ORA_REMOTE_HELPER_FAULT", &fault)]).await?;
        self.ready().await?;
        Ok(reached)
    }

    async fn open_stream(&mut self, environment: &[(&str, &str)]) -> TestResult<HelperLink> {
        let mut process = Command::new(env!("CARGO_BIN_EXE_ora-remote-helper"))
            .arg("serve")
            .env_clear()
            .env("HOME", self.home()?)
            .env("USER", "tester")
            .env("SHELL", "/bin/sh")
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .envs(environment.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let output = process.stdout.take().ok_or("no output")?;
        let input = process.stdin.take().ok_or("no input")?;
        let introduction = Introduction {
            computer: ComputerId::new("computer")?,
            connection: ConnectionId::new("connection")?,
            known_epoch: self.epoch,
        };
        let link = HelperLink::over(output, input, introduction)
            .await
            .ok_or("the helper did not become ready")?;
        self.epoch = link.ready().epoch;
        self.helper = Some(process);
        Ok(link)
    }

    /// Logs in to a helper that stops listening as soon as it is ready.
    pub async fn log_in_deaf(&mut self) -> TestResult {
        let link = self.open_stream(&[]).await?;
        self.deafen()?;
        self.show(ConnectionState::Connected(link));
        Ok(())
    }

    /// Lets the current helper live on when another one is started.
    pub fn keep_helper(&mut self) -> Option<Child> {
        self.helper.take()
    }

    /// The latest epoch on Ora's record.
    pub fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// Makes Ora forget that a later login happened.
    pub fn set_epoch(&mut self, epoch: Epoch) {
        self.epoch = epoch;
    }

    /// The directory of one operation in the server's record.
    pub fn server_operation(&self, id: &OperationId) -> TestResult<PathBuf> {
        Ok(self.server_record()?.join("ops").join(id.as_str()))
    }

    /// Makes everything the server recorded about an operation unreadable.
    pub fn damage(&self, id: &OperationId) -> TestResult {
        for entry in std::fs::read_dir(self.server_operation(id)?)? {
            let path = entry?.path();
            if path.extension().is_some_and(|it| it == "json") {
                std::fs::write(path, "{")?;
            }
        }
        Ok(())
    }

    /// Waits for the end of the next check and returns what it announces.
    pub async fn checked(
        events: &mut tokio::sync::broadcast::Receiver<OperationEvent>,
    ) -> TestResult<Vec<OperationId>> {
        let checked = async {
            loop {
                if let OperationEvent::Checked { unknown, .. } = events.recv().await? {
                    return Ok(unknown);
                }
            }
        };
        tokio::time::timeout(PATIENCE, checked).await?
    }

    pub async fn ready(&self) -> TestResult {
        tokio::time::timeout(PATIENCE, self.operations.ready(&connection())).await?;
        Ok(())
    }

    /// Loses the connection together with the helper.
    pub async fn lose_connection(&mut self) -> TestResult {
        if let Some(mut helper) = self.helper.take() {
            // It may have ended by an injected fault.
            let _ = helper.start_kill();
            helper.wait().await?;
        }
        self.show(ConnectionState::Reconnecting { last: None });
        Ok(())
    }

    /// Loses the connection and waits until Ora has noticed.
    pub async fn go_offline(&mut self) -> TestResult {
        self.lose_connection().await?;
        let noticed = async {
            while self.operations.availability(&connection()) != Availability::Disconnected {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(PATIENCE, noticed).await?;
        Ok(())
    }

    /// Keeps the helper from reading anything more. What is sent now arrives once it may listen
    /// again, and never if it ends before.
    pub fn deafen(&self) -> TestResult {
        self.signal(rustix::process::Signal::STOP)
    }

    /// Asks a deaf helper to create a file and returns once the request has left Ora.
    pub async fn touch_unheard(&self, name: &str) -> TestResult<Operation> {
        let id = self
            .helper
            .as_ref()
            .and_then(Child::id)
            .ok_or("no helper")?;
        let pipe = std::fs::File::open(format!("/proc/{id}/fd/0"))?;
        let before = rustix::io::ioctl_fionread(&pipe)?;
        // Signs of life and acknowledgements arrive there as well, but are much smaller.
        let padding = "x".repeat(4096);
        let command = format!("touch {name} # {padding}");
        let operation = self.run(&command, FOREGROUND).await?;
        let is_sent = async {
            while rustix::io::ioctl_fionread(&pipe)? < before + padding.len() as u64 {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            TestResult::Ok(())
        };
        tokio::time::timeout(PATIENCE, is_sent).await??;
        Ok(operation)
    }

    pub fn listen_again(&self) -> TestResult {
        self.signal(rustix::process::Signal::CONT)
    }

    fn signal(&self, signal: rustix::process::Signal) -> TestResult {
        let id = self
            .helper
            .as_ref()
            .and_then(Child::id)
            .ok_or("no helper")?;
        let process = rustix::process::Pid::from_raw(i32::try_from(id)?).ok_or("no process id")?;
        rustix::process::kill_process(process, signal)?;
        Ok(())
    }

    /// Waits until an injected fault has ended the helper, and then loses the connection.
    pub async fn die(&mut self) -> TestResult {
        let helper = self.helper.as_mut().ok_or("no helper")?;
        tokio::time::timeout(PATIENCE, helper.wait()).await??;
        self.lose_connection().await
    }

    /// Starts another Ora on the same database. Requests the previous one was about to send are
    /// lost with the connection; [`Self::stored`] can show one that was never sent at all.
    pub async fn restart(&mut self) -> TestResult {
        self.lose_connection().await?;
        (self.operations, self.stored, self.status) = open(&self.root, &self.database)?;
        Ok(())
    }

    /// Removes everything Ora has recorded.
    pub async fn forget_everything(&mut self) -> TestResult {
        self.lose_connection().await?;
        (self.operations, self.stored, self.status) = {
            let name = format!("ora-{}.sqlite", self.epoch.value());
            self.database = name;
            open(&self.root, &self.database)?
        };
        Ok(())
    }

    /// What everybody else sees of the connection.
    #[allow(dead_code, reason = "used by the tests of the agent tools")]
    pub fn status(&self) -> watch::Receiver<ConnectionStatus> {
        self.status.subscribe()
    }

    /// Changes Ora's database behind its back.
    pub fn alter_database(&self, statement: &str) -> TestResult {
        let database = rusqlite::Connection::open(self.root.path().join(&self.database))?;
        Ok(database.execute_batch(statement)?)
    }

    fn show(&self, state: ConnectionState) {
        self.show_status(ConnectionStatus {
            state,
            ..ConnectionStatus::default()
        });
    }

    /// Makes everybody see the connection like this, whatever there really is.
    pub fn show_status(&self, status: ConnectionStatus) {
        self.status.send_replace(status);
    }

    pub fn home(&self) -> TestResult<PathBuf> {
        Ok(self.root.path().canonicalize()?.join("home"))
    }

    pub fn project(&self) -> TestResult<PathBuf> {
        Ok(self.home()?.join("project"))
    }

    /// A file in the project.
    pub fn remote(&self, name: &str) -> TestResult<RemotePath> {
        let path = self.project()?.join(name);
        Ok(RemotePath::new(path.to_str().ok_or("path is not UTF-8")?)?)
    }

    /// Where the helper keeps what belongs to the connection.
    pub fn server_record(&self) -> TestResult<PathBuf> {
        let clients = self.home()?.join(".ora-remote/clients/computer");
        Ok(clients.join("connection"))
    }

    /// Asks for a new file.
    pub fn new_file(&self, name: &str, content: &str) -> TestResult<WriteRequest> {
        Ok(WriteRequest {
            path: self.remote(name)?,
            project: self.remote("")?,
            content: content.to_owned(),
        })
    }

    pub fn command(&self, command: &str, mode: CommandMode) -> TestResult<CommandRequest> {
        Ok(CommandRequest {
            command: command.to_owned(),
            directory: self.remote("")?,
            environment: Default::default(),
            mode,
        })
    }

    /// Runs a command of the default owner.
    pub async fn run(&self, command: &str, mode: CommandMode) -> TestResult<Operation> {
        let request = self.command(command, mode)?;
        Ok(self.operations.run(&owner(), request).await?)
    }

    /// Waits for the outcome of an operation of the default session.
    pub async fn finish(&self, id: &OperationId) -> TestResult<Progress> {
        let progress = self
            .operations
            .wait(&session(), id, PATIENCE, OutputWanted::default())
            .await?;
        Ok(progress.ok_or("no such operation")?)
    }

    /// The recorded state of an operation of the default session.
    pub async fn get(&self, id: &OperationId) -> TestResult<Operation> {
        let found = self.operations.get(&session(), id).await?;
        Ok(found.ok_or("no such operation")?)
    }

    /// Waits until the server has noted that the outcome is saved.
    pub async fn acknowledged(&self, id: &OperationId) -> TestResult {
        let id = RemoteOperationId::new(id.as_str());
        let is_noted = async {
            while !self.stored.find(&id)?.is_some_and(|row| row.acknowledged) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            TestResult::Ok(())
        };
        tokio::time::timeout(PATIENCE, is_noted).await?
    }

    /// Waits until the record of an operation satisfies the condition.
    pub async fn until(
        &self,
        id: &OperationId,
        condition: impl Fn(&Operation) -> bool,
    ) -> TestResult<Operation> {
        let mut events = self.operations.subscribe();
        let changed = async {
            loop {
                let operation = self.get(id).await?;
                if condition(&operation) {
                    return Ok(operation);
                }
                events.recv().await?;
            }
        };
        tokio::time::timeout(PATIENCE, changed).await?
    }
}

/// Opens the database the way a starting Ora does.
fn open(
    root: &TempDir,
    database: &str,
) -> TestResult<(
    RemoteOperations,
    SqliteRemoteOperationRepository,
    watch::Sender<ConnectionStatus>,
)> {
    let location = DatabaseLocation::path(root.path().join(database));
    let catalog = default_migration_catalog()?;
    let pool = ora_logging::with_trace_logging(|| {
        DatabaseBootstrapper::system().bootstrap_repository_pool(&location, &catalog)
    })?;
    let stored = SqliteRemoteOperationRepository::new(pool.clone());
    let operations = RemoteOperations::new(pool);
    let (status, receiver) = watch::channel(ConnectionStatus::default());
    operations.attach(&connection(), receiver);
    Ok((operations, stored, status))
}

pub fn connection() -> RemoteConnectionId {
    RemoteConnectionId::new("connection")
}

pub fn session() -> SessionId {
    SessionId::new("session")
}

pub fn owner() -> Owner {
    Owner {
        connection: connection(),
        session: session(),
        turn: "turn-1".to_owned(),
    }
}

pub const FOREGROUND: CommandMode = CommandMode::Foreground { timeout_secs: None };

/// Waits until a file exists.
pub async fn appears(file: &std::path::Path) -> TestResult {
    let exists = async {
        while !file.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    Ok(tokio::time::timeout(PATIENCE, exists).await?)
}
