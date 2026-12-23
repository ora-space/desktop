//! One helper process and the account it runs in.

use ora_remote_protocol::{
    ComputerId, ConnectionId, Epoch, ErrorCode, Hello, HelloReply, HelperMessage, Method,
    Notification, OperationId, OperationReport, ReadFile, ReadFrom, Ready, RemotePath, Request,
    RequestId, Response, SUPPORTED_PROTOCOLS, read_frame, write_frame,
};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::error::Error;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};
use tempfile::TempDir;

pub type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// Longer than anything a test waits for on a busy machine.
pub const PATIENCE: Duration = Duration::from_secs(30);

/// A server account with its own home directory and a project in it.
pub struct Account {
    root: TempDir,
}

impl Account {
    pub fn new() -> TestResult<Self> {
        let root = TempDir::new()?;
        std::fs::create_dir(root.path().join("home"))?;
        std::fs::create_dir(root.path().join("home/project"))?;
        Ok(Self { root })
    }

    /// Real path of the home directory, as replies name it.
    pub fn home(&self) -> TestResult<PathBuf> {
        Ok(self.root.path().canonicalize()?.join("home"))
    }

    pub fn project(&self) -> TestResult<PathBuf> {
        Ok(self.home()?.join("project"))
    }

    /// A place for files of the test itself.
    pub fn outside(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// The program with the environment a login gives it.
    pub fn command(&self) -> TestResult<Command> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ora-remote-helper"));
        command
            .arg("serve")
            .env_clear()
            .env("HOME", self.home()?)
            .env("USER", "tester")
            .env("SHELL", "/bin/sh")
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        Ok(command)
    }

    /// Starts a helper and opens its stream.
    pub fn connect(&self) -> TestResult<Helper> {
        self.connect_with(&[])
    }

    /// [`Self::connect`] with additional environment variables, such as a fault to inject.
    pub fn connect_with(&self, environment: &[(&str, &str)]) -> TestResult<Helper> {
        self.connect_to("connection", environment)
    }

    /// Opens the stream of another saved connection.
    pub fn connect_to(&self, connection: &str, environment: &[(&str, &str)]) -> TestResult<Helper> {
        let mut helper = self.spawn(environment)?;
        match helper.call(&hello(connection, 0)?)? {
            HelloReply::Ready(ready) => helper.ready = Some(*ready),
            other => return Err(format!("not ready: {other:?}").into()),
        }
        Ok(helper)
    }

    /// Starts a helper without opening its stream.
    pub fn spawn(&self, environment: &[(&str, &str)]) -> TestResult<Helper> {
        let mut command = self.command()?;
        command.envs(environment.iter().copied());
        Helper::spawn(&mut command)
    }

    /// Where the helper keeps what belongs to one saved connection.
    pub fn record(&self, connection: &str) -> TestResult<PathBuf> {
        let clients = self.home()?.join(".ora-remote/clients/computer");
        Ok(clients.join(connection))
    }
}

/// The opening request of one connection.
pub fn hello(connection: &str, known_epoch: u64) -> TestResult<Hello> {
    Ok(Hello {
        protocol: SUPPORTED_PROTOCOLS,
        computer: ComputerId::new("computer")?,
        connection: ConnectionId::new(connection)?,
        known_epoch: Epoch::new(known_epoch),
    })
}

/// Converts a path of the test into one of the protocol.
pub fn remote(path: impl AsRef<Path>) -> TestResult<RemotePath> {
    let path = path.as_ref();
    Ok(RemotePath::new(path.to_str().ok_or("path is not UTF-8")?)?)
}

pub fn operation(id: &str) -> TestResult<OperationId> {
    Ok(OperationId::new(id)?)
}

/// Waits until something becomes true.
pub fn eventually(what: &str, mut condition: impl FnMut() -> bool) -> TestResult {
    let deadline = Instant::now() + PATIENCE;
    while !condition() {
        if Instant::now() > deadline {
            return Err(format!("timed out waiting for {what}").into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

/// A running helper. Dropping it closes the stream and kills the process.
pub struct Helper {
    pub process: Child,
    pub ready: Option<Ready>,
    input: Option<ChildStdin>,
    messages: Receiver<HelperMessage>,
    /// Replies and notifications that arrived while the test waited for something else.
    replies: RefCell<HashMap<RequestId, Response>>,
    ended: RefCell<VecDeque<OperationReport>>,
    /// The helper said that it waits for the previous one.
    pub has_waited: Cell<bool>,
    last_id: Cell<u64>,
}

impl Helper {
    pub fn spawn(command: &mut Command) -> TestResult<Self> {
        let mut process = command.spawn()?;
        let mut output = process.stdout.take().ok_or("no output")?;
        let (sender, messages) = channel();
        std::thread::spawn(move || {
            while let Ok(Some(message)) = read_frame(&mut output) {
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            input: process.stdin.take(),
            process,
            ready: None,
            messages,
            replies: RefCell::default(),
            ended: RefCell::default(),
            has_waited: Cell::default(),
            last_id: Cell::new(0),
        })
    }

    /// Sends a request without waiting.
    pub fn send<M: Method>(&self, parameters: &M) -> TestResult<RequestId> {
        let id = RequestId(self.last_id.get() + 1);
        self.last_id.set(id.0);
        let mut input = self.input.as_ref().ok_or("the stream is closed")?;
        write_frame(&mut input, &Request::new(id, parameters)?)?;
        Ok(id)
    }

    /// Waits for the reply to one request.
    pub fn reply<M: Method>(
        &self,
        id: RequestId,
    ) -> TestResult<Result<M::Reply, ora_remote_protocol::RemoteError>> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(response) = self.replies.borrow_mut().remove(&id) {
                return Ok(response.decode::<M>()?);
            }
            self.receive(deadline)?;
        }
    }

    /// Waits for the next notification that a command ended.
    pub fn next_ended(&self) -> TestResult<OperationReport> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(report) = self.ended.borrow_mut().pop_front() {
                return Ok(report);
            }
            self.receive(deadline)?;
        }
    }

    /// Takes one message from the stream.
    fn receive(&self, deadline: Instant) -> TestResult {
        let left = deadline.saturating_duration_since(Instant::now());
        match self.messages.recv_timeout(left) {
            Ok(HelperMessage::Response(response)) => {
                self.replies.borrow_mut().insert(response.id, response);
            }
            Ok(HelperMessage::Notification(Notification::CommandEnded(ended))) => {
                self.ended.borrow_mut().push_back(ended.report);
            }
            Ok(HelperMessage::Notification(Notification::WaitingForTakeover)) => {
                self.has_waited.set(true);
            }
            Ok(HelperMessage::Notification(Notification::Unrecognized)) => {
                return Err("unknown notification".into());
            }
            Err(RecvTimeoutError::Timeout) => return Err("no message in time".into()),
            Err(RecvTimeoutError::Disconnected) => return Err("the helper ended".into()),
        }
        Ok(())
    }

    /// Sends a request and expects it to succeed.
    pub fn call<M: Method>(&self, parameters: &M) -> TestResult<M::Reply> {
        Ok(self.reply::<M>(self.send(parameters)?)??)
    }

    /// Sends a request and expects it to be refused.
    pub fn refusal<M: Method>(&self, parameters: &M) -> TestResult<ErrorCode> {
        match self.reply::<M>(self.send(parameters)?)? {
            Ok(_) => Err(format!("{} was not refused", M::NAME).into()),
            Err(error) => Ok(error.code),
        }
    }

    /// Sends a request that a fault makes the helper's last one.
    pub fn dies_on<M: Method>(&mut self, parameters: &M) -> TestResult {
        self.send(parameters)?;
        self.dies()
    }

    /// Waits until a fault has killed the helper.
    pub fn dies(&mut self) -> TestResult {
        match self.process.wait()?.signal() {
            Some(9) => Ok(()),
            other => Err(format!("not killed, but ended with signal {other:?}").into()),
        }
    }

    /// Closes the stream and waits for the process to end.
    pub fn disconnect(mut self) -> TestResult<std::process::ExitStatus> {
        self.input = None;
        Ok(self.process.wait()?)
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// A read of the whole file as far as one reply allows.
pub fn read_from(path: impl AsRef<Path>, from: ReadFrom) -> TestResult<ReadFile> {
    Ok(ReadFile {
        path: remote(path)?,
        within: None,
        from,
        max_lines: u32::MAX,
        max_bytes: u32::MAX,
    })
}
