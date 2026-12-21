use super::adapter::PreparedInvocation;
use ora_process::{
    ManagedProcess, ProcessEnvironment, ProcessSpawner, ProcessSpec, ProcessStdio,
    TokioProcessSpawner,
};
use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_util::sync::CancellationToken;

/// Maximum captured bytes per stdio stream (`stdout` and `stderr`) before truncation.
pub const MAX_STDIO_CAPTURE_BYTES: usize = 1024 * 1024;

/// Minimal host environment keys forwarded to local script processes so host secrets are not leaked.
const BASE_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "TEMP",
    "TMP",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
    "SHELL",
    "USER",
    "USERNAME",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "COMMONPROGRAMFILES",
    "LOCALAPPDATA",
    "APPDATA",
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
    "NODE_PATH",
];

/// Request handed to a [`ScriptExecutionBackend`].
#[derive(Debug, Clone)]
pub struct ScriptBackendRequest {
    pub invocation: PreparedInvocation,
    pub cwd: PathBuf,
    pub explicit_env: BTreeMap<String, String>,
    pub timeout: Duration,
}

/// Raw outcome of one script process execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawProcessOutput {
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub exit_code: i32,
    pub duration_ms: u64,
}

/// Failures raised by a [`ScriptExecutionBackend`].
#[derive(Debug, Error)]
pub enum ScriptBackendError {
    #[error("script execution timed out after {timeout_ms}ms")]
    TimedOut {
        timeout_ms: u64,
        stdout: String,
        stderr: String,
    },
    #[error("script execution was cancelled")]
    Cancelled,
    #[error("script process tree termination could not be confirmed: {0}")]
    TreeTerminationUnconfirmed(String),
    #[error("script process tree termination could not be confirmed: {message}")]
    TreeTerminationPending {
        message: String,
        confirmation: tokio::sync::watch::Receiver<bool>,
    },
    #[error("working directory escapes workspace boundary: {path}")]
    WorkingDirEscapesWorkspace { path: String },
    #[error("working directory does not exist: {path}")]
    WorkingDirNotFound { path: String },
    #[error("failed to execute script process: {0}")]
    SpawnOrIo(String),
}

/// Pluggable execution carrier for workflow Script nodes.
///
/// Phase 1 ships [`LocalProcessBackend`]; future phases can register container, microVM, or
/// remote backends behind the same trait without modifying the workflow scheduler.
pub trait ScriptExecutionBackend: Send + Sync {
    /// Executes `request` until exit, timeout, or cancellation.
    fn execute<'a>(
        &'a self,
        request: ScriptBackendRequest,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<RawProcessOutput, ScriptBackendError>> + Send + 'a>>;
}

/// Resolves and validates `working_dir` relative to `workspace_root`, preventing symlink escapes.
pub fn resolve_working_dir(
    workspace_root: &Path,
    working_dir: Option<&str>,
) -> Result<PathBuf, ScriptBackendError> {
    let canonical_root = std::fs::canonicalize(workspace_root).map_err(|_| {
        ScriptBackendError::WorkingDirNotFound {
            path: workspace_root.display().to_string(),
        }
    })?;
    let Some(relative) = working_dir.filter(|dir| !dir.trim().is_empty()) else {
        return Ok(super::adapter::strip_windows_verbatim(canonical_root));
    };
    let candidate = canonical_root.join(relative);
    let canonical_target =
        std::fs::canonicalize(&candidate).map_err(|_| ScriptBackendError::WorkingDirNotFound {
            path: relative.to_string(),
        })?;
    if !canonical_target.starts_with(&canonical_root) || !canonical_target.is_dir() {
        return Err(ScriptBackendError::WorkingDirEscapesWorkspace {
            path: relative.to_string(),
        });
    }
    Ok(super::adapter::strip_windows_verbatim(canonical_target))
}

/// Host-local script backend backed by `ora-process` for cross-platform process-tree containment.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalProcessBackend;

impl LocalProcessBackend {
    /// Builds a `ProcessSpec` with a minimal allowlisted host environment plus explicit overrides.
    fn build_spec(request: &ScriptBackendRequest) -> ProcessSpec {
        Self::build_spec_with_host_env(request, std::env::vars())
    }

    /// Builds a `ProcessSpec` from an injected host environment iterator (used by unit tests to
    /// verify the allowlist without mutating process-global environment variables).
    pub(super) fn build_spec_with_host_env<I>(
        request: &ScriptBackendRequest,
        host_env: I,
    ) -> ProcessSpec
    where
        I: IntoIterator<Item = (String, String)>,
    {
        let mut spec = ProcessSpec::new(&request.invocation.program)
            .args(request.invocation.args.iter().cloned())
            .cwd(&request.cwd)
            .stdin(ProcessStdio::Null)
            .stdout(ProcessStdio::Piped)
            .stderr(ProcessStdio::Piped)
            .kill_tree_on_exit();

        for (key, value) in collect_allowlisted_host_env(host_env) {
            spec = spec.env(key, value);
        }
        // Apply user-configured node env before runtime-managed I/O channel vars so node env can
        // never override `ORA_INPUTS_FILE` or `ORA_OUTPUT_FILE`.
        for (key, value) in &request.explicit_env {
            spec = spec.env(key, value);
        }
        for (key, value) in &request.invocation.extra_env {
            spec = spec.env(key, value);
        }
        spec
    }
}

impl ScriptExecutionBackend for LocalProcessBackend {
    fn execute<'a>(
        &'a self,
        request: ScriptBackendRequest,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<RawProcessOutput, ScriptBackendError>> + Send + 'a>>
    {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(ScriptBackendError::Cancelled);
            }
            let started = Instant::now();
            let deadline = tokio::time::Instant::now() + request.timeout;
            let spec = Self::build_spec(&request);
            let spawner = TokioProcessSpawner::new().with_environment(ProcessEnvironment::Empty);
            let mut process = spawner
                .spawn(spec)
                .map_err(|err| ScriptBackendError::SpawnOrIo(err.to_string()))?;

            let stdout_pipe = process.take_stdout();
            let stderr_pipe = process.take_stderr();
            let mut stdout_task = tokio::spawn(async move {
                match stdout_pipe {
                    Some(pipe) => read_bounded(pipe, MAX_STDIO_CAPTURE_BYTES).await,
                    None => (String::new(), false),
                }
            });
            let mut stderr_task = tokio::spawn(async move {
                match stderr_pipe {
                    Some(pipe) => read_bounded(pipe, MAX_STDIO_CAPTURE_BYTES).await,
                    None => (String::new(), false),
                }
            });

            let wait_result = tokio::select! {
                _ = cancel.cancelled() => {
                    let kill_result = process.kill().await;
                    let wait_result = tokio::time::timeout(Duration::from_secs(5), process.wait()).await;
                    let _ = drain_pipes_bounded(
                        &mut stdout_task,
                        &mut stderr_task,
                        Duration::from_millis(500),
                    )
                    .await;
                    let result = match (kill_result, wait_result) {
                        (Ok(()), Ok(Ok(_))) => Err(ScriptBackendError::Cancelled),
                        (Err(err), _) => Err(ScriptBackendError::TreeTerminationUnconfirmed(format!(
                            "failed to terminate cancelled script process tree: {err}"
                        ))),
                        (_, Ok(Err(err))) => Err(ScriptBackendError::TreeTerminationUnconfirmed(format!(
                            "cancelled script process tree exit could not be confirmed: {err}"
                        ))),
                        (_, Err(_)) => Err(ScriptBackendError::TreeTerminationUnconfirmed(
                            "timed out waiting for cancelled script process tree to exit".to_string(),
                        )),
                    };
                    return attach_stop_confirmation(result, process);
                }
                _ = tokio::time::sleep_until(deadline) => {
                    let kill_result = process.kill().await;
                    let wait_result = tokio::time::timeout(Duration::from_secs(5), process.wait()).await;
                    let ((stdout, _), (stderr, _)) = drain_pipes_bounded(
                        &mut stdout_task,
                        &mut stderr_task,
                        Duration::from_millis(500),
                    )
                    .await;
                    let result = match (kill_result, wait_result) {
                        (Ok(()), Ok(Ok(_))) => Err(ScriptBackendError::TimedOut {
                            timeout_ms: u64::try_from(request.timeout.as_millis()).unwrap_or(u64::MAX),
                            stdout,
                            stderr,
                        }),
                        (Err(err), _) => Err(ScriptBackendError::TreeTerminationUnconfirmed(format!(
                            "failed to terminate timed-out script process tree: {err}"
                        ))),
                        (_, Ok(Err(err))) => Err(ScriptBackendError::TreeTerminationUnconfirmed(format!(
                            "timed-out script process tree exit could not be confirmed: {err}"
                        ))),
                        (_, Err(_)) => Err(ScriptBackendError::TreeTerminationUnconfirmed(
                            "timed out waiting for timed-out script process tree to exit".to_string(),
                        )),
                    };
                    return attach_stop_confirmation(result, process);
                }
                status = process.wait() => status,
            };

            // Route wait() errors through `map_wait_exit_error` so unconfirmed tree teardown stays non-retryable.
            let status = match wait_result {
                Ok(status) => status,
                Err(error) => {
                    return attach_stop_confirmation(Err(map_wait_exit_error(error)), process);
                }
            };

            // Drain stdout/stderr under the same attempt deadline and cancellation token so a
            // lingering descriptor can never stall the node past its timeout.
            let ((stdout, stdout_truncated), (stderr, stderr_truncated)) = tokio::select! {
                _ = cancel.cancelled() => {
                    stdout_task.abort();
                    stderr_task.abort();
                    return Err(ScriptBackendError::Cancelled);
                }
                _ = tokio::time::sleep_until(deadline) => {
                    stdout_task.abort();
                    stderr_task.abort();
                    return Err(ScriptBackendError::TimedOut {
                        timeout_ms: u64::try_from(request.timeout.as_millis()).unwrap_or(u64::MAX),
                        stdout: String::new(),
                        stderr: String::new(),
                    });
                }
                drained = async {
                    let out = (&mut stdout_task).await.unwrap_or_default();
                    let err = (&mut stderr_task).await.unwrap_or_default();
                    (out, err)
                } => drained,
            };
            let exit_code = status.code().unwrap_or(-1);
            let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

            Ok(RawProcessOutput {
                stdout,
                stderr,
                stdout_truncated,
                stderr_truncated,
                exit_code,
                duration_ms,
            })
        })
    }
}

/// Retains the original process tree handle after a failed stop. Repeated queries and kill
/// requests can prove a delayed exit, but elapsed time alone never releases the reservation.
fn attach_stop_confirmation(
    result: Result<RawProcessOutput, ScriptBackendError>,
    process: ora_process::TokioManagedProcess,
) -> Result<RawProcessOutput, ScriptBackendError> {
    let Err(ScriptBackendError::TreeTerminationUnconfirmed(message)) = result else {
        return result;
    };
    let (confirmed, confirmation) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        loop {
            if let Ok(Ok(_)) = tokio::time::timeout(Duration::from_secs(5), process.wait()).await {
                confirmed.send_replace(true);
                return;
            }
            let _ = process.kill().await;
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    });
    Err(ScriptBackendError::TreeTerminationPending {
        message,
        confirmation,
    })
}

/// Maps an uncertain process wait to a non-retryable teardown failure.
pub(super) fn map_wait_exit_error(err: std::io::Error) -> ScriptBackendError {
    ScriptBackendError::TreeTerminationUnconfirmed(format!(
        "script process tree exit could not be confirmed: {err}"
    ))
}

/// Drains stdout/stderr reader tasks within `grace`, aborting them if any descriptor lingers.
async fn drain_pipes_bounded(
    stdout_task: &mut tokio::task::JoinHandle<(String, bool)>,
    stderr_task: &mut tokio::task::JoinHandle<(String, bool)>,
    grace: Duration,
) -> ((String, bool), (String, bool)) {
    match tokio::time::timeout(grace, async {
        let out = (&mut *stdout_task).await.unwrap_or_default();
        let err = (&mut *stderr_task).await.unwrap_or_default();
        (out, err)
    })
    .await
    {
        Ok(result) => result,
        Err(_) => {
            stdout_task.abort();
            stderr_task.abort();
            ((String::new(), false), (String::new(), false))
        }
    }
}

/// Copies only the allowlisted base environment variables from `host_env`.
fn collect_allowlisted_host_env<I>(host_env: I) -> Vec<(String, String)>
where
    I: IntoIterator<Item = (String, String)>,
{
    let mut result = Vec::new();
    for (key, value) in host_env {
        let upper = key.to_ascii_uppercase();
        if BASE_ENV_ALLOWLIST.iter().any(|allowed| *allowed == upper) {
            result.push((key, value));
        }
    }
    result
}

/// Drains an async reader up to `limit` bytes, discarding overflow while keeping the child unblocked.
async fn read_bounded<R: AsyncRead + Unpin>(mut reader: R, limit: usize) -> (String, bool) {
    let mut captured = Vec::new();
    let mut truncated = false;
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                if captured.len() < limit {
                    let remaining = limit - captured.len();
                    let take = remaining.min(n);
                    captured.extend_from_slice(&chunk[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(_) => break,
        }
    }
    let mut text = String::from_utf8_lossy(&captured).into_owned();
    if truncated {
        text.push_str("\n...[output truncated]");
    }
    (text, truncated)
}
