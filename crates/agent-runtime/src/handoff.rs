use super::RuntimeActor;
use crate::AgentRuntimeHost;
use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use ora_history::{
    HandoffReason, pending_handoff_reason, read_session_history, read_session_history_up_to,
    render_handoff,
};
use ora_logging::{ora_debug, ora_warn};

/// Whether the current provider binding still has to be told the conversation, why it is owed,
/// and whether settling that debt is something the durable record has to remember.
///
/// A switch between agents writes `AgentSwitched` before the transcript is delivered, so an
/// interrupted delivery is still owed after a restart and its settlement writes a matching
/// delivery line (`Recorded(CrossAgentSwitch)`). A crash between a rebuilt `AgentSwitched`
/// (`from == to`) and `HandoffDelivered` likewise restarts as `Recorded(SameAgentRebuild)`.
/// A provider session Ora rebuilt under the *same* agent without an unsettled cross-agent switch
/// stays in memory until the first handoff-settling prompt is accepted (`Ephemeral`): an
/// interrupted delivery before acceptance leaves the old binding in the row so the next prompt
/// rebuilds and re-delivers on its own; once accepted and persisted to the row, the commit appends
/// `AgentSwitched` (`from == to`) followed by a single `HandoffDelivered` so rotated provider ids
/// remain traceable in history.
pub(super) enum HandoffDebt {
    /// Nothing owed: the provider behind this binding already holds the conversation.
    Settled,
    /// Owed, and an `AgentSwitched` line is waiting for its `HandoffDelivered`.
    Recorded(HandoffReason),
    /// Owed in memory only, for a provider session rebuilt under the same agent.
    Ephemeral,
}

/// The blocks to send a provider, paired with what their delivery would settle.
///
/// Building the prompt and settling the handoff are deliberately separate steps,
/// because the request between them can still fail. Nothing here acts on the
/// binding; this type only carries the decision as far as the send, where the
/// caller learns whether it may be applied.
pub(super) struct AgentPrompt {
    /// What goes on the wire, transcript included when one was injected.
    pub(super) blocks: Vec<ContentBlock>,
    /// Whether a provider accepting `blocks` brings the binding up to date.
    ///
    /// True even when the transcript rendered to nothing: a session switched
    /// before it was ever prompted has nothing to hand over and is current the
    /// moment its first prompt lands.
    pub(super) settles_handoff: bool,
    /// Number of leading handoff blocks inserted ahead of the user content.
    pub(super) prefix_len: usize,
}

/// Builds the prompt a freshly rebuilt provider session needs to inherit the conversation.
///
/// Unlike [`prompt_for_agent`], this always renders the transcript, because a rebuild is a new
/// provider session even when the old binding was already settled. The caller passes the durable
/// cutoff captured before the current prompt was recorded, so the transcript ends at the previous
/// turn and the current prompt is appended exactly once. A history that cannot be read returns `None`: retrying
/// without context would be worse than surfacing the original failure.
pub(super) fn rebuild_prompt<H: AgentRuntimeHost>(
    actor: &RuntimeActor<H>,
    prompt: &[ContentBlock],
    cutoff: u64,
) -> Option<AgentPrompt> {
    let history =
        read_session_history_up_to(&actor.sessions_root, actor.session.id.as_ref(), cutoff).ok()?;
    let reason = pending_handoff_reason(&history).unwrap_or(HandoffReason::SameAgentRebuild);
    let mut blocks = Vec::with_capacity(prompt.len() + 1);
    let mut prefix_len = 0;
    if let Some(transcript) = render_handoff(&history, reason) {
        blocks.push(ContentBlock::Text(TextContent::new(transcript)));
        prefix_len = 1;
    }
    blocks.extend_from_slice(prompt);
    Some(AgentPrompt {
        blocks,
        settles_handoff: true,
        prefix_len,
    })
}

/// Builds the provider prompt, injecting the recorded transcript only when one is owed.
pub(super) fn prompt_for_agent<H: AgentRuntimeHost>(
    actor: &RuntimeActor<H>,
    prompt: &[ContentBlock],
) -> AgentPrompt {
    let reason = match actor.handoff {
        HandoffDebt::Settled => {
            return AgentPrompt {
                blocks: prompt.to_vec(),
                settles_handoff: false,
                prefix_len: 0,
            };
        }
        HandoffDebt::Recorded(reason) => reason,
        HandoffDebt::Ephemeral => HandoffReason::SameAgentRebuild,
    };
    let history = match read_session_history(&actor.sessions_root, actor.session.id.as_ref()) {
        Ok(history) => history,
        Err(error) => {
            // Leaving the debt open is what makes a transient read failure cost a
            // retry rather than the transcript itself.
            ora_warn!(
                session_id = %actor.session.id,
                error = %error,
                "handoff transcript unreadable; retrying on the next prompt",
            );
            return AgentPrompt {
                blocks: prompt.to_vec(),
                settles_handoff: false,
                prefix_len: 0,
            };
        }
    };
    // Nothing recorded means the session was switched or rebuilt before it was ever prompted.
    let Some(transcript) = render_handoff(&history, reason) else {
        return AgentPrompt {
            blocks: prompt.to_vec(),
            settles_handoff: true,
            prefix_len: 0,
        };
    };
    ora_debug!(
        session_id = %actor.session.id,
        transcript_bytes = transcript.len(),
        "prepending recorded transcript for a new agent binding",
    );
    let mut blocks = Vec::with_capacity(prompt.len() + 1);
    blocks.push(ContentBlock::Text(TextContent::new(transcript)));
    blocks.extend_from_slice(prompt);
    AgentPrompt {
        blocks,
        settles_handoff: true,
        prefix_len: 1,
    }
}
