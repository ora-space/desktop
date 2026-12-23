//! A server account, and an Ora that records operations in a database file.

use std::error::Error;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use ora_db::{DatabaseBootstrapper, DatabaseLocation, default_migration_catalog};
use ora_domain::{RemoteConnectionId, SessionId};
use ora_remote::{ConnectionState, ConnectionStatus, HelperLink, Introduction};
use ora_remote_operations::{
    CommandRequest, Operation, OutputWanted, Owner, Progress, RemoteOperations, WriteRequest,
};
use ora_remote_protocol::{
    CommandMode, ComputerId, ConnectionId, Epoch, ExpectedContent, OperationId, RemotePath,
};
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
    status: watch::Sender<ConnectionStatus>,
    helper: Option<Child>,
    /// What Ora's connection record would hold.
    epoch: Epoch,
}

impl World {
    /// Starts without a connection.
    pub fn new() -> TestResult<Self> {
        let root = TempDir::new()?;
        std::fs::create_dir_all(root.path().join("home/project"))?;
        let (operations, status) = open(&root)?;
        Ok(Self {
            root,
            operations,
            status,
            helper: None,
            epoch: Epoch::default(),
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
        self.log_in(&[]).await?;
        self.ready().await
    }

    /// Logs in with additional environment variables, such as a fault to inject in the helper.
    pub async fn log_in(&mut self, environment: &[(&str, &str)]) -> TestResult<HelperLink> {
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
        self.show(ConnectionState::Connected(link.clone()));
        Ok(link)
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

    fn show(&self, state: ConnectionState) {
        self.status.send_replace(ConnectionStatus {
            state,
            ..ConnectionStatus::default()
        });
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
            expected: ExpectedContent::Absent,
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
fn open(root: &TempDir) -> TestResult<(RemoteOperations, watch::Sender<ConnectionStatus>)> {
    let location = DatabaseLocation::path(root.path().join("ora.sqlite"));
    let catalog = default_migration_catalog()?;
    let pool = ora_logging::with_trace_logging(|| {
        DatabaseBootstrapper::system().bootstrap_repository_pool(&location, &catalog)
    })?;
    let operations = RemoteOperations::new(pool);
    let (status, receiver) = watch::channel(ConnectionStatus::default());
    operations.attach(&connection(), receiver);
    Ok((operations, status))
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
