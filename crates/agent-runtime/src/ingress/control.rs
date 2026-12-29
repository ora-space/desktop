//! Control traffic has independent capacity but uses the ordered data stream.
use super::{Budget, Usage};
use agent_client_protocol_schema::v1::{
    AGENT_METHOD_NAMES, CLIENT_METHOD_NAMES, RequestId, RequestPermissionOutcome,
    RequestPermissionResponse,
};
use ora_acp::{AcpError, FrameCredit, Incoming};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use tokio::sync::mpsc::UnboundedSender;

// Allow three maximum response bodies. Reserve FIFO cells separately from updates.
const RESPONSES: usize = 384;
const RESPONSE_BYTES: usize = 48 * 1024 * 1024;
const PERMISSIONS: Usage = Usage {
    count: 256,
    bytes: 16 * 1024 * 1024,
};
// A stalled writer or a succession of retired routes must not retain an
// independent allowance per historical ID.
const ALL_PERMISSIONS: Usage = Usage {
    count: 2048,
    bytes: 64 * 1024 * 1024,
};
pub(super) const RESERVED: usize = RESPONSES + PERMISSIONS.count;

#[derive(Default, Debug)]
pub(super) struct Control {
    responses: HashMap<RequestId, Response>,
    used: usize,
    abandoned: Option<ora_acp::AbandonedResponses>,
    exceptional: Usage,
    fatal: bool,
    outstanding: Usage,
    serial: u64,
    cancel: Option<Cancel>,
    permissions: HashMap<RequestId, (u64, usize, u64)>,
    usage: HashMap<u64, Usage>,
}

#[derive(Clone)]
struct Cancel(Arc<dyn Fn(Value) + Send + Sync>);

impl std::fmt::Debug for Cancel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cancel")
    }
}

#[derive(Debug)]
struct PendingPermission(Budget, RequestId, u64);

impl Drop for PendingPermission {
    /// An unread request must still get an answer on the reserved writer.
    fn drop(&mut self) {
        if let Some(Cancel(send)) = self.0.release_permission(&self.1, Some(self.2)) {
            send(
                json!({"jsonrpc":"2.0","id":self.1,"result":RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled)}),
            );
        }
    }
}

#[derive(Debug)]
struct Response {
    slot: Weak<Slot>,
    route: u64,
    creating: bool,
    received: bool,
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

#[derive(Debug)]
struct Exceptional(Budget, Usage);

impl Drop for Exceptional {
    /// The peer has classified this uncorrelated response or malformed input.
    fn drop(&mut self) {
        let mut ledger = self.0.lock();
        ledger.control.exceptional = ledger.control.exceptional - self.1;
    }
}

impl Control {
    /// An idle route cannot be reclaimed with unanswered work on either side.
    pub(super) fn busy(&self, key: u64) -> bool {
        self.usage.contains_key(&key)
            || self
                .responses
                .values()
                .any(|response| response.route == key)
    }
}

impl Budget {
    /// Share the peer's exact retirement records without a second tombstone list.
    pub(crate) fn track_abandoned(&self, responses: ora_acp::AbandonedResponses) {
        self.lock().control.abandoned = Some(responses);
    }

    /// Preserve the peer's abandoned-request tracking and validation. A flood
    /// without reservations can queue at most one extra fatal marker.
    pub(crate) fn exceptional(&self, value: Value, bytes: usize) -> Option<Incoming> {
        let mut ledger = self.lock();
        let control = &mut ledger.control;
        if control.fatal {
            return None;
        }
        let charge = Usage { count: 1, bytes };
        let next = control.exceptional + charge;
        if !next.fits(Usage {
            count: RESPONSES,
            bytes: ora_plugin_protocol::MAX_FRAME_LENGTH,
        }) {
            control.fatal = true;
            return Some(Incoming::Frame(Value::Null, None));
        }
        control.exceptional = next;
        Some(Incoming::Frame(
            value,
            Some(FrameCredit::new(0, Exceptional(self.clone(), charge))),
        ))
    }

    /// Reserve count before writing. Charge response bytes when the actual size is known.
    pub(crate) fn reserve(
        &self,
        id: &RequestId,
        method: &str,
        session: Option<&str>,
    ) -> Result<FrameCredit, AcpError> {
        let mut ledger = self.lock();
        if ledger.control.responses.len() >= RESPONSES || ledger.control.responses.contains_key(id)
        {
            return Err(AcpError::Io(std::io::Error::other(
                "ACP response capacity exhausted",
            )));
        }
        let route = session
            .and_then(|name| ledger.ids.get(name).copied())
            .unwrap_or_default();
        let turn = session
            .filter(|_| method == AGENT_METHOD_NAMES.session_prompt)
            .and_then(|name| ledger.ids.get(name).map(|key| (name.to_owned(), *key)));
        let slot = Arc::new(Slot(self.clone(), id.clone()));
        ledger.control.responses.insert(
            id.clone(),
            Response {
                slot: Arc::downgrade(&slot),
                route,
                creating: method == AGENT_METHOD_NAMES.session_new,
                received: false,
                turn,
                bytes: 0,
            },
        );
        Ok(FrameCredit::new(0, slot))
    }

    /// Install a sender which does not keep the plugin generation alive.
    pub(crate) fn on_abandoned_permission(&self, send: impl Fn(Value) + Send + Sync + 'static) {
        self.lock().control.cancel = Some(Cancel(Arc::new(send)));
    }

    /// Release exactly once, even when an old guard outlives a reused request ID.
    fn release_permission(&self, id: &RequestId, serial: Option<u64>) -> Option<Cancel> {
        let mut ledger = self.lock();
        let control = &mut ledger.control;
        let &(key, bytes, owner) = control.permissions.get(id)?;
        if serial.is_some_and(|expected| expected != owner) {
            return None;
        }
        control.permissions.remove(id);
        control.outstanding = control.outstanding - Usage { count: 1, bytes };
        let usage = control.usage.get_mut(&key)?;
        *usage = *usage - Usage { count: 1, bytes };
        if usage.count == 0 {
            control.usage.remove(&key);
        }
        control.cancel.clone()
    }

    /// The ordinary settlement path takes responsibility from the frame.
    pub(crate) fn settled(&self, message: &Value) {
        if let Some(id) = message
            .get("id")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
        {
            self.release_permission(&id, None);
        }
    }

    /// Only rejected requests need a direct reply from the reader. Accepted
    /// permission requests and responses stay behind all preceding updates.
    pub(crate) fn control(
        &self,
        tx: &UnboundedSender<Incoming>,
        mut value: Value,
        bytes: usize,
    ) -> Option<Value> {
        let Ok(id) = serde_json::from_value::<RequestId>(value["id"].clone()) else {
            if let Some(frame) = self.exceptional(value, bytes) {
                let _ = tx.send(frame);
            }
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
                let outstanding = ledger.control.outstanding + Usage { count: 1, bytes };
                if usage.fits(PERMISSIONS)
                    && outstanding.fits(ALL_PERMISSIONS)
                    && !ledger.control.permissions.contains_key(&id)
                {
                    ledger.control.outstanding = outstanding;
                    ledger.control.serial += 1;
                    let serial = ledger.control.serial;
                    ledger
                        .control
                        .permissions
                        .insert(id.clone(), (key, bytes, serial));
                    ledger.control.usage.insert(key, usage);
                    drop(ledger);
                    let _ = tx.send(Incoming::Frame(
                        value,
                        Some(FrameCredit::new(
                            key,
                            PendingPermission(self.clone(), id, serial),
                        )),
                    ));
                    return None;
                }
                // Exhausting the generation allowance cancels this request
                // without penalizing a route still within its own allowance.
                if !usage.fits(PERMISSIONS)
                    && let Some(lane) = ledger.lanes.get_mut(&key)
                {
                    lane.sealed = true;
                    let _ = tx.send(Incoming::Seal {
                        session: name.to_owned(),
                        route: key,
                    });
                }
            }
            return Some(
                json!({"jsonrpc":"2.0","id":id,"result":RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled)}),
            );
        }
        let used = ledger.control.used;
        let Some((response, slot)) = ledger
            .control
            .responses
            .get_mut(&id)
            .filter(|r| !r.received)
            .and_then(|r| r.slot.upgrade().map(|slot| (r, slot)))
        else {
            let abandoned = ledger.control.abandoned.clone();
            drop(ledger);
            if abandoned.is_some_and(|records| records.discard(&id, &mut value)) {
                return None;
            }
            if let Some(frame) = self.exceptional(value, bytes) {
                let _ = tx.send(frame);
            }
            return None;
        };
        let route = response.route;
        response.received = true;
        let frame = if bytes > ora_plugin_protocol::MAX_FRAME_LENGTH
            || used + bytes > RESPONSE_BYTES
        {
            let creating = response.creating;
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
            if creating
                && let Some(name) = value.pointer("/result/sessionId").and_then(Value::as_str)
            {
                // Retain only the identity for the setup owner's release guard.
                // The poisoned prefix prevents opening this as a successful route.
                ledger
                    .invalid
                    .insert(name.to_owned(), super::Invalidation::MissingPrefix);
                if let Some(key) = ledger.ids.get(name).copied()
                    && let Some(lane) = ledger.lanes.get_mut(&key)
                    && !lane.registered
                {
                    lane.sealed = true;
                }
                json!({"jsonrpc":"2.0","id":id,"result":{"sessionId":name}})
            } else {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":"ACP response capacity exhausted"}})
            }
        } else {
            response.bytes = bytes;
            ledger.control.used += bytes;
            value
        };
        drop(ledger);
        // An abandoned caller cannot free bytes while its body is still queued.
        let _ = tx.send(Incoming::Frame(frame, Some(FrameCredit::new(route, slot))));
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
        let mut held = Vec::new();
        for id in 0..4 {
            slots.push(
                budget
                    .reserve(&RequestId::Number(id), "initialize", None)
                    .unwrap(),
            );
            let mut answer = json!({"jsonrpc":"2.0","id":id,"result":""});
            let overhead = serde_json::to_vec(&answer).unwrap().len() + 1;
            answer["result"] = Value::String("r".repeat(RESPONSE_BYTES / 4 - overhead));
            let bytes = serde_json::to_vec(&answer).unwrap().len() + 1;
            budget.control(&tx, answer, bytes);
            held.push(rx.try_recv().unwrap());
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
        let Incoming::Frame(error, Some(_)) = rx.try_recv().unwrap() else {
            panic!("missing request failure")
        };
        assert_eq!(error["error"]["code"], -32603);
        assert_eq!(budget.lock().control.used, RESPONSE_BYTES);
        drop((slots, held));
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
        let held = rx.try_recv().unwrap();
        assert!(matches!(&held, Incoming::Frame(_, Some(_))));
        for id in [2, 3] {
            let reply = budget.control(&tx, permission(id), 128).unwrap();
            assert_eq!(reply["result"]["outcome"]["outcome"], "cancelled");
        }
        assert!(matches!(rx.try_recv(),Ok(Incoming::Seal{route:key,..}) if key==route.key));
        assert!(rx.try_recv().is_err());
        budget.settled(&json!({"id":1}));
        drop(held);
        assert!(budget.lock().control.usage.is_empty());
        assert_eq!(budget.lock().control.outstanding, Usage::default());
    }

    /// A caller can disappear before the peer consumes its reply.
    #[test]
    fn abandoned_body_still_owns_capacity() {
        let budget = Budget::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let slot = budget
            .reserve(&RequestId::Number(4), "initialize", None)
            .unwrap();
        budget.control(&tx, json!({"jsonrpc":"2.0","id":4,"result":{}}), 512);
        drop(slot);
        assert_eq!(budget.lock().control.used, 512);
        drop(rx.try_recv().unwrap());
        assert_eq!(budget.lock().control.used, 0);
        assert!(budget.lock().control.responses.is_empty());
    }

    /// A rejected creation still identifies the provider session to release.
    #[test]
    fn excess_creation_is_cleanup_only() {
        let budget = Budget::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let _slot = budget
            .reserve(&RequestId::Number(5), AGENT_METHOD_NAMES.session_new, None)
            .unwrap();
        budget.control(
            &tx,
            json!({"jsonrpc":"2.0","id":5,"result":{"sessionId":"cleanup","configOptions":[]}}),
            RESPONSE_BYTES + 1,
        );
        let Incoming::Frame(answer, _) = rx.try_recv().unwrap() else {
            panic!("missing cleanup")
        };
        assert_eq!(answer["result"], json!({"sessionId":"cleanup"}));
        assert!(budget.register("cleanup", true).is_err());
        assert!(budget.register("healthy", true).is_ok());
    }

    /// Retiring and replacing a route cannot grow the generation's control pool.
    #[test]
    fn replaced_permissions_share_the_generation_ceiling() {
        let budget = Budget::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut held = Vec::new();
        let limit = ALL_PERMISSIONS.bytes / PERMISSIONS.bytes;
        for id in 0..=limit {
            let _route = budget.register("hot", false).unwrap();
            let value = json!({"jsonrpc":"2.0","id":id,"method":CLIENT_METHOD_NAMES.session_request_permission,"params":{"sessionId":"hot"}});
            let answer = budget.control(&tx, value, PERMISSIONS.bytes);
            if id == limit {
                assert_eq!(answer.unwrap()["result"]["outcome"]["outcome"], "cancelled");
                assert!(rx.try_recv().is_err());
                assert!(
                    budget
                        .admit(super::super::tests::update("hot"), 64)
                        .is_some()
                );
            } else {
                assert!(answer.is_none());
                held.push(rx.try_recv().unwrap());
            }
        }
        assert_eq!(
            budget.lock().control.outstanding.bytes,
            ALL_PERMISSIONS.bytes
        );
        for id in 0..limit {
            budget.settled(&json!({"id":id}));
        }
        assert_eq!(budget.lock().control.outstanding, Usage::default());
    }

    /// Dropping an unread permission cancels once, even after the route retires.
    #[test]
    fn unread_permissions_return_capacity_and_cancel_only_their_own_id() {
        let budget = Budget::default();
        let (answers, mut replies) = mpsc::unbounded_channel();
        budget.on_abandoned_permission(move |reply| answers.send(reply).unwrap());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let route = budget.register("old", false).unwrap();
        let request = json!({"jsonrpc":"2.0","id":55,"method":CLIENT_METHOD_NAMES.session_request_permission,"params":{"sessionId":"old"}});
        budget.control(&tx, request.clone(), 512);
        let answered = rx.try_recv().unwrap();
        budget.settled(&json!({"id":55}));
        budget.control(&tx, request, 512);
        drop((route, answered));
        assert!(replies.try_recv().is_err());
        assert_eq!(budget.lock().control.outstanding.count, 1);
        drop(rx);
        let reply = replies.try_recv().unwrap();
        assert_eq!(reply["id"], 55);
        assert_eq!(reply["result"]["outcome"]["outcome"], "cancelled");
        assert!(replies.try_recv().is_err());
        assert_eq!(budget.lock().control.outstanding, Usage::default());
    }

    /// Unmatched traffic preserves the prefix and emits just one fatal marker.
    #[test]
    fn unmatched_input_cannot_grow_unchecked() {
        let budget = Budget::default();
        let frame = budget
            .exceptional(json!({"id":42}), ora_plugin_protocol::MAX_FRAME_LENGTH)
            .unwrap();
        assert!(matches!(
            budget.exceptional(json!({}), 1),
            Some(Incoming::Frame(Value::Null, None))
        ));
        drop(frame);
        assert_eq!(budget.lock().control.exceptional, Usage::default());
        assert!(budget.exceptional(json!({}), 1).is_none());
    }
}
