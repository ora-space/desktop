use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, ExitStatus, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use ora_logging::ora_trace;
use ora_utils::fs::{ExclusiveFileLock, ExclusiveLockError};

use crate::tree::ReaperTargets;

mod termination;

use termination::SharedTargets;

const READY_FRAME: &[u8; 4] = b"ORA1";
const REGISTER: u8 = 1;
const UNREGISTER: u8 = 2;
const SHUTDOWN: u8 = 3;
const ACKNOWLEDGED: u8 = 0;
const FAILED: u8 = 1;
const GENERATION_ENV: &str = "ORA_REAPER_GENERATION_LOCK";
const GENERATIONS_DIR: &str = "reaper-generations";

static REAPER: Mutex<ReaperState> = Mutex::new(ReaperState::Uninitialized);
static GENERATION_SCAN: Mutex<()> = Mutex::new(());

enum ReaperState {
    Uninitialized,
    Running(ReaperClient),
    Stopped,
}

/// Starts the process reaper used by every subsequently created [`crate::TokioProcessSpawner`].
///
/// Initialization is process-global because all production spawners belong to one Desktop
/// process and must share the same parent-liveness pipe. Repeated initialization is idempotent.
pub fn initialize_reaper(program: impl AsRef<Path>) -> io::Result<()> {
    initialize_reaper_at(program.as_ref(), None)
}

/// Starts a Desktop reaper with a distinct generation lock in the data directory. The current
/// instance has already acquired its instance lock; older reapers can continue cleaning up.
pub fn initialize_reaper_with_generation(
    program: impl AsRef<Path>,
    data_directory: &Path,
) -> io::Result<()> {
    let directory = data_directory.join(GENERATIONS_DIR);
    std::fs::create_dir_all(&directory)?;
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let path = directory.join(format!(
        "generation-{}-{timestamp}.lock",
        std::process::id()
    ));
    // Never share a generation name with another sidecar, even on clock or PID reuse.
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    initialize_reaper_at(program.as_ref(), Some(path))
}

/// Returns every prior Desktop generation that has not yet released its cleanup lock. The
/// current generation is excluded because it remains locked throughout normal execution.
pub fn previous_reaper_generations(data_directory: &Path) -> io::Result<Vec<String>> {
    let current = {
        let reaper = REAPER.lock().unwrap_or_else(PoisonError::into_inner);
        match &*reaper {
            ReaperState::Running(client) => client.generation.clone(),
            _ => None,
        }
    };
    unfinished_generations(&data_directory.join(GENERATIONS_DIR), current.as_deref())
}

/// Checks all generations, including one that survived more than one subsequent Desktop startup.
fn unfinished_generations(directory: &Path, current: Option<&Path>) -> io::Result<Vec<String>> {
    // Do not mistake another caller's transient probe lock for a live prior reaper.
    let _scan = GENERATION_SCAN
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut unfinished = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("generation-")
            || !name.ends_with(".lock")
            || current == Some(path.as_path())
        {
            continue;
        }
        match ExclusiveFileLock::try_acquire(&path) {
            Ok(lock) => drop(lock),
            Err(ExclusiveLockError::Busy { .. }) => unfinished.push(name),
            Err(error) => return Err(io::Error::other(error)),
        }
    }
    unfinished.sort();
    Ok(unfinished)
}

#[cfg(test)]
mod generation_tests {
    use super::*;

    /// A second restart must still observe the earliest generation, independently of the latest
    /// one. The current generation never blocks its own recovery operations.
    #[test]
    fn all_unfinished_previous_reaper_generations_are_checked() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let first = temp.path().join("generation-first.lock");
        let second = temp.path().join("generation-second.lock");
        let current = temp.path().join("generation-current.lock");
        let first_lock = ExclusiveFileLock::try_acquire(&first).map_err(io::Error::other)?;
        let second_lock = ExclusiveFileLock::try_acquire(&second).map_err(io::Error::other)?;
        let _current_lock = ExclusiveFileLock::try_acquire(&current).map_err(io::Error::other)?;
        assert_eq!(
            unfinished_generations(temp.path(), Some(&current))?,
            vec!["generation-first.lock", "generation-second.lock"]
        );
        drop(second_lock);
        assert_eq!(
            unfinished_generations(temp.path(), Some(&current))?,
            vec!["generation-first.lock"]
        );
        drop(first_lock);
        assert!(unfinished_generations(temp.path(), Some(&current))?.is_empty());
        Ok(())
    }
}

fn initialize_reaper_at(program: &Path, generation: Option<PathBuf>) -> io::Result<()> {
    let mut reaper = REAPER.lock().unwrap_or_else(PoisonError::into_inner);
    match &*reaper {
        ReaperState::Uninitialized => {
            ora_trace!(program = %program.display(), "starting process reaper");
            *reaper = ReaperState::Running(ReaperClient::spawn(program, generation)?);
            Ok(())
        }
        ReaperState::Running(_) => {
            ora_trace!("process reaper is already running");
            Ok(())
        }
        ReaperState::Stopped => Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "process reaper cannot restart after shutdown",
        )),
    }
}

/// Requests final cleanup, waits for its acknowledgement, and reaps the reaper sidecar.
///
/// Desktop calls this only after its normal application lifecycle has released the owners that
/// get an opportunity to stop their children gracefully. Abnormal parent termination cannot run
/// this function; closing the IPC pipe makes the sidecar perform the same cleanup instead.
pub fn shutdown_reaper() -> io::Result<()> {
    let previous = {
        let mut reaper = REAPER.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *reaper, ReaperState::Stopped)
    };
    match previous {
        ReaperState::Running(client) => {
            ora_trace!("shutting down process reaper");
            client.shutdown()
        }
        ReaperState::Uninitialized | ReaperState::Stopped => {
            ora_trace!("process reaper shutdown requested but no client is running");
            Ok(())
        }
    }
}

/// Gives the host a bounded exit grace period while the independent sidecar continues cleanup.
/// This is only for a host about to exit: on timeout the sidecar's generation lock is still
/// owned by the sidecar, and parent EOF will complete the same cleanup path.
pub fn shutdown_reaper_within(grace_period: Duration) -> io::Result<()> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("reaper-shutdown".into())
        .spawn(move || {
            let _ = sender.send(shutdown_reaper());
        })?;
    match receiver.recv_timeout(grace_period) {
        Ok(result) => result,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "host shutdown grace period expired; reaper cleanup continues independently",
        )),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(io::Error::other(
            "reaper shutdown worker stopped unexpectedly",
        )),
    }
}

/// Reports whether a reaper this process started has exited on its own.
///
/// A host whose safety depends on the reaper checks this before starting work the reaper is
/// meant to clean up. A reaper that was never started, or was shut down on request, is not one
/// that exited.
pub fn reaper_has_exited() -> bool {
    let mut reaper = REAPER.lock().unwrap_or_else(PoisonError::into_inner);
    match &mut *reaper {
        // An unreadable status is treated like an exit: the host cannot rely on the sidecar.
        ReaperState::Running(client) => !matches!(client.child.try_wait(), Ok(None)),
        ReaperState::Uninitialized | ReaperState::Stopped => false,
    }
}

/// Runs the reaper protocol on standard input and output until its Ora parent shuts down.
///
/// This is the complete entry point for the version-locked `ora-reaper` sidecar. EOF is treated
/// exactly like an explicit shutdown, so normal exit and crashes converge on the same cleanup. On
/// Unix, SIGTERM, SIGINT and SIGHUP run that cleanup too before the sidecar exits successfully.
/// The caller must not have started other threads, so that they inherit the blocked signal mask.
pub fn run_reaper() -> io::Result<()> {
    // Acquire before the ready frame: a parent can only start registering children after its
    // own sidecar holds this generation's lock. Signal exits release it through process exit.
    let _generation = std::env::var_os(GENERATION_ENV)
        .map(PathBuf::from)
        .map(|path| ExclusiveFileLock::try_acquire(&path).map_err(io::Error::other))
        .transpose()?;
    let targets = SharedTargets::new(ReaperTargets::new()?);
    // Installed before readiness is announced, so no registered tree can predate it.
    #[cfg(unix)]
    termination::clean_up_on_termination_signals(&targets)?;
    let stdin = io::stdin();
    let stdout = io::stdout();
    run_reaper_io(&targets, stdin.lock(), stdout.lock())
}

/// Registers a process tree when Desktop installed a process-global reaper.
pub(crate) fn register_process(process_id: u32) -> io::Result<()> {
    let mut reaper = REAPER.lock().unwrap_or_else(PoisonError::into_inner);
    match &mut *reaper {
        ReaperState::Running(reaper) => reaper.request(REGISTER, process_id),
        ReaperState::Uninitialized => Ok(()),
        ReaperState::Stopped => Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "cannot spawn a process after the process reaper stopped",
        )),
    }
}

/// Removes a tree whose direct child has exited so stale process identifiers cannot be reused.
pub(crate) fn unregister_process(process_id: u32) -> io::Result<()> {
    let mut reaper = REAPER.lock().unwrap_or_else(PoisonError::into_inner);
    match &mut *reaper {
        ReaperState::Running(reaper) => reaper.request(UNREGISTER, process_id),
        ReaperState::Uninitialized | ReaperState::Stopped => Ok(()),
    }
}

struct ReaperClient {
    child: Child,
    writer: BufWriter<ChildStdin>,
    reader: BufReader<ChildStdout>,
    generation: Option<PathBuf>,
}

impl ReaperClient {
    /// Starts one sidecar and waits for readiness before exposing the connection to spawners.
    fn spawn(program: &Path, generation: Option<PathBuf>) -> io::Result<Self> {
        let mut command = std::process::Command::new(program);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        configure_reaper_command(&mut command);
        if let Some(path) = &generation {
            command.env(GENERATION_ENV, path);
        } else {
            command.env_remove(GENERATION_ENV);
        }

        let mut child = command.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("spawned process reaper has no stdin pipe"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("spawned process reaper has no stdout pipe"))?;
        let mut client = Self {
            child,
            writer: BufWriter::new(stdin),
            reader: BufReader::new(stdout),
            generation,
        };
        ora_trace!("waiting for process reaper readiness");
        let mut ready = [0_u8; READY_FRAME.len()];
        client.reader.read_exact(&mut ready)?;
        if &ready != READY_FRAME {
            ora_trace!(received_frame = ?ready, "received invalid process reaper readiness frame");
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "process reaper returned an invalid readiness frame",
            ));
        }
        ora_trace!("received process reaper readiness");
        Ok(client)
    }

    /// Sends one serialized request and verifies that the sidecar handled the same operation.
    fn request(&mut self, operation: u8, process_id: u32) -> io::Result<()> {
        ora_trace!(
            direction = "send",
            operation = operation_name(operation),
            process_id,
            "sending request to process reaper",
        );
        self.writer.write_all(&[operation])?;
        self.writer.write_all(&process_id.to_le_bytes())?;
        self.writer.flush()?;

        let mut response = [0_u8; 6];
        self.reader.read_exact(&mut response)?;
        ora_trace!(
            direction = "receive",
            operation = operation_name(response[1]),
            process_id = u32::from_le_bytes(response[2..].try_into().unwrap_or([0; 4])),
            acknowledged = response[0] == ACKNOWLEDGED,
            "received response from process reaper",
        );
        let acknowledged_process_id = u32::from_le_bytes(
            response[2..]
                .try_into()
                .map_err(|_| io::Error::other("invalid process reaper response length"))?,
        );
        if response[0] != ACKNOWLEDGED
            || response[1] != operation
            || acknowledged_process_id != process_id
        {
            ora_trace!(
                operation = operation_name(operation),
                process_id,
                response_status = response[0],
                response_operation = operation_name(response[1]),
                response_process_id = acknowledged_process_id,
                "process reaper returned an unexpected response",
            );
            return Err(io::Error::other(format!(
                "process reaper rejected operation {operation} for pid {process_id}"
            )));
        }
        ora_trace!(
            operation = operation_name(operation),
            process_id,
            "process reaper acknowledged request",
        );
        Ok(())
    }

    /// Performs final cleanup before waiting for the sidecar's own process exit.
    fn shutdown(mut self) -> io::Result<()> {
        let request_result = self.request(SHUTDOWN, /*process_id*/ 0);
        // Closing stdin also preserves the EOF fallback if the explicit request failed halfway.
        drop(self.writer);
        let status = match self.child.wait() {
            Ok(status) => status,
            Err(error) => return request_result.and(Err(error)),
        };
        settle_shutdown(request_result, status)
    }
}

/// Judges a `SHUTDOWN` exchange by the sidecar's exit status as well as by its acknowledgement.
///
/// The sidecar exits successfully only after its final cleanup succeeded. A termination signal can
/// win the race against this request; the sidecar then runs that cleanup itself and exits without
/// acknowledging, so the exchange only sees the pipe close. That is a successful shutdown. Any
/// other failure of the exchange, and any unsuccessful exit, stays an error.
fn settle_shutdown(request_result: io::Result<()>, status: ExitStatus) -> io::Result<()> {
    match request_result {
        Ok(()) if status.success() => Ok(()),
        Err(error)
            if status.success()
                && matches!(
                    error.kind(),
                    io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
                ) =>
        {
            ora_trace!(
                error = %error,
                "process reaper exited successfully before acknowledging shutdown",
            );
            Ok(())
        }
        Ok(()) => Err(io::Error::other(format!(
            "process reaper exited unsuccessfully: {status}"
        ))),
        Err(error) => Err(error),
    }
}

/// Places the monitor outside Ora's process group so it survives long enough to observe EOF.
fn configure_reaper_command(command: &mut std::process::Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }

    #[cfg(windows)]
    {
        ora_utils::process::hide_console_window_in_new_process_group(command);
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = command;
    }
}

/// Serves the local protocol and converges explicit shutdown, parent EOF and protocol failures on
/// one cleanup path.
fn run_reaper_io(targets: &SharedTargets, reader: impl Read, writer: impl Write) -> io::Result<()> {
    let served = serve_requests(targets, reader, writer);
    // A broken or malformed pipe ends supervision just like EOF. After `SHUTDOWN` this finds the
    // cleanup already done.
    let cleaned = targets.finish().into_result();
    served.and(cleaned)
}

/// Answers requests until parent EOF or a completed `SHUTDOWN`.
fn serve_requests(
    targets: &SharedTargets,
    mut reader: impl Read,
    mut writer: impl Write,
) -> io::Result<()> {
    ora_trace!(direction = "send", "sending process reaper readiness");
    writer.write_all(READY_FRAME)?;
    writer.flush()?;

    loop {
        let Some((operation, process_id)) = read_request(&mut reader)? else {
            ora_trace!(
                direction = "receive",
                "process reaper received parent EOF; cleaning up"
            );
            return Ok(());
        };
        ora_trace!(
            direction = "receive",
            operation = operation_name(operation),
            process_id,
            "received request from parent",
        );
        let result = match operation {
            REGISTER => check_process_id(process_id)
                .and_then(|()| targets.serve(|targets| targets.register(process_id))),
            UNREGISTER => check_process_id(process_id)
                .and_then(|()| targets.serve(|targets| targets.unregister(process_id))),
            SHUTDOWN => targets.finish().into_result(),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown process reaper operation {operation}"),
            )),
        };
        if let Err(error) = write_response(&mut writer, operation, process_id, &result) {
            // A host that exhausted its shutdown grace period may already have closed its pipe.
            // Cleanup itself has still succeeded, so this is an ordinary final shutdown.
            if operation == SHUTDOWN && result.is_ok() && error.kind() == io::ErrorKind::BrokenPipe
            {
                return Ok(());
            }
            return Err(error);
        }
        ora_trace!(
            direction = "send",
            operation = operation_name(operation),
            process_id,
            acknowledged = result.is_ok(),
            "sent response to parent",
        );
        if let Err(error) = &result {
            ora_trace!(
                operation = operation_name(operation),
                process_id,
                error = %error,
                "process reaper could not complete request",
            );
        }
        result?;
        if operation == SHUTDOWN {
            ora_trace!("process reaper completed shutdown request");
            return Ok(());
        }
    }
}

/// Rejects an identifier that cannot be a spawned child leading its own process tree.
///
/// Unix cleanup signals `-pid` to reach the whole group, so pid 0 would name the reaper's own
/// group and pid 1 every process the reaper may signal. Values beyond `i32` are no `pid_t` and
/// would wrap into such targets. A spawned child is never pid 0 or 1 on any platform.
fn check_process_id(process_id: u32) -> io::Result<()> {
    let in_range = cfg!(not(unix)) || i32::try_from(process_id).is_ok();
    if process_id > 1 && in_range {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("process reaper refuses pid {process_id}: it cannot be a spawned child's tree"),
        ))
    }
}

/// Converts a wire operation code into a stable description suitable for human-readable logs.
fn operation_name(operation: u8) -> &'static str {
    match operation {
        REGISTER => "register",
        UNREGISTER => "unregister",
        SHUTDOWN => "shutdown",
        _ => "unknown",
    }
}

/// Reads one fixed-width request while distinguishing clean parent EOF from truncation.
fn read_request(reader: &mut impl Read) -> io::Result<Option<(u8, u32)>> {
    let mut frame = [0_u8; 5];
    let mut read_bytes = 0;
    while read_bytes < frame.len() {
        match reader.read(&mut frame[read_bytes..])? {
            0 if read_bytes == 0 => return Ok(None),
            0 => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "process reaper received a truncated request",
                ));
            }
            count => read_bytes += count,
        }
    }
    Ok(Some((
        frame[0],
        u32::from_le_bytes(
            frame[1..]
                .try_into()
                .map_err(|_| io::Error::other("invalid process reaper request length"))?,
        ),
    )))
}

/// Writes the compact response used by the synchronous parent-side registration seam.
fn write_response(
    writer: &mut impl Write,
    operation: u8,
    process_id: u32,
    result: &io::Result<()>,
) -> io::Result<()> {
    writer.write_all(&[if result.is_ok() { ACKNOWLEDGED } else { FAILED }])?;
    writer.write_all(&[operation])?;
    writer.write_all(&process_id.to_le_bytes())?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::{
        ACKNOWLEDGED, FAILED, READY_FRAME, REGISTER, SHUTDOWN, SharedTargets, UNREGISTER,
        check_process_id, run_reaper_io, settle_shutdown,
    };
    use crate::tree::ReaperTargets;
    use pretty_assertions::assert_eq;

    /// Verifies duplicate, unregistered, and already-gone targets make cleanup idempotent.
    #[test]
    fn protocol_is_idempotent_for_gone_processes() {
        // The largest `pid_t` exceeds every platform's pid limit, so no process can hold it.
        let missing_process_id = i32::MAX.cast_unsigned();
        let requests = [
            request(REGISTER, missing_process_id),
            request(REGISTER, missing_process_id),
            request(UNREGISTER, missing_process_id),
            request(UNREGISTER, missing_process_id),
            request(SHUTDOWN, 0),
        ]
        .concat();
        let mut output = Vec::new();

        run_reaper_io(&targets(), requests.as_slice(), &mut output)
            .unwrap_or_else(|error| panic!("reap missing process: {error}"));

        let expected = [
            READY_FRAME.to_vec(),
            response(REGISTER, missing_process_id),
            response(REGISTER, missing_process_id),
            response(UNREGISTER, missing_process_id),
            response(UNREGISTER, missing_process_id),
            response(SHUTDOWN, 0),
        ]
        .concat();
        assert_eq!(output, expected);
    }

    /// A host that closes its pipe after sending SHUTDOWN cannot turn successful cleanup into a
    /// sidecar failure, while losing the initial readiness response still fails startup.
    #[test]
    fn shutdown_cleanup_succeeds_if_host_closes_response_pipe() {
        use std::io::{self, Write};

        struct CloseAfterReady {
            output: Vec<u8>,
        }

        impl Write for CloseAfterReady {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if self.output.len() >= READY_FRAME.len() {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                self.output.write(bytes)
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut writer = CloseAfterReady { output: Vec::new() };
        assert!(run_reaper_io(&targets(), request(SHUTDOWN, 0).as_slice(), &mut writer).is_ok());
        assert_eq!(writer.output.as_slice(), READY_FRAME);
        let error =
            run_reaper_io(&targets(), request(SHUTDOWN, 0).as_slice(), &mut writer).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }

    /// Verifies the identifiers whose process-group signal would reach the reaper's own group,
    /// every process it may signal, or a wrapped `pid_t` are refused, and real ones are not.
    #[test]
    fn refuses_identifiers_that_cannot_be_a_child_tree() {
        let unix_only_invalid = [i32::MAX.cast_unsigned() + 1, u32::MAX];
        let checked: Vec<(u32, bool)> = [0, 1, 2, i32::MAX.cast_unsigned()]
            .into_iter()
            .chain(unix_only_invalid)
            .map(|process_id| (process_id, check_process_id(process_id).is_ok()))
            .collect();

        let unix = cfg!(unix);
        assert_eq!(
            checked,
            vec![
                (0, false),
                (1, false),
                (2, true),
                (i32::MAX.cast_unsigned(), true),
                (unix_only_invalid[0], !unix),
                (unix_only_invalid[1], !unix),
            ]
        );
    }

    /// Verifies a refused registration is answered as failed and ends the session with a clear
    /// error. Only out-of-range identifiers are sent: if the check regressed, pid 0 or 1 would be
    /// registered and the final cleanup would SIGKILL the test's own group or every user process.
    #[cfg(unix)]
    #[test]
    fn protocol_rejects_registering_an_invalid_identifier() {
        for process_id in [i32::MAX.cast_unsigned() + 1, u32::MAX] {
            let mut output = Vec::new();
            let error = run_reaper_io(
                &targets(),
                request(REGISTER, process_id).as_slice(),
                &mut output,
            )
            .err()
            .map(|error| (error.kind(), error.to_string()));

            let expected_output = [
                READY_FRAME.to_vec(),
                vec![FAILED, REGISTER],
                process_id.to_le_bytes().to_vec(),
            ]
            .concat();
            assert_eq!(
                (output, error),
                (
                    expected_output,
                    Some((
                        std::io::ErrorKind::InvalidInput,
                        format!(
                            "process reaper refuses pid {process_id}: it cannot be a spawned \
                             child's tree"
                        )
                    ))
                )
            );
        }
    }

    /// Verifies a partial registration cannot be mistaken for a valid process identifier.
    #[test]
    fn rejects_truncated_request() {
        let mut output = Vec::new();
        let error = match run_reaper_io(&targets(), [REGISTER, 1, 2].as_slice(), &mut output) {
            Ok(()) => panic!("truncated request must fail"),
            Err(error) => error,
        };

        assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    /// Verifies a sidecar that exits successfully without acknowledging `SHUTDOWN`, as it does when
    /// a termination signal won the race, counts as shut down, and nothing else is excused.
    #[cfg(unix)]
    #[test]
    fn shutdown_outcome_accepts_only_a_successful_exit_without_acknowledgement() {
        use std::io::{Error, ErrorKind};
        use std::os::unix::process::ExitStatusExt;
        use std::process::ExitStatus;

        let success = ExitStatus::from_raw(0);
        // A raw wait status carries the exit code in its second byte.
        let failure = ExitStatus::from_raw(1 << 8);
        let cases = [
            (Ok(()), success),
            (Err(Error::from(ErrorKind::UnexpectedEof)), success),
            (Err(Error::from(ErrorKind::BrokenPipe)), success),
            (Err(Error::other("rejected")), success),
            (Err(Error::from(ErrorKind::UnexpectedEof)), failure),
            (Ok(()), failure),
        ];

        let outcomes: Vec<Result<(), ErrorKind>> = cases
            .into_iter()
            .map(|(request, status)| settle_shutdown(request, status).map_err(|error| error.kind()))
            .collect();

        assert_eq!(
            outcomes,
            vec![
                Ok(()),
                Ok(()),
                Ok(()),
                Err(ErrorKind::Other),
                Err(ErrorKind::UnexpectedEof),
                Err(ErrorKind::Other),
            ]
        );
    }

    fn targets() -> SharedTargets {
        SharedTargets::new(
            ReaperTargets::new().unwrap_or_else(|error| panic!("create reaper targets: {error}")),
        )
    }

    fn request(operation: u8, process_id: u32) -> Vec<u8> {
        [vec![operation], process_id.to_le_bytes().to_vec()].concat()
    }

    fn response(operation: u8, process_id: u32) -> Vec<u8> {
        [
            vec![ACKNOWLEDGED, operation],
            process_id.to_le_bytes().to_vec(),
        ]
        .concat()
    }
}
