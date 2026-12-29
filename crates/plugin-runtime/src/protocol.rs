use std::sync::Arc;

use ora_plugin_protocol::{JSON_RPC_VERSION, REGISTER_METHOD, parse_registration};
use serde_json::Value;

pub(crate) use ora_plugin_protocol::PluginRegistration;

use crate::PluginRuntimeError;
use crate::host_requests::{HostRequestHandler, serve_request};
use crate::state::{ResponseRequest, RuntimeInner, RuntimeStatus};

/// Carries one plugin-originated notification that passed the `emits` whitelist.
///
/// Notifications never carry a JSON-RPC id: the host does not answer them, and any correlation
/// they need belongs to the payload's own protocol (ACP frames carry their own ids).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginNotification {
    pub method: String,
    pub params: Value,
}

/// Applies one validated registration, notification, request, or response message to runtime
/// state, dispatching plugin requests to `host_requests`.
///
/// Returning `Err` means the connection can no longer be trusted and the caller must invalidate
/// the whole process; per-message recovery is intentionally absent because a host that guessed
/// at a malformed frame could silently mis-correlate every later response.
pub(crate) async fn handle_message<H: HostRequestHandler>(
    inner: &RuntimeInner,
    host_requests: &Arc<H>,
    mut message: Value,
) -> Result<(), String> {
    let object = message
        .as_object_mut()
        .ok_or_else(|| "plugin message must be a JSON object".to_string())?;
    if object.get("jsonrpc").and_then(Value::as_str) != Some(JSON_RPC_VERSION) {
        return Err("plugin message has an invalid JSON-RPC version".to_string());
    }

    if let Some(Value::String(method)) = object.remove("method") {
        return handle_plugin_originated(inner, host_requests, object, method).await;
    }

    let request_id = object
        .get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| "plugin response has an invalid request ID".to_string())?;
    let result = match (object.get("result"), object.get("error")) {
        (Some(result), None) => Ok(result.clone()),
        (None, Some(error)) => {
            let code = error
                .get("code")
                .and_then(Value::as_i64)
                .ok_or_else(|| "plugin error response has an invalid code".to_string())?;
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .ok_or_else(|| "plugin error response has an invalid message".to_string())?;
            Err(PluginRuntimeError::Remote {
                code,
                message: message.to_string(),
            })
        }
        _ => return Err("plugin response must contain exactly one result or error".to_string()),
    };
    let response = inner.pending.lock().await.take_response(request_id);
    match response {
        ResponseRequest::Pending(sender) => {
            let _ = sender.send(result);
            Ok(())
        }
        // A timeout is local cancellation, not proof of a broken plugin. Its response remains a
        // well-formed answer to a request this generation sent, so it is safe to discard.
        ResponseRequest::Abandoned => Ok(()),
        ResponseRequest::Unmatched => Err(format!(
            "plugin responded with unknown request ID {request_id}"
        )),
    }
}

/// Splits registration, host requests, and whitelisted notifications; rejects everything else.
async fn handle_plugin_originated<H: HostRequestHandler>(
    inner: &RuntimeInner,
    host_requests: &Arc<H>,
    object: &mut serde_json::Map<String, Value>,
    method: String,
) -> Result<(), String> {
    if let Some(request_id) = object.remove("id") {
        // Host requests are only accepted from a registered plugin: the handshake is the one
        // message that may precede everything else, and a request during it would let a plugin
        // act before its declaration is known.
        if !matches!(*inner.status_tx.borrow(), RuntimeStatus::Ready) {
            return Err(format!(
                "plugin sent request {method} before completing registration"
            ));
        }
        if !(request_id.is_number() || request_id.is_string()) {
            return Err(format!("plugin request {method} has an invalid request ID"));
        }
        // Each request runs on its own task so a slow host method cannot delay the responses to
        // the host's own calls that share this reader.
        tokio::spawn(serve_request(
            Arc::clone(host_requests),
            inner.writer_tx.clone(),
            request_id,
            method,
            object.remove("params").unwrap_or(Value::Null),
        ));
        return Ok(());
    }

    if method == REGISTER_METHOD {
        if !matches!(*inner.status_tx.borrow(), RuntimeStatus::Starting) {
            return Err("plugin registered methods more than once".to_string());
        }
        let registration = parse_registration(object.get("params"))?;
        *inner.registration.write().await = registration;
        inner.status_tx.send_replace(RuntimeStatus::Ready);
        return Ok(());
    }

    if !inner.registration.read().await.emits.contains(&method) {
        return Err(format!(
            "plugin sent notification {method} without declaring it in emits"
        ));
    }
    // A closed inbound receiver means the host stopped consuming this plugin's stream; that is a
    // host-side lifecycle decision, so dropping the notification must not fail the connection.
    if let Some(inbound) = inner.inbound.lock().await.as_ref() {
        let _ = inbound.send(PluginNotification {
            method,
            params: object.remove("params").unwrap_or(Value::Null),
        });
    }
    Ok(())
}
