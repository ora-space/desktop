//! The prompt actor owns both ACP replies. Hold the original terminal until the
//! correlated steering result is settled, even when the adapter answers out of order.
use super::{Attempt, Port, port::Job};
use crate::{AgentRuntimeHost, RuntimeActor, turn_cancel::TurnCancelState};
use agent_client_protocol_schema::v1::{ContentBlock, MessageId, SessionId, TextContent};
use ora_acp::{AcpClient, AcpTransport, PendingSteering, SessionResponse, SteeringReply};
use ora_contracts::{SteeringOutcome as Outcome, SteeringTarget};

pub(crate) struct Driver {
    port: Port,
    turn: String,
    pending: Option<(Job, PendingSteering)>,
    terminal: Option<SessionResponse>,
    pub(crate) sent: bool,
    disabled: bool,
}
pub(crate) enum Wake {
    Submit(Job),
    Expired,
}
impl Driver {
    pub(crate) fn new(port: Port, turn: String) -> Self {
        Self {
            port,
            turn,
            pending: None,
            terminal: None,
            sent: false,
            disabled: false,
        }
    }
    pub(crate) fn refresh(
        &self,
        attempt: &mut Option<Attempt>,
        slot: &super::AttemptSlot,
        eligible: bool,
    ) {
        if !eligible || self.disabled || self.terminal.is_some() {
            drop(attempt.take());
        } else if attempt.is_none() {
            *attempt = slot.open(true);
        }
        self.advertise(attempt.as_ref());
    }
    pub(crate) fn advertise(&self, attempt: Option<&Attempt>) {
        let target = attempt
            .filter(|_| !self.disabled && self.terminal.is_none())
            .map(|a| SteeringTarget {
                turn_id: self.turn.clone(),
                attempt_id: a.token.to_string(),
            });
        self.port.advertise(target);
    }
    pub(crate) fn terminal(&mut self) -> Option<SessionResponse> {
        if self
            .pending
            .as_ref()
            .is_some_and(|(_, p)| p.deadline() <= tokio::time::Instant::now())
        {
            self.abort();
        }
        if self.pending.is_none() {
            self.terminal.take()
        } else {
            None
        }
    }
    pub(crate) fn holding_terminal(&self) -> bool {
        self.terminal.is_some()
    }
    pub(crate) fn hold(&mut self, response: SessionResponse) {
        self.advertise(None);
        self.terminal = Some(response);
    }
    pub(crate) fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub(crate) fn matches(&self, response: &SessionResponse) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|(_, p)| p.matches_response(response))
    }
    pub(crate) async fn wait(&self) -> Wake {
        if let Some((_, p)) = &self.pending {
            tokio::time::sleep_until(p.deadline()).await;
            Wake::Expired
        } else {
            Wake::Submit(self.port.next().await)
        }
    }
    fn invalidate(&mut self) {
        self.disabled = true;
        self.advertise(None);
        self.port.retire();
    }
    pub(crate) fn abort(&mut self) {
        if let Some((job, _)) = self.pending.take() {
            self.invalidate();
            job.reply.send_replace(Some(Outcome::Unknown));
        }
    }
    pub(crate) async fn dispatch<T: AcpTransport>(
        &mut self,
        wake: Wake,
        client: &AcpClient<T>,
        session: &str,
        cancel: &TurnCancelState,
    ) {
        let Wake::Submit(job) = wake else {
            self.abort();
            return;
        };
        if cancel.deadline().is_some() || self.disabled || self.terminal.is_some() {
            job.reply.send_replace(Some(Outcome::NotSent));
            return;
        }
        let result = tokio::select! {
            biased;
            () = cancel.requested() => None,
            result = client.start_steering(SessionId::new(session.to_owned()), &job.input.text) => Some(result),
        };
        match result {
            Some(Err(error)) if crate::plugin_agent::PluginAcpTransport::not_queued(&error) => {
                job.reply.send_replace(Some(Outcome::NotSent));
            }
            Some(Ok(p)) => {
                self.sent = true;
                self.pending = Some((job, p));
            }
            _ => {
                self.sent = true;
                self.invalidate();
                job.reply.send_replace(Some(Outcome::Unknown));
            }
        }
    }
    /// True if the adapter opened an unexpected new turn and must be detached now.
    pub(crate) fn settle<H: AgentRuntimeHost>(
        &mut self,
        response: SessionResponse,
        actor: &mut RuntimeActor<H>,
        followers: &mut crate::session_followers::SessionFollowers,
    ) -> bool {
        let Some((job, p)) = self.pending.take() else {
            return false;
        };
        let reply = p.finish(response);
        let outcome = match reply {
            SteeringReply::Injected => {
                let input = job.input;
                let marker = serde_json::json!([
                    input.target.turn_id,
                    input.target.attempt_id,
                    input.message_id
                ]);
                let id = MessageId::new(format!("ora.steer.v1/{marker}"));
                let block = ContentBlock::Text(TextContent::new(input.text));
                let (result, seq) = actor
                    .recorder
                    .record_identified_prompt(std::slice::from_ref(&block), id.clone());
                actor.settle_record(result);
                if let Some(seq) = seq {
                    use agent_client_protocol_schema::v1::{ContentChunk, SessionUpdate};
                    let mut chunk = ContentChunk::new(block);
                    chunk.message_id = Some(id);
                    followers.send_event(ora_contracts::LoadSessionEvent::SessionUpdate {
                        update: SessionUpdate::UserMessageChunk(chunk),
                        recorded_at: None,
                        tool_timing: None,
                        seq: Some(seq),
                    });
                    Outcome::Injected
                } else {
                    self.disabled = true;
                    self.advertise(None);
                    Outcome::RecordFailed
                }
            }
            SteeringReply::PromptRequired => Outcome::NotSent,
            SteeringReply::Unknown | SteeringReply::StartedNewTurn => {
                self.invalidate();
                Outcome::Unknown
            }
        };
        job.reply.send_replace(Some(outcome));
        reply == SteeringReply::StartedNewTurn
    }
}
impl Drop for Driver {
    fn drop(&mut self) {
        self.advertise(None);
        self.abort();
    }
}
