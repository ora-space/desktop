//! Per-actor rendezvous. Callers cannot choose a provider session or write to ACP.
use crate::{AgentRuntimeHost, AgentRuntimeManager, RuntimeError};
use ora_contracts::{
    SteerSessionRequest, SteerSessionResponse, SteeringInput, SteeringOutcome as Outcome,
    SteeringTarget,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::{Notify, watch};
use uuid::Uuid;

#[derive(Default, Clone)]
pub(crate) struct Port(Arc<Shared>);
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Notify,
}
#[derive(Default)]
struct State {
    target: Option<SteeringTarget>,
    ready: Option<Job>,
    ledger: HashMap<String, (SteeringInput, watch::Receiver<Option<Outcome>>)>,
    retired: bool,
}
pub(crate) struct Job {
    pub input: SteeringInput,
    pub reply: watch::Sender<Option<Outcome>>,
}
impl Port {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub(super) fn advertise(&self, target: Option<SteeringTarget>) {
        let mut s = self.state();
        if s.target != target {
            if let Some(job) = s.ready.take() {
                job.reply.send_replace(Some(Outcome::NotSent));
            }
            if let Some(t) = &target {
                s.ledger
                    .retain(|_, (input, _)| input.target.turn_id == t.turn_id);
            }
            s.target = target;
        }
    }
    pub(super) fn retire(&self) {
        self.state().retired = true;
    }
    pub(crate) fn retired(&self) -> bool {
        self.state().retired
    }
    pub(crate) fn take_retired(&self) -> bool {
        std::mem::take(&mut self.state().retired)
    }
    pub(super) async fn next(&self) -> Job {
        loop {
            let notified = self.0.wake.notified();
            if let Some(job) = self.state().ready.take() {
                return job;
            }
            notified.await;
        }
    }
    fn target(&self) -> Option<SteeringTarget> {
        let state = self.state();
        if state.retired
            || state.ledger.len() >= 64
            || state.ledger.values().any(|(_, rx)| rx.borrow().is_none())
        {
            return None;
        }
        state.target.clone()
    }
    fn submit(
        &self,
        input: SteeringInput,
        stopping: bool,
    ) -> Option<watch::Receiver<Option<Outcome>>> {
        if input.text.trim().is_empty()
            || input.text.encode_utf16().count() > 32000
            || Uuid::parse_str(&input.message_id).is_err()
        {
            return None;
        }
        let mut state = self.state();
        if let Some((previous, rx)) = state.ledger.get(&input.message_id) {
            return (previous == &input).then(|| rx.clone());
        }
        if stopping
            || state.retired
            || state.target.as_ref() != Some(&input.target)
            || state.ledger.len() >= 64
            || state.ledger.values().any(|(_, rx)| rx.borrow().is_none())
        {
            return None;
        }
        let (reply, rx) = watch::channel(None);
        state
            .ledger
            .insert(input.message_id.clone(), (input.clone(), rx.clone()));
        state.ready = Some(Job { input, reply });
        self.0.wake.notify_one();
        Some(rx)
    }
}
impl<H: AgentRuntimeHost> AgentRuntimeManager<H> {
    /// Query the current attempt, or wait for a submission to that exact attempt.
    pub async fn steer_session(
        &self,
        request: SteerSessionRequest,
    ) -> Result<SteerSessionResponse, RuntimeError> {
        let handle = self.lookup_actor(&ora_domain::SessionId::new(request.session_id))?;
        let stopping = handle
            .as_ref()
            .is_some_and(|h| h.turn_cancel.deadline().is_some());
        let port = handle.as_ref().map(|h| &h.steering_port);
        let outcome = if let Some(input) = request.input {
            Some(
                if let Some(mut rx) = port.and_then(|p| p.submit(input, stopping)) {
                    let _ = rx.wait_for(Option::is_some).await;
                    let value = *rx.borrow();
                    value.unwrap_or(Outcome::Unknown)
                } else {
                    Outcome::NotSent
                },
            )
        } else {
            None
        };
        Ok(SteerSessionResponse {
            target: port.filter(|_| !stopping).and_then(Port::target),
            outcome,
        })
    }
}
