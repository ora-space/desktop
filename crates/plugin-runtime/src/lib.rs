//! Owns the lifecycle and bidirectional stdio protocol of one sandboxed Ora plugin process.

mod host_requests;
mod outbound;
mod plugin_log;
mod protocol;
mod settlement;
mod state;
mod tasks;

#[cfg(test)]
mod tests;

pub use host_requests::{
    HostRequestError, HostRequestHandler, METHOD_NOT_FOUND_CODE, NoHostRequests,
};
pub use ora_plugin_protocol::PluginRegistration;
pub use plugin_log::{
    ACTIVE_LOG_FILE_NAME, DEFAULT_PLUGIN_TARGET, MAX_IDENTIFIER_BYTES, MAX_NESTING_DEPTH,
    MAX_QUEUE_BYTES, MAX_RECORD_BYTES, MAX_REDACTION_BYTES, MAX_REDACTION_VALUES,
    MIN_REDACTION_BYTES, PLUGIN_LOG_ENVELOPE_V1_PREFIX, PluginLogSetup, PluginLogSinkError,
    PluginLogStats, PluginLogTeardown, QUEUE_CAPACITY, RAW_STDERR_TARGET, REDACTION_PLACEHOLDER,
    RESERVED_CONTEXT_KEYS, Redactions, WRITER_LOCK_FILE_NAME, confirm_plugin_log_writer_released,
};
pub use protocol::PluginNotification;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ora_logging::ora_info;
use ora_process::{ManagedProcess, ProcessSpawner, ProcessSpec};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::sync::{Mutex, RwLock, mpsc, oneshot, watch};
use tokio::time::{Instant, timeout, timeout_at};

use crate::outbound::{OrderedSender, WriteOrder};
use crate::state::{PendingRequests, RuntimeInner, RuntimeStatus, SupervisorCommand};
use ora_plugin_protocol::{JSON_RPC_VERSION, SHUTDOWN_METHOD};

/// Describes one eagerly started Deno plugin process and its lifecycle timeouts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginRuntimeConfig {
    pub plugin_id: String,
    pub deno_path: PathBuf,
    pub entrypoint: PathBuf,
    /// Extra Deno permission flags placed before the entrypoint, such as `--allow-run`.
    pub permissions: Vec<String>,
    /// Working directory of the plugin process, normally its package root so that relative
    /// imports and configuration discovery resolve against the package instead of the host.
    pub cwd: Option<PathBuf>,
    /// Variables set on the plugin process, on top of the host's own environment. Every process
    /// the plugin spawns directly inherits them.
    pub environment: BTreeMap<String, String>,
    pub ready_timeout: Duration,
    pub call_timeout: Duration,
    pub shutdown_timeout: Duration,
}

/// How long, after the process has exited, stderr may take to reach EOF and the log to flush.
///
/// Process exit does not end the generation: the pipe can still hold bytes and a grandchild
/// may have inherited the write end. This bound keeps stop from hanging on either while giving
/// an ordinary exit ample time to land its last records.
const LOG_TEARDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Reports why a plugin cannot start or serve a method invocation.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PluginRuntimeError {
    #[error("plugin entrypoint does not exist: {0}")]
    MissingEntrypoint(PathBuf),
    #[error("failed to start plugin process: {0}")]
    Spawn(String),
    #[error("plugin process did not expose all required stdio pipes")]
    MissingStdio,
    #[error("plugin did not register methods before the startup deadline")]
    ReadyTimeout,
    #[error("plugin is unavailable: {0}")]
    Unavailable(String),
    #[error("plugin did not register method {0}")]
    MethodNotRegistered(String),
    #[error("plugin request channel is closed")]
    RequestChannelClosed,
    #[error("the plugin settlement queue is full")]
    SettlementQueueFull,
    #[error("plugin method call timed out")]
    CallTimeout,
    #[error("plugin method failed with code {code}: {message}")]
    Remote { code: i64, message: String },
}

/// Reports whether the supervised plugin exited intentionally or failed unexpectedly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginProcessExit {
    Stopped,
    Failed(String),
}

/// Ends the plugin process once the last clone of its public handle is dropped.
struct RuntimeLease {
    writer_tx: OrderedSender<Value>,
    supervisor_tx: mpsc::UnboundedSender<SupervisorCommand>,
}

impl Drop for RuntimeLease {
    fn drop(&mut self) {
        let _ = self.writer_tx.try_send(json!({
            "jsonrpc": JSON_RPC_VERSION,
            "method": SHUTDOWN_METHOD,
        }));
        let _ = self.supervisor_tx.send(SupervisorCommand::Shutdown);
    }
}

/// Owns a ready plugin connection and correlates concurrent method calls by request ID.
#[derive(Clone)]
pub struct PluginRuntime {
    inner: Arc<RuntimeInner>,
    _lease: Arc<RuntimeLease>,
}

/// How long one call may take.
enum CallLimit {
    /// Counted once the request was handed to the writer.
    AfterSend(Duration),
    /// Including any wait for the writer.
    Until(Instant),
}

impl PluginRuntime {
    /// Launches one plugin and waits until it publishes its immutable capability registration.
    ///
    /// `host_requests` serves every request the plugin sends to the host for the life of this
    /// process; it is bound here, at launch, so the handler knows which plugin is calling
    /// without ever reading an identity from request params.
    ///
    /// The returned receiver carries every whitelisted plugin-originated notification. It is
    /// unbounded on purpose: connection-wide backpressure would let one noisy stream stall
    /// unrelated traffic on the same process, so bounded queues belong to each consumer instead.
    ///
    /// `log` binds the process's stderr to the host-owned plugin log for this generation; the
    /// runtime never learns a log path or level from the plugin itself.
    pub async fn launch<P, H>(
        spawner: &P,
        config: PluginRuntimeConfig,
        host_requests: H,
        log: PluginLogSetup,
    ) -> Result<(Self, mpsc::UnboundedReceiver<PluginNotification>), PluginRuntimeError>
    where
        P: ProcessSpawner,
        P::Process: Send + 'static,
        H: HostRequestHandler,
    {
        if !config.entrypoint.is_file() {
            return Err(PluginRuntimeError::MissingEntrypoint(config.entrypoint));
        }

        let mut spec = ProcessSpec::new(config.deno_path.as_os_str())
            .arg("run")
            .arg("--no-prompt")
            .kill_tree_on_exit()
            .remove_env_prefix("ORA_SKILL_")
            .remove_env("ORA_PLUGIN_DATA_DIR")
            .args(config.permissions.iter().map(String::as_str))
            .arg(config.entrypoint.as_os_str());
        if let Some(cwd) = &config.cwd {
            spec = spec.cwd(cwd);
        }
        for (key, value) in &config.environment {
            spec = spec.env(key, value);
        }
        let mut process = spawner
            .spawn(spec)
            .map_err(|error| PluginRuntimeError::Spawn(error.to_string()))?;
        let stdio = (
            process.take_stdin(),
            process.take_stdout(),
            process.take_stderr(),
        );
        let (Some(stdin), Some(stdout), Some(stderr)) = stdio else {
            let _ = process.kill().await;
            let _ = process.wait().await;
            return Err(PluginRuntimeError::MissingStdio);
        };

        let order = WriteOrder::default();
        let (writer_tx, writer_rx) = OrderedSender::channel(64, order.clone());
        // Provisional until the shared ACP ingress acceptance matrix measures these defaults.
        let (settlements, settlement_rx) = settlement::SettlementSender::new(
            settlement::INITIAL_SETTLEMENT_SLOTS,
            settlement::INITIAL_SETTLEMENT_BYTES,
            order,
        );
        let (writer_close_tx, writer_close_rx) = oneshot::channel();
        let (supervisor_tx, supervisor_rx) = mpsc::unbounded_channel();
        let (inbound_tx, inbound_rx) = mpsc::unbounded_channel();
        let (status_tx, mut status_rx) = watch::channel(RuntimeStatus::Starting);
        let (exited_tx, _) = watch::channel(false);
        let plugin_log = plugin_log::start(stderr, config.plugin_id.clone(), log);
        let inner = Arc::new(RuntimeInner {
            plugin_id: config.plugin_id.clone(),
            registration: RwLock::new(PluginRegistration::default()),
            status_tx,
            exited_tx,
            writer_tx: writer_tx.clone(),
            settlements,
            supervisor_tx: supervisor_tx.clone(),
            admission: Default::default(),
            inbound: Mutex::new(Some(inbound_tx)),
            pending: Mutex::new(PendingRequests::default()),
            next_request_id: AtomicU64::new(1),
            call_timeout: config.call_timeout,
            plugin_log: plugin_log.counters(),
        });
        let runtime = Self {
            inner: Arc::clone(&inner),
            _lease: Arc::new(RuntimeLease {
                writer_tx,
                supervisor_tx,
            }),
        };

        tokio::spawn(tasks::run_writer(
            stdin,
            writer_rx,
            settlement_rx,
            writer_close_rx,
            Arc::clone(&inner),
        ));
        tokio::spawn(tasks::run_reader(
            stdout,
            Arc::clone(&inner),
            Arc::new(host_requests),
        ));
        tokio::spawn(tasks::run_supervisor(
            process,
            supervisor_rx,
            Arc::clone(&inner),
            config.shutdown_timeout,
            writer_close_tx,
            plugin_log,
            LOG_TEARDOWN_TIMEOUT,
        ));

        let ready_result = timeout(config.ready_timeout, async {
            loop {
                match status_rx.borrow().clone() {
                    RuntimeStatus::Starting => {}
                    RuntimeStatus::Ready => return Ok(()),
                    RuntimeStatus::Failed(reason) => {
                        return Err(PluginRuntimeError::Unavailable(reason));
                    }
                    RuntimeStatus::ShuttingDown => {
                        return Err(PluginRuntimeError::Unavailable(
                            "plugin stopped during startup".to_string(),
                        ));
                    }
                }
                status_rx.changed().await.map_err(|_| {
                    PluginRuntimeError::Unavailable("plugin status channel closed".to_string())
                })?;
            }
        })
        .await;

        match ready_result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                runtime.shutdown_and_wait().await;
                return Err(error);
            }
            Err(_) => {
                runtime.shutdown_and_wait().await;
                return Err(PluginRuntimeError::ReadyTimeout);
            }
        }

        ora_info!(
            message = "plugin runtime ready",
            plugin_id = %config.plugin_id,
        );
        Ok((runtime, inbound_rx))
    }

    /// Returns the capability declaration published by the plugin, fixed once the plugin is ready.
    pub async fn registration(&self) -> PluginRegistration {
        self.inner.registration.read().await.clone()
    }

    /// Reports this generation's plugin-log loss accounting as of now.
    ///
    /// Counts stay queryable for as long as the handle lives, so a diagnosis can still ask how
    /// much was dropped even when the Ora runtime log itself could not be written.
    pub fn plugin_log_stats(&self) -> PluginLogStats {
        self.inner.plugin_log.snapshot()
    }

    /// Invokes one registered method and returns its JSON result.
    pub async fn invoke(&self, method: &str, params: Value) -> Result<Value, PluginRuntimeError> {
        self.call(
            method,
            params,
            CallLimit::AfterSend(self.inner.call_timeout),
        )
        .await
    }

    /// Invokes one registered method and stops waiting at an instant the caller chose.
    ///
    /// Heavy control operations such as discovery may need to start a child process, so forcing
    /// them through the short-call budget would either make discovery unreliable or weaken the
    /// timeout applied to every ordinary control call. Time spent waiting to be written counts,
    /// so a caller may tell the plugin this very instant.
    pub async fn invoke_until(
        &self,
        method: &str,
        params: Value,
        deadline: Instant,
    ) -> Result<Value, PluginRuntimeError> {
        self.call(method, params, CallLimit::Until(deadline)).await
    }

    /// Correlates one request with its response within the limit.
    async fn call(
        &self,
        method: &str,
        params: Value,
        limit: CallLimit,
    ) -> Result<Value, PluginRuntimeError> {
        self.ensure_ready()?;
        if !self
            .inner
            .registration
            .read()
            .await
            .methods
            .contains(method)
        {
            return Err(PluginRuntimeError::MethodNotRegistered(method.to_string()));
        }

        let request_id = self.inner.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (result_tx, result_rx) = oneshot::channel();
        self.inner
            .pending
            .lock()
            .await
            .insert(request_id, result_tx);
        let request = json!({
            "jsonrpc": JSON_RPC_VERSION,
            "id": request_id,
            "method": method,
            "params": params,
        });
        let send = self.inner.writer_tx.send(request);
        let sent = match limit {
            CallLimit::AfterSend(_) => Ok(send.await),
            CallLimit::Until(deadline) => timeout_at(deadline, send).await,
        };
        let unsent = match sent {
            Ok(Ok(())) => None,
            Ok(Err(_)) => Some(PluginRuntimeError::RequestChannelClosed),
            Err(_) => Some(PluginRuntimeError::CallTimeout),
        };
        if let Some(error) = unsent {
            self.inner.pending.lock().await.remove_active(request_id);
            return Err(error);
        }

        let answered = match limit {
            CallLimit::AfterSend(budget) => timeout(budget, result_rx).await,
            CallLimit::Until(deadline) => timeout_at(deadline, result_rx).await,
        };
        match answered {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(PluginRuntimeError::Unavailable(
                "plugin stopped before responding".to_string(),
            )),
            Err(_) => {
                self.inner.pending.lock().await.abandon(request_id);
                Err(PluginRuntimeError::CallTimeout)
            }
        }
    }

    /// Sends one host-originated notification the plugin never answers.
    ///
    /// Notifications occupy no correlation slot and are therefore outside `call_timeout`, which
    /// exists to bound short control calls. Payloads that stream for minutes, such as ACP
    /// traffic, depend on that distinction.
    pub async fn notify(&self, method: &str, params: Value) -> Result<(), PluginRuntimeError> {
        self.ensure_ready()?;
        let notification = json!({
            "jsonrpc": JSON_RPC_VERSION,
            "method": method,
            "params": params,
        });
        self.inner
            .writer_tx
            .send(notification)
            .await
            .map_err(|_| PluginRuntimeError::RequestChannelClosed)
    }

    /// Admits a protocol reply without waiting for ordinary writer capacity.
    pub fn try_notify_settlement(
        &self,
        method: &str,
        params: Value,
    ) -> Result<(), PluginRuntimeError> {
        self.ensure_ready()?;
        self.inner.settlements.send(json!({
            "jsonrpc": JSON_RPC_VERSION,
            "method": method,
            "params": params,
        }))
    }

    /// Signals that a required reply could not be admitted for this generation.
    pub async fn wait_for_settlement_overflow(&self) {
        self.inner.settlements.wait_for_saturation().await;
    }

    /// Rejects traffic whenever the connection is not serving, carrying why it stopped serving.
    fn ensure_ready(&self) -> Result<(), PluginRuntimeError> {
        match self.inner.status_tx.borrow().clone() {
            RuntimeStatus::Ready => Ok(()),
            RuntimeStatus::Starting => Err(PluginRuntimeError::Unavailable(
                "plugin is still starting".to_string(),
            )),
            RuntimeStatus::Failed(reason) => Err(PluginRuntimeError::Unavailable(reason)),
            RuntimeStatus::ShuttingDown => Err(PluginRuntimeError::Unavailable(
                "plugin is shutting down".to_string(),
            )),
        }
    }

    /// Ends the plugin process without waiting for the last handle clone to be dropped.
    ///
    /// Handles are cloned into long-lived callers, so drop alone cannot bound teardown: one
    /// surviving clone would keep a failed plugin running. Callers that own a plugin's lifetime
    /// therefore end it explicitly, and the supervisor still kills the process tree if the plugin
    /// does not exit within its shutdown timeout.
    pub fn shutdown(&self) {
        self.request_shutdown();
    }

    /// Requests bounded process-tree shutdown and returns only after the child has been reaped
    /// and its plugin log has been drained, flushed, and released (or given up on after the
    /// teardown deadline).
    ///
    /// Lifecycle owners use this instead of `shutdown` when starting a replacement generation:
    /// the blocking boundary prevents old and new plugin generations from overlapping, on the
    /// process and on the active log file alike.
    pub async fn shutdown_and_wait(&self) -> PluginProcessExit {
        self.request_shutdown();
        self.wait_for_exit().await
    }

    /// Retries process-tree cleanup and reports whether termination and reaping are confirmed.
    pub async fn confirm_stop(&self) -> Result<(), String> {
        if *self.inner.exited_tx.borrow() {
            return Ok(());
        }
        let (reply, result) = tokio::sync::oneshot::channel();
        self.notify_shutdown();
        if self
            .inner
            .supervisor_tx
            .send(SupervisorCommand::ConfirmStop(reply))
            .is_ok()
            && let Ok(result) = result.await
        {
            return result;
        }
        if *self.inner.exited_tx.borrow() {
            Ok(())
        } else {
            Err("plugin process supervisor stopped before confirming exit".to_owned())
        }
    }

    /// Waits for process exit and classifies intentional shutdown separately from failure.
    pub async fn wait_for_exit(&self) -> PluginProcessExit {
        self.wait_for_confirmed_exit().await;
        match self.inner.status_tx.borrow().clone() {
            RuntimeStatus::Failed(reason) => PluginProcessExit::Failed(reason),
            RuntimeStatus::Starting | RuntimeStatus::Ready | RuntimeStatus::ShuttingDown => {
                PluginProcessExit::Stopped
            }
        }
    }

    /// Reports whether the owning supervisor actually confirmed process-tree exit. Losing its
    /// watch channel alone is not evidence that a provider stopped accessing files.
    pub async fn wait_for_confirmed_exit(&self) -> bool {
        let mut exited = self.inner.exited_tx.subscribe();
        while !*exited.borrow() && exited.changed().await.is_ok() {}
        *exited.borrow()
    }

    fn request_shutdown(&self) {
        self.notify_shutdown();
        let _ = self.inner.supervisor_tx.send(SupervisorCommand::Shutdown);
    }

    /// Sends the graceful protocol request independently of the supervisor command.
    fn notify_shutdown(&self) {
        let _ = self.inner.writer_tx.try_send(json!({
            "jsonrpc": JSON_RPC_VERSION,
            "method": SHUTDOWN_METHOD,
        }));
    }
}
