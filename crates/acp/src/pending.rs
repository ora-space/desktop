use agent_client_protocol_schema::v1::Error as RpcError;
use agent_client_protocol_schema::v1::RequestId;
use agent_client_protocol_schema::v1::SessionId;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};
use tokio::sync::{oneshot, watch};

use crate::events::ReadOrder;

// Bound per-connection stale-id memory; responses older than this window are protocol failures.
const ABANDONED_REQUEST_CAPACITY: usize = 256;

pub(super) type PendingResponse = Result<Value, RpcError>;

/// A direct response together with the order its frame was read in.
pub(super) type DirectResponse = (ReadOrder, PendingResponse);

pub(super) enum PendingRequest {
    Direct(oneshot::Sender<DirectResponse>),
    Session { session_id: SessionId },
}

pub(super) enum ResponseRequest {
    Pending(PendingRequest),
    Abandoned,
    Unmatched,
}

/// Evidence from the exact request correlation, independent of the actor consuming its stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseObservation {
    Pending,
    Abandoned,
    Confirmed,
}

struct ResponseObserver {
    state: watch::Sender<ResponseObservation>,
    valid: fn(&PendingResponse) -> bool,
}

/// Keeps active correlation entries separate from bounded abandoned-request tombstones.
#[derive(Default)]
pub(super) struct PendingRequests {
    active: HashMap<RequestId, PendingRequest>,
    abandoned: VecDeque<RequestId>,
    observers: HashMap<RequestId, ResponseObserver>,
}

/// Read-only access to request retirement, with optional cancellation observation.
#[derive(Clone, Debug)]
pub struct AbandonedResponses(pub(super) std::sync::Weak<Mutex<PendingRequests>>);

impl AbandonedResponses {
    /// Preserve protocol validation and observers without retaining a late body.
    pub fn discard(&self, id: &RequestId, frame: &mut Value) -> bool {
        let Some(pending) = self.0.upgrade() else {
            return false;
        };
        let mut pending = lock_pending(&pending);
        if pending.active.contains_key(id)
            || !(pending.abandoned.contains(id) || pending.observers.contains_key(id))
        {
            return false;
        }
        let response = if let Some(result) = frame.get_mut("result") {
            Ok(result.take())
        } else if let Some(error) = frame.get_mut("error") {
            let Ok(parsed) = serde_json::from_value(error.take()) else {
                return false;
            };
            Err(parsed)
        } else {
            return false;
        };
        matches!(
            pending.take_response(id, &response),
            ResponseRequest::Abandoned
        )
    }
}

impl PendingRequests {
    /// Observers survive caller abandonment and the bounded correlation tombstone window.
    pub(super) fn observe(
        &mut self,
        id: RequestId,
        valid: fn(&PendingResponse) -> bool,
    ) -> watch::Receiver<ResponseObservation> {
        let (state, observer) = watch::channel(ResponseObservation::Pending);
        self.observers.insert(id, ResponseObserver { state, valid });
        observer
    }

    /// Registers one request until its response is observed or the caller abandons it.
    pub(super) fn insert(&mut self, request_id: RequestId, request: PendingRequest) {
        self.active.insert(request_id, request);
    }

    /// Removes a request that could not be written and therefore cannot produce a valid response.
    pub(super) fn remove_active(&mut self, request_id: &RequestId) {
        self.active.remove(request_id);
        if let Some(observer) = self.observers.remove(request_id) {
            observer.state.send_replace(ResponseObservation::Abandoned);
        }
    }

    /// Retires a request while retaining enough identity to recognize its late response.
    pub(super) fn abandon(&mut self, request_id: &RequestId) {
        if self.active.remove(request_id).is_none() {
            return;
        }
        if self.abandoned.len() == ABANDONED_REQUEST_CAPACITY {
            self.abandoned.pop_front();
        }
        self.abandoned.push_back(request_id.clone());
        if let Some(observer) = self.observers.get(request_id) {
            observer.state.send_replace(ResponseObservation::Abandoned);
        }
    }

    /// Distinguishes active, explicitly abandoned, and genuinely unknown response ids.
    pub(super) fn take_response(
        &mut self,
        request_id: &RequestId,
        response: &PendingResponse,
    ) -> ResponseRequest {
        let observed = if let Some(observer) = self.observers.remove(request_id) {
            observer.state.send_replace(if (observer.valid)(response) {
                ResponseObservation::Confirmed
            } else {
                ResponseObservation::Abandoned
            });
            true
        } else {
            false
        };
        if let Some(request) = self.active.remove(request_id) {
            ResponseRequest::Pending(request)
        } else if observed || self.abandoned.contains(request_id) {
            ResponseRequest::Abandoned
        } else {
            ResponseRequest::Unmatched
        }
    }

    /// Returns the provider session associated with an active ordered response for debug tracing.
    #[cfg(debug_assertions)]
    pub(super) fn session_id(&self, request_id: &RequestId) -> Option<&SessionId> {
        match self.active.get(request_id) {
            Some(PendingRequest::Session { session_id }) => Some(session_id),
            Some(PendingRequest::Direct(_)) | None => None,
        }
    }

    /// Releases active senders and retired ids when the connection generation ends.
    pub(super) fn clear(&mut self) {
        self.active.clear();
        self.abandoned.clear();
        for observer in self.observers.drain().map(|(_, observer)| observer) {
            observer.state.send_replace(ResponseObservation::Abandoned);
        }
    }
}

/// Recovers a poisoned pending registry so correlation can continue after a panic.
pub(super) fn lock_pending(
    pending: &Mutex<PendingRequests>,
) -> std::sync::MutexGuard<'_, PendingRequests> {
    pending.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod observation_tests {
    use super::*;

    /// An abandoned prompt's exact late response remains observable even after normal abandoned
    /// correlation ids have rolled out of the bounded tombstone set.
    #[test]
    fn terminal_observer_survives_abandonment_and_tombstone_eviction() {
        let mut pending = PendingRequests::default();
        let id = RequestId::Number(1);
        pending.insert(
            id.clone(),
            PendingRequest::Session {
                session_id: SessionId::new("session"),
            },
        );
        let observer = pending.observe(id.clone(), Result::is_ok);
        pending.abandon(&id);
        assert_eq!(*observer.borrow(), ResponseObservation::Abandoned);
        for next in 2..=(ABANDONED_REQUEST_CAPACITY as i64 + 2) {
            let next = RequestId::Number(next);
            pending.insert(
                next.clone(),
                PendingRequest::Session {
                    session_id: SessionId::new("session"),
                },
            );
            pending.abandon(&next);
        }
        assert!(matches!(
            pending.take_response(&id, &Ok(Value::Null)),
            ResponseRequest::Abandoned
        ));
        assert_eq!(*observer.borrow(), ResponseObservation::Confirmed);
    }

    /// Clearing response routing or receiving an unrecognized typed result cannot prove stop.
    #[test]
    fn lost_or_invalid_response_keeps_observation_unconfirmed() {
        let mut pending = PendingRequests::default();
        let id = RequestId::Number(1);
        let observer = pending.observe(id.clone(), |_| false);
        assert!(matches!(
            pending.take_response(&id, &Ok(Value::Null)),
            ResponseRequest::Abandoned
        ));
        assert_eq!(*observer.borrow(), ResponseObservation::Abandoned);
        let observer = pending.observe(RequestId::Number(2), Result::is_ok);
        pending.clear();
        assert_eq!(*observer.borrow(), ResponseObservation::Abandoned);
    }
}
