use super::limits::PENDING_TOOL_INACTIVITY_WINDOW;
use agent_client_protocol_schema::v1::{
    Meta, SessionUpdate, ToolCallId, ToolCallStatus, ToolCallUpdate, ToolKind,
};
use ora_domain::PromptInactivityPolicy;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;
use tokio::time::Instant;

/// Which side of a parent/child projection one update's metadata names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Projection {
    /// Metadata carries a valid child source, so the update only displays child work.
    Projected,
    /// Metadata is omitted, so ownership already recorded for this tool still applies.
    Inherited,
    /// Metadata clears or invalidates the source, returning the tool to its parent.
    Parent,
}

impl Projection {
    /// Classifies metadata with the history crate's source rule, so the timer and the transcript
    /// agree on which sources count as a child (ADR D1).
    fn of(meta: Option<&Meta>) -> Self {
        if !ora_history::has_child_source_namespace(meta) {
            return Self::Inherited;
        }
        // The namespace is opaque replacement data: an explicit null or a malformed object
        // clears every earlier source instead of naming a child (ADR D2).
        if ora_history::child_source_id(meta).is_some() {
            Self::Projected
        } else {
            Self::Parent
        }
    }
}

/// How the `timeout` policy times the current attempt, chosen from its open parent tools
/// (pending-tool-liveness D1).
///
/// `pending` alone cannot tell argument generation from execution, so the tool's ACP `kind`
/// stands in for the phase: an `execute` call's silence is almost always the command running,
/// which has no upper bound, while other calls are mostly still streaming bounded arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TimingMode {
    /// No open parent tool, or only pending delegations (`think`), which child frames renew
    /// within the attempt's own 45/60/90/120 s window (20261118 D6).
    Base,
    /// A pending parent tool whose kind is neither `execute` nor `think`: the long window that
    /// still bounds argument generation if the model stream really broke.
    PendingTool,
    /// A running tool or a pending `execute`: silence never expires the attempt, and the
    /// Agent's own tool timeout or the user's stop bounds it instead (D2).
    Paused,
}

impl TimingMode {
    /// Names the mode in diagnostics without exposing anything about the tools themselves (D4).
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::PendingTool => "pending_tool",
            Self::Paused => "paused",
        }
    }
}

/// Session-local inactivity policy for one active prompt.
///
/// The prompt is given a schedule of meaningful-activity windows: the first covers the
/// initial send and each later one covers an automatic retry of the same prompt after
/// the previous window expired without progress. Within a window every meaningful
/// update rearms the full window; only expiry moves to the next one. Open parent tools
/// choose which window applies, or pause the clock ([`TimingMode`]).
pub(super) struct PromptLiveness {
    windows: &'static [Duration],
    /// Fixed for every attempt: argument generation is no slower on a retry (D1).
    pending_tool_window: Duration,
    /// Index of the window currently in force; `windows.len() - 1` is the last attempt.
    attempt: usize,
    deadline: Instant,
    permission_wait: Option<Instant>,
    retry_forbidden: bool,
    running_tools: HashSet<ToolCallId>,
    pending_tools: HashSet<ToolCallId>,
    seen_pending_tools: HashSet<ToolCallId>,
    /// The kind each parent tool last declared in this attempt; a tool that never declared one
    /// is `other`, the ACP default.
    tool_kinds: HashMap<ToolCallId, ToolKind>,
    /// Projection ownership survives later deltas that omit metadata for the same tool. The
    /// value is the outer delegation the tool was first seen under, so such a delta can still be
    /// attributed to that delegation while the runtime waits for a cancelled attempt to settle.
    projected_tools: HashMap<ToolCallId, Option<ToolCallId>>,
    /// Single-send waits continue counting even when the retry clock pauses for an active tool.
    wait_progress: Option<WaitProgress>,
}

struct WaitProgress {
    last: Instant,
    limit: Duration,
    tools: HashMap<ToolCallId, ToolProgress>,
    plans: HashMap<Option<String>, Vec<agent_client_protocol_schema::v1::PlanEntry>>,
}

/// Last reported fields of a tool within this send, including partial updates.
#[derive(Default)]
struct ToolProgress {
    status: Option<ToolCallStatus>,
    content: Vec<agent_client_protocol_schema::v1::ToolCallContent>,
    output: Option<serde_json::Value>,
}

/// Identifies one automatic re-send of a stalled prompt, counted from the first retry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PromptRetry {
    pub(super) retry: u32,
    pub(super) max_retries: u32,
}

/// Bounded, content-free evidence explaining an inactivity decision for the current attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PromptLivenessSnapshot {
    pub(super) attempt: usize,
    pub(super) window: Duration,
    pub(super) silent_elapsed: Duration,
    pub(super) running_tools: usize,
    pub(super) pending_tools: usize,
    pub(super) timing: TimingMode,
    /// Pending parent tools counted by kind, pending delegations included (D4). Only the ACP
    /// kind is kept: titles and arguments can hold whole commands.
    pub(super) pending_kinds: PendingToolKinds,
}

/// Counts of pending parent tools per ACP kind, rendered as `edit=1,think=1` in logs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PendingToolKinds(BTreeMap<&'static str, usize>);

impl std::fmt::Display for PendingToolKinds {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (index, (kind, count)) in self.0.iter().enumerate() {
            if index > 0 {
                formatter.write_str(",")?;
            }
            write!(formatter, "{kind}={count}")?;
        }
        Ok(())
    }
}

/// Names a tool kind by its ACP wire value; a kind this schema version does not know is reported
/// as the ACP default `other`, the same fallback the schema applies when decoding.
fn kind_label(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Read => "read",
        ToolKind::Edit => "edit",
        ToolKind::Delete => "delete",
        ToolKind::Move => "move",
        ToolKind::Search => "search",
        ToolKind::Execute => "execute",
        ToolKind::Think => "think",
        ToolKind::Fetch => "fetch",
        ToolKind::SwitchMode => "switch_mode",
        _ => "other",
    }
}

/// The source metadata and parent tool id a turn frame carries; session-level notifications
/// carry neither and are never attempt progress.
fn turn_frame(update: &SessionUpdate) -> Option<(Option<&Meta>, Option<&ToolCallId>)> {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) | SessionUpdate::AgentThoughtChunk(chunk) => {
            Some((chunk.meta.as_ref(), None))
        }
        SessionUpdate::Plan(plan) => Some((plan.meta.as_ref(), None)),
        SessionUpdate::ToolCall(call) => Some((call.meta.as_ref(), Some(&call.tool_call_id))),
        SessionUpdate::ToolCallUpdate(change) => {
            Some((change.meta.as_ref(), Some(&change.tool_call_id)))
        }
        _ => None,
    }
}

impl PromptLiveness {
    /// Starts the first window of `windows` with no tools holding it open.
    ///
    /// `windows` must not be empty: a prompt always has at least its initial window.
    pub(super) fn new(windows: &'static [Duration]) -> Self {
        Self::new_at(windows, Instant::now())
    }

    fn new_at(windows: &'static [Duration], now: Instant) -> Self {
        let mut liveness = Self {
            windows,
            pending_tool_window: PENDING_TOOL_INACTIVITY_WINDOW,
            attempt: 0,
            deadline: now,
            permission_wait: None,
            retry_forbidden: false,
            running_tools: HashSet::new(),
            pending_tools: HashSet::new(),
            seen_pending_tools: HashSet::new(),
            tool_kinds: HashMap::new(),
            projected_tools: HashMap::new(),
            wait_progress: None,
        };
        liveness.reset_at(now);
        liveness
    }

    /// Sets up the clock once, at admission, so event-loop wakeups never reset a deadline.
    pub(super) fn for_policy(windows: &'static [Duration], policy: PromptInactivityPolicy) -> Self {
        let mut state = Self::new(windows);
        state.wait_progress = policy.wait_limit().map(|limit| WaitProgress {
            last: Instant::now(),
            limit,
            tools: HashMap::new(),
            plans: HashMap::new(),
        });
        state
    }

    /// Replaces the pending-tool window so tests can observe it without the production length.
    #[cfg(test)]
    fn with_pending_tool_window(mut self, window: Duration) -> Self {
        self.pending_tool_window = window;
        self
    }

    /// Returns a deadline only while ordinary prompt progress is expected.
    pub(super) fn deadline(&self) -> Option<Instant> {
        (self.permission_wait.is_none() && self.timing() != TimingMode::Paused)
            .then_some(self.deadline)
    }

    /// Chooses the timing mode from the open parent tools, first matching rule wins (D1).
    fn timing(&self) -> TimingMode {
        if !self.running_tools.is_empty() {
            return TimingMode::Paused;
        }
        let mut pending_tool = false;
        for id in &self.pending_tools {
            match self.tool_kinds.get(id).copied().unwrap_or_default() {
                ToolKind::Execute => return TimingMode::Paused,
                // A delegation stays on the base window; its child frames renew it (D6).
                ToolKind::Think => {}
                _ => pending_tool = true,
            }
        }
        if pending_tool {
            TimingMode::PendingTool
        } else {
            TimingMode::Base
        }
    }

    /// The window the current timing mode rearms; a paused clock keeps the base window so the
    /// snapshot still measures silence from the last rearm.
    fn window(&self) -> Duration {
        match self.timing() {
            TimingMode::PendingTool => self.pending_tool_window,
            TimingMode::Base | TimingMode::Paused => self.windows[self.attempt],
        }
    }

    /// Captures the exact window and tool ownership used by an inactivity decision.
    pub(super) fn snapshot(&self) -> PromptLivenessSnapshot {
        let (window, last) = self.wait_progress.as_ref().map_or_else(
            || {
                let window = self.window();
                (window, self.deadline - window)
            },
            |wait| (wait.limit, wait.last),
        );
        let mut pending_kinds = PendingToolKinds::default();
        for id in &self.pending_tools {
            let kind = kind_label(self.tool_kinds.get(id).copied().unwrap_or_default());
            *pending_kinds.0.entry(kind).or_default() += 1;
        }
        PromptLivenessSnapshot {
            attempt: self.attempt + 1,
            window,
            silent_elapsed: Instant::now().saturating_duration_since(last),
            running_tools: self.running_tools.len(),
            pending_tools: self.pending_tools.len(),
            timing: self.timing(),
            pending_kinds,
        }
    }

    /// Bounds provider writes performed while handling a single-send turn (such as an allow reply).
    pub(super) fn wait_deadline(&self) -> Option<Instant> {
        self.wait_progress
            .as_ref()
            .filter(|_| self.permission_wait.is_none())
            .map(|progress| progress.last + progress.limit)
    }

    /// Waits for this turn's silence deadline independently of other actor inputs.
    pub(super) async fn wait(&self) {
        if let Some(deadline) = self.wait_deadline() {
            tokio::time::sleep_until(deadline).await;
        } else if let Some(deadline) = self.deadline() {
            tokio::time::sleep_until(deadline).await;
        } else {
            std::future::pending().await
        }
    }

    /// Reports whether the schedule still has a window for another re-send.
    pub(super) fn has_next_attempt(&self) -> bool {
        !self.retry_forbidden && self.attempt + 1 < self.windows.len()
    }

    /// Moves to the next window after the current one expired, or reports the schedule
    /// is exhausted so the caller fails the prompt instead of re-sending it.
    ///
    /// The re-sent prompt is a fresh provider turn: tools observed by the stalled
    /// attempt no longer hold or rearm the window, so their bookkeeping is dropped.
    pub(super) fn next_attempt(&mut self) -> Option<PromptRetry> {
        self.next_attempt_at(Instant::now())
    }

    fn next_attempt_at(&mut self, now: Instant) -> Option<PromptRetry> {
        let max_retries = self.windows.len() - 1;
        if !self.has_next_attempt() {
            return None;
        }
        self.attempt += 1;
        self.running_tools.clear();
        self.pending_tools.clear();
        self.seen_pending_tools.clear();
        self.tool_kinds.clear();
        self.projected_tools.clear();
        self.reset_at(now);
        Some(PromptRetry {
            retry: u32::try_from(self.attempt).unwrap_or(u32::MAX),
            max_retries: u32::try_from(max_retries).unwrap_or(u32::MAX),
        })
    }

    /// Starts the re-sent attempt's window when its `session/prompt` is actually written, so the
    /// wait for the cancelled attempt to settle never eats into it (D3).
    pub(super) fn restart_window(&mut self) {
        self.reset_at(Instant::now());
    }

    /// Reports whether a frame received after the Agent answered `Cancelled` still belongs to the
    /// cancelled attempt, which proves the Agent has not stopped it (D3).
    ///
    /// Ownership follows the same source rule as [`Self::observe_at`]: parent frames always
    /// belong; a child frame belongs only while its outer delegation is still open in this
    /// attempt, using the delegation a metadata-less delta inherited from the tool's first
    /// sourced frame. A child frame whose delegation already returned, or that names none, is
    /// background output unrelated to the attempt (20261118 D6.2), as are session notifications.
    pub(super) fn belongs_to_attempt(&self, update: &SessionUpdate) -> bool {
        let Some((meta, tool)) = turn_frame(update) else {
            return false;
        };
        let delegate = match (Projection::of(meta), tool) {
            (Projection::Projected, tool) => ora_history::subagent_delegation_tool_call_id(meta)
                .map(ToolCallId::new)
                .or_else(|| tool.and_then(|id| self.projected_tools.get(id).cloned().flatten())),
            (Projection::Inherited, Some(id)) => match self.projected_tools.get(id) {
                Some(known) => known.clone(),
                None => return true,
            },
            (Projection::Inherited | Projection::Parent, _) => return true,
        };
        delegate.is_some_and(|delegate| {
            self.pending_tools.contains(&delegate) || self.running_tools.contains(&delegate)
        })
    }

    /// Applies only activity that proves the current prompt, rather than session chrome, moved.
    #[cfg(test)]
    pub(super) fn observe(&mut self, update: &SessionUpdate) {
        self.observe_at(update, Instant::now());
    }

    /// Apply progress at route arrival, independent of actor scheduling delays.
    pub(super) fn observe_at(&mut self, update: &SessionUpdate, now: Instant) {
        let Some((meta, tool)) = turn_frame(update) else {
            return;
        };
        // A display projection is not proof that this prompt awaits that child. Parent delegate
        // tools keep their existing in-progress pause; child output cannot create another pause.
        let projection = Projection::of(meta);
        // D6: a CodeAgent subagent frame proves its open parent delegation moved, so it rearms
        // the parent window without pausing it. Only a delegation still pending or in progress
        // in this attempt qualifies; completed, failed, unknown or absent outer ids do not
        // renew, and the delegate's own in-progress pause keeps priority over renewal.
        let delegate = (projection == Projection::Projected)
            .then(|| ora_history::subagent_delegation_tool_call_id(meta))
            .flatten()
            .map(ToolCallId::new);
        if let Some(delegate) = &delegate
            && (self.pending_tools.contains(delegate) || self.running_tools.contains(delegate))
        {
            self.reset_at(now);
            if let Some(wait) = &mut self.wait_progress {
                wait.observe(update, now);
            }
        }
        if let Some(id) = tool {
            match projection {
                Projection::Projected => {
                    let before = self.timing();
                    let known = self.projected_tools.entry(id.clone()).or_default();
                    if delegate.is_some() {
                        *known = delegate;
                    }
                    self.running_tools.remove(id);
                    self.pending_tools.remove(id);
                    self.tool_kinds.remove(id);
                    // A parent tool that turns into a child projection leaves its timing mode;
                    // the new mode's window starts from this frame, as for any other switch (D1).
                    let after = self.timing();
                    if after != before && after != TimingMode::Paused {
                        self.reset_at(now);
                    }
                    return;
                }
                // A cleared or malformed source republishes the same tool as the parent's, so
                // stop discarding its later deltas before this one is applied.
                Projection::Parent => {
                    self.projected_tools.remove(id);
                }
                Projection::Inherited => {
                    if self.projected_tools.contains_key(id) {
                        return;
                    }
                }
            }
        } else if projection == Projection::Projected {
            return;
        }
        if let Some(wait) = &mut self.wait_progress {
            wait.observe(update, now);
        }
        let before = self.timing();
        match update {
            SessionUpdate::ToolCall(call) => {
                self.tool_kinds.insert(call.tool_call_id.clone(), call.kind);
                self.observe_tool(&call.tool_call_id, Some(call.status), now);
            }
            SessionUpdate::ToolCallUpdate(update) => {
                if let Some(kind) = update.fields.kind {
                    self.tool_kinds.insert(update.tool_call_id.clone(), kind);
                }
                self.observe_tool(&update.tool_call_id, update.fields.status, now);
            }
            // Only turn frames reach here; message, thought and plan frames are activity.
            _ => self.reset_at(now),
        }
        // A switch into the pending-tool or base window starts it from this event instead of
        // keeping the previous deadline (D1). Entering the pause is not activity of its own: the
        // pause has no deadline, and leaving it rearms.
        let after = self.timing();
        if after != before && after != TimingMode::Paused {
            self.reset_at(now);
        }
    }

    /// Once a managed turn may have run a tool, silence must never replay the prompt.
    pub(super) fn forbid_retry(&mut self) {
        self.retry_forbidden = true;
    }

    /// Overlapping prompts to the user share a single pause. Updates can still change
    /// tool ownership while paused, so freeze elapsed time, not the set of active tools.
    pub(super) fn pause_permission(&mut self) {
        self.permission_wait.get_or_insert_with(Instant::now);
    }

    pub(super) fn resume_permission(&mut self, tool: &ToolCallUpdate, more: bool) {
        if let Some(start) = self.permission_wait.take() {
            let now = Instant::now();
            let window = self.window();
            self.deadline = now + self.deadline.saturating_duration_since(start).min(window);
            if let Some(wait) = &mut self.wait_progress {
                wait.last = now - start.saturating_duration_since(wait.last);
            }
        }
        // Parent requests rearm their full window. A projected child keeps only
        // the time that remained on the parent's clock before waiting.
        self.permission_settled(tool);
        if more {
            self.pause_permission();
        }
    }

    /// Rearms a full window after an awaited permission round trip.
    pub(super) fn permission_settled(&mut self, tool: &ToolCallUpdate) {
        match Projection::of(tool.meta.as_ref()) {
            // A child's round trip is not parent progress.
            Projection::Projected => {}
            // Explicitly cleared sources belong to the parent again, whose awaited round trips
            // always rearm.
            Projection::Parent => {
                self.projected_tools.remove(&tool.tool_call_id);
                self.permission_progress(&tool.tool_call_id);
            }
            Projection::Inherited => {
                if !self.projected_tools.contains_key(&tool.tool_call_id) {
                    self.permission_progress(&tool.tool_call_id);
                }
            }
        }
    }

    /// An answered parent permission advances both clocks.
    fn permission_progress(&mut self, id: &ToolCallId) {
        let now = Instant::now();
        self.reset_at(now);
        if (self.pending_tools.contains(id) || self.running_tools.contains(id))
            && let Some(wait) = &mut self.wait_progress
            && now < wait.last + wait.limit
        {
            wait.last = now;
        }
    }

    fn observe_tool(&mut self, id: &ToolCallId, status: Option<ToolCallStatus>, now: Instant) {
        match status {
            Some(ToolCallStatus::Pending) => {
                self.pending_tools.insert(id.clone());
                if self.seen_pending_tools.insert(id.clone()) {
                    self.reset_at(now);
                }
            }
            Some(ToolCallStatus::InProgress) => {
                self.pending_tools.remove(id);
                self.running_tools.insert(id.clone());
            }
            Some(ToolCallStatus::Completed | ToolCallStatus::Failed) => {
                self.pending_tools.remove(id);
                self.running_tools.remove(id);
                if self.running_tools.is_empty() {
                    self.reset_at(now);
                }
            }
            None | Some(_) => self.reset_at(now),
        }
    }

    /// Rearms the window the current timing mode applies, from `now`.
    fn reset_at(&mut self, now: Instant) {
        self.deadline = now + self.window();
    }
}

impl WaitProgress {
    /// Renew on new output or a state transition, even for a running tool. Repeated status
    /// broadcasts and session housekeeping cannot keep a stalled turn alive.
    fn observe(&mut self, update: &SessionUpdate, now: Instant) {
        if now < self.last || now >= self.last + self.limit {
            return;
        }
        let advanced = match update {
            SessionUpdate::AgentMessageChunk(chunk) | SessionUpdate::AgentThoughtChunk(chunk) => {
                !matches!(&chunk.content, agent_client_protocol_schema::v1::ContentBlock::Text(text) if text.text.is_empty())
            }
            SessionUpdate::Plan(plan) => {
                let source = ora_history::child_source_id(plan.meta.as_ref()).map(str::to_owned);
                let mut entries = plan.entries.clone();
                for entry in &mut entries {
                    entry.meta = None;
                }
                if self.plans.get(&source) == Some(&entries) {
                    false
                } else {
                    self.plans.insert(source, entries);
                    true
                }
            }
            SessionUpdate::ToolCall(call) => self
                .tools
                .entry(call.tool_call_id.clone())
                .or_default()
                .observe(
                    Some(call.status),
                    Some(&call.content),
                    call.raw_output.as_ref(),
                ),
            SessionUpdate::ToolCallUpdate(call) => self
                .tools
                .entry(call.tool_call_id.clone())
                .or_default()
                .observe(
                    call.fields.status,
                    call.fields.content.as_ref(),
                    call.fields.raw_output.as_ref(),
                ),
            _ => false,
        };
        if advanced {
            self.last = now;
        }
    }
}

impl ToolProgress {
    /// Compare only fields actually present in this tool update.
    fn observe(
        &mut self,
        status: Option<ToolCallStatus>,
        content: Option<&Vec<agent_client_protocol_schema::v1::ToolCallContent>>,
        output: Option<&serde_json::Value>,
    ) -> bool {
        let mut changed = false;
        if let Some(status) = status {
            changed |= self.status.replace(status) != Some(status);
        }
        if let Some(content) = content
            && self.content != *content
        {
            changed |= !content.is_empty();
            self.content.clone_from(content);
        }
        if let Some(output) = output
            && self.output.as_ref() != Some(output)
        {
            changed |= match output {
                serde_json::Value::Null => false,
                serde_json::Value::String(text) => !text.is_empty(),
                serde_json::Value::Array(items) => !items.is_empty(),
                serde_json::Value::Object(fields) => !fields.is_empty(),
                _ => true,
            };
            self.output = Some(output.clone());
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::{
        PendingToolKinds, PromptLiveness, PromptLivenessSnapshot, PromptRetry, TimingMode,
    };
    use agent_client_protocol_schema::v1::{
        Meta, Plan, SessionUpdate, ToolCall, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields,
        ToolKind, UsageUpdate,
    };
    use pretty_assertions::assert_eq;
    use serde_json::{Value, json};
    use std::time::Duration;
    use tokio::time::Instant;

    const SINGLE_WINDOW: [Duration; 1] = [Duration::from_secs(60)];
    const WIDENING_WINDOWS: [Duration; 3] = [
        Duration::from_secs(45),
        Duration::from_secs(60),
        Duration::from_secs(90),
    ];

    /// Real progress renews a node-specific window even for a long-running tool. Repeating
    /// its current status or reporting only token usage cannot postpone the eventual expiry.
    #[tokio::test(start_paused = true)]
    async fn bounded_wait_renews_only_for_progress_and_expires_with_a_running_tool() {
        let mut live =
            PromptLiveness::for_policy(&SINGLE_WINDOW, ora_domain::PromptInactivityPolicy::Wait);
        let tool = SessionUpdate::ToolCall(
            ToolCall::new("tool", "scan").status(ToolCallStatus::InProgress),
        );
        for _ in 0..3 {
            tokio::time::advance(Duration::from_secs(50)).await;
            live.observe(&serde_json::from_value(json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"progress"}})).unwrap());
            assert!(
                tokio::time::timeout(Duration::ZERO, live.wait())
                    .await
                    .is_err()
            );
        }
        live.observe(&tool);
        tokio::time::advance(Duration::from_secs(50)).await;
        live.observe(&tool);
        live.observe(&SessionUpdate::UsageUpdate(UsageUpdate::new(1, 100)));
        assert!(
            tokio::time::timeout(Duration::from_secs(1749), live.wait())
                .await
                .is_err()
        );
        tokio::time::timeout(Duration::from_secs(1), live.wait())
            .await
            .expect("expired despite the stuck tool");
    }

    /// A delayed consumer uses arrival time, and metadata-only deltas cannot extend a turn.
    #[tokio::test(start_paused = true)]
    async fn bounded_tool_output_uses_arrival_time_and_only_renews_for_changes() {
        let mut live =
            PromptLiveness::for_policy(&SINGLE_WINDOW, ora_domain::PromptInactivityPolicy::Wait);
        let base = Instant::now();
        let window = Duration::from_secs(1800);
        tokio::time::advance(window).await;
        let mut delta =
            json!({"sessionUpdate":"tool_call_update","toolCallId":"tool","rawOutput":{"lines":1}});
        let received = base + window - Duration::from_secs(1);
        live.observe_at(&serde_json::from_value(delta.clone()).unwrap(), received);
        assert_eq!(live.wait_deadline(), Some(received + window));
        delta["title"] = json!("renamed");
        live.observe_at(
            &serde_json::from_value(delta.clone()).unwrap(),
            Instant::now(),
        );
        assert_eq!(live.wait_deadline(), Some(received + window));
        delta["rawOutput"] = json!({"lines":2});
        live.observe_at(&serde_json::from_value(delta).unwrap(), received + window);
        assert_eq!(live.wait_deadline(), Some(received + window));
    }

    /// Only an open parent tool earns permission progress. Neither empty chunks nor late
    /// delegated traffic extend a completed call.
    #[tokio::test(start_paused = true)]
    async fn bounded_wait_tracks_owned_permissions_and_finished_delegations() {
        let mut live =
            PromptLiveness::for_policy(&SINGLE_WINDOW, ora_domain::PromptInactivityPolicy::Wait);
        let initial = live.wait_deadline().unwrap();
        let permission = |id: &str| ToolCallUpdate::new(id.to_owned(), ToolCallUpdateFields::new());
        tokio::time::advance(Duration::from_secs(10)).await;
        live.permission_settled(&permission("unknown"));
        assert_eq!(live.wait_deadline(), Some(initial));
        live.observe(&parent_delegate(ToolCallStatus::Pending));
        tokio::time::advance(Duration::from_secs(10)).await;
        live.permission_settled(&permission("call-1"));
        assert_eq!(
            live.wait_deadline(),
            Some(initial + Duration::from_secs(20))
        );
        live.observe(&parent_delegate(ToolCallStatus::Completed));
        tokio::time::advance(Duration::from_secs(10)).await;
        live.permission_settled(&permission("call-1"));
        live.observe(&subagent_chunk(Some("call-1")));
        for kind in ["agent_message_chunk", "agent_thought_chunk"] {
            live.observe(
                &serde_json::from_value(
                    json!({"sessionUpdate":kind,"content":{"type":"text","text":""}}),
                )
                .unwrap(),
            );
        }
        assert_eq!(
            live.wait_deadline(),
            Some(initial + Duration::from_secs(20))
        );
    }

    /// Interleaved parent and child plan metadata cannot manufacture progress.
    #[tokio::test(start_paused = true)]
    async fn bounded_plans_compare_entries_per_source() {
        let mut live =
            PromptLiveness::for_policy(&SINGLE_WINDOW, ora_domain::PromptInactivityPolicy::Wait);
        live.observe(&parent_delegate(ToolCallStatus::Pending));
        let parent = json!({"sessionUpdate":"plan","entries":[{"content":"parent","priority":"high","status":"pending"}]});
        live.observe(&serde_json::from_value(parent.clone()).unwrap());
        let mut child = parent.clone();
        child["_meta"] = json!({"_subagent/update":{"sessionId":"sess-1","taskId":"task-1","toolCallId":"call-1"}});
        child["entries"][0]["content"] = json!("child");
        tokio::time::advance(Duration::from_secs(1)).await;
        live.observe(&serde_json::from_value(child.clone()).unwrap());
        let deadline = live.wait_deadline();
        tokio::time::advance(Duration::from_secs(1)).await;
        live.observe(&serde_json::from_value(parent).unwrap());
        child["entries"][0]["_meta"] = json!({"event":2});
        live.observe(&serde_json::from_value(child).unwrap());
        assert_eq!(live.wait_deadline(), deadline);
    }

    /// Builds the metadata one update carries for the `opencode/child-session` namespace.
    fn child_meta(source: &Value) -> Meta {
        serde_json::from_value(json!({ "opencode/child-session": source })).unwrap()
    }

    /// Builds an in-progress delta for the delegate tool with the given namespace value.
    fn delegate_in_progress(source: &Value) -> SessionUpdate {
        SessionUpdate::ToolCallUpdate(
            ToolCallUpdate::new(
                "delegate",
                ToolCallUpdateFields::new().status(ToolCallStatus::InProgress),
            )
            .meta(child_meta(source)),
        )
    }

    /// A source the history crate accepts, so both consumers agree it names a child.
    fn valid_source() -> Value {
        json!({"id":"child","parentID":"root","depth":1})
    }

    /// An explicit null republishes a running delegate as the parent's instead of ending its pause.
    #[test]
    fn cleared_child_source_keeps_a_running_delegate_paused() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&SINGLE_WINDOW, base);
        liveness.observe_at(
            &delegate_in_progress(&Value::Null),
            base + Duration::from_secs(10),
        );
        assert_eq!(liveness.deadline(), None);

        // The tool stays the parent's, so its completion settles the prompt normally.
        liveness.observe_at(
            &SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                "delegate",
                ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
            )),
            base + Duration::from_secs(20),
        );
        assert_eq!(liveness.deadline(), Some(base + Duration::from_secs(80)));
    }

    /// Every malformed or cleared source belongs to the parent and cannot end a running pause.
    #[test]
    fn invalid_child_sources_do_not_end_a_running_pause() {
        let base = Instant::now();
        for source in [
            Value::Null,
            json!({}),
            json!({"id":"  ","parentID":"root","depth":1}),
            json!({"id":"child","parentID":"  ","depth":1}),
            json!({"id":"child","parentID":"root","depth":0}),
            json!({"id":"child","parentID":"root","depth":-1}),
            json!({"id":"child","parentID":"root","depth":1.5}),
            json!({"id":"child","parentID":"root","depth":"1"}),
            json!({"id":"child","parentID":"root","depth":9007199254740992u64}),
        ] {
            let mut liveness = PromptLiveness::new_at(&SINGLE_WINDOW, base);
            liveness.observe_at(&delegate_in_progress(&valid_source()), base);
            // A valid source only displays child work: it never pauses the parent prompt.
            assert_eq!(liveness.deadline(), Some(base + SINGLE_WINDOW[0]));
            liveness.observe_at(
                &delegate_in_progress(&source),
                base + Duration::from_secs(10),
            );
            // Clearing it returns the tool to the parent, whose running state pauses the prompt.
            assert_eq!(liveness.deadline(), None);
        }
    }

    /// A cleared source makes the awaited permission round trip the parent's again.
    #[tokio::test(start_paused = true)]
    async fn cleared_child_source_permission_rearms_the_parent_deadline() {
        let mut liveness = PromptLiveness::new(&SINGLE_WINDOW);
        tokio::time::advance(Duration::from_secs(20)).await;
        let cleared = ToolCallUpdate::new("delegate", ToolCallUpdateFields::new())
            .meta(child_meta(&Value::Null));
        liveness.permission_settled(&cleared);
        assert_eq!(liveness.deadline(), Some(Instant::now() + SINGLE_WINDOW[0]));

        // The cleared delta also stops discarding the same tool's later metadata-less deltas.
        liveness.observe(&SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            "delegate",
            ToolCallUpdateFields::new().status(ToolCallStatus::InProgress),
        )));
        assert_eq!(liveness.deadline(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn overlapping_managed_permissions_freeze_elapsed_time_without_replaying() {
        let mut live = PromptLiveness::new(&WIDENING_WINDOWS);
        let child = serde_json::from_value(serde_json::json!({
            "toolCallId":"child:tool", "_meta":{"opencode/child-session":{"id":"child","parentID":"root","depth":1}}
        })).unwrap();
        let parent = ToolCallUpdate::new("parent", ToolCallUpdateFields::new());
        live.forbid_retry();
        let elapsed = Duration::from_secs(20);
        tokio::time::advance(elapsed).await;
        live.pause_permission();
        tokio::time::advance(Duration::from_secs(901)).await;
        live.pause_permission();
        live.resume_permission(&child, true);
        assert_eq!(live.deadline(), None);
        tokio::time::advance(Duration::from_secs(901)).await;
        live.resume_permission(&child, false);
        assert_eq!(
            live.deadline(),
            Some(Instant::now() + WIDENING_WINDOWS[0] - elapsed)
        );
        live.pause_permission();
        tokio::time::advance(Duration::from_secs(901)).await;
        live.resume_permission(&parent, false);
        assert_eq!(live.deadline(), Some(Instant::now() + WIDENING_WINDOWS[0]));
        assert!(!live.has_next_attempt());
        assert_eq!(live.next_attempt(), None);
    }

    /// A background child's permission roundtrip does not prove parent progress either.
    #[tokio::test(start_paused = true)]
    async fn child_permission_does_not_renew_the_parent_deadline() {
        let mut liveness = PromptLiveness::new(&SINGLE_WINDOW);
        let original = liveness.deadline();
        tokio::time::advance(Duration::from_secs(20)).await;
        let child = serde_json::from_value(serde_json::json!({
            "toolCallId":"child:tool", "_meta":{"opencode/child-session":{"id":"child","parentID":"root","depth":1}}
        })).unwrap();
        liveness.permission_settled(&child);
        assert_eq!(liveness.deadline(), original);
        let parent = serde_json::from_value(serde_json::json!({"toolCallId":"delegate"})).unwrap();
        liveness.permission_settled(&parent);
        assert_eq!(liveness.deadline(), Some(Instant::now() + SINGLE_WINDOW[0]));
    }

    /// Diagnostics distinguish currently pending work from ids remembered for rearm deduplication.
    #[tokio::test(start_paused = true)]
    async fn snapshots_track_current_tools_and_the_attempt_window() {
        let mut liveness = PromptLiveness::new(&WIDENING_WINDOWS);
        let pending = SessionUpdate::ToolCall(
            ToolCall::new("delegate", "Explore")
                .kind(ToolKind::Think)
                .status(ToolCallStatus::Pending),
        );
        liveness.observe(&pending);
        tokio::time::advance(Duration::from_secs(10)).await;
        liveness.observe(&pending);
        assert_eq!(
            liveness.snapshot(),
            PromptLivenessSnapshot {
                attempt: 1,
                window: Duration::from_secs(45),
                silent_elapsed: Duration::from_secs(10),
                running_tools: 0,
                pending_tools: 1,
                timing: TimingMode::Base,
                pending_kinds: kinds(&[("think", 1)]),
            }
        );
        liveness.observe(&SessionUpdate::ToolCall(
            ToolCall::new("delegate", "Explore").status(ToolCallStatus::InProgress),
        ));
        assert_eq!(
            liveness.snapshot(),
            PromptLivenessSnapshot {
                attempt: 1,
                window: Duration::from_secs(45),
                silent_elapsed: Duration::from_secs(10),
                running_tools: 1,
                pending_tools: 0,
                timing: TimingMode::Paused,
                pending_kinds: PendingToolKinds::default(),
            }
        );
        liveness.observe(&SessionUpdate::ToolCall(
            ToolCall::new("delegate", "Explore").status(ToolCallStatus::Completed),
        ));
        liveness.observe(&SessionUpdate::ToolCall(
            ToolCall::new("rejected", "Rejected").status(ToolCallStatus::Pending),
        ));
        liveness.observe(&SessionUpdate::ToolCall(
            ToolCall::new("rejected", "Rejected").status(ToolCallStatus::Failed),
        ));
        assert_eq!(
            liveness.snapshot(),
            PromptLivenessSnapshot {
                attempt: 1,
                window: Duration::from_secs(45),
                silent_elapsed: Duration::ZERO,
                running_tools: 0,
                pending_tools: 0,
                timing: TimingMode::Base,
                pending_kinds: PendingToolKinds::default(),
            }
        );
        liveness.next_attempt();
        liveness.observe(&pending);
        assert_eq!(
            liveness.snapshot(),
            PromptLivenessSnapshot {
                attempt: 2,
                window: Duration::from_secs(60),
                silent_elapsed: Duration::ZERO,
                running_tools: 0,
                pending_tools: 1,
                timing: TimingMode::Base,
                pending_kinds: kinds(&[("think", 1)]),
            }
        );
    }

    #[test]
    fn meaningful_activity_rearms_but_session_chrome_does_not() {
        let base = Instant::now();
        let timeout = SINGLE_WINDOW[0];
        let mut liveness = PromptLiveness::new_at(&SINGLE_WINDOW, base);
        let initial = base + timeout;

        liveness.observe_at(
            &SessionUpdate::UsageUpdate(UsageUpdate::new(10, 100)),
            base + Duration::from_secs(30),
        );
        assert_eq!(liveness.deadline(), Some(initial));

        liveness.observe_at(
            &SessionUpdate::Plan(Plan::new(Vec::new())),
            base + Duration::from_secs(60),
        );
        assert_eq!(liveness.deadline(), Some(base + Duration::from_secs(120)));
    }

    /// A pending delegation stays on the base window, where repeating its status does not renew it.
    #[test]
    fn pending_rearms_once_and_direct_terminal_rearms() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&SINGLE_WINDOW, base);
        let pending = SessionUpdate::ToolCall(
            ToolCall::new("tool", "Tool")
                .kind(ToolKind::Think)
                .status(ToolCallStatus::Pending),
        );

        liveness.observe_at(&pending, base + Duration::from_secs(10));
        liveness.observe_at(&pending, base + Duration::from_secs(20));
        assert_eq!(liveness.deadline(), Some(base + Duration::from_secs(70)));

        liveness.observe_at(
            &SessionUpdate::ToolCall(
                ToolCall::new("direct", "Direct").status(ToolCallStatus::Completed),
            ),
            base + Duration::from_secs(30),
        );
        assert_eq!(liveness.deadline(), Some(base + Duration::from_secs(90)));
    }

    #[test]
    fn parallel_running_tools_pause_only_their_own_prompt_window() {
        let base = Instant::now();
        let timeout = SINGLE_WINDOW[0];
        let mut first = PromptLiveness::new_at(&SINGLE_WINDOW, base);
        let second = PromptLiveness::new_at(&SINGLE_WINDOW, base);
        first.observe_at(
            &SessionUpdate::ToolCall(
                ToolCall::new("same-id", "Long test").status(ToolCallStatus::InProgress),
            ),
            base + Duration::from_secs(10),
        );
        first.observe_at(
            &SessionUpdate::ToolCall(
                ToolCall::new("parallel", "Other test").status(ToolCallStatus::InProgress),
            ),
            base + Duration::from_secs(20),
        );
        assert_eq!(first.deadline(), None);
        assert_eq!(second.deadline(), Some(base + timeout));

        first.observe_at(
            &SessionUpdate::ToolCall(
                ToolCall::new("same-id", "Long test").status(ToolCallStatus::Completed),
            ),
            base + Duration::from_secs(30),
        );
        assert_eq!(first.deadline(), None);
        first.observe_at(
            &SessionUpdate::ToolCall(
                ToolCall::new("parallel", "Other test").status(ToolCallStatus::Failed),
            ),
            base + Duration::from_secs(40),
        );
        assert_eq!(first.deadline(), Some(base + Duration::from_secs(100)));
    }

    #[test]
    fn expiry_walks_the_widening_schedule_then_exhausts() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&WIDENING_WINDOWS, base);
        assert_eq!(liveness.deadline(), Some(base + Duration::from_secs(45)));

        let first_expiry = base + Duration::from_secs(45);
        assert_eq!(
            liveness.next_attempt_at(first_expiry),
            Some(PromptRetry {
                retry: 1,
                max_retries: 2,
            }),
        );
        assert_eq!(
            liveness.deadline(),
            Some(first_expiry + Duration::from_secs(60))
        );

        // Progress inside a retry rearms that retry's own window, not the first one.
        let progress = first_expiry + Duration::from_secs(30);
        liveness.observe_at(&SessionUpdate::Plan(Plan::new(Vec::new())), progress);
        assert_eq!(
            liveness.deadline(),
            Some(progress + Duration::from_secs(60))
        );

        let second_expiry = progress + Duration::from_secs(60);
        assert_eq!(
            liveness.next_attempt_at(second_expiry),
            Some(PromptRetry {
                retry: 2,
                max_retries: 2,
            }),
        );
        assert_eq!(
            liveness.deadline(),
            Some(second_expiry + Duration::from_secs(90))
        );

        let third_expiry = second_expiry + Duration::from_secs(90);
        assert_eq!(liveness.next_attempt_at(third_expiry), None);
        assert_eq!(liveness.next_attempt_at(third_expiry), None);
    }

    #[test]
    fn a_retry_drops_the_stalled_attempts_tool_bookkeeping() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&WIDENING_WINDOWS, base);
        let pending = SessionUpdate::ToolCall(
            ToolCall::new("tool", "Tool")
                .kind(ToolKind::Think)
                .status(ToolCallStatus::Pending),
        );
        liveness.observe_at(&pending, base + Duration::from_secs(10));

        let expiry = base + Duration::from_secs(70);
        liveness.next_attempt_at(expiry);

        // The re-sent prompt may reuse the same tool id; its first pending must rearm again.
        liveness.observe_at(&pending, expiry + Duration::from_secs(20));
        assert_eq!(liveness.deadline(), Some(expiry + Duration::from_secs(80)));
    }

    #[test]
    fn a_single_window_schedule_never_retries() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&SINGLE_WINDOW, base);

        assert_eq!(
            liveness.next_attempt_at(base + Duration::from_secs(60)),
            None
        );
        assert_eq!(liveness.deadline(), Some(base + Duration::from_secs(60)));
    }

    const DEFAULT_WINDOW: [Duration; 1] = [Duration::from_secs(45)];

    /// Builds the parent `Task` opening exactly as the captured s1 sequence sends it.
    fn parent_delegate(status: ToolCallStatus) -> SessionUpdate {
        SessionUpdate::ToolCall(
            ToolCall::new("call-1", "Task")
                .kind(ToolKind::Think)
                .status(status),
        )
    }

    /// Builds the expected pending-kind counts of a snapshot.
    fn kinds(counts: &[(&'static str, usize)]) -> PendingToolKinds {
        PendingToolKinds(counts.iter().copied().collect())
    }

    /// Builds one normalized `_subagent/update` chunk as the connection translator emits it.
    fn subagent_chunk(delegate: Option<&str>) -> SessionUpdate {
        let mut source = json!({"sessionId":"sess-1","taskId":"task-1"});
        if let Some(delegate) = delegate {
            source["toolCallId"] = json!(delegate);
        }
        serde_json::from_value(json!({
            "sessionUpdate":"agent_message_chunk",
            "content":{"type":"text","text":"child progress"},
            "_meta":{"_subagent/update":source},
        }))
        .unwrap()
    }

    /// Builds one normalized subagent tool call whose inner id is already task-scoped.
    fn subagent_tool_call(delegate: &str) -> SessionUpdate {
        serde_json::from_value(json!({
            "sessionUpdate":"tool_call",
            "toolCallId":"subagent:6:task-1:call-2",
            "title":"Bash",
            "status":"pending",
            "_meta":{"_subagent/update":{"sessionId":"sess-1","taskId":"task-1","toolCallId":delegate}},
        }))
        .unwrap()
    }

    /// D6: child frames rearms the parent window while the delegation is open, and stop once the
    /// provider completed it; renewal never pauses and never counts the child as a running tool.
    #[tokio::test(start_paused = true)]
    async fn subagent_frames_renew_the_parent_window_only_while_the_delegation_is_open() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new(&DEFAULT_WINDOW);
        liveness.observe(&parent_delegate(ToolCallStatus::Pending));
        assert_eq!(liveness.deadline(), Some(base + Duration::from_secs(45)));

        tokio::time::advance(Duration::from_secs(10)).await;
        liveness.observe(&subagent_chunk(Some("call-1")));
        assert_eq!(liveness.deadline(), Some(base + Duration::from_secs(55)));
        // A child tool frame renews the same way and stays out of the parent's tool bookkeeping.
        tokio::time::advance(Duration::from_secs(5)).await;
        liveness.observe(&subagent_tool_call("call-1"));
        assert_eq!(liveness.deadline(), Some(base + Duration::from_secs(60)));
        assert_eq!(
            liveness.snapshot(),
            PromptLivenessSnapshot {
                attempt: 1,
                window: Duration::from_secs(45),
                silent_elapsed: Duration::ZERO,
                running_tools: 0,
                pending_tools: 1,
                timing: TimingMode::Base,
                pending_kinds: kinds(&[("think", 1)]),
            }
        );

        // The provider completes the delegation; later child frames must not keep renewing.
        tokio::time::advance(Duration::from_secs(5)).await;
        liveness.observe(&SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            "call-1",
            ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
        )));
        assert_eq!(liveness.deadline(), Some(base + Duration::from_secs(65)));
        tokio::time::advance(Duration::from_secs(10)).await;
        liveness.observe(&subagent_chunk(Some("call-1")));
        assert_eq!(liveness.deadline(), Some(base + Duration::from_secs(65)));
    }

    /// D6: missing or unknown outer ids, a failed delegation, and other providers' projections
    /// never renew the parent window.
    #[test]
    fn subagent_frames_without_an_open_known_delegation_do_not_renew() {
        let base = Instant::now();
        let later = base + Duration::from_secs(10);
        let unchanged = Some(base + Duration::from_secs(45));

        // Missing outer id: the frame displays child work but names no delegation.
        let mut liveness = PromptLiveness::new_at(&DEFAULT_WINDOW, base);
        liveness.observe_at(&parent_delegate(ToolCallStatus::Pending), base);
        liveness.observe_at(&subagent_chunk(None), later);
        assert_eq!(liveness.deadline(), unchanged);

        // Unknown outer id: no parent tool with that id was observed in this attempt.
        let mut liveness = PromptLiveness::new_at(&DEFAULT_WINDOW, base);
        liveness.observe_at(&parent_delegate(ToolCallStatus::Pending), base);
        liveness.observe_at(&subagent_chunk(Some("call-unknown")), later);
        assert_eq!(liveness.deadline(), unchanged);

        // Failed delegation: the parent call already ended in this attempt.
        let mut liveness = PromptLiveness::new_at(&DEFAULT_WINDOW, base);
        liveness.observe_at(&parent_delegate(ToolCallStatus::Failed), base);
        liveness.observe_at(&subagent_chunk(Some("call-1")), later);
        assert_eq!(liveness.deadline(), unchanged);

        // OpenCode projections carry no outer delegation id and keep the 20261020 exclusion.
        let mut liveness = PromptLiveness::new_at(&DEFAULT_WINDOW, base);
        liveness.observe_at(&parent_delegate(ToolCallStatus::Pending), base);
        liveness.observe_at(
            &SessionUpdate::AgentMessageChunk(
                agent_client_protocol_schema::v1::ContentChunk::new(
                    agent_client_protocol_schema::v1::ContentBlock::Text(
                        agent_client_protocol_schema::v1::TextContent::new("background"),
                    ),
                )
                .meta(child_meta(&valid_source())),
            ),
            later,
        );
        assert_eq!(liveness.deadline(), unchanged);
    }

    /// D6: renewal never lifts the delegate's own in-progress pause, and a retry drops the old
    /// attempt's delegation observations until the re-sent turn observes the delegate again.
    #[test]
    fn subagent_renewal_never_pauses_and_a_retry_clears_the_delegation() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&WIDENING_WINDOWS, base);
        liveness.observe_at(&parent_delegate(ToolCallStatus::InProgress), base);
        assert_eq!(liveness.deadline(), None);
        liveness.observe_at(
            &subagent_chunk(Some("call-1")),
            base + Duration::from_secs(10),
        );
        assert_eq!(liveness.deadline(), None);
        liveness.observe_at(
            &SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                "call-1",
                ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
            )),
            base + Duration::from_secs(20),
        );
        assert_eq!(liveness.deadline(), Some(base + Duration::from_secs(65)));

        // The retry starts a fresh attempt: the stale outer id no longer names an open delegate.
        let expiry = base + Duration::from_secs(65);
        liveness.next_attempt_at(expiry);
        liveness.observe_at(
            &subagent_chunk(Some("call-1")),
            expiry + Duration::from_secs(10),
        );
        assert_eq!(liveness.deadline(), Some(expiry + Duration::from_secs(60)));
        // The re-sent turn observes the delegate again; child frames renew the new window.
        liveness.observe_at(
            &parent_delegate(ToolCallStatus::Pending),
            expiry + Duration::from_secs(20),
        );
        assert_eq!(liveness.deadline(), Some(expiry + Duration::from_secs(80)));
        liveness.observe_at(
            &subagent_chunk(Some("call-1")),
            expiry + Duration::from_secs(30),
        );
        assert_eq!(liveness.deadline(), Some(expiry + Duration::from_secs(90)));
    }

    /// Builds a parent tool call with an explicit ACP kind and status.
    fn tool(id: &str, kind: ToolKind, status: ToolCallStatus) -> SessionUpdate {
        SessionUpdate::ToolCall(
            ToolCall::new(id.to_owned(), "Tool")
                .kind(kind)
                .status(status),
        )
    }

    /// Builds a parent status update that declares no kind of its own.
    fn tool_status(id: &str, status: ToolCallStatus) -> SessionUpdate {
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            id.to_owned(),
            ToolCallUpdateFields::new().status(status),
        ))
    }

    /// Builds a parent thought, which is meaningful activity for whichever window applies.
    fn thought() -> SessionUpdate {
        serde_json::from_value(json!({
            "sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"thinking"}
        }))
        .unwrap()
    }

    const PENDING_TOOL_WINDOW: Duration = Duration::from_secs(600);

    /// D1 row 2, the CodeAgent bash shape: an `execute` that only ever reports `pending` before
    /// `failed` pauses the clock for as long as it runs, and its end restarts the base window.
    #[test]
    fn a_pending_execute_pauses_until_it_ends() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&WIDENING_WINDOWS, base);
        liveness.observe_at(
            &tool("bash", ToolKind::Execute, ToolCallStatus::Pending),
            base + Duration::from_secs(5),
        );
        assert_eq!(liveness.deadline(), None);
        assert_eq!(liveness.snapshot().timing, TimingMode::Paused);
        let ended = base + Duration::from_secs(3600);
        liveness.observe_at(&tool_status("bash", ToolCallStatus::Failed), ended);
        assert_eq!(liveness.deadline(), Some(ended + Duration::from_secs(45)));
    }

    /// D1 row 3, the OpenCode large-write shape: a pending `edit` silently streaming its
    /// arguments gets the pending-tool window, every meaningful update renews that window, its
    /// `in_progress` pauses, and its end returns to the base window.
    #[test]
    fn a_pending_edit_uses_the_pending_tool_window() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&WIDENING_WINDOWS, base);
        let pending_at = base + Duration::from_secs(5);
        liveness.observe_at(
            &tool("write", ToolKind::Edit, ToolCallStatus::Pending),
            pending_at,
        );
        assert_eq!(liveness.deadline(), Some(pending_at + PENDING_TOOL_WINDOW));
        let renewed = pending_at + Duration::from_secs(300);
        liveness.observe_at(&thought(), renewed);
        assert_eq!(liveness.deadline(), Some(renewed + PENDING_TOOL_WINDOW));
        // Session chrome is still no activity under the long window.
        liveness.observe_at(
            &SessionUpdate::UsageUpdate(UsageUpdate::new(1, 100)),
            renewed + Duration::from_secs(10),
        );
        assert_eq!(liveness.deadline(), Some(renewed + PENDING_TOOL_WINDOW));
        liveness.observe_at(
            &tool_status("write", ToolCallStatus::InProgress),
            renewed + Duration::from_secs(79),
        );
        assert_eq!(liveness.deadline(), None);
        let done = renewed + Duration::from_secs(80);
        liveness.observe_at(&tool_status("write", ToolCallStatus::Completed), done);
        assert_eq!(liveness.deadline(), Some(done + Duration::from_secs(45)));
    }

    /// The pending-tool window does not widen with the retry schedule, and a missing kind counts
    /// as `other`, which also takes it.
    #[test]
    fn the_pending_tool_window_is_the_same_on_retries_and_covers_a_missing_kind() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&WIDENING_WINDOWS, base);
        let expiry = base + Duration::from_secs(45);
        liveness.next_attempt_at(expiry);
        let pending_at = expiry + Duration::from_secs(1);
        liveness.observe_at(&tool_status("mcp", ToolCallStatus::Pending), pending_at);
        assert_eq!(liveness.deadline(), Some(pending_at + PENDING_TOOL_WINDOW));
        assert_eq!(liveness.snapshot().pending_kinds, kinds(&[("other", 1)]));
    }

    /// The window length is injectable, so the actor's choice can be observed without its
    /// production length.
    #[test]
    fn the_pending_tool_window_is_injectable() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&SINGLE_WINDOW, base)
            .with_pending_tool_window(Duration::from_secs(5));
        liveness.observe_at(
            &tool("write", ToolKind::Edit, ToolCallStatus::Pending),
            base,
        );
        assert_eq!(liveness.deadline(), Some(base + Duration::from_secs(5)));
    }

    /// D1 row 4: a pending `think` delegation keeps the base window, so a stuck subagent is
    /// still found within 45 s; beside a pending non-delegation tool the long window applies and
    /// subagent frames renew that one instead.
    #[test]
    fn a_pending_delegation_keeps_the_base_window_unless_another_tool_is_pending() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&WIDENING_WINDOWS, base);
        liveness.observe_at(&parent_delegate(ToolCallStatus::Pending), base);
        assert_eq!(liveness.deadline(), Some(base + Duration::from_secs(45)));
        let renewed = base + Duration::from_secs(30);
        liveness.observe_at(&subagent_chunk(Some("call-1")), renewed);
        assert_eq!(liveness.deadline(), Some(renewed + Duration::from_secs(45)));

        let edit_at = renewed + Duration::from_secs(10);
        liveness.observe_at(
            &tool("write", ToolKind::Edit, ToolCallStatus::Pending),
            edit_at,
        );
        assert_eq!(liveness.deadline(), Some(edit_at + PENDING_TOOL_WINDOW));
        let child_at = edit_at + Duration::from_secs(20);
        liveness.observe_at(&subagent_chunk(Some("call-1")), child_at);
        assert_eq!(liveness.deadline(), Some(child_at + PENDING_TOOL_WINDOW));
        assert_eq!(
            liveness.snapshot().pending_kinds,
            kinds(&[("edit", 1), ("think", 1)])
        );
    }

    /// D1 switching: when a paused `execute` ends, a still-pending `edit` gets a full pending-tool
    /// window from that moment rather than a deadline left from before the pause.
    #[test]
    fn switching_timing_modes_starts_the_new_window_at_the_switch() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&WIDENING_WINDOWS, base);
        liveness.observe_at(
            &tool("write", ToolKind::Edit, ToolCallStatus::Pending),
            base,
        );
        liveness.observe_at(
            &tool("bash", ToolKind::Execute, ToolCallStatus::Pending),
            base + Duration::from_secs(1),
        );
        assert_eq!(liveness.deadline(), None);
        let ended = base + Duration::from_secs(12 * 60);
        liveness.observe_at(&tool_status("bash", ToolCallStatus::Completed), ended);
        assert_eq!(liveness.deadline(), Some(ended + PENDING_TOOL_WINDOW));
        assert_eq!(liveness.snapshot().timing, TimingMode::PendingTool);
    }

    /// The kind a tool last declared decides: an update that reclassifies a pending tool as
    /// `execute` pauses it, and a later repeated status without a kind keeps that kind.
    #[test]
    fn a_kind_update_reclassifies_a_pending_tool() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&WIDENING_WINDOWS, base);
        liveness.observe_at(
            &tool("call", ToolKind::Other, ToolCallStatus::Pending),
            base,
        );
        assert_eq!(liveness.deadline(), Some(base + PENDING_TOOL_WINDOW));
        liveness.observe_at(
            &SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                "call",
                ToolCallUpdateFields::new().kind(ToolKind::Execute),
            )),
            base + Duration::from_secs(10),
        );
        assert_eq!(liveness.deadline(), None);
        liveness.observe_at(
            &tool_status("call", ToolCallStatus::Pending),
            base + Duration::from_secs(20),
        );
        assert_eq!(liveness.deadline(), None);
    }

    /// A repeated `pending` that reclassifies an `execute` as an `edit` leaves the pause. The
    /// repeat itself never rearms, so only the switch starts the pending-tool window, from there.
    #[test]
    fn reclassifying_a_pending_execute_as_an_edit_starts_the_pending_tool_window() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&WIDENING_WINDOWS, base);
        liveness.observe_at(
            &tool("call", ToolKind::Execute, ToolCallStatus::Pending),
            base,
        );
        assert_eq!(liveness.deadline(), None);
        let switched = base + Duration::from_secs(100);
        liveness.observe_at(
            &SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                "call",
                ToolCallUpdateFields::new()
                    .kind(ToolKind::Edit)
                    .status(ToolCallStatus::Pending),
            )),
            switched,
        );
        assert_eq!(liveness.deadline(), Some(switched + PENDING_TOOL_WINDOW));
        assert_eq!(liveness.snapshot().timing, TimingMode::PendingTool);
    }

    /// Reports the same parent tool again as a child projection, from `at` on.
    fn projected_again(id: &str) -> SessionUpdate {
        SessionUpdate::ToolCallUpdate(
            ToolCallUpdate::new(id.to_owned(), ToolCallUpdateFields::new())
                .meta(child_meta(&valid_source())),
        )
    }

    /// A lone pending `edit` that turns into a child projection leaves the pending-tool window:
    /// the base window runs from that frame instead of the edit's ten minutes.
    #[test]
    fn a_pending_tool_that_becomes_a_projection_returns_to_the_base_window_from_there() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&WIDENING_WINDOWS, base);
        liveness.observe_at(
            &tool("write", ToolKind::Edit, ToolCallStatus::Pending),
            base,
        );
        assert_eq!(liveness.deadline(), Some(base + PENDING_TOOL_WINDOW));
        let projected = base + Duration::from_secs(60);
        liveness.observe_at(&projected_again("write"), projected);
        assert_eq!(
            liveness.deadline(),
            Some(projected + Duration::from_secs(45))
        );
        assert_eq!(liveness.snapshot().timing, TimingMode::Base);
    }

    /// A running parent tool that turns into a child projection ends the pause with a full base
    /// window from that frame, never the deadline that had already passed before the pause.
    #[test]
    fn a_running_tool_that_becomes_a_projection_restarts_the_base_window() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&WIDENING_WINDOWS, base);
        liveness.observe_at(
            &tool("read", ToolKind::Read, ToolCallStatus::InProgress),
            base,
        );
        assert_eq!(liveness.deadline(), None);
        let projected = base + Duration::from_secs(300);
        liveness.observe_at(&projected_again("read"), projected);
        assert_eq!(
            liveness.deadline(),
            Some(projected + Duration::from_secs(45))
        );
    }

    /// Projected child tools never take part: a subagent's pending `execute` cannot pause its
    /// parent, and it is not counted among the parent's pending tools.
    #[test]
    fn a_projected_child_execute_never_pauses_the_parent() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&WIDENING_WINDOWS, base);
        liveness.observe_at(&parent_delegate(ToolCallStatus::Pending), base);
        let child: SessionUpdate = serde_json::from_value(json!({
            "sessionUpdate":"tool_call",
            "toolCallId":"subagent:6:task-1:call-2",
            "title":"Bash",
            "kind":"execute",
            "status":"pending",
            "_meta":{"_subagent/update":{"sessionId":"sess-1","taskId":"task-1","toolCallId":"call-1"}},
        }))
        .unwrap();
        let child_at = base + Duration::from_secs(10);
        liveness.observe_at(&child, child_at);
        assert_eq!(
            liveness.deadline(),
            Some(child_at + Duration::from_secs(45))
        );
        assert_eq!(liveness.snapshot().pending_kinds, kinds(&[("think", 1)]));
    }

    /// Builds a child tool delta that omits every source namespace.
    fn sourceless_child_delta() -> SessionUpdate {
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            "subagent:6:task-1:call-2",
            ToolCallUpdateFields::new().status(ToolCallStatus::InProgress),
        ))
    }

    /// D3 ownership: parent frames always belong to the cancelled attempt; child frames only
    /// while their outer delegation is still open; session notifications never do.
    #[test]
    fn frames_after_a_cancel_are_attributed_by_the_source_rule() {
        let base = Instant::now();
        let mut liveness = PromptLiveness::new_at(&WIDENING_WINDOWS, base);
        liveness.observe_at(&parent_delegate(ToolCallStatus::Pending), base);
        liveness.observe_at(&subagent_tool_call("call-1"), base);
        let plan = SessionUpdate::Plan(Plan::new(Vec::new()));
        let cleared: SessionUpdate = serde_json::from_value(json!({
            "sessionUpdate":"tool_call_update",
            "toolCallId":"subagent:6:task-1:call-2",
            "_meta":{"opencode/child-session":null},
        }))
        .unwrap();
        let open_cases: Vec<(&str, SessionUpdate, bool)> = vec![
            ("parent thought", thought(), true),
            ("parent plan", plan, true),
            (
                "parent tool",
                tool_status("call-1", ToolCallStatus::Pending),
                true,
            ),
            (
                "child of an open delegation",
                subagent_chunk(Some("call-1")),
                true,
            ),
            (
                "sourceless delta of a known child",
                sourceless_child_delta(),
                true,
            ),
            ("child naming no delegation", subagent_chunk(None), false),
            (
                "child of an unknown delegation",
                subagent_chunk(Some("call-9")),
                false,
            ),
            (
                "session notification",
                SessionUpdate::UsageUpdate(UsageUpdate::new(1, 100)),
                false,
            ),
            ("cleared source returns to the parent", cleared, true),
        ];
        let actual: Vec<_> = open_cases
            .iter()
            .map(|(name, update, _)| (*name, liveness.belongs_to_attempt(update)))
            .collect();
        let expected: Vec<_> = open_cases
            .iter()
            .map(|(name, _, belongs)| (*name, *belongs))
            .collect();
        assert_eq!(actual, expected);

        // Once the delegation returned, its later child frames are background output (D6.2),
        // including the sourceless delta that inherits that delegation.
        liveness.observe_at(
            &tool_status("call-1", ToolCallStatus::Completed),
            base + Duration::from_secs(1),
        );
        assert_eq!(
            (
                liveness.belongs_to_attempt(&subagent_chunk(Some("call-1"))),
                liveness.belongs_to_attempt(&sourceless_child_delta()),
                liveness.belongs_to_attempt(&thought()),
            ),
            (false, false, true)
        );
    }

    /// A delta for a tool that never carried a source is the parent's, not "missing an outer
    /// id", so it blocks a re-send.
    #[test]
    fn a_sourceless_delta_of_a_never_sourced_tool_belongs_to_the_parent() {
        let liveness = PromptLiveness::new_at(&WIDENING_WINDOWS, Instant::now());
        assert!(liveness.belongs_to_attempt(&sourceless_child_delta()));
    }
}
