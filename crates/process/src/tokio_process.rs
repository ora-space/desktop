use std::future::Future;
use std::io;
use std::process::{ExitStatus, Stdio};
use std::sync::{Mutex, PoisonError};

use tokio::io::AsyncRead;
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};

use crate::spec::ReaperRegistration;
use crate::tree::ProcessTree;
use crate::{ManagedProcess, ProcessIdentity, ProcessSpawner, ProcessSpec, ProcessStdio};

/// Tokio-backed process spawner for real OS child processes.
#[derive(Debug, Clone, Copy, Default)]
pub struct TokioProcessSpawner {
    identity: ProcessIdentity,
    environment: ProcessEnvironment,
    reaper_registration: ReaperRegistration,
}

/// Whether host environment authority is inherited by every child of this spawner.
#[derive(Debug, Clone, Copy, Default)]
pub enum ProcessEnvironment {
    #[default]
    Inherit,
    Empty,
}

impl TokioProcessSpawner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a spawner whose children run as `identity` instead of inheriting this process's
    /// credentials. A child that cannot take the identity never executes: its spawn fails.
    pub fn running_as(identity: ProcessIdentity) -> Self {
        Self {
            identity,
            environment: ProcessEnvironment::Inherit,
            reaper_registration: ReaperRegistration::Register,
        }
    }

    /// The identity every child of this spawner runs as.
    pub fn identity(&self) -> ProcessIdentity {
        self.identity
    }

    /// Configures inheritance once for a scoped owner; explicit ProcessSpec envs still apply.
    pub fn with_environment(mut self, environment: ProcessEnvironment) -> Self {
        self.environment = environment;
        self
    }

    /// Keeps every child of this spawner out of the process-global reaper, whatever its spec
    /// asks for.
    ///
    /// A host that starts the reaper for one class of its children uses this for the spawners of
    /// the other classes, whose lifetime after an abnormal host exit is decided elsewhere.
    pub fn without_reaper_registration(mut self) -> Self {
        self.reaper_registration = ReaperRegistration::Skip;
        self
    }
}

/// Makes the child take `identity` between fork and exec.
///
/// `pre_exec` closures run after std applies the working directory and the process group, so the
/// child still leads its own group (tree kill keeps working) and its working directory was
/// entered with the parent's authority. Any failure aborts the exec and surfaces as the spawn's
/// error, so no code ever runs with a partially dropped identity. Only Linux has an identity to
/// apply; other targets keep the argument so the call site stays the same, under a name the
/// unused-variable lint accepts.
fn configure_identity(
    #[cfg(target_os = "linux")] command: &mut Command,
    #[cfg(not(target_os = "linux"))] _command: &mut Command,
    identity: ProcessIdentity,
) {
    match identity {
        ProcessIdentity::Inherit => {}
        #[cfg(target_os = "linux")]
        ProcessIdentity::Linux(identity) => {
            // SAFETY: the closure runs in the forked child before exec and calls only
            // `enter_child`, which is documented as async-signal-safe for exactly this use, and
            // `umask`, a plain syscall.
            unsafe {
                command.pre_exec(move || {
                    identity.enter_child()?;
                    // Files the workload creates stay private to it, like the Node's own state.
                    libc::umask(0o077);
                    Ok(())
                });
            }
        }
    }
}

/// Clears close-on-exec on `descriptor` in the forked child, after any identity drop marked every
/// descriptor above the standard streams close-on-exec.
///
/// `pre_exec` closures run in registration order, so this must be registered after
/// [`configure_identity`]. A failure aborts the exec and surfaces as the spawn's error.
#[cfg(unix)]
fn keep_descriptor(command: &mut Command, descriptor: std::os::fd::RawFd) {
    // SAFETY: the closure runs in the forked child before exec and calls only `fcntl`, which is
    // async-signal-safe. The spec owns the descriptor until spawn returns, so the number still
    // names the caller's open file in the child.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(descriptor, libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

impl ProcessSpawner for TokioProcessSpawner {
    type Process = TokioManagedProcess;

    fn spawn(&self, spec: ProcessSpec) -> io::Result<Self::Process> {
        let stdout = spec.stdout_policy().as_stdio();
        let stderr = spec.stderr_policy().as_stdio();
        self.spawn_with_stdio(spec, stdout, stderr)
    }
}

impl TokioProcessSpawner {
    /// Spawns a command with output pipes that can be dropped without leaving a blocking read
    /// alive after the command exits. The caller owns and must drain the returned pipes.
    /// On Windows use overlapped named-pipe readers instead of Tokio's blocking anonymous pipes.
    pub async fn spawn_with_cancellable_output(
        &self,
        spec: ProcessSpec,
    ) -> io::Result<(
        TokioManagedProcess,
        impl AsyncRead + Unpin + Send,
        impl AsyncRead + Unpin + Send,
    )> {
        if spec.stdout_policy() != ProcessStdio::Piped
            || spec.stderr_policy() != ProcessStdio::Piped
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cancellable output requires piped stdout and stderr",
            ));
        }
        #[cfg(windows)]
        {
            let (stdout, child_stdout) = crate::windows_output_pipe::create_output_pipe().await?;
            let (stderr, child_stderr) = crate::windows_output_pipe::create_output_pipe().await?;
            let child = self.spawn_with_stdio(spec, child_stdout, child_stderr)?;
            Ok((child, stdout, stderr))
        }
        #[cfg(not(windows))]
        {
            let mut child = self.spawn(spec)?;
            let stdout = child
                .take_stdout()
                .ok_or_else(|| io::Error::other("child has no stdout pipe"))?;
            let stderr = child
                .take_stderr()
                .ok_or_else(|| io::Error::other("child has no stderr pipe"))?;
            Ok((child, stdout, stderr))
        }
    }

    /// Shares the process identity, tree, drop and reaper setup for the two output strategies.
    fn spawn_with_stdio(
        &self,
        spec: ProcessSpec,
        stdout: Stdio,
        stderr: Stdio,
    ) -> io::Result<TokioManagedProcess> {
        let handle = Handle::try_current().map_err(|error| {
            io::Error::other(format!(
                "TokioProcessSpawner requires an active Tokio runtime: {error}"
            ))
        })?;
        let reaper_registration = match self.reaper_registration {
            ReaperRegistration::Register => spec.reaper_registration(),
            ReaperRegistration::Skip => ReaperRegistration::Skip,
        };
        let mut command = Command::new(spec.program());
        if let ProcessEnvironment::Empty = self.environment {
            command.env_clear();
        }
        command.args(spec.args_iter());
        ora_utils::process::hide_console_window(command.as_std_mut());

        if let Some(cwd) = spec.cwd_path() {
            command.current_dir(cwd);
        }
        for (key, _) in std::env::vars_os() {
            if spec.excludes_inherited_env(&key) {
                command.env_remove(key);
            }
        }
        for (key, value) in spec.envs() {
            command.env(key, value);
        }

        command.stdin(spec.stdin_policy().as_stdio());
        command.stdout(stdout);
        command.stderr(stderr);
        command.kill_on_drop(spec.should_kill_on_drop());
        ProcessTree::configure_command(&mut command);
        configure_identity(&mut command, self.identity);
        #[cfg(unix)]
        if let Some(descriptor) = spec.inherited_descriptor() {
            keep_descriptor(&mut command, descriptor);
        }

        let mut child = command.spawn()?;
        let Some(process_id) = child.id() else {
            let _ = child.start_kill();
            handle.spawn(async move {
                let _ = child.wait().await;
            });
            return Err(io::Error::other("spawned child has no platform pid"));
        };
        #[cfg(windows)]
        if reaper_registration == ReaperRegistration::Register
            && let Err(error) = crate::reaper::register_process(process_id)
        {
            // Enroll the child in its reaper-owned Job before creating the local private Job.
            // The reaper can still own the whole tree after this process exits.
            match ProcessTree::from_spawned(&child) {
                Ok(tree) => {
                    let _ = tree.kill();
                }
                Err(_) => {
                    let _ = child.start_kill();
                }
            }
            handle.spawn(async move {
                let _ = child.wait().await;
            });
            return Err(io::Error::new(
                error.kind(),
                format!("failed to register spawned process {process_id} with reaper: {error}"),
            ));
        }
        // Build the tree handle after spawn so the child can be enrolled in its tree-wide
        // termination group. On Windows the reaper-owned Job must already be the outer Job
        // before this per-process Job is assigned.
        let tree = match ProcessTree::from_spawned(&child) {
            Ok(tree) => tree,
            Err(error) => {
                // The OS process already exists even though tree setup failed, and this function
                // is about to return `Err` without handing the caller any handle to manage it.
                // Terminate the direct child now, independent of the spec's drop policy: a
                // keep_alive_on_drop child would otherwise survive `Child::drop` here (its
                // `kill_on_drop` flag is false) and leak as an unmanaged process. Reap it on the
                // runtime so it doesn't linger as a zombie either.
                let _ = child.start_kill();
                handle.spawn(async move {
                    #[cfg(windows)]
                    {
                        let status = child.wait().await;
                        unregister_exited_process(process_id, &status, reaper_registration);
                    }
                    #[cfg(not(windows))]
                    let _ = child.wait().await;
                });
                return Err(error);
            }
        };
        #[cfg(not(windows))]
        if reaper_registration == ReaperRegistration::Register
            && let Err(error) = crate::reaper::register_process(process_id)
        {
            // Do not return a live unmanaged process when synchronous enrollment fails. The
            // reaper's acknowledgement is the point at which the caller may safely own it.
            let _ = tree.kill();
            handle.spawn(async move {
                let _ = child.wait().await;
            });
            return Err(io::Error::new(
                error.kind(),
                format!("failed to register spawned process {process_id} with reaper: {error}"),
            ));
        }
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (exit_tx, exit_rx) = watch::channel(None);
        let (kill_tx, kill_rx) = mpsc::unbounded_channel();
        let (drop_tx, drop_rx) = if spec.should_kill_on_drop() {
            let (drop_tx, drop_rx) = oneshot::channel();
            (Some(drop_tx), Some(drop_rx))
        } else {
            (None, None)
        };
        let kill_tree_on_exit = spec.should_kill_tree_on_exit();
        handle.spawn(run_process_lifecycle(
            child,
            tree,
            process_id,
            reaper_registration,
            kill_tree_on_exit,
            kill_rx,
            drop_rx,
            exit_tx,
        ));

        Ok(TokioManagedProcess {
            id: Some(process_id),
            stdin: Mutex::new(stdin),
            stdout,
            stderr,
            exit_rx,
            kill_tx,
            drop_tx,
        })
    }
}

/// Tokio-backed process handle with owned stdio pipes and shared lifecycle observation.
#[derive(Debug)]
pub struct TokioManagedProcess {
    id: Option<u32>,
    stdin: Mutex<Option<ChildStdin>>,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    exit_rx: watch::Receiver<Option<ExitState>>,
    kill_tx: mpsc::UnboundedSender<KillRequest>,
    drop_tx: Option<oneshot::Sender<()>>,
}

impl Drop for TokioManagedProcess {
    fn drop(&mut self) {
        if let Some(drop_tx) = self.drop_tx.take() {
            let _ = drop_tx.send(());
        }
    }
}

impl ManagedProcess for TokioManagedProcess {
    type Stdin = ChildStdin;
    type Stdout = ChildStdout;
    type Stderr = ChildStderr;

    fn id(&self) -> Option<u32> {
        self.id
    }

    fn take_stdin(&mut self) -> Option<Self::Stdin> {
        // A poisoned mutex only means some prior holder panicked while locked;
        // the guard is still usable, so recover it instead of poisoning the caller.
        self.stdin
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn take_stdout(&mut self) -> Option<Self::Stdout> {
        self.stdout.take()
    }

    fn take_stderr(&mut self) -> Option<Self::Stderr> {
        self.stderr.take()
    }

    fn try_wait(&self) -> io::Result<Option<ExitStatus>> {
        match exit_result(&self.exit_rx.borrow()) {
            Some(result) => result.map(Some),
            None => Ok(None),
        }
    }

    fn wait(&self) -> impl Future<Output = io::Result<ExitStatus>> + Send + '_ {
        // If the caller never took ownership of stdin, close the write end before
        // waiting so stdin-driven children (cat, more, grep, ...) observe EOF and
        // exit instead of hanging forever. tokio's native Child::wait does this
        // automatically; moving stdin off the Child and onto this handle lost that
        // protection, so we restore it here. The take is idempotent: a caller that
        // already took stdin to write finds None here and nothing is dropped.
        drop(
            self.stdin
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );

        let mut exit_rx = self.exit_rx.clone();

        async move {
            loop {
                let current = exit_result(&exit_rx.borrow());
                if let Some(result) = current {
                    return result;
                }

                if exit_rx.changed().await.is_err() {
                    let final_state = exit_result(&exit_rx.borrow());
                    return final_state.unwrap_or_else(|| {
                        Err(io::Error::new(
                            io::ErrorKind::BrokenPipe,
                            "process lifecycle task stopped before reporting exit",
                        ))
                    });
                }
            }
        }
    }

    /// Forcefully terminates the entire process tree rooted at the spawned child, on top of the
    /// contract documented at [`crate::ManagedProcess::kill`].
    ///
    /// Tree-wide termination is realized with Unix process groups (the child runs in its own group
    /// and the whole group is signalled) and Windows Job Objects (the child is enrolled in a job
    /// created with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` and the job is terminated). This also
    /// applies to the `kill_on_drop` path: dropping the handle when the spec had
    /// `kill_on_drop` enabled terminates the whole tree, not just the direct child.
    ///
    /// The `start_kill` contract still holds: this returns once the termination request has been
    /// submitted to the OS rather than once the tree has fully exited; call [`Self::wait`] to reap
    /// the direct child's final exit status.
    fn kill(&self) -> impl Future<Output = io::Result<()>> + Send + '_ {
        let kill_tx = self.kill_tx.clone();
        let exit_rx = self.exit_rx.clone();

        async move {
            if matches!(*exit_rx.borrow(), Some(ExitState::Exited(_))) {
                return Ok(());
            }

            let (ack_tx, ack_rx) = oneshot::channel();
            if kill_tx.send(KillRequest { ack: ack_tx }).is_err() {
                return lifecycle_closed_result(&exit_rx);
            }

            match ack_rx.await {
                Ok(result) => result,
                Err(_) => lifecycle_closed_result(&exit_rx),
            }
        }
    }
}

#[derive(Debug)]
struct KillRequest {
    ack: oneshot::Sender<io::Result<()>>,
}

#[derive(Debug, Clone)]
enum ExitState {
    Exited(ExitStatus),
    Failed(WaitFailure),
}

#[derive(Debug, Clone)]
struct WaitFailure {
    kind: io::ErrorKind,
    message: String,
}

impl WaitFailure {
    fn from_error(error: io::Error) -> Self {
        Self {
            kind: error.kind(),
            message: error.to_string(),
        }
    }

    fn to_error(&self) -> io::Error {
        io::Error::new(self.kind, self.message.clone())
    }
}

trait ProcessTreeOps: Send + 'static {
    fn kill(&self) -> io::Result<()>;
    fn has_live_members(&self) -> io::Result<bool>;
}

impl ProcessTreeOps for ProcessTree {
    fn kill(&self) -> io::Result<()> {
        ProcessTree::kill(self)
    }

    fn has_live_members(&self) -> io::Result<bool> {
        ProcessTree::has_live_members(self)
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_process_lifecycle(
    child: Child,
    tree: ProcessTree,
    process_id: u32,
    reaper_registration: ReaperRegistration,
    kill_tree_on_exit: bool,
    kill_rx: mpsc::UnboundedReceiver<KillRequest>,
    drop_rx: Option<oneshot::Receiver<()>>,
    exit_tx: watch::Sender<Option<ExitState>>,
) {
    run_process_lifecycle_with(
        child,
        tree,
        process_id,
        reaper_registration,
        kill_tree_on_exit,
        std::time::Duration::from_secs(2),
        std::time::Duration::from_millis(10),
        kill_rx,
        drop_rx,
        exit_tx,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn run_process_lifecycle_with<T: ProcessTreeOps>(
    mut child: Child,
    tree: T,
    process_id: u32,
    reaper_registration: ReaperRegistration,
    kill_tree_on_exit: bool,
    drain_grace: std::time::Duration,
    drain_poll_interval: std::time::Duration,
    mut kill_rx: mpsc::UnboundedReceiver<KillRequest>,
    mut drop_rx: Option<oneshot::Receiver<()>>,
    exit_tx: watch::Sender<Option<ExitState>>,
) {
    let mut kill_rx_open = true;
    let status = loop {
        let next = match drop_rx.as_mut() {
            Some(drop_signal) => {
                tokio::select! {
                    status = child.wait() => Some(status),
                    request = kill_rx.recv(), if kill_rx_open => {
                        handle_kill_request(&tree, request, &mut kill_rx_open);
                        None
                    }
                    _ = drop_signal => {
                        drop_rx = None;
                        let _ = tree.kill();
                        None
                    }
                }
            }
            None => tokio::select! {
                status = child.wait() => Some(status),
                request = kill_rx.recv(), if kill_rx_open => {
                    handle_kill_request(&tree, request, &mut kill_rx_open);
                    None
                }
            },
        };
        match next {
            None => {}
            Some(Ok(status)) => break status,
            Some(Err(error)) => {
                publish_exit(Err(error), &exit_tx);
                // Retain the direct child handle after a transient wait error. A fresh kill
                // request clears the failed observation only once its signal was accepted.
                loop {
                    let Some(request) = kill_rx.recv().await else {
                        return;
                    };
                    let result = tree.kill();
                    let retry = result.is_ok();
                    if retry {
                        exit_tx.send_replace(None);
                    }
                    let _ = request.ack.send(result);
                    if retry {
                        break;
                    }
                }
            }
        }
    };
    if !kill_tree_on_exit {
        unregister_exited_process(process_id, &Ok(status), reaper_registration);
        publish_exit(Ok(status), &exit_tx);
        return;
    }

    // Once the direct child is reaped, retain the tree handle after a failed drain.
    // An explicit retry must operate on the original tree, even though wait reported an error.
    let mut retry = None;
    loop {
        let result = terminate_and_drain_with(
            || tree.kill(),
            || tree.has_live_members(),
            drain_grace,
            drain_poll_interval,
        )
        .await;
        let succeeded = result.is_ok();
        let response = result.as_ref().map(|_| ()).map_err(|error| {
            error.raw_os_error().map_or_else(
                || io::Error::new(error.kind(), error.to_string()),
                io::Error::from_raw_os_error,
            )
        });
        let final_status = result.map(|()| status);
        unregister_exited_process(process_id, &final_status, reaper_registration);
        publish_exit(final_status, &exit_tx);
        if let Some(KillRequest { ack }) = retry.take() {
            let _ = ack.send(response);
        }
        if succeeded {
            return;
        }
        retry = kill_rx.recv().await;
        if retry.is_none() {
            return;
        }
    }
}

/// Core confirmation loop for tree teardown with injectable OS operations for tests.
async fn terminate_and_drain_with<K, L>(
    kill: K,
    mut has_live_members: L,
    grace: std::time::Duration,
    poll_interval: std::time::Duration,
) -> io::Result<()>
where
    K: FnOnce() -> io::Result<()>,
    L: FnMut() -> io::Result<bool>,
{
    kill()?;
    let deadline = tokio::time::Instant::now() + grace;
    loop {
        if !has_live_members()? {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "process tree still has live descendants after termination grace period",
            ));
        }
        tokio::time::sleep(poll_interval).await;
    }
}

/// Notifies the reaper only after a successful OS wait proved the direct child has exited.
fn unregister_exited_process(
    process_id: u32,
    status: &io::Result<ExitStatus>,
    reaper_registration: ReaperRegistration,
) {
    if reaper_registration == ReaperRegistration::Register && status.is_ok() {
        // Failure is deliberately best-effort: exit observation must remain available even if
        // the safety sidecar failed. The reaper retains the registration in that case.
        let _ = crate::reaper::unregister_process(process_id);
    }
}

fn handle_kill_request<T: ProcessTreeOps>(
    tree: &T,
    request: Option<KillRequest>,
    kill_rx_open: &mut bool,
) {
    match request {
        Some(KillRequest { ack }) => {
            // Acknowledge with the tree-wide termination result. `start_kill` semantics: the OS
            // request has been submitted, callers still need to wait for the final exit status.
            let _ = ack.send(tree.kill());
        }
        None => {
            *kill_rx_open = false;
        }
    }
}

fn publish_exit(status: io::Result<ExitStatus>, exit_tx: &watch::Sender<Option<ExitState>>) {
    let state = match status {
        Ok(status) => ExitState::Exited(status),
        Err(error) => ExitState::Failed(WaitFailure::from_error(error)),
    };
    let _ = exit_tx.send(Some(state));
}

fn exit_result(state: &Option<ExitState>) -> Option<io::Result<ExitStatus>> {
    match state {
        Some(ExitState::Exited(status)) => Some(Ok(status.to_owned())),
        Some(ExitState::Failed(error)) => Some(Err(error.to_error())),
        None => None,
    }
}

fn lifecycle_closed_result(exit_rx: &watch::Receiver<Option<ExitState>>) -> io::Result<()> {
    match exit_result(&exit_rx.borrow()) {
        Some(Ok(_)) => Ok(()),
        Some(Err(error)) => Err(error),
        None => Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "process lifecycle task stopped before accepting kill request",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::terminate_and_drain_with;
    use pretty_assertions::assert_eq;
    use std::io;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[tokio::test]
    async fn terminate_and_drain_returns_ok_once_liveness_clears() {
        let polls = AtomicUsize::new(0);
        let result = terminate_and_drain_with(
            || Ok(()),
            || {
                let count = polls.fetch_add(1, Ordering::SeqCst);
                Ok(count < 2)
            },
            Duration::from_millis(200),
            Duration::from_millis(1),
        )
        .await;
        assert!(result.is_ok());
        assert_eq!(polls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn terminate_and_drain_returns_timed_out_when_members_stay_alive() {
        let result = terminate_and_drain_with(
            || Ok(()),
            || Ok(true),
            Duration::from_millis(25),
            Duration::from_millis(5),
        )
        .await;
        let err = result.expect_err("persistent live members must time out");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn terminate_and_drain_propagates_kill_error() {
        let polls = AtomicUsize::new(0);
        let result = terminate_and_drain_with(
            || Err(io::Error::new(io::ErrorKind::PermissionDenied, "eperm")),
            || {
                polls.fetch_add(1, Ordering::SeqCst);
                Ok(false)
            },
            Duration::from_millis(50),
            Duration::from_millis(5),
        )
        .await;
        let err = result.expect_err("kill failure must surface");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(polls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn terminate_and_drain_propagates_liveness_query_error() {
        let result = terminate_and_drain_with(
            || Ok(()),
            || Err(io::Error::other("query failed")),
            Duration::from_millis(50),
            Duration::from_millis(5),
        )
        .await;
        let err = result.expect_err("liveness query failure must surface");
        assert_eq!(err.kind(), io::ErrorKind::Other);
    }

    // The first drain fails, so the second must still own the same process-tree handle.
    struct RetryableTree(AtomicUsize);

    impl super::ProcessTreeOps for RetryableTree {
        fn kill(&self) -> io::Result<()> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn has_live_members(&self) -> io::Result<bool> {
            Ok(self.0.load(Ordering::SeqCst) < 2)
        }
    }

    /// A timeout remains visible through wait until another kill confirms tree teardown.
    #[tokio::test]
    async fn lifecycle_retries_tree_drain_after_the_child_has_exited() {
        use crate::ManagedProcess;
        use std::sync::Mutex;
        use tokio::sync::{mpsc, oneshot, watch};

        for kill_on_drop in [false, true] {
            let mut command = if cfg!(windows) {
                let mut cmd = tokio::process::Command::new("cmd");
                cmd.args(["/C", "exit", "0"]);
                cmd
            } else {
                let mut cmd = tokio::process::Command::new("sh");
                cmd.args(["-c", "exit 0"]);
                cmd
            };
            let child = command.spawn().expect("spawn short-lived child");
            let process_id = child.id().unwrap_or(0);
            let (kill_tx, kill_rx) = mpsc::unbounded_channel();
            let (exit_tx, exit_rx) = watch::channel(None);
            let (drop_tx, drop_rx) = if kill_on_drop {
                let (tx, rx) = oneshot::channel();
                (Some(tx), Some(rx))
            } else {
                (None, None)
            };

            tokio::spawn(super::run_process_lifecycle_with(
                child,
                RetryableTree(AtomicUsize::new(0)),
                process_id,
                super::ReaperRegistration::Skip,
                /*kill_tree_on_exit*/ true,
                Duration::from_millis(25),
                Duration::from_millis(5),
                kill_rx,
                drop_rx,
                exit_tx,
            ));

            let process = super::TokioManagedProcess {
                id: Some(process_id),
                stdin: Mutex::new(None),
                stdout: None,
                stderr: None,
                exit_rx,
                kill_tx,
                drop_tx,
            };

            let err = process
                .wait()
                .await
                .expect_err("lifecycle must surface unconfirmed tree drain error via wait()");
            assert_eq!(err.kind(), io::ErrorKind::TimedOut);
            process
                .kill()
                .await
                .expect("the second drain reaches the original tree");
            assert!(process.wait().await.expect("tree fully exited").success());
        }
    }
}
