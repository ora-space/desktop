use crate::metadata::child_source_id;
use crate::reader::{HistoryIntegrity, SessionHistory};
use crate::record::HistoryRecord;
use agent_client_protocol_schema::v1::ContentBlock;
use agent_client_protocol_schema::v1::SessionUpdate;
use agent_client_protocol_schema::v1::StopReason;
use agent_client_protocol_schema::v1::ToolCallStatus;
use ora_domain::AgentRef;
use std::fmt::Write as _;

/// Wraps the transcript so the receiving agent can tell it from the user's words.
pub(crate) const OPEN_MARKER: &str = "<ora_session_handoff>";
pub(crate) const CLOSE_MARKER: &str = "</ora_session_handoff>";

/// Why a session history is being rendered into a handoff transcript.
///
/// The history file alone cannot distinguish a first same-agent rebuild (whose
/// `AgentSwitched` is written only after the prompt is accepted) from a cross-agent
/// switch, so the caller states why the transcript is being delivered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffReason {
    /// Moving onto a different coding agent, or settling an unsettled cross-agent switch.
    CrossAgentSwitch,
    /// Rebuilding a provider session under the same agent with no unsettled cross-agent switch.
    SameAgentRebuild,
    /// Delivering inherited history to a branched conversation before its first prompt.
    Branch,
}

/// Renders one session's history as the handoff block handed to a new provider binding.
///
/// ACP has no way to install a conversation into an agent: `session/new` takes no
/// context and `session/prompt` takes one user turn. Every turn Ora recorded
/// therefore collapses into a single user message, and the receiving agent sees a
/// transcript it is being shown rather than one it took part in. The preamble
/// exists to say so — without it the agent reads the transcript as a request.
///
/// `reason` determines the opening preamble: a cross-agent handoff tells the
/// successor the work came from a different coding agent (named from the record),
/// while a same-agent rebuild states only that the current provider session was
/// rebuilt and introduces the prior conversation without claiming a different
/// agent or attributing the whole transcript to the receiving agent.
///
/// Returns `None` when there is nothing to hand over, so a session switched or
/// rebuilt before it was ever prompted sends the user's message alone.
pub fn render_handoff(history: &SessionHistory, reason: HandoffReason) -> Option<String> {
    let turns = collect_turns(history);
    if turns.is_empty() && history.integrity == HistoryIntegrity::Complete {
        return None;
    }

    let mut rendered = String::with_capacity(4096);
    rendered.push_str(OPEN_MARKER);
    match reason {
        HandoffReason::CrossAgentSwitch => {
            rendered
                .push_str("\nThis conversation was previously handled by a different coding agent");
            if let Some(previous) = previous_agent(history) {
                let _ = write!(rendered, " ({previous})");
            }
            match history.integrity {
                HistoryIntegrity::Complete => rendered.push_str(
                    ". The transcript below is its complete history, and the work it describes has \
                     already been done — build on it instead of repeating it. Tool calls are listed \
                     by name and outcome only; their inputs and outputs are not included. Continue \
                     from where the conversation left off. The user's new message follows this block.\n",
                ),
                HistoryIntegrity::Damaged { unreadable_lines } => {
                    let count = unreadable_lines.get();
                    let noun = if count == 1 { "record" } else { "records" };
                    let _ = writeln!(
                        rendered,
                        ". This transcript is incomplete: {count} history {noun} could not be decoded, \
                         and the original positions are unknown. Do not assume continuity. The surviving \
                         work has already been done — build on it instead of repeating it. Tool calls are \
                         listed by name and outcome only; their inputs and outputs are not included. \
                         Continue from where the conversation left off. The user's new message follows \
                         this block.",
                    );
                }
            }
        }
        HandoffReason::SameAgentRebuild => {
            rendered.push_str("\nThe current provider session was rebuilt");
            match history.integrity {
                HistoryIntegrity::Complete => rendered.push_str(
                    ". The transcript below is the conversation's complete prior history, and the \
                     work it describes has already been done — build on it instead of repeating it. \
                     Tool calls are listed by name and outcome only; their inputs and outputs are \
                     not included. Continue from where the conversation left off. The user's new \
                     message follows this block.\n",
                ),
                HistoryIntegrity::Damaged { unreadable_lines } => {
                    let count = unreadable_lines.get();
                    let noun = if count == 1 { "record" } else { "records" };
                    let _ = writeln!(
                        rendered,
                        ". This transcript of the prior conversation is incomplete: {count} history \
                         {noun} could not be decoded, and the original positions are unknown. Do not \
                         assume continuity. The surviving work has already been done — build on it \
                         instead of repeating it. Tool calls are listed by name and outcome only; \
                         their inputs and outputs are not included. Continue from where the \
                         conversation left off. The user's new message follows this block.",
                    );
                }
            }
        }
        HandoffReason::Branch => {
            rendered.push_str(&render_branch_preamble_body(history.integrity));
        }
    }

    for (index, turn) in turns.iter().enumerate() {
        let _ = write!(rendered, "\n## Turn {number}\n", number = index + 1);
        turn.render_into(&mut rendered);
    }

    rendered.push_str(CLOSE_MARKER);
    Some(rendered)
}

/// Reports whether a branched session still owes its inherited prefix to the agent.
///
/// A branch with a non-empty prefix does not write `AgentSwitched` in its snapshot, so the
/// ordinary switch-based check cannot see its debt. A `HandoffDelivered` stays effective
/// unless its carrying turn ended with `TurnEnded` carrying `failure` and no output
/// (`AgentMessageChunk`/`ToolCall`/`AgentThoughtChunk`) after the user message; user
/// cancellation does not carry `failure` and therefore settles the delivery.
pub fn pending_handoff_reason_for_session(
    history: &SessionHistory,
    branch_prefix_pending: bool,
) -> Option<HandoffReason> {
    if branch_prefix_pending && !branch_handoff_effective_delivered(history) {
        return Some(HandoffReason::Branch);
    }
    pending_handoff_reason(history)
}

/// Replays the branch handoff lifecycle over recorded history to decide whether a
/// branch-transcript delivery is still owed.
fn branch_handoff_effective_delivered(history: &SessionHistory) -> bool {
    let mut branch_pending = true;
    let mut delivery_in_turn = false;
    let mut saw_output = false;
    for line in &history.lines {
        match &line.record {
            HistoryRecord::Update { update, .. } => match update.as_ref() {
                SessionUpdate::UserMessageChunk(chunk)
                    if !chunk
                        .message_id
                        .as_ref()
                        .is_some_and(|id| id.0.starts_with("ora.steer.v1/")) =>
                {
                    saw_output = false
                }
                SessionUpdate::AgentMessageChunk(_)
                | SessionUpdate::ToolCall(_)
                | SessionUpdate::AgentThoughtChunk(_) => saw_output = true,
                _ => {}
            },
            HistoryRecord::HandoffDelivered { .. } => {
                if branch_pending {
                    delivery_in_turn = true;
                }
            }
            HistoryRecord::TurnEnded { failure, .. } => {
                if delivery_in_turn {
                    branch_pending = failure.is_some() && !saw_output;
                    delivery_in_turn = false;
                }
                saw_output = false;
            }
            HistoryRecord::Meta(_)
            | HistoryRecord::AgentSwitched(_)
            | HistoryRecord::Gap { .. }
            | HistoryRecord::PromptRetried => {}
        }
    }
    // A delivery recorded after acceptance without a closing TurnEnded yet (for example a
    // crash mid-turn) already proves the request was accepted; only a recorded failure with
    // no output reopens the debt.
    !branch_pending || delivery_in_turn
}

/// Renders the branch-inheritance preamble (excluding the opening marker) for a transcript.
pub(crate) fn render_branch_preamble(integrity: HistoryIntegrity) -> String {
    let mut rendered = String::from(OPEN_MARKER);
    rendered.push_str(&render_branch_preamble_body(integrity));
    rendered
}

/// Builds the branch-inheritance explanation and workspace non-rollback warning.
fn render_branch_preamble_body(integrity: HistoryIntegrity) -> String {
    let mut rendered = String::new();
    rendered.push_str(
        "\nThis conversation was branched from an earlier point in another conversation. The \
         transcript below is inherited prior history; the work it describes has already been done \
         — build on it instead of repeating it. Tool calls are listed by name and outcome only; \
         their inputs and outputs are not included. The workspace uses its current files on disk \
         and was not rolled back to this fork point; files may already contain changes made after \
         this point. Continue from where the conversation left off.\n\
         \nWhen this history exceeds the branch transcript byte budget, newer turns are kept in \
         full, older turns may be summarized (user prefix truncated at a UTF-8 boundary, assistant \
         responses omitted, tool names and status kept), and the oldest turns may be folded into \
         an explicit omitted-range notice; every kept, summarized, and omitted turn range is \
         stated below. The user's new message follows this block.\n",
    );
    if let HistoryIntegrity::Damaged { unreadable_lines } = integrity {
        let count = unreadable_lines.get();
        let noun = if count == 1 { "record" } else { "records" };
        let _ = writeln!(
            rendered,
            "\nNote: {count} history {noun} in the inherited prefix could not be decoded; do not \
             assume complete continuity."
        );
    }
    rendered
}

/// Reports whether the session's current provider binding has yet to be given the history.
///
/// Equivalent to `pending_handoff_reason(history).is_some()`.
pub fn binding_needs_handoff(history: &SessionHistory) -> bool {
    pending_handoff_reason(history).is_some()
}

/// Reports whether the session's current provider binding still owes a handoff and why.
///
/// Switching agents replaces the binding eagerly but injects the transcript
/// lazily, so this is the question "has the agent now serving this conversation
/// been shown what came before it". It is answered from the record rather than a
/// stored flag, because the flag lives in an actor that a lost connection or a
/// restart discards while the debt it tracked survives.
///
/// The two records it reads are the only ones that can settle the question, and
/// the most recent `HandoffDelivered` closes every switch before it. A user turn
/// deliberately settles nothing — Ora records a prompt before sending it, so one
/// sitting after a switch is equally consistent with a delivered transcript and
/// with a `session/prompt` that never left the process.
///
/// Every unsettled `AgentSwitched` after the last `HandoffDelivered` is examined:
/// if any of them moved between different agents (`from != to`), the pending
/// handoff is [`HandoffReason::CrossAgentSwitch`] (even if a later same-agent
/// rebuild also crashed before delivery); if all unsettled switches are same-agent
/// rebuilds (`from == to`), it is [`HandoffReason::SameAgentRebuild`].
pub fn pending_handoff_reason(history: &SessionHistory) -> Option<HandoffReason> {
    let mut reason = None;
    for line in history.lines.iter().rev() {
        match &line.record {
            HistoryRecord::HandoffDelivered { .. } => break,
            HistoryRecord::AgentSwitched(switch) => {
                if switch.from != switch.to {
                    return Some(HandoffReason::CrossAgentSwitch);
                }
                reason = Some(HandoffReason::SameAgentRebuild);
            }
            HistoryRecord::Meta(_)
            | HistoryRecord::Update { .. }
            | HistoryRecord::TurnEnded { .. }
            | HistoryRecord::PromptRetried
            | HistoryRecord::Gap { .. } => {}
        }
    }
    reason
}

/// Names the agent whose work a cross-agent handoff transcript describes.
///
/// The most recent cross-agent switch (`from != to`) says which agent was
/// handling the conversation before it; same-agent rebuilds (`from == to`) are
/// skipped so a crash between a cross-agent switch and a rebuild still credits
/// the agent being left rather than the receiving agent. A session that never
/// switched between agents has only the agent it opened on.
fn previous_agent(history: &SessionHistory) -> Option<AgentRef> {
    history
        .lines
        .iter()
        .rev()
        .find_map(|line| match &line.record {
            HistoryRecord::AgentSwitched(switch) if switch.from != switch.to => {
                Some(switch.from.clone())
            }
            HistoryRecord::Meta(meta) => Some(meta.agent_ref.clone()),
            HistoryRecord::AgentSwitched(_)
            | HistoryRecord::Update { .. }
            | HistoryRecord::TurnEnded { .. }
            | HistoryRecord::HandoffDelivered { .. }
            | HistoryRecord::PromptRetried
            | HistoryRecord::Gap { .. } => None,
        })
}

/// One prompt turn reduced to the parts worth carrying to another agent.
#[derive(Default)]
pub(crate) struct HandoffTurn {
    user: Vec<String>,
    assistant: Vec<String>,
    /// Position among the assistant blocks, followed by the human correction.
    guidance: Vec<(usize, String)>,
    /// Tool titles paired with the status recorded for them.
    ///
    /// The status is kept rather than rendered on arrival because how it reads
    /// depends on how the turn ended, which is only known once the turn closes.
    tools: Vec<(String, ToolCallStatus)>,
    notes: Vec<String>,
    stop_reason: Option<StopReason>,
}

impl HandoffTurn {
    /// Applies `transform` to every visible user and assistant text block.
    pub(crate) fn transform_text(&mut self, mut transform: impl FnMut(&str) -> String) {
        for text in &mut self.user {
            *text = transform(text);
        }
        for (_, text) in &mut self.guidance {
            *text = transform(text);
        }
        for text in &mut self.assistant {
            *text = transform(text);
        }
    }

    /// Reports whether this turn carries anything at all.
    pub(crate) fn is_empty(&self) -> bool {
        self.user.is_empty()
            && self.guidance.is_empty()
            && self.assistant.is_empty()
            && self.tools.is_empty()
            && self.notes.is_empty()
    }

    pub(crate) fn render_into(&self, rendered: &mut String) {
        if !self.user.is_empty() {
            let _ = write!(rendered, "\n**User:**\n{}\n", self.user.join("\n"));
        }
        let mut start = 0;
        for (at, text) in &self.guidance {
            if *at > start {
                let _ = write!(
                    rendered,
                    "\n**Assistant:**\n{}\n",
                    self.assistant[start..*at].join("\n")
                );
            }
            let _ = write!(rendered, "\n**User (in-turn guidance):**\n{text}\n");
            start = *at;
        }
        if start < self.assistant.len() {
            let _ = write!(
                rendered,
                "\n**Assistant:**\n{}\n",
                self.assistant[start..].join("\n")
            );
        }
        if !self.tools.is_empty() {
            let tools = self
                .tools
                .iter()
                .map(|(title, status)| {
                    format!(
                        "{title} ({status})",
                        status = describe_status(*status, self.stop_reason),
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            let _ = write!(rendered, "\n**Tools:** {tools}\n");
        }
        for note in &self.notes {
            let _ = write!(rendered, "\n_{note}_\n");
        }
        render_stop_note(self.stop_reason, rendered);
    }
}

/// Groups the recorded timeline into the turns the transcript is rendered from.
pub(crate) fn collect_turns(history: &SessionHistory) -> Vec<HandoffTurn> {
    let mut turns = Vec::new();
    let mut current = HandoffTurn::default();
    for line in &history.lines {
        match &line.record {
            HistoryRecord::Update { update, .. } => absorb_update(&mut current, update),
            HistoryRecord::TurnEnded { stop_reason, .. } => {
                current.stop_reason = Some(*stop_reason);
                if !current.is_empty() {
                    turns.push(std::mem::take(&mut current));
                } else {
                    current = HandoffTurn::default();
                }
            }
            HistoryRecord::AgentSwitched(switch) => {
                let note = if switch.from == switch.to {
                    let agent = &switch.to;
                    format!("The provider session was rebuilt under {agent} at this point.")
                } else {
                    let from = &switch.from;
                    let to = &switch.to;
                    format!("The conversation moved from {from} to {to} at this point.")
                };
                current.notes.push(note);
            }
            HistoryRecord::Gap { reason } => current.notes.push(format!(
                "Part of the conversation is missing here because it could not be recorded ({reason})."
            )),
            // Bookkeeping about how this record reached an agent, not part of the
            // conversation the next one is being shown.
            HistoryRecord::Meta(_) | HistoryRecord::PromptRetried | HistoryRecord::HandoffDelivered { .. } => {}
        }
    }
    // A turn interrupted by a crash never got its boundary, but its work still
    // happened and the successor needs to know about it.
    if !current.is_empty() {
        turns.push(current);
    }
    turns
}

/// Folds one recorded update into the turn being rendered.
fn absorb_update(turn: &mut HandoffTurn, update: &SessionUpdate) {
    match update {
        SessionUpdate::UserMessageChunk(chunk) => {
            if chunk
                .message_id
                .as_ref()
                .is_some_and(|id| id.0.starts_with("ora.steer.v1/"))
            {
                turn.guidance
                    .push((turn.assistant.len(), describe_content(&chunk.content)));
            } else {
                turn.user.push(describe_content(&chunk.content));
            }
        }
        SessionUpdate::AgentMessageChunk(chunk) => {
            turn.assistant.push(describe_content(&chunk.content));
        }
        SessionUpdate::ToolCall(call) => {
            turn.tools.push((call.title.clone(), call.status));
        }
        // Reasoning belongs to the agent that produced it and does not transfer.
        // Plans, tool results, and session chrome are either stale on arrival or
        // large enough to crowd out the conversation itself.
        SessionUpdate::AgentThoughtChunk(_)
        | SessionUpdate::ToolCallUpdate(_)
        | SessionUpdate::Plan(_)
        | SessionUpdate::AvailableCommandsUpdate(_)
        | SessionUpdate::CurrentModeUpdate(_)
        | SessionUpdate::ConfigOptionUpdate(_)
        | SessionUpdate::SessionInfoUpdate(_)
        | SessionUpdate::UsageUpdate(_) => {}
        // Future ACP updates are preserved in history but cannot be projected into a
        // handoff until this Ora version understands their semantics.
        _ => {}
    }
}

/// Returns the text of the final Assistant turn in a session's history.
///
/// The scheduled-run verdict sentinel is read from the agent's last message, so this
/// folds every settled assistant-message chunk in the final turn into one LF-joined
/// string. A `TurnEnded` closes a turn; a trailing turn that a crash left unterminated
/// still counts. Non-text content and non-message updates are ignored, matching the
/// transcript projection [`render_handoff`] relies on.
pub fn final_assistant_message(history: &SessionHistory) -> Option<String> {
    let mut current: Vec<String> = Vec::new();
    let mut last: Option<Vec<String>> = None;
    for line in &history.lines {
        if let HistoryRecord::TurnEnded { .. } = &line.record {
            if !current.is_empty() {
                last = Some(std::mem::take(&mut current));
            }
            continue;
        }
        let HistoryRecord::Update { update, .. } = &line.record else {
            continue;
        };
        let SessionUpdate::AgentMessageChunk(chunk) = update.as_ref() else {
            continue;
        };
        // Child-session projections belong to a delegated agent. Letting a child's
        // sentinel win would annotate the whole run with a subagent's conclusion.
        if child_source_id(chunk.meta.as_ref()).is_some() {
            continue;
        }
        let ContentBlock::Text(text) = &chunk.content else {
            continue;
        };
        current.push(text.text.clone());
    }
    if !current.is_empty() {
        last = Some(current);
    }
    last.filter(|parts| !parts.is_empty())
        .map(|parts| parts.join("\n"))
}

/// Returns the text of the final Assistant turn of a session, present only when that turn completed
/// normally.
///
/// A scheduled run reads its business verdict out of this text, so the question is not what the
/// agent last said but whether the agent finished saying it. A `user_ended` or `idle_timeout` end
/// names why Cloud stopped the session, not what the agent achieved: an end command cancels a turn
/// that is still running and still ends the session as asked. A final turn whose `TurnEnded` is
/// anything but `EndTurn` and one a crash left unterminated both yield `None`; an earlier turn is
/// never used instead.
///
/// The completed turn is the evidence, and its text is only what the agent chose to say there, so a
/// turn that used tools without writing a message still yields its (empty) text. A caller that reads
/// a verdict from the text treats the empty case as "nothing stated" without losing the fact that
/// the run finished its work.
pub fn final_completed_assistant_turn(history: &SessionHistory) -> Option<String> {
    let mut current: Vec<String> = Vec::new();
    let mut closed: Option<(Vec<String>, StopReason)> = None;
    let mut turn_open = false;
    for line in &history.lines {
        match &line.record {
            HistoryRecord::TurnEnded { stop_reason, .. } => {
                closed = Some((std::mem::take(&mut current), *stop_reason));
                turn_open = false;
            }
            HistoryRecord::Update { update, .. } => match update.as_ref() {
                SessionUpdate::UserMessageChunk(_) => turn_open = true,
                SessionUpdate::AgentMessageChunk(chunk) => {
                    // A delegated child's conclusion is not the run's own.
                    if child_source_id(chunk.meta.as_ref()).is_some() {
                        continue;
                    }
                    let ContentBlock::Text(text) = &chunk.content else {
                        continue;
                    };
                    current.push(text.text.clone());
                    turn_open = true;
                }
                _ => {}
            },
            _ => {}
        }
    }
    // A trailing turn without its `TurnEnded` shows the turn never finished, so the last closed
    // turn is not the run's conclusion either.
    if turn_open {
        return None;
    }
    let (parts, stop_reason) = closed?;
    (stop_reason == StopReason::EndTurn).then(|| parts.join("\n"))
}

/// Renders one numbered turn as a self-contained block for budgeted branch assembly.
pub(crate) fn render_turn_with_number(number: usize, turn: &HandoffTurn) -> String {
    let mut rendered = String::new();
    let _ = write!(rendered, "\n## Turn {number}\n");
    turn.render_into(&mut rendered);
    rendered
}

/// Renders one numbered turn in structured summary form for earlier branch history.
pub(crate) fn render_turn_summary_with_number(
    number: usize,
    turn: &HandoffTurn,
    user_prefix_bytes: usize,
) -> String {
    let mut rendered = String::new();
    let _ = write!(rendered, "\n## Turn {number} (summary)\n");
    let user = turn.user.join("");
    if !user.is_empty() {
        let truncated = truncate_utf8_ellipsis(&user, user_prefix_bytes);
        let _ = write!(rendered, "\n**User:**\n{truncated}\n");
    }
    for (_, text) in &turn.guidance {
        let truncated = truncate_utf8_ellipsis(text, user_prefix_bytes);
        let _ = write!(rendered, "\n**User (in-turn guidance):**\n{truncated}\n");
    }
    if !turn.assistant.is_empty() {
        rendered.push_str("\n**Assistant:**\n[earlier assistant response omitted]\n");
    }
    if !turn.tools.is_empty() {
        let tools = turn
            .tools
            .iter()
            .map(|(title, status)| {
                format!(
                    "{title} ({status})",
                    status = describe_status(*status, turn.stop_reason),
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let _ = write!(rendered, "\n**Tools:** {tools}\n");
    }
    for note in &turn.notes {
        let _ = write!(rendered, "\n_{note}_\n");
    }
    render_stop_note(turn.stop_reason, &mut rendered);
    rendered
}

/// Truncates text to at most `max_bytes` UTF-8 bytes on a character boundary and marks omission.
fn truncate_utf8_ellipsis(text: &str, max_bytes: usize) -> String {
    const MARKER: &str = "[truncated]";
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let budget = max_bytes.saturating_sub(MARKER.len() + 1);
    let mut end = budget.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…{MARKER}", &text[..end])
}

/// Appends the human-readable outcome annotation for a turn that did not end normally.
fn render_stop_note(stop_reason: Option<StopReason>, rendered: &mut String) {
    // Only an outcome the successor could misread is worth stating: a turn
    // that simply ended needs no annotation, but one that was cut short
    // explains why its work looks unfinished.
    match stop_reason {
        Some(StopReason::Cancelled) => {
            rendered.push_str("\n_This turn was cancelled by the user before it finished._\n");
        }
        Some(StopReason::Refusal) => {
            rendered.push_str("\n_The previous agent refused to continue this turn._\n");
        }
        Some(StopReason::MaxTokens) | Some(StopReason::MaxTurnRequests) => {
            rendered.push_str("\n_This turn stopped at the previous agent's limits._\n");
        }
        Some(StopReason::EndTurn) | None => {}
        // StopReason is non-exhaustive; retaining a neutral note avoids claiming
        // completion semantics for a reason introduced by a newer ACP artifact.
        Some(_) => {
            rendered.push_str(
                "\n_This turn ended for a reason this Ora version does not recognize._\n",
            );
        }
    }
}

/// Renders one content block as transcript text.
///
/// Anything that is not text is named rather than reproduced: the receiving agent
/// gains nothing from a re-encoded image, and the marker would be lost in it.
fn describe_content(content: &ContentBlock) -> String {
    match content {
        ContentBlock::Text(text) => neutralize_markers(&text.text),
        ContentBlock::Image(_) => "[image]".to_string(),
        ContentBlock::Audio(_) => "[audio]".to_string(),
        ContentBlock::ResourceLink(link) => format!("[resource link: {uri}]", uri = link.uri),
        ContentBlock::Resource(_) => "[embedded resource]".to_string(),
        // ContentBlock is non-exhaustive, so name future displayable content without
        // guessing at a representation that could change its meaning.
        _ => "[unsupported content]".to_string(),
    }
}

/// Names one tool's outcome as the successor should read it.
///
/// ACP does not require an agent to report a terminal status, so a call left at
/// `pending` or `in_progress` is not evidence that it never ran — an agent that
/// simply moved on leaves exactly that behind. Reading it back as "never started"
/// would state as fact something the record never said, so an unfinished call is
/// reported as unreported instead.
///
/// How the turn ended is what separates the two ways that happens: a turn cut
/// short may genuinely have interrupted the call, while one the agent ended on
/// its own terms means the work almost certainly ran and only its result went
/// unsaid. Either way the successor is told what is unknown rather than being
/// handed a result nobody observed.
fn describe_status(status: ToolCallStatus, stop_reason: Option<StopReason>) -> &'static str {
    match status {
        ToolCallStatus::Completed => "completed",
        ToolCallStatus::Failed => "failed",
        ToolCallStatus::Pending | ToolCallStatus::InProgress => match stop_reason {
            Some(
                StopReason::Cancelled
                | StopReason::Refusal
                | StopReason::MaxTokens
                | StopReason::MaxTurnRequests,
            ) => "interrupted, outcome unknown",
            Some(StopReason::EndTurn) | None => "outcome not reported",
            Some(_) => "outcome not reported",
        },
        // A newer status is evidence that the provider reported something, but this
        // Ora version cannot safely label it completed or failed.
        _ => "status not recognized",
    }
}

/// Stops transcript text from closing the block it is wrapped in.
///
/// A user who pasted the marker, or a previous handoff quoted back, would
/// otherwise end the section early and turn the remainder into instructions.
fn neutralize_markers(text: &str) -> String {
    text.replace(CLOSE_MARKER, "</ora_session_handoff\u{200b}>")
        .replace(OPEN_MARKER, "<ora_session_handoff\u{200b}>")
}
