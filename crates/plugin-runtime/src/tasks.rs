use std::sync::Arc;
use std::time::Duration;

use ora_logging::{ora_error, ora_warn};
use ora_plugin_protocol::{read_sized_message, write_json_frame, write_message};
use ora_process::ManagedProcess;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

use crate::PluginRuntimeError;
use crate::host_requests::HostRequestHandler;
use crate::outbound::OrderedFrame;
use crate::plugin_log::{self, PluginLogPipeline};
use crate::protocol::handle_message;
use crate::settlement::Settlement;
use crate::state::{
    RuntimeInner, RuntimeStatus, SupervisorCommand, close_inbound, fail_pending, fail_runtime,
};

/// Serializes all outbound frames through one task so concurrent callers cannot interleave bytes.
pub(crate) async fn run_writer<W>(
    mut stdin: W,
    mut messages: mpsc::Receiver<OrderedFrame<Value>>,
    mut settlements: mpsc::Receiver<OrderedFrame<Settlement>>,
    mut close: oneshot::Receiver<()>,
    inner: Arc<RuntimeInner>,
) where
    W: AsyncWrite + Unpin,
{
    enum Output {
        Ordinary(Value),
        Required(Settlement),
    }
    let mut ordinary = None;
    let mut required = None;
    loop {
        if ordinary.is_none() && required.is_none() {
            tokio::select! {
                biased;
                _ = inner.settlements.wait_for_saturation() => return,
                message = messages.recv() => {
                    ordinary = message;
                    if ordinary.is_none() { return; }
                }
                Some(message) = settlements.recv() => required = Some(message),
                _ = &mut close => return,
            }
        }
        // By publication order, another lane cannot later publish an older frame.
        // Peek both lanes before choosing so a permission reply and cancellation keep call order.
        ordinary = ordinary.or_else(|| messages.try_recv().ok());
        required = required.or_else(|| settlements.try_recv().ok());
        let take_required = required.as_ref().is_some_and(|settlement| {
            ordinary
                .as_ref()
                .is_none_or(|message| settlement.position < message.position)
        });
        let output = if take_required {
            Output::Required(
                required
                    .take()
                    .expect("a required frame was selected")
                    .message,
            )
        } else {
            Output::Ordinary(
                ordinary
                    .take()
                    .expect("an ordinary frame was selected")
                    .message,
            )
        };
        let write = async {
            match &output {
                Output::Ordinary(message) => write_message(&mut stdin, message).await,
                Output::Required(message) => write_json_frame(&mut stdin, &message.payload).await,
            }
        };
        let result = tokio::select! {
            biased;
            _ = inner.settlements.wait_for_saturation() => return,
            result = write => result,
            _ = &mut close => return,
        };
        if let Err(error) = result {
            fail_runtime(&inner, format!("failed to write plugin frame: {error}")).await;
            return;
        }
    }
}

/// Reads plugin registration, notifications, requests, and responses from the stdout stream.
pub(crate) async fn run_reader<R, H>(mut stdout: R, inner: Arc<RuntimeInner>, host_requests: Arc<H>)
where
    R: AsyncRead + Unpin,
    H: HostRequestHandler,
{
    loop {
        let (message, frame_bytes) = match read_sized_message(&mut stdout).await {
            Ok(Some(message)) => message,
            Ok(None) => {
                fail_runtime(&inner, "plugin stdout closed".to_string()).await;
                return;
            }
            Err(error) => {
                fail_runtime(&inner, format!("invalid plugin frame: {error}")).await;
                return;
            }
        };
        if let Err(reason) = handle_message(&inner, &host_requests, message, frame_bytes).await {
            fail_runtime(&inner, reason).await;
            return;
        }
    }
}

/// Supervises process exit and guarantees a bounded graceful shutdown.
///
/// The generation is only reported as exited once its plugin log has also finished: a stop
/// that returned while the log writer still held the active file would let the next generation
/// or an uninstall race it.
pub(crate) async fn run_supervisor<P>(
    process: P,
    mut commands: mpsc::UnboundedReceiver<SupervisorCommand>,
    inner: Arc<RuntimeInner>,
    shutdown_timeout: Duration,
    writer_close: oneshot::Sender<()>,
    plugin_log: PluginLogPipeline,
    log_teardown_timeout: Duration,
) where
    P: ManagedProcess + Send + 'static,
{
    let (mut exit, mut reply) = tokio::select! {
        status = process.wait() => {
            let reason = match &status {
                Ok(status) => format!("plugin process exited with {status}"),
                Err(error) => format!("failed to wait for plugin process: {error}"),
            };
            if !matches!(*inner.status_tx.borrow(), RuntimeStatus::ShuttingDown) {
                ora_warn!(plugin_id = %inner.plugin_id, %reason, "plugin process exited unexpectedly");
                inner.status_tx.send_replace(RuntimeStatus::Failed(reason.clone()));
            }
            fail_pending(&inner, PluginRuntimeError::Unavailable(reason)).await;
            // The direct child can exit while descendants remain in the process group.
            (force_stop(&process).await, None)
        }
        command = commands.recv() => {
            let reply = match command {
                Some(SupervisorCommand::Shutdown | SupervisorCommand::ConfirmStop(_)) | None => {
                    inner.status_tx.send_replace(RuntimeStatus::ShuttingDown);
                    match command {
                        Some(SupervisorCommand::ConfirmStop(reply)) => Some(reply),
                        _ => None,
                    }
                }
                Some(SupervisorCommand::ProtocolFailure) => None,
            };
            if matches!(*inner.status_tx.borrow(), RuntimeStatus::ShuttingDown) {
                // Give the protocol a chance to release resources before forced tree cleanup.
                let _ = timeout(shutdown_timeout, process.wait()).await;
            }
            fail_pending(&inner, PluginRuntimeError::Unavailable("plugin stopped".to_owned())).await;
            (force_stop(&process).await, reply)
        }
    };
    close_inbound(&inner).await;
    let _ = writer_close.send(());
    plugin_log::finish(plugin_log, log_teardown_timeout).await;
    loop {
        if exit.is_ok() {
            inner.exited_tx.send_replace(true);
        } else if let Err(reason) = &exit {
            ora_error!(plugin_id = %inner.plugin_id, %reason, "plugin process cleanup unconfirmed");
        }
        if let Some(reply) = reply.take() {
            let _ = reply.send(exit.clone());
        }
        if exit.is_ok() {
            return;
        }
        match commands.recv().await {
            Some(SupervisorCommand::ConfirmStop(next_reply)) => reply = Some(next_reply),
            Some(SupervisorCommand::Shutdown | SupervisorCommand::ProtocolFailure) => continue,
            None => return,
        }
        exit = force_stop(&process).await;
    }
}

/// Requests tree-wide termination and only acknowledges successful reaping.
fn force_stop<P: ManagedProcess>(
    process: &P,
) -> impl Future<Output = Result<(), String>> + Send + '_ {
    let kill = process.kill();
    let wait = process.wait();
    async move {
        timeout(Duration::from_secs(4), async {
            kill.await?;
            wait.await?;
            Ok::<(), std::io::Error>(())
        })
        .await
        .map_err(|_| "plugin process termination timed out".to_owned())?
        .map_err(|error| error.to_string())
    }
}
