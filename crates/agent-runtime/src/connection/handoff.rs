//! Cooperative handoff for ordered session traffic sharing a single connection.

use agent_client_protocol_schema::v1::SessionId;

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
