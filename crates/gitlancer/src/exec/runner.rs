use std::io::{ErrorKind, Read};
use std::process::{Command, Stdio};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use crate::error::GitExecError;
use crate::exec::command::GitCommand;
use crate::exec::output::GitOutput;
use crate::logging;

/// Executes one prepared Git command and returns normalized process output.
pub trait GitRunner {
    /// Runs a fully assembled Git command so use-case layers stay independent from process details.
    fn run(&self, command: &GitCommand) -> Result<GitOutput, GitExecError>;

    /// Runs a command while bounding both captured streams before they enter application memory.
    fn run_bounded(
        &self,
        command: &GitCommand,
        max_stdout_bytes: usize,
        max_stderr_bytes: usize,
    ) -> Result<GitOutput, GitExecError> {
        let output = self.run(command)?;
        if output.stdout.len() > max_stdout_bytes {
            return Err(GitExecError::OutputTooLarge {
                stream: "stdout",
                limit: max_stdout_bytes,
            });
        }
        if output.stderr.len() > max_stderr_bytes {
            return Err(GitExecError::OutputTooLarge {
                stream: "stderr",
                limit: max_stderr_bytes,
            });
        }
        Ok(output)
    }

    /// Reads bounded output without substituting invalid UTF-8 bytes.
    fn run_strict_utf8_bounded(
        &self,
        command: &GitCommand,
        max_stdout_bytes: usize,
        max_stderr_bytes: usize,
    ) -> Result<GitOutput, GitExecError> {
        self.run_bounded(command, max_stdout_bytes, max_stderr_bytes)
    }

    /// Returns the SHA-256 digest of actual stdout bytes without decoding them as text.
    fn stdout_sha256(&self, _command: &GitCommand) -> Result<String, GitExecError> {
        Err(GitExecError::OutputReadFailed {
            stream: "stdout",
            source: std::io::Error::new(ErrorKind::Unsupported, "binary output is unsupported"),
        })
    }

    /// Runs a command that must finish within `limit`.
    ///
    /// Opt-in per call so existing operations keep their execution semantics. The default hands
    /// the limit to the runner as the command's `time_limit`, which budget-enforcing runners
    /// honor and others ignore; [`CliGitRunner`] kills the process when the limit passes.
    fn run_within(&self, command: &GitCommand, limit: Duration) -> Result<GitOutput, GitExecError> {
        self.run(&command.clone().with_time_limit(limit))
    }
}

/// Executes Git commands through the system `git` binary.
#[derive(Debug, Default, Clone, Copy)]
pub struct CliGitRunner;

impl GitRunner for CliGitRunner {
    /// Spawns the Git CLI with stable automation defaults so upper layers can trust execution semantics.
    fn run(&self, command: &GitCommand) -> Result<GitOutput, GitExecError> {
        run_cli(
            "git",
            command,
            /*limits*/ None,
            /*deadline*/ None,
            StdoutFormat::LossyText,
        )
    }

    /// Kills Git once `limit` passes and reports `TimedOut`, the kind budget-enforcing runners use.
    ///
    /// The limit covers the run and the wait for its output, including output a grandchild keeps
    /// open after Git exits (the grandchild itself is left running). Not covered: reaping a killed
    /// Git that the OS cannot stop yet (an uninterruptible filesystem wait).
    fn run_within(&self, command: &GitCommand, limit: Duration) -> Result<GitOutput, GitExecError> {
        run_cli(
            "git",
            command,
            /*limits*/ None,
            Some(limit),
            StdoutFormat::LossyText,
        )
    }

    /// Captures Git output concurrently so neither pipe can deadlock or grow without a bound.
    fn run_bounded(
        &self,
        command: &GitCommand,
        max_stdout_bytes: usize,
        max_stderr_bytes: usize,
    ) -> Result<GitOutput, GitExecError> {
        run_cli(
            "git",
            command,
            Some((max_stdout_bytes, max_stderr_bytes)),
            /*deadline*/ None,
            StdoutFormat::LossyText,
        )
    }

    fn run_strict_utf8_bounded(
        &self,
        command: &GitCommand,
        max_stdout_bytes: usize,
        max_stderr_bytes: usize,
    ) -> Result<GitOutput, GitExecError> {
        run_cli(
            "git",
            command,
            Some((max_stdout_bytes, max_stderr_bytes)),
            command.time_limit,
            StdoutFormat::StrictText,
        )
    }
    /// Streams binary stdout through the shared SHA-256 reader.
    fn stdout_sha256(&self, command: &GitCommand) -> Result<String, GitExecError> {
        Ok(run_cli(
            "git",
            command,
            /*limits*/ None,
            /*deadline*/ None,
            StdoutFormat::Sha256,
        )?
        .stdout)
    }
}

#[derive(Clone, Copy)]
enum StdoutFormat {
    LossyText,
    StrictText,
    Sha256,
}

/// Executes one CLI command with optional per-stream capture limits and an optional deadline.
fn run_cli(
    program: &str,
    command: &GitCommand,
    limits: Option<(usize, usize)>,
    deadline: Option<Duration>,
    stdout_format: StdoutFormat,
) -> Result<GitOutput, GitExecError> {
    let logger = logging::get();
    let started_at = Instant::now();

    let full_command = format!("{program} {}", command.args.join(" "));
    if let Some(ref l) = logger {
        l.log_command(&command.cwd, &full_command);
    }

    let mut process = Command::new(program);
    process.current_dir(&command.cwd);
    process.args(&command.args);
    ora_utils::process::hide_console_window(&mut process);
    // Drop host repository overrides before the command's own variables are applied, so ambient
    // GIT_* values cannot redirect this command while intentional command-scoped ones still work.
    crate::exec::env::clear_repository_overrides(&mut process);

    // The execution contract disables prompts and paging so agent-driven flows stay deterministic.
    process.env(
        "GIT_TERMINAL_PROMPT",
        if command.env.terminal_prompt {
            "1"
        } else {
            "0"
        },
    );
    process.env("LANG", &command.env.lang);
    process.env("GIT_PAGER", &command.env.pager);
    process.envs(&command.env.variables);

    process.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match process.spawn() {
        Ok(child) => child,
        Err(source) => {
            if let Some(ref l) = logger {
                l.log_result(0, false, None);
            }
            return Err(if source.kind() == ErrorKind::NotFound {
                GitExecError::GitNotFound
            } else {
                GitExecError::SpawnFailed {
                    args: command.args.clone(),
                    source,
                }
            });
        }
    };

    let stdout = child.stdout.take().expect("piped stdout must be available");
    let stderr = child.stderr.take().expect("piped stderr must be available");
    let (stdout_limit, stderr_limit) = limits.unwrap_or((usize::MAX, usize::MAX));
    let stall_limit = command.stall_limit;
    let last_progress = Arc::new(Mutex::new(Instant::now()));
    let output_exceeded = Arc::new(AtomicBool::new(false));
    let reader_state = Arc::new((Mutex::new(ReaderState::default()), Condvar::new()));
    let stdout_exceeded = Arc::clone(&output_exceeded);
    let stderr_exceeded = Arc::clone(&output_exceeded);
    let stdout_reader = std::thread::spawn({
        let reader_state = Arc::clone(&reader_state);
        let last_progress = Arc::clone(&last_progress);
        move || {
            let result = match stdout_format {
                StdoutFormat::Sha256 => read_digest(stdout, last_progress),
                _ => read_bounded(
                    stdout,
                    stdout_limit,
                    stdout_exceeded,
                    {
                        let reader_state = Arc::clone(&reader_state);
                        move || signal_output_exceeded(&reader_state)
                    },
                    last_progress,
                ),
            };
            signal_reader_finished(&reader_state);
            result
        }
    });
    let stderr_reader = std::thread::spawn({
        let reader_state = Arc::clone(&reader_state);
        let last_progress = Arc::clone(&last_progress);
        move || {
            let result = read_bounded(
                stderr,
                stderr_limit,
                stderr_exceeded,
                {
                    let reader_state = Arc::clone(&reader_state);
                    move || signal_output_exceeded(&reader_state)
                },
                last_progress,
            );
            signal_reader_finished(&reader_state);
            result
        }
    });
    let bounded = deadline.is_some() || stall_limit.is_some();
    let mut exit_poll_interval = Duration::from_millis(1);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {}
            Err(source) => {
                let _termination_result = child.kill();
                let _reap_result = child.wait();
                break Err(GitExecError::OutputReadFailed {
                    stream: "process status",
                    source,
                });
            }
        }
        let (state_lock, state_changed) = &*reader_state;
        let state = state_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.output_exceeded || (!bounded && state.completed_readers == 2) {
            drop(state);
            // Once either stream exceeds its budget, killing Git bounds CPU and I/O as well as memory.
            // Git can exit between `try_wait` and `kill`; waiting still reaps it and lets the
            // bounded readers return the more useful `OutputTooLarge` error in that race.
            if output_exceeded.load(Ordering::Acquire) {
                let _termination_result = child.kill();
            }
            break child
                .wait()
                .map_err(|source| GitExecError::OutputReadFailed {
                    stream: "process status",
                    source,
                });
        }
        let deadline_left = deadline.map(|limit| limit.saturating_sub(started_at.elapsed()));
        let stall_left = stall_limit.map(|limit| {
            limit.saturating_sub(
                last_progress
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .elapsed(),
            )
        });
        if deadline_left == Some(Duration::ZERO) {
            drop(state);
            let _termination_result = child.kill();
            let _reap_result = child.wait();
            if let Some(ref l) = logger {
                l.log_result(started_at.elapsed().as_millis() as u64, false, None);
            }
            // The readers are left to finish on their own: a grandchild Git started can still
            // hold the pipes open, and waiting for it would defeat the deadline.
            return Err(time_limit_exceeded(deadline.unwrap_or_default()));
        }
        if stall_left == Some(Duration::ZERO) {
            drop(state);
            let _termination_result = child.kill();
            let _reap_result = child.wait();
            if let Some(ref l) = logger {
                l.log_result(started_at.elapsed().as_millis() as u64, false, None);
            }
            // Like a deadline, a stalled command leaves readers detached until whatever it
            // started closes its pipes.
            return Err(stall_limit_exceeded(stall_limit.unwrap_or_default()));
        }
        let remaining = match (deadline_left, stall_left) {
            (Some(left), Some(stall)) => Some(left.min(stall)),
            (Some(left), None) => Some(left),
            (None, Some(stall)) => Some(stall),
            (None, None) => None,
        };
        let Some(remaining) = remaining else {
            let _state = state_changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            continue;
        };
        // EOF does not prove Git exited: a process can close both streams and continue running.
        // Start with a short wait because a healthy Git is often just finishing; back off for a
        // longer-lived process while retaining the remaining bound as the upper wait limit.
        if state.completed_readers == 2 {
            drop(state);
            std::thread::sleep(remaining.min(exit_poll_interval));
            exit_poll_interval = (exit_poll_interval * 2).min(Duration::from_millis(10));
            continue;
        }
        let _wait = state_changed
            .wait_timeout(state, remaining)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    };
    // Git can exit while a grandchild it started still holds the pipes; joining the readers would
    // then wait for that grandchild, so under a deadline or stall limit the wait for their
    // completion is bounded too. On expiry the readers are detached and finish when the grandchild
    // closes the pipes.
    if bounded {
        let (state_lock, state_changed) = &*reader_state;
        let mut state = state_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while state.completed_readers < 2 {
            let deadline_left = deadline.map(|limit| limit.saturating_sub(started_at.elapsed()));
            let stall_left = stall_limit.map(|limit| {
                limit.saturating_sub(
                    last_progress
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .elapsed(),
                )
            });
            if deadline_left == Some(Duration::ZERO) {
                drop(state);
                if let Some(ref l) = logger {
                    l.log_result(started_at.elapsed().as_millis() as u64, false, None);
                }
                return Err(time_limit_exceeded(deadline.unwrap_or_default()));
            }
            if stall_left == Some(Duration::ZERO) {
                drop(state);
                if let Some(ref l) = logger {
                    l.log_result(started_at.elapsed().as_millis() as u64, false, None);
                }
                return Err(stall_limit_exceeded(stall_limit.unwrap_or_default()));
            }
            let remaining = match (deadline_left, stall_left) {
                (Some(left), Some(stall)) => left.min(stall),
                (Some(left), None) => left,
                (None, Some(stall)) => stall,
                (None, None) => break,
            };
            state = state_changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }
    let stdout_result = join_bounded_reader(stdout_reader, "stdout", stdout_limit);
    let stderr_result = join_bounded_reader(stderr_reader, "stderr", stderr_limit);
    let duration_ms = started_at.elapsed().as_millis() as u64;
    let status = match status {
        Ok(status) => status,
        Err(error) => {
            if let Some(ref l) = logger {
                l.log_result(duration_ms, false, None);
            }
            return Err(error);
        }
    };
    let (stdout, stderr) = match (stdout_result, stderr_result) {
        (Ok(stdout), Ok(stderr)) => (stdout, stderr),
        (Err(error), _) | (_, Err(error)) => {
            if let Some(ref l) = logger {
                l.log_result(duration_ms, false, status.code());
            }
            return Err(error);
        }
    };
    let stdout = match (stdout_format, status.success()) {
        (StdoutFormat::StrictText, true) => {
            String::from_utf8(stdout).map_err(|source| GitExecError::OutputReadFailed {
                stream: "stdout",
                source: std::io::Error::new(ErrorKind::InvalidData, source),
            })?
        }
        _ => String::from_utf8_lossy(&stdout).into_owned(),
    };
    let stderr = String::from_utf8_lossy(&stderr).into_owned();

    if status.success() {
        if let Some(ref l) = logger {
            l.log_result(duration_ms, true, status.code());
        }
        return Ok(GitOutput::new(status.code(), stdout, stderr, duration_ms));
    }

    let code = status.code();
    if let Some(ref l) = logger {
        l.log_result(duration_ms, false, code);
    }
    Err(GitExecError::NonZeroExit {
        code,
        args: command.args.clone(),
        stdout,
        stderr,
    })
}

/// Reports a command stopped at its deadline, with the kind budget-enforcing runners use.
fn time_limit_exceeded(limit: Duration) -> GitExecError {
    GitExecError::OutputReadFailed {
        stream: "process status",
        source: std::io::Error::new(
            ErrorKind::TimedOut,
            format!("git exceeded its {}ms time limit", limit.as_millis()),
        ),
    }
}

/// Reports a command killed for emitting no output within its stall limit.
fn stall_limit_exceeded(limit: Duration) -> GitExecError {
    GitExecError::OutputReadFailed {
        stream: "process status",
        source: std::io::Error::new(
            ErrorKind::TimedOut,
            format!("git produced no output for {}ms", limit.as_millis()),
        ),
    }
}

/// Tracks output-reader completion so process waiting can sleep without polling.
#[derive(Default)]
struct ReaderState {
    output_exceeded: bool,
    completed_readers: usize,
}

/// Wakes the process waiter as soon as either output stream exceeds its budget.
fn signal_output_exceeded(reader_state: &Arc<(Mutex<ReaderState>, Condvar)>) {
    let (state_lock, state_changed) = &**reader_state;
    let mut state = state_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.output_exceeded = true;
    state_changed.notify_one();
}

/// Wakes the process waiter when one output stream reaches EOF or a read fails.
fn signal_reader_finished(reader_state: &Arc<(Mutex<ReaderState>, Condvar)>) {
    let (state_lock, state_changed) = &**reader_state;
    let mut state = state_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.completed_readers += 1;
    state_changed.notify_one();
}

/// Reads a stream that feeds the digest path and refreshes the stall watchdog on every chunk.
struct ProgressReader<R> {
    inner: R,
    last_progress: Arc<Mutex<Instant>>,
}

impl<R: Read> Read for ProgressReader<R> {
    /// Reads one chunk and records it as progress before handing it to the hasher.
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buffer)?;
        if read > 0 {
            *self
                .last_progress
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Instant::now();
        }
        Ok(read)
    }
}

/// Hashes stdout without retaining it, counting every read chunk as progress like the captured
/// stream path so a stall watchdog honors continued output on the digest path too.
fn read_digest(
    reader: impl Read,
    last_progress: Arc<Mutex<Instant>>,
) -> Result<(Vec<u8>, bool), std::io::Error> {
    ora_utils::hash::sha256_reader(ProgressReader {
        inner: reader,
        last_progress,
    })
    .map(|digest| (digest.into_bytes(), false))
}

/// Reads one pipe without retaining bytes beyond its limit while continuing to drain the child,
/// recording every chunk as progress so a stall watchdog sees continued output.
fn read_bounded(
    mut reader: impl Read,
    limit: usize,
    output_exceeded: Arc<AtomicBool>,
    on_output_exceeded: impl Fn(),
    last_progress: Arc<Mutex<Instant>>,
) -> Result<(Vec<u8>, bool), std::io::Error> {
    let mut captured = Vec::new();
    let mut buffer = [0_u8; 8192];
    let mut truncated = false;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        *last_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Instant::now();
        let remaining = limit.saturating_sub(captured.len());
        let retained = remaining.min(read);
        captured.extend_from_slice(&buffer[..retained]);
        if retained < read {
            let first_exceeded = !truncated;
            truncated = true;
            output_exceeded.store(true, Ordering::Release);
            if first_exceeded {
                on_output_exceeded();
            }
        }
    }
    Ok((captured, truncated))
}

/// Maps pipe-reader failures and truncation into the stable Git execution error model.
fn join_bounded_reader(
    reader: std::thread::JoinHandle<Result<(Vec<u8>, bool), std::io::Error>>,
    stream: &'static str,
    limit: usize,
) -> Result<Vec<u8>, GitExecError> {
    let (bytes, truncated) = reader
        .join()
        .map_err(|_| GitExecError::OutputReadFailed {
            stream,
            source: std::io::Error::other("git output reader panicked"),
        })?
        .map_err(|source| GitExecError::OutputReadFailed { stream, source })?;
    if truncated {
        return Err(GitExecError::OutputTooLarge { stream, limit });
    }
    Ok(bytes)
}

/// Records commands without executing them so command-building behavior can be tested in isolation.
#[derive(Debug, Default, Clone)]
pub struct RecordingGitRunner;

impl GitRunner for RecordingGitRunner {
    /// Rejects execution because this runner exists to validate command assembly boundaries, not behavior.
    fn run(&self, command: &GitCommand) -> Result<GitOutput, GitExecError> {
        Ok(GitOutput::new(
            Some(0),
            String::new(),
            format!("recorded args: {:?}", command.args),
            0,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{CliGitRunner, GitRunner, read_bounded};
    use crate::exec::command::{GitCommand, GitIntent};
    use crate::exec::env::GitEnv;
    use pretty_assertions::assert_eq;
    use std::sync::{Arc, Mutex, atomic::AtomicBool};
    use std::time::Instant;

    /// Verifies a command that outlives its deadline is killed and reported as timed out promptly,
    /// even when a child it started keeps the output pipes open.
    ///
    /// Runs on every platform: Git runs `!` aliases through a POSIX shell, which Git for Windows
    /// bundles together with `sleep`, so the same alias stalls there too. Killing `git.exe` there
    /// leaves the shell and `sleep` holding the pipes, which is exactly the case the deadline must
    /// not wait for.
    #[test]
    fn kills_a_command_that_outlives_its_deadline() {
        let started = std::time::Instant::now();
        let result = CliGitRunner.run_within(
            &GitCommand::new(
                std::env::temp_dir(),
                vec![
                    "-c".to_string(),
                    "alias.stall=!sleep 10".to_string(),
                    "stall".to_string(),
                ],
                GitEnv::default(),
                GitIntent::ReadOnly,
            ),
            std::time::Duration::from_millis(200),
        );

        assert!(
            matches!(
                &result,
                Err(crate::error::GitExecError::OutputReadFailed { source, .. })
                    if source.kind() == std::io::ErrorKind::TimedOut
            ),
            "{result:?}"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    /// Verifies `LC_ALL` is pinned only for commands that opt into English messages, while an
    /// ordinary command inherits whatever the caller's environment says.
    ///
    /// Unix only: on Windows the alias's shell runs on the MSYS runtime, which may translate or
    /// add locale variables, so `env` output there does not reflect what Git received. The
    /// imports above stay used on Windows by the two deadline tests.
    #[cfg(unix)]
    #[test]
    fn pins_the_message_locale_only_when_asked() {
        let locale_lines = |env: GitEnv| {
            CliGitRunner
                .run(&GitCommand::new(
                    std::env::temp_dir(),
                    vec![
                        "-c".to_string(),
                        "alias.print-env=!env".to_string(),
                        "print-env".to_string(),
                    ],
                    env,
                    GitIntent::ReadOnly,
                ))
                .unwrap()
                .stdout
                .lines()
                .filter(|line| line.starts_with("LC_ALL="))
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        let inherited = std::env::var("LC_ALL")
            .map(|value| vec![format!("LC_ALL={value}")])
            .unwrap_or_default();

        assert_eq!(
            (
                locale_lines(GitEnv::default()),
                locale_lines(GitEnv::default().with_english_messages()),
            ),
            (inherited, vec!["LC_ALL=C".to_string()])
        );
    }

    /// Verifies the deadline also bounds the wait for output when Git exits but a process it
    /// started keeps the pipes open. Platform-neutral for the reason given above: the backgrounded
    /// `sleep` inherits the pipes from Git's shell on Windows as well.
    #[test]
    fn deadline_covers_output_held_open_by_a_child_process() {
        let started = std::time::Instant::now();
        let result = CliGitRunner.run_within(
            &GitCommand::new(
                std::env::temp_dir(),
                vec![
                    "-c".to_string(),
                    "alias.linger=!sleep 10 &".to_string(),
                    "linger".to_string(),
                ],
                GitEnv::default(),
                GitIntent::ReadOnly,
            ),
            std::time::Duration::from_millis(200),
        );

        assert!(
            matches!(
                &result,
                Err(crate::error::GitExecError::OutputReadFailed { source, .. })
                    if source.kind() == std::io::ErrorKind::TimedOut
            ),
            "{result:?}"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    /// A program that closes its output pipes before exiting still has to honor the deadline.
    #[cfg(unix)]
    #[test]
    fn deadline_covers_process_exit_after_output_is_closed() {
        let started = std::time::Instant::now();
        let result = super::run_cli(
            "/bin/sh",
            &GitCommand::new(
                std::env::temp_dir(),
                vec!["-c".into(), "exec 1>&- 2>&-; exec sleep 2".into()],
                GitEnv::default(),
                GitIntent::ReadOnly,
            ),
            /*limits*/ None,
            Some(std::time::Duration::from_millis(200)),
            super::StdoutFormat::LossyText,
        );
        assert!(
            matches!(
                &result,
                Err(crate::error::GitExecError::OutputReadFailed { source, .. })
                    if source.kind() == std::io::ErrorKind::TimedOut
            ),
            "{result:?}"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    /// Closing both pipes does not discard the eventual successful output or exit status.
    #[cfg(unix)]
    #[test]
    fn process_can_finish_within_deadline_after_output_is_closed() {
        let output = super::run_cli(
            "/bin/sh",
            &GitCommand::new(
                std::env::temp_dir(),
                vec![
                    "-c".into(),
                    "printf ready; exec 1>&- 2>&-; sleep 0.05".into(),
                ],
                GitEnv::default(),
                GitIntent::ReadOnly,
            ),
            /*limits*/ None,
            Some(std::time::Duration::from_secs(2)),
            super::StdoutFormat::LossyText,
        )
        .unwrap();
        assert_eq!((output.code, output.stdout), (Some(0), "ready".to_owned()));
    }

    /// Verifies bounded readers drain input while retaining no bytes beyond the budget.
    #[test]
    fn bounds_captured_output() {
        assert_eq!(
            read_bounded(
                "abcdef".as_bytes(),
                3,
                Arc::new(AtomicBool::new(false)),
                || {},
                Arc::new(Mutex::new(Instant::now())),
            )
            .unwrap(),
            (b"abc".to_vec(), true)
        );
    }

    /// A command that stops producing output is killed at its stall limit even without a deadline.
    #[test]
    fn kills_a_command_that_stops_producing_output() {
        let started = Instant::now();
        let result = CliGitRunner.run_bounded(
            &GitCommand::new(
                std::env::temp_dir(),
                vec![
                    "-c".to_string(),
                    "alias.stall=!printf started; sleep 5".to_string(),
                    "stall".to_string(),
                ],
                GitEnv::default(),
                GitIntent::ReadOnly,
            )
            .with_stall_limit(std::time::Duration::from_millis(/*millis*/ 800)),
            /*max_stdout_bytes*/ 1024,
            /*max_stderr_bytes*/ 1024,
        );

        assert!(
            matches!(
                &result,
                Err(crate::error::GitExecError::OutputReadFailed { source, .. })
                    if source.kind() == std::io::ErrorKind::TimedOut
            ),
            "{result:?}"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(/*secs*/ 10));
    }

    /// Output arriving within every stall window keeps a command alive until it finishes.
    #[test]
    fn output_progress_keeps_a_command_past_its_stall_limit() {
        let started = Instant::now();
        let output = CliGitRunner
            .run_bounded(
                &GitCommand::new(
                    std::env::temp_dir(),
                    vec![
                        "-c".to_string(),
                        "alias.tick=!for i in 1 2 3 4 5 6 7 8 9 10 11 12; do printf tick; sleep 0.1; done"
                            .to_string(),
                        "tick".to_string(),
                    ],
                    GitEnv::default(),
                    GitIntent::ReadOnly,
                )
                .with_stall_limit(std::time::Duration::from_millis(/*millis*/ 1000)),
                /*max_stdout_bytes*/ 1024,
                /*max_stderr_bytes*/ 1024,
            )
            .unwrap();

        assert_eq!(output.stdout, "tick".repeat(/*n*/ 12));
        assert!(started.elapsed() >= std::time::Duration::from_millis(/*millis*/ 1000));
    }

    /// Output arriving on the SHA-256 digest path counts as progress and keeps the command alive
    /// past its stall limit.
    #[test]
    fn digest_progress_keeps_a_command_past_its_stall_limit() {
        let started = Instant::now();
        let digest = CliGitRunner
            .stdout_sha256(
                &GitCommand::new(
                    std::env::temp_dir(),
                    vec![
                        "-c".to_string(),
                        "alias.digest=!for i in 1 2 3 4 5 6 7 8 9 10 11 12; do printf tick; sleep 0.1; done"
                            .to_string(),
                        "digest".to_string(),
                    ],
                    GitEnv::default(),
                    GitIntent::ReadOnly,
                )
                .with_stall_limit(std::time::Duration::from_millis(/*millis*/ 1000)),
            )
            .unwrap();

        assert_eq!(
            digest,
            ora_utils::hash::sha256_hex("tick".repeat(/*n*/ 12).as_bytes())
        );
        assert!(started.elapsed() >= std::time::Duration::from_millis(/*millis*/ 1000));
    }
}
