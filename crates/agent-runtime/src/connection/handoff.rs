//! Cooperative handoff for ordered session traffic sharing a single connection.

use super::AgentAcpClient;
use crate::routing::{RouteRegistry, SessionEvent};
use agent_client_protocol_schema::v1::SessionId;
use ora_acp::{AcpInboundEvent, ReadEvent};
use ora_logging::ora_warn;

// Amortize runtime scheduling only when the work is spread across actors. A
// larger quantum also delays input decoding and can starve a hot receiver.
const QUANTUM: usize = 4;

#[derive(Default)]
pub(super) struct TurnHandoff {
    recent: [Option<SessionId>; QUANTUM - 1],
    turns: usize,
}

impl TurnHandoff {
    /// Preserve per-update yields for a hot actor, including alternating short
    /// cycles. Keep the recent IDs across yields so consecutive turns from one
    /// session never degenerate into batches of two.
    pub(super) fn due(&mut self, id: SessionId) -> bool {
        let repeated = self.recent.iter().flatten().any(|seen| seen == &id);
        self.recent.rotate_right(1);
        self.recent[0] = Some(id);
        self.turns += 1;
        if repeated || self.turns == QUANTUM {
            self.turns = 0;
            return true;
        }
        false
    }
}

/// A turn update may yield to its actor. Control frames never yield or wait for stdin capacity.
pub(super) enum GenerationEvent {
    TurnUpdate(agent_client_protocol_schema::v1::SessionId),
    Continue,
    Failed,
}

/// Routes one complete peer event without waiting for a session or the stdin writer to drain.
pub(super) async fn route_generation_event(
    client: &AgentAcpClient,
    budget: Option<&crate::ingress::Budget>,
    routes: &RouteRegistry,
    subagent_updates: &mut crate::subagent_update::SubagentUpdateTranslator,
    ReadEvent {
        order,
        event,
        credit,
    }: ReadEvent,
) -> GenerationEvent {
    let update = match event {
        AcpInboundEvent::Sealed { session, route } => {
            routes.seal(&session, route);
            return GenerationEvent::Continue;
        }
        AcpInboundEvent::SessionUpdate(update) => update,
        AcpInboundEvent::ExtensionNotification(extension) => {
            let Some(update) = subagent_updates.translate(extension) else {
                return GenerationEvent::Continue;
            };
            update
        }
        AcpInboundEvent::PermissionRequest(permission) => {
            let route = permission.credit.as_ref().map(|c| c.route);
            let permission = SessionEvent::Permission(permission);
            if let Err(orphan) = routes.route_reserved(permission, order, route) {
                crate::events::settle_idle_event(client, *orphan).await;
            }
            return GenerationEvent::Continue;
        }
        AcpInboundEvent::SessionResponse(response) => {
            let route = response.route();
            let _ = routes.route_reserved(SessionEvent::Response(response), order, route);
            return GenerationEvent::Continue;
        }
        AcpInboundEvent::Fatal(error) => {
            ora_warn!(error = %error, "agent ACP connection failed");
            return GenerationEvent::Failed;
        }
    };
    if let (Some(budget), Some(credit)) = (budget, &credit)
        && !budget.current(credit.route)
    {
        return GenerationEvent::Continue;
    }
    let session_id = update.session_id.clone();
    let event = SessionEvent::Update(update, crate::routing::Arrival::new(credit));
    let turn = crate::events::is_turn_traffic(&event);
    if routes.route_read_event(event, order).is_ok() && turn {
        GenerationEvent::TurnUpdate(session_id)
    } else {
        GenerationEvent::Continue
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// Interleaving a neighbor must not hide a hot actor from the handoff.
    #[test]
    fn short_cycles_yield_on_every_repeat() {
        let mut handoff = TurnHandoff::default();
        assert_eq!(
            ["a", "a", "a", "b", "a", "b", "c", "a"].map(|id| handoff.due(SessionId::new(id))),
            [false, true, true, false, true, true, false, true]
        );
    }

    /// Even when all sessions are distinct a ready stream must yield periodically.
    #[test]
    fn distinct_turns_share_a_bounded_quantum() {
        let mut handoff = TurnHandoff::default();
        assert_eq!(
            ["a", "b", "c", "d", "e", "f", "g", "h"].map(|id| handoff.due(SessionId::new(id))),
            [false, false, false, true, false, false, false, true]
        );
    }
}
