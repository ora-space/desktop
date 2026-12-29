//! Control traffic has independent capacity but uses the ordered data stream.
use super::{Budget, Usage};
use agent_client_protocol_schema::v1::{
    AGENT_METHOD_NAMES, CLIENT_METHOD_NAMES, RequestId, RequestPermissionOutcome,
    RequestPermissionResponse,
};
use ora_acp::{AcpError, FrameCredit, Incoming};
use serde_json::{Value, json};
use std::collections::HashMap;
use tokio::sync::mpsc::UnboundedSender;

// Trial limits. Reserve a FIFO cell for every possible outstanding control.
const RESPONSES: usize = 512;
const RESPONSE_BYTES: usize = 64 * 1024 * 1024;
const PERMISSIONS: Usage = Usage {
    count: 256,
    bytes: 16 * 1024 * 1024,
};
pub(super) const RESERVED: usize = RESPONSES + PERMISSIONS.count;

#[derive(Default, Debug)]
pub(super) struct Control {
    responses: HashMap<RequestId, Response>,
    used: usize,
    permissions: HashMap<RequestId, (u64, usize)>,
    usage: HashMap<u64, Usage>,
}

#[derive(Debug)]
struct Response {
    turn: Option<(String, u64)>,
    bytes: usize,
}

#[derive(Debug)]
struct Slot(Budget, RequestId);

impl Drop for Slot {
    /// All exits, including write failure and abandonment, return the same slot.
    fn drop(&mut self) {
        let mut ledger = self.0.lock();
        if let Some(response) = ledger.control.responses.remove(&self.1) {
            ledger.control.used -= response.bytes;
        }
    }
}

impl Budget {
    /// Reserve count before writing. Charge response bytes when the actual size is known.
    pub(crate) fn reserve(
        &self,
        id: &RequestId,
        method: &str,
        session: Option<&str>,
    ) -> Result<FrameCredit, AcpError> {
        let mut ledger = self.lock();
        if ledger.control.responses.len() >= RESPONSES {
            return Err(AcpError::Io(std::io::Error::other(
                "ACP response capacity exhausted",
            )));
        }
        let turn = session
            .filter(|_| method == AGENT_METHOD_NAMES.session_prompt)
            .and_then(|name| ledger.ids.get(name).map(|key| (name.to_owned(), *key)));
        ledger
            .control
            .responses
            .insert(id.clone(), Response { turn, bytes: 0 });
        Ok(FrameCredit::new(0, Slot(self.clone(), id.clone())))
    }

    /// A permission remains pending until its reply is offered to the reserved writer.
    pub(crate) fn settled(&self, message: &Value) {
        let Some(id) = message
            .get("id")
            .and_then(|id| serde_json::from_value::<RequestId>(id.clone()).ok())
        else {
            return;
        };
        let mut ledger = self.lock();
        if let Some((key, bytes)) = ledger.control.permissions.remove(&id) {
            let usage = ledger
                .control
                .usage
                .get_mut(&key)
                .expect("charged permission");
            *usage = *usage - Usage { count: 1, bytes };
            if usage.count == 0 {
                ledger.control.usage.remove(&key);
            }
        }
    }

    /// Only rejected requests need a direct reply from the reader. Accepted
    /// permission requests and responses stay behind all preceding updates.
    pub(crate) fn control(
        &self,
        tx: &UnboundedSender<Incoming>,
        value: Value,
        bytes: usize,
    ) -> Option<Value> {
        let Ok(id) = serde_json::from_value::<RequestId>(value["id"].clone()) else {
            let _ = tx.send(Incoming::Frame(value, None));
            return None;
        };
        let mut ledger = self.lock();
        if let Some(method) = value.get("method").and_then(Value::as_str) {
            if method != CLIENT_METHOD_NAMES.session_request_permission {
                return Some(
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":format!("method not found: {method}")}}),
                );
            }
            let name = value.pointer("/params/sessionId").and_then(Value::as_str);
            let route = name.and_then(|name| ledger.ids.get(name).copied().map(|key| (name, key)));
            if let Some((name, key)) = route
                && ledger.lanes[&key].registered
                && !ledger.lanes[&key].sealed
            {
                let usage = ledger.control.usage.get(&key).copied().unwrap_or_default()
                    + Usage { count: 1, bytes };
                if usage.fits(PERMISSIONS) && !ledger.control.permissions.contains_key(&id) {
                    ledger.control.permissions.insert(id, (key, bytes));
                    ledger.control.usage.insert(key, usage);
                    drop(ledger);
                    let _ = tx.send(Incoming::Frame(value, None));
                    return None;
                }
                ledger.lanes.get_mut(&key).unwrap().sealed = true;
                let _ = tx.send(Incoming::Seal {
                    session: name.to_owned(),
                    route: key,
                });
            }
            return Some(
                json!({"jsonrpc":"2.0","id":id,"result":RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled)}),
            );
        }
        let used = ledger.control.used;
        if let Some(response) = ledger.control.responses.get_mut(&id)
            && response.bytes == 0
        {
            if bytes > ora_plugin_protocol::MAX_FRAME_LENGTH || used + bytes > RESPONSE_BYTES {
                if let Some((name, key)) = response.turn.clone()
                    && let Some(lane) = ledger.lanes.get_mut(&key)
                    && !lane.sealed
                    && !lane.retired
                {
                    lane.sealed = true;
                    let _ = tx.send(Incoming::Seal {
                        session: name,
                        route: key,
                    });
                }
                // Retain correlation but release the large body here.
                let _=tx.send(Incoming::Frame(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":"ACP response capacity exhausted"}}),None));
                return None;
            }
            response.bytes = bytes;
            ledger.control.used += bytes;
        }
        // The peer owns protocol classification of late or unmatched IDs.
        drop(ledger);
        let _ = tx.send(Incoming::Frame(value, None));
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use tokio::sync::mpsc;

    /// Response saturation is local. A returned reservation is immediately reusable.
    #[test]
    fn response_slots_are_bounded_and_reusable() {
        let budget = Budget::default();
        let mut slots = (0..RESPONSES)
            .map(|n| {
                budget
                    .reserve(&RequestId::Number(n as i64), "initialize", None)
                    .unwrap()
            })
            .collect::<Vec<_>>();
        let next = RequestId::Number(RESPONSES as i64);
        assert!(budget.reserve(&next, "initialize", None).is_err());
        slots.pop();
        drop(budget.reserve(&next, "initialize", None).unwrap());
        drop(slots);
        assert!(budget.lock().control.responses.is_empty());
    }

    /// Unrelated responses retain their own charges when a prompt would cross the aggregate.
    #[test]
    fn oversized_prompt_preserves_neighbors_and_fifo() {
        let budget = Budget::default();
        let route = budget.register("hot", false).unwrap();
        let _other = budget.register("other", false).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut slots = Vec::new();
        for id in 0..4 {
            slots.push(
                budget
                    .reserve(&RequestId::Number(id), "initialize", None)
                    .unwrap(),
            );
            budget.control(
                &tx,
                json!({"jsonrpc":"2.0","id":id,"result":{}}),
                RESPONSE_BYTES / 4,
            );
            assert!(matches!(rx.try_recv(), Ok(Incoming::Frame(_, None))));
        }
        let _slot = budget
            .reserve(
                &RequestId::Number(8),
                AGENT_METHOD_NAMES.session_prompt,
                Some("hot"),
            )
            .unwrap();
        budget.control(&tx, json!({"jsonrpc":"2.0","id":8,"result":{}}), 64);
        assert!(matches!(rx.try_recv(),Ok(Incoming::Seal{route:key,..}) if key==route.key));
        let Incoming::Frame(error, None) = rx.try_recv().unwrap() else {
            panic!("missing request failure")
        };
        assert_eq!(error["error"]["code"], -32603);
        assert_eq!(budget.lock().control.used, RESPONSE_BYTES);
        drop(slots);
        assert_eq!(budget.lock().control.used, 0);
        assert!(
            budget
                .admit(super::super::tests::update("other"), 64)
                .is_some()
        );
    }

    /// A permission that does not fit must receive a cancellation, including after sealing.
    #[test]
    fn permission_bytes_last_until_settlement() {
        let budget = Budget::default();
        let route = budget.register("hot", false).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let permission = |id: i64| json!({"jsonrpc":"2.0","id":id,"method":CLIENT_METHOD_NAMES.session_request_permission,"params":{"sessionId":"hot"}});
        assert!(
            budget
                .control(&tx, permission(1), PERMISSIONS.bytes)
                .is_none()
        );
        assert!(matches!(rx.try_recv(), Ok(Incoming::Frame(_, None))));
        for id in [2, 3] {
            let reply = budget.control(&tx, permission(id), 128).unwrap();
            assert_eq!(reply["result"]["outcome"]["outcome"], "cancelled");
        }
        assert!(matches!(rx.try_recv(),Ok(Incoming::Seal{route:key,..}) if key==route.key));
        assert!(rx.try_recv().is_err());
        budget.settled(&json!({"id":1}));
        assert!(budget.lock().control.usage.is_empty());
    }
}
