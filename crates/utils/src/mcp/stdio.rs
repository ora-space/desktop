//! Stdio MCP probe: spawn, newline JSON-RPC handshake, bounded stderr capture, then reclaim.

use super::protocol::{
    JsonRpcResponse, MAX_RESPONSE_BYTES, MAX_STDERR_BYTES, ProbeDiagnostics, ProbeError,
    ProbeFailure, ProbeOperation, ProbePhase, accept_result, decode_line, encode_line,
    initialize_request, initialized_notification, tools_list_request,
};
#[cfg(windows)]
use super::windows_job::ProbeProcessJob;
use crate::process::hide_console_window;
use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::{ExitStatus, Stdio as StdStdio};
use std::task::Poll;
use std::time::Duration;
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};
use tokio::process::{Child, ChildStderr, Command};
use tokio::time::{Instant, timeout, timeout_at};

/// Short grace window after child exit to drain remaining buffered stderr bytes without hanging if
/// a grandchild inherited the write end of the stderr pipe.
const STDERR_DRAIN_GRACE: Duration = Duration::from_millis(200);

/// Internal failure carrier within the handshake phase before process reclamation finishes.
struct HandshakeFailure {
    error: ProbeError,
    phase: ProbePhase,
    operation: ProbeOperation,
    io_error_kind: Option<io::ErrorKind>,
}

/// Outcome of reclaiming the child process after the handshake finishes or times out.
struct ReclaimOutcome {
    reaped: bool,
    exit_code: Option<i32>,
    killed_by_host: bool,
}

/// Bounded ring buffer retaining the trailing bytes written to a child's stderr pipe.
struct StderrTail {
    bytes: VecDeque<u8>,
    capacity: usize,
    truncated: bool,
}

impl StderrTail {
    /// Creates an empty tail buffer capped at `capacity` bytes.
    fn new(capacity: usize) -> Self {
        Self {
            bytes: VecDeque::new(),
            capacity,
            truncated: false,
        }
    }

    /// Appends `chunk`, discarding the oldest bytes once `capacity` would be exceeded.
    fn push(&mut self, chunk: &[u8]) {
        if self.capacity == 0 || chunk.is_empty() {
            return;
        }
        if chunk.len() >= self.capacity {
            self.bytes.clear();
            self.bytes.extend(&chunk[chunk.len() - self.capacity..]);
            self.truncated = true;
            return;
        }
        let excess = (self.bytes.len() + chunk.len()).saturating_sub(self.capacity);
        if excess > 0 {
            self.bytes.drain(..excess);
            self.truncated = true;
        }
        self.bytes.extend(chunk);
    }

    /// Decodes the retained bytes into UTF-8 text (skipping any cut leading continuation bytes).
    fn into_parts(mut self) -> (Option<String>, bool) {
        let slice = self.bytes.make_contiguous();
        // When truncation drops a prefix of a multi-byte UTF-8 sequence, skip orphan continuation
        // bytes so the tail starts cleanly at a codepoint boundary.
        let start = if self.truncated {
            slice
                .iter()
                .position(|byte| (byte & 0xC0) != 0x80)
                .unwrap_or(slice.len())
        } else {
            0
        };
        let decoded = String::from_utf8_lossy(&slice[start..]);
        let trimmed = decoded.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            (None, self.truncated)
        } else {
            (Some(trimmed.to_owned()), self.truncated)
        }
    }
}

/// Spawns `command`, completes initialize + tools/list, then closes stdin and waits for exit.
///
/// The child handle stays owned by this function until it has been reaped: cancelling the
/// handshake at the hard timeout still runs the explicit kill-and-wait teardown, so a probe can
/// never leak an orphaned server process.
pub async fn probe_stdio(
    command: PathBuf,
    args: Vec<String>,
    env: Vec<(String, String)>,
    cwd: Option<PathBuf>,
    overall_timeout: Duration,
) -> Result<(), ProbeError> {
    probe_stdio_with_diagnostics(command, args, env, cwd, overall_timeout)
        .await
        .map_err(|failure| failure.error)
}

/// Spawns `command`, completes initialize + tools/list, and captures bounded diagnostics on failure.
///
/// Stderr is continuously drained into a fixed-size tail buffer throughout handshake and teardown
/// so a verbose child can never block on a full pipe or cause unbounded allocation.
pub async fn probe_stdio_with_diagnostics(
    command: PathBuf,
    args: Vec<String>,
    env: Vec<(String, String)>,
    cwd: Option<PathBuf>,
    overall_timeout: Duration,
) -> Result<(), ProbeFailure> {
    let deadline = Instant::now() + overall_timeout;
    let mut std_command = std::process::Command::new(&command);
    std_command
        .args(&args)
        .stdin(StdStdio::piped())
        .stdout(StdStdio::piped())
        // Pipe stderr so fatal server startup errors are preserved for operator logs; the drain
        // loop below bounds memory to `MAX_STDERR_BYTES` and prevents pipe backpressure.
        .stderr(StdStdio::piped());
    if let Some(cwd) = &cwd {
        std_command.current_dir(cwd);
    }
    for (key, value) in &env {
        std_command.env(key, value);
    }
    hide_console_window(&mut std_command);

    let mut command = Command::from(std_command);
    // Backstop only: normal teardown below is explicit, but a dropped future must still kill.
    command.kill_on_drop(true);
    let mut child = command.spawn().map_err(|error| ProbeFailure {
        error: ProbeError::SpawnFailed,
        diagnostics: Some(ProbeDiagnostics {
            phase: Some(ProbePhase::Spawn),
            operation: Some(ProbeOperation::Spawn),
            io_error_kind: Some(error.kind()),
            ..ProbeDiagnostics::default()
        }),
    })?;

    // Best-effort containment: on Windows descendants inherit the job so teardown can close
    // stderr write ends they inherited from the launcher. Failing to enroll must not turn an
    // otherwise-working probe into a spawn failure; the direct-child kill path still applies.
    #[cfg(windows)]
    let process_job = child
        .id()
        .and_then(|pid| ProbeProcessJob::assign_child(pid).ok());

    let mut stdin = child.stdin.take().ok_or_else(missing_stdio_failure)?;
    let stdout = child.stdout.take().ok_or_else(missing_stdio_failure)?;
    let stderr = child.stderr.take().ok_or_else(missing_stdio_failure)?;
    let mut reader = BufReader::new(stdout);
    let mut stderr_tail = StderrTail::new(MAX_STDERR_BYTES);

    let (failure, process_exited, reclaim) = {
        let mut stderr_drain = std::pin::pin!(drain_stderr(stderr, &mut stderr_tail));
        let mut stderr_done = false;
        let mut current_phase = ProbePhase::Initialize;

        let handshake_result = {
            let timed_handshake = timeout_at(
                deadline,
                handshake_with_diagnostics(&mut stdin, &mut reader, &mut current_phase),
            );
            run_while_draining_stderr(timed_handshake, stderr_drain.as_mut(), &mut stderr_done)
                .await
        };

        let failure = match handshake_result {
            Ok(Ok(())) => None,
            Ok(Err(failure)) => Some(failure),
            Err(_) => Some(HandshakeFailure {
                error: ProbeError::Timeout,
                phase: current_phase,
                operation: ProbeOperation::Timeout,
                io_error_kind: Some(io::ErrorKind::TimedOut),
            }),
        };

        // Sample exit state non-blockingly at the failure boundary before closing stdin or
        // killing the child, so diagnostics distinguish a dead process from a closed stdout pipe.
        let (process_exited, early_status) = if failure.is_some() {
            match child.try_wait() {
                Ok(Some(status)) => (Some(true), Some(status)),
                Ok(None) => (Some(false), None),
                Err(_) => (None, None),
            }
        } else {
            (None, None)
        };

        // Teardown: closing stdin lets a well-behaved server exit on its own; anything still alive
        // after the deadline is killed, and `wait` confirms the process is actually reaped.
        drop(stdin);
        let reclaim = run_while_draining_stderr(
            reclaim_child(&mut child, early_status, deadline),
            stderr_drain.as_mut(),
            &mut stderr_done,
        )
        .await;

        // Killing the probe's job closes stderr write ends inherited by descendants that outlived
        // the launcher, so the blocking Windows pipe reader can return instead of pinning its
        // thread and read handle until the descendant eventually exits. Consuming the job here
        // closes its handle before the bounded drain: closing a kill-on-close job is itself a
        // termination trigger, so a failed terminate request still reclaims descendants promptly
        // instead of waiting out the drain grace.
        #[cfg(windows)]
        let contained_in_job = process_job.is_some();
        #[cfg(windows)]
        if let Some(job) = process_job {
            let _ = job.terminate();
        }

        // Finish draining any trailing bytes flushed right before exit, bounded against inherited
        // handles from grandchildren. On Windows the job termination above normally unblocks the
        // drain immediately; a failed job enrollment keeps the previous failure-only grace bound
        // so a successful probe is not delayed by an uncontained descendant.
        #[cfg(windows)]
        let finish_drain = failure.is_some() || contained_in_job;
        #[cfg(not(windows))]
        let finish_drain = failure.is_some();
        if finish_drain && !stderr_done {
            let _ = timeout(STDERR_DRAIN_GRACE, stderr_drain.as_mut()).await;
        }

        (failure, process_exited, reclaim)
    };

    let Some(failure) = failure else {
        return Ok(());
    };
    let (stderr_tail, stderr_truncated) = stderr_tail.into_parts();
    Err(ProbeFailure {
        error: failure.error,
        diagnostics: Some(ProbeDiagnostics {
            phase: Some(failure.phase),
            operation: Some(failure.operation),
            io_error_kind: failure.io_error_kind,
            process_exited,
            child_reaped: reclaim.reaped,
            exit_code: reclaim.exit_code,
            killed_by_host: Some(reclaim.killed_by_host),
            stderr_tail,
            stderr_truncated,
        }),
    })
}

/// Builds the failure payload when a freshly spawned child did not expose an expected pipe.
fn missing_stdio_failure() -> ProbeFailure {
    ProbeFailure {
        error: ProbeError::SpawnFailed,
        diagnostics: Some(ProbeDiagnostics {
            phase: Some(ProbePhase::Spawn),
            operation: Some(ProbeOperation::Spawn),
            ..ProbeDiagnostics::default()
        }),
    }
}

/// Reads a child's stderr continuously into a bounded tail buffer until EOF or read error.
async fn drain_stderr(mut stderr: ChildStderr, tail: &mut StderrTail) {
    let mut chunk = [0u8; 2048];
    loop {
        match stderr.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => tail.push(&chunk[..read]),
        }
    }
}

/// Polls `primary` while concurrently draining `stderr` so a full stderr pipe never stalls I/O.
///
/// Polling `primary` first guarantees that timeout or protocol completion is observed immediately
/// even if the child is continuously writing to stderr.
async fn run_while_draining_stderr<P, S>(
    primary: P,
    mut stderr: Pin<&mut S>,
    stderr_done: &mut bool,
) -> P::Output
where
    P: Future,
    S: Future<Output = ()>,
{
    let mut primary = std::pin::pin!(primary);
    poll_fn(|cx| {
        if let Poll::Ready(output) = primary.as_mut().poll(cx) {
            return Poll::Ready(output);
        }
        if !*stderr_done && stderr.as_mut().poll(cx).is_ready() {
            *stderr_done = true;
        }
        Poll::Pending
    })
    .await
}

/// Runs initialize, the initialized notification, and tools/list over the child's pipes.
pub async fn handshake<W: AsyncWrite + Unpin, R: AsyncBufRead + Unpin>(
    stdin: &mut W,
    reader: &mut R,
) -> Result<(), ProbeError> {
    let mut phase = ProbePhase::Initialize;
    handshake_with_diagnostics(stdin, reader, &mut phase)
        .await
        .map_err(|failure| failure.error)
}

/// Runs the three stdio MCP handshake steps while recording the active phase and failing operation.
async fn handshake_with_diagnostics<W: AsyncWrite + Unpin, R: AsyncBufRead + Unpin>(
    stdin: &mut W,
    reader: &mut R,
    current_phase: &mut ProbePhase,
) -> Result<(), HandshakeFailure> {
    let mut remaining = MAX_RESPONSE_BYTES;
    *current_phase = ProbePhase::Initialize;
    send_request(
        stdin,
        reader,
        ProbePhase::Initialize,
        initialize_request(1),
        Some(1),
        &mut remaining,
    )
    .await?;

    *current_phase = ProbePhase::InitializedNotification;
    send_request(
        stdin,
        reader,
        ProbePhase::InitializedNotification,
        initialized_notification(),
        None,
        &mut remaining,
    )
    .await?;

    *current_phase = ProbePhase::ToolsList;
    match send_request(
        stdin,
        reader,
        ProbePhase::ToolsList,
        tools_list_request(2),
        Some(2),
        &mut remaining,
    )
    .await
    {
        Ok(_) => Ok(()),
        // A completed initialize followed by any tools/list protocol failure means the tools
        // surface is unavailable, not that the handshake failed.
        Err(mut failure) => {
            if matches!(
                failure.error,
                ProbeError::ExitedPrematurely | ProbeError::HandshakeFailed
            ) {
                failure.error = ProbeError::ToolsUnavailable;
            }
            Err(failure)
        }
    }
}

/// Writes one framed message and, when `expected_id` is set, reads until a matching result.
async fn send_request<W: AsyncWrite + Unpin, R: AsyncBufRead + Unpin>(
    stdin: &mut W,
    reader: &mut R,
    phase: ProbePhase,
    message: serde_json::Value,
    expected_id: Option<u64>,
    remaining: &mut usize,
) -> Result<Option<JsonRpcResponse>, HandshakeFailure> {
    let bytes = encode_line(&message).map_err(|error| HandshakeFailure {
        error,
        phase,
        operation: ProbeOperation::Decode,
        io_error_kind: None,
    })?;
    stdin
        .write_all(&bytes)
        .await
        .map_err(|error| HandshakeFailure {
            error: ProbeError::ExitedPrematurely,
            phase,
            operation: ProbeOperation::Write,
            io_error_kind: Some(error.kind()),
        })?;
    stdin.flush().await.map_err(|error| HandshakeFailure {
        error: ProbeError::ExitedPrematurely,
        phase,
        operation: ProbeOperation::Flush,
        io_error_kind: Some(error.kind()),
    })?;
    let Some(expected_id) = expected_id else {
        return Ok(None);
    };
    loop {
        let line = read_bounded_line(reader, phase, remaining).await?;
        if line.is_empty() {
            // EOF: the server closed stdout (or died) before answering the handshake.
            return Err(HandshakeFailure {
                error: ProbeError::ExitedPrematurely,
                phase,
                operation: ProbeOperation::Eof,
                io_error_kind: Some(io::ErrorKind::UnexpectedEof),
            });
        }
        // Servers sometimes print non-JSON diagnostics on stdout; skip noise lines and keep
        // waiting for a JSON-RPC frame until the caller's deadline.
        let Ok(response) = decode_line(&line) else {
            continue;
        };
        if accept_result(&response, expected_id) {
            return Ok(Some(response));
        }
        // Notifications and server requests carry no matching id; an answered but mismatched or
        // failed response means the peer is not completing this handshake.
        if response.id.is_some() {
            return Err(HandshakeFailure {
                error: ProbeError::HandshakeFailed,
                phase,
                operation: ProbeOperation::Decode,
                io_error_kind: None,
            });
        }
    }
}

/// Counts noise and protocol frames together, including unterminated lines, before allocation.
async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    phase: ProbePhase,
    remaining: &mut usize,
) -> Result<String, HandshakeFailure> {
    let mut bytes = Vec::new();
    loop {
        let available = reader.fill_buf().await.map_err(|error| HandshakeFailure {
            error: ProbeError::ExitedPrematurely,
            phase,
            operation: ProbeOperation::Read,
            io_error_kind: Some(error.kind()),
        })?;
        if available.is_empty() {
            break;
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let count = newline.map_or(available.len(), |index| index + 1);
        if count > *remaining {
            return Err(HandshakeFailure {
                error: ProbeError::HandshakeFailed,
                phase,
                operation: ProbeOperation::Read,
                io_error_kind: None,
            });
        }
        bytes.extend_from_slice(&available[..count]);
        *remaining -= count;
        reader.consume(count);
        if newline.is_some() {
            break;
        }
    }
    String::from_utf8(bytes).map_err(|_| HandshakeFailure {
        error: ProbeError::HandshakeFailed,
        phase,
        operation: ProbeOperation::Decode,
        io_error_kind: None,
    })
}

/// Closes the child cleanly within the remaining deadline, escalating to kill if needed.
async fn reclaim_child(
    child: &mut Child,
    early_status: Option<ExitStatus>,
    deadline: Instant,
) -> ReclaimOutcome {
    if let Some(status) = early_status {
        return ReclaimOutcome {
            reaped: true,
            exit_code: status.code(),
            killed_by_host: false,
        };
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if !remaining.is_zero()
        && let Ok(wait_result) = timeout(remaining, child.wait()).await
    {
        return ReclaimOutcome {
            reaped: wait_result.is_ok(),
            exit_code: wait_result.ok().and_then(|status| status.code()),
            killed_by_host: false,
        };
    }
    // Escalate once the deadline is gone; `start_kill` + `wait` reaps the process and preserves
    // the resulting exit status when the OS reports one.
    let _ = child.start_kill();
    let status = child.wait().await;
    ReclaimOutcome {
        reaped: status.is_ok(),
        exit_code: status.ok().and_then(|status| status.code()),
        killed_by_host: true,
    }
}

#[cfg(test)]
mod tests {
    use super::StderrTail;
    use pretty_assertions::assert_eq;

    /// Truncating across a multi-byte UTF-8 character skips orphan continuation bytes cleanly.
    #[test]
    fn stderr_tail_caps_bytes_and_recovers_utf8_boundary() {
        let mut tail = StderrTail::new(8);
        // "你好世界" is 12 UTF-8 bytes; keeping the last 8 bytes cuts cleanly or mid-codepoint.
        tail.push("a你好世界".as_bytes());
        let (text, truncated) = tail.into_parts();
        assert!(truncated);
        let text = text.expect("non-empty tail");
        assert!(text.len() <= 8);
        assert!(text.ends_with("世界"), "unexpected tail: {text:?}");
        assert!(
            !text.contains('\u{FFFD}'),
            "orphan UTF-8 bytes leaked: {text:?}"
        );
    }

    /// An empty or newline-only stderr produces `None` without claiming truncation.
    #[test]
    fn stderr_tail_returns_none_when_empty() {
        let mut tail = StderrTail::new(64);
        tail.push(b"\r\n");
        assert_eq!(tail.into_parts(), (None, false));
    }
}
