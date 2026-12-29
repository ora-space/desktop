use std::sync::atomic::AtomicI64;
use std::sync::{Arc, Mutex};

use agent_client_protocol_schema::v1::CLIENT_METHOD_NAMES;
use agent_client_protocol_schema::v1::RequestId;
#[cfg(debug_assertions)]
use ora_logging::ora_trace;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::client::AcpClient;
use crate::error::AcpError;
use crate::events::{
    AcpInboundEvent, ExtensionNotification, PermissionRequest, ReadEvent, ReadOrder,
    SessionResponse,
};
use crate::frame::send_settlement_traced;
use crate::pending::{PendingRequest, PendingRequests, ResponseRequest, lock_pending};
use crate::trace::SessionTraceRegistry;
use crate::transport::{AcpMessageSource, AcpTransport};

#[cfg(debug_assertions)]
use crate::frame::trace_frame_summary;

/// Owns the ordered inbound receiver for one ACP connection.
pub struct AcpPeer<Transport> {
    pub client: AcpClient<Transport>,
    inbound: mpsc::UnboundedReceiver<ReadEvent>,
}

impl<Transport> AcpPeer<Transport>
where
    Transport: AcpTransport,
{
    /// Starts the routing task and delegates session-event flow control to the connection owner.
    pub fn spawn(messages: impl AcpMessageSource, transport: Transport) -> Self {
        let pending = Arc::new(Mutex::new(PendingRequests::default()));
        transport.track_abandoned(crate::AbandonedResponses(Arc::downgrade(&pending)));
        let transport = Arc::new(transport);
        let trace_sessions = SessionTraceRegistry::default();
        // This handoff preserves wire order. The plugin source has already reserved
        // capacity and the credit moves with the event through the session FIFO.
        let (inbound_sender, inbound) = mpsc::unbounded_channel();
        tokio::spawn(route_messages(
            messages,
            transport.clone(),
            pending.clone(),
            trace_sessions.clone(),
            inbound_sender,
        ));
        Self {
            client: AcpClient {
                transport,
                pending,
                next_request_id: Arc::new(AtomicI64::new(1)),
                trace_sessions,
            },
            inbound,
        }
    }

    /// Receives the next session event in transport order.
    pub async fn next_event(&mut self) -> Option<AcpInboundEvent> {
        self.inbound.recv().await.map(|read| read.event)
    }

    /// Splits the peer into its writer client and ordered inbound receiver.
    pub fn into_parts(self) -> (AcpClient<Transport>, mpsc::UnboundedReceiver<ReadEvent>) {
        (self.client, self.inbound)
    }
}

/// Routes decoded messages into responses, updates, and requests without blocking on consumers.
async fn route_messages<Transport>(
    mut messages: impl AcpMessageSource,
    transport: Arc<Transport>,
    pending: Arc<Mutex<PendingRequests>>,
    trace_sessions: SessionTraceRegistry,
    inbound: mpsc::UnboundedSender<ReadEvent>,
) where
    Transport: AcpTransport,
{
    let mut order = ReadOrder::default();
    let mut inbound = Inbound(inbound, None);
    while let Some(message) = messages.recv().await {
        order = order.next();
        let value = match message {
            Ok(crate::Incoming::Frame(value, credit)) => {
                inbound.1 = credit;
                value
            }
            Ok(crate::Incoming::Seal { session, route }) => {
                if inbound
                    .send(order, AcpInboundEvent::Sealed { session, route })
                    .is_err()
                {
                    lock_pending(&pending).clear();
                    return;
                }
                continue;
            }
            Err(error) => {
                let _ = inbound.send(order, AcpInboundEvent::Fatal(error));
                lock_pending(&pending).clear();
                return;
            }
        };
        #[cfg(debug_assertions)]
        {
            let (msg, jsonrpc_method, session_id) =
                trace_frame_summary(&value, "recv", &trace_sessions, Some(&pending));
            ora_trace!(
                direction = "recv",
                jsonrpc_method = %jsonrpc_method,
                session_id = %session_id,
                frame = %value,
                "{}", msg,
            );
        }
        if let Err(error) = route_frame(
            value,
            order,
            &transport,
            &pending,
            &trace_sessions,
            &mut inbound,
        )
        .await
        {
            let _ = inbound.send(order, AcpInboundEvent::Fatal(error));
            lock_pending(&pending).clear();
            return;
        }
        inbound.1.take();
    }
    let _ = inbound.send(order.next(), AcpInboundEvent::Fatal(AcpError::StreamClosed));
    // Retaining these senders would turn a known EOF into unrelated outer timeouts.
    lock_pending(&pending).clear();
}

/// Stamps every inbound event with the order of the frame it came from.
struct Inbound(mpsc::UnboundedSender<ReadEvent>, Option<crate::FrameCredit>);

impl Inbound {
    /// Hands one event to the connection owner; fails once nobody receives them any more.
    fn send(&mut self, order: ReadOrder, event: AcpInboundEvent) -> Result<(), AcpError> {
        self.0
            .send(ReadEvent {
                order,
                event,
                credit: self.1.take(),
            })
            .map_err(|_| AcpError::StreamClosed)
    }
}

/// Routes one validated JSON-RPC object and makes ambiguous shapes fatal.
async fn route_frame<Transport>(
    mut value: Value,
    order: ReadOrder,
    transport: &Arc<Transport>,
    pending: &Mutex<PendingRequests>,
    trace_sessions: &SessionTraceRegistry,
    inbound: &mut Inbound,
) -> Result<(), AcpError>
where
    Transport: AcpTransport,
{
    let object = value.as_object_mut().ok_or_else(|| {
        AcpError::InvalidFrame("batch and non-object frames are unsupported".to_string())
    })?;
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(AcpError::InvalidFrame("jsonrpc must equal 2.0".to_string()));
    }
    let method = object.remove("method");
    let id = object
        .remove("id")
        .map(serde_json::from_value::<RequestId>)
        .transpose()
        .map_err(|error| AcpError::InvalidFrame(error.to_string()))?;

    match (method.as_ref().and_then(Value::as_str), id) {
        (Some(method), Some(request_id))
            if method == CLIENT_METHOD_NAMES.session_request_permission =>
        {
            let request = serde_json::from_value(object.remove("params").unwrap_or(Value::Null))
                .map_err(|error| AcpError::InvalidFrame(error.to_string()))?;
            let credit = inbound.1.take();
            inbound.send(
                order,
                AcpInboundEvent::PermissionRequest(PermissionRequest {
                    credit,
                    request_id,
                    request,
                }),
            )
        }
        (Some(method), Some(request_id)) => {
            // ACP can grow new client methods independently. JSON-RPC requires a correlated
            // method-not-found response, while terminating here would make extensions fatal.
            let response = json!({
                "jsonrpc": "2.0",
                "id": request_id,
                "error": {
                    "code": -32601,
                    "message": format!("method not found: {method}"),
                },
            });
            send_settlement_traced(transport, trace_sessions, response).await
        }
        (Some(method), None) if method == CLIENT_METHOD_NAMES.session_update => {
            let notification =
                serde_json::from_value(object.remove("params").unwrap_or(Value::Null))
                    .map_err(|error| AcpError::InvalidFrame(error.to_string()))?;
            inbound.send(order, AcpInboundEvent::SessionUpdate(notification))
        }
        (Some(method), None) if method.starts_with('_') => inbound.send(
            order,
            AcpInboundEvent::ExtensionNotification(ExtensionNotification {
                method: method.to_string(),
                params: object.remove("params").unwrap_or(Value::Null),
            }),
        ),
        (Some(_), None) => Ok(()),
        (None, Some(request_id)) => {
            let response = if let Some(result) = object.remove("result") {
                Ok(result)
            } else if let Some(error) = object.remove("error") {
                Err(serde_json::from_value(error)
                    .map_err(|parse_error| AcpError::InvalidFrame(parse_error.to_string()))?)
            } else {
                return Err(AcpError::InvalidFrame(
                    "response has neither result nor error".to_string(),
                ));
            };
            let request = match lock_pending(pending).take_response(&request_id, &response) {
                ResponseRequest::Pending(request) => request,
                ResponseRequest::Abandoned => return Ok(()),
                ResponseRequest::Unmatched => {
                    return Err(AcpError::InvalidFrame(format!(
                        "unmatched response id {request_id}"
                    )));
                }
            };
            match request {
                PendingRequest::Direct(sender) => {
                    let _ = sender.send((order, response));
                    Ok(())
                }
                PendingRequest::Session { session_id } => {
                    // A caller may retire after correlation but before its actor
                    // dequeues the body. The body must keep its own reservation.
                    let credit = inbound.1.take();
                    inbound.send(
                        order,
                        AcpInboundEvent::SessionResponse(SessionResponse {
                            request_id,
                            session_id,
                            response,
                            credit,
                        }),
                    )
                }
            }
        }
        (None, None) => Err(AcpError::InvalidFrame(
            "frame has neither method nor id".to_string(),
        )),
    }
}
