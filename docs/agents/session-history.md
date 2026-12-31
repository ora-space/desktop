# Session History

English | [中文](session-history.zh.md)

Ora records every conversation itself, in one append-only JSONL file per Session under
`<data root>/sessions/`. This is what lets a conversation outlive one provider: it is replayed
without asking the agent to recite it, and it can be handed to a different agent. The file format,
ordering rules and failure semantics belong to [`ora-history`](../../crates/history/README.md); this
document covers how the [agent runtime](agent-runtime.md) uses them.

Ora owns the transcript; the agent owns the model context. The transcript is portable between agents
and the context is not, which is why a switch replays nothing and injects instead.

## Steering the current turn

Agents that support automatic follow-ups and explicitly advertise steering show **Steer** during a reply. Click it to submit plain text to the current turn. Enter still queues a follow-up and Stop remains separate. Steering is unavailable while the agent awaits permission or an answer. The agent may finish part of its reply first and may ignore the guidance.

Confirmed guidance appears with the original turn. It cannot be edited or branched from separately. The queue waits for the receipt. If the guidance was not sent, you can queue it yourself. If delivery is unknown or history could not be saved, check the reply against the retained text before resuming the queue. Ora never resends guidance automatically.

## Queuing follow-ups

Once an ordinary session exists, press Enter or click Queue during a reply. Each session holds up to 20 plain-text messages of at most 32,000 UTF-16 code units each. Send attachments, file references, roles and skills after the turn ends. Desktop stores pending text locally and pauses all queues on restart. If the app closed during delivery, check the conversation before removing or explicitly resending that message.

Automatic continuation requires a stable Codex ACP 2.x release starting at 2.18.0 or Claude Agent ACP 0.x starting at 0.89.0. Other versions pause after each turn. Codex ACP 2.1.1 reports normal completion even on some upstream errors. Upgrade the adapter or select Resume for each message. A queued prompt times out without automatic retry. Confirm any changed target before resuming. If the model cannot be confirmed, the head stays pending. Desktop suppresses a completion reminder only after the next queued prompt is accepted.

Pending items stay out of history. After an explicit `end_turn` and operation cleanup, messages run one at a time in order, even after switching sessions. While paused, Enter adds to the end of the queue even when the agent is idle. Editing pauses the queue. Select Resume after saving. After a stop, abnormal ending or target change, check the session and attempted turns before continuing. Attempted messages never automatically rejoin the queue.

## Recording

### On-demand binding diagnostics

The conversation's **Session information / diagnostics** action combines the Ora session id,
provider binding timeline and existing runtime observations. The session menu opens the same
panel. Workflow run pages additionally expose an execution index, retaining separate node,
scope, iteration and failed-attempt references even when they share an Ora session.

The session-owned `getSessionBindings` query reads existing `Meta` and `AgentSwitched` records
in semantic sequence order, preserves repeated bindings and ignores `HandoffDelivered` as a
binding boundary. The current database row marks only the matching last segment, or supplies a
separate live segment with unknown recording time. History timestamps are recording times,
not provider creation times or recent live activity. Missing, incomplete and unsupported histories
remain visible alongside known current bindings. Reading never starts or loads a provider.

Queries accept at most 32 distinct sessions, stream files line-by-line serially within a batch
(parsing only `Meta`, `AgentSwitched`, and `Gap` while skipping `Update` bodies; bounded by a
1 MiB line buffer, an 8 MiB matched-binding budget, and a 1 GiB abnormal-file protection cap
that reports the session id and relative history file when exceeded), and recheck the session row
after IO. A changed row permits one retry; persistent
change returns a retry result. Oversized non-binding lines are stream-validated in constant memory
(valid UTF-8, a leading `{`, nesting depth at most 128, top-level strings at most 64 KiB, and
bounded number tokens); any violation marks the history incomplete. The frontend deduplicates reads without merging execution rows,
cancels scoped requests on close/switch and keeps failed batches separate from successful ones.
Provider ids are copied in full and remain outside public `Session` payloads, message bubbles and
session lists. Existing child details stay in the parent transcript; the panel can locate its
child tree by turn and group, mounting windowed rows without copying their contents into another view.

Provider attribution is retained inside the existing ACP updates: complete text/thought chunks keep
their metadata and annotations, and tool metadata replaces only the top-level namespaces present in
an increment (including explicit null). Text with different metadata cannot merge even when message
IDs collide or are absent; plans keep the latest snapshot per valid child session id, with
unattributed plans sharing the parent stream. A valid child source requires nonempty id and parentID
strings and a positive integer depth; explicit null or invalid sources follow parent-stream rules. A parent turn
ending does not imply that an explicitly projected OpenCode child tool completed. The JSONL schema
and paths are unchanged; older history with missing attribution remains readable but cannot recover
information that was never recorded.

- The runtime records what it chose to keep, not what it sent. A prompt is recorded from the request
  blocks before the agent is called, and the provider's echoed `user_message_chunk` is ignored, so
  context Ora injected never enters the record.
- Every turn has a number, recorded as the ACP `messageId` of all its user blocks. The renderer sends
  one with each message, and the runtime makes one up for turns without. A turn on screen is
  therefore recognized in the record whatever Ora added to it, and a turn that Ora began after a crash
  is not taken for the end of the one that was interrupted. Older records have no numbers; there the
  user's own words decide.
- Streamed updates are recorded before they are forwarded, so a client that disconnects mid-turn
  loses the stream, never the record.
- Every prompt turn closes with its `stopReason`, which also restores the tool calls that never
  finished.
- The response is a turn fence: updates and permission requests observed before it belong to the
  same operation, and the turn is recorded only after the fence settles. During cancellation the
  actor keeps consuming until the matching response within the grace period; if the provider does
  not settle, it records what it accepted before isolating the route.
- Each settled item is appended and flushed (not synced) and handed to the host's
  `RuntimeEvents::record_settled` before the next line is written, so a crash costs at most the item
  in flight and a mirroring host sees every line exactly once, in order.

### Tool and turn timing

Tool timing follows the ACP lifecycle, not receipt time. The first `pending` or `in_progress` update
anchors `startedAt`; `completed`, `failed` or the turn boundary freezes `durationMs` on a monotonic
clock. A tool that arrives already terminal has no timing because Ora never saw it start. Timing is
persisted only with the final tool snapshot, so older history stays readable and missing timing is
never invented.

Turn duration is reconstructed from the recorded user message and the matching `TurnEnded`. The
renderer receives anchors and final durations and repaints visible labels from one local one-second
clock, without polling the backend.

### Unfinished tool calls

After an automatic resend, history records a `PromptRetried` boundary within the same user turn.
Tool snapshots retain their provider-reported status across this boundary and at the end of the
retried turn. A late delta updates the original tool opening until the same ID is reopened.
After reopening, ACP deltas without attempt attribution update the new opening. If the same
ID was pending or in progress earlier in the turn before the final retry boundary, a
completion on the new opening does not count as a result for the final attempt.

ACP does not require agents to report a terminal tool status. For a turn without a resend, only a
normal end records unfinished parent calls as completed; every other ending (cancelled, out of tokens,
refused, or a lost connection, failed prompt, overflowing queue or disconnected client, all recorded
as cancelled) leaves them unfinished, because they may have been interrupted. The conversation view
shows such calls as interrupted, and a handoff transcript names their outcome as unreported.

### Integrity notices

A complete JSONL line that cannot be decoded is omitted from replay and reported as an
`unreadable_records` notice with the count; its turn position is not guessed. The conversation stays
writable. Recorded `Gap` entries replay as `unrecorded_content` notices. The UI keeps a
non-blocking warning above the conversation, and a handoff labels the transcript incomplete.

## Switching agents

`switchSessionAgent` moves a conversation onto another agent. The Session keeps its id, Workspace
and history; only the binding changes.

- The incoming provider session is handshaken (and optionally configured) before anything is torn
  down, so an unavailable agent leaves the conversation where it was. Switching to the current agent
  reports `session_agent_unchanged`; degraded history reports `session_history_degraded`.
- The client commits the switch with the next message rather than when the agent is picked, and
  returning to the current agent withdraws a pending switch.
- The old binding is released, not kept for a later switch back: its context stops at the moment it
  was left, and injecting a full transcript into a fresh session is simpler than reconciling a stale
  one.
- The transcript is injected lazily: the recorded conversation is prepended to the next prompt as a
  leading content block. ACP has no way to install a conversation, so every recorded turn collapses
  into one user message the receiving agent is shown, with a preamble explaining that.
- Whether the binding still owes its transcript is derived from the record (a trailing
  `AgentSwitched` with no `HandoffDelivered` after it), so it survives losing the actor and a
  restart.
- The debt is settled only when the provider accepts the prompt carrying the transcript. Anything
  earlier can still fail and leaves the debt for the next prompt. A connection lost after acceptance
  counts as delivered; failing to record delivery hands the transcript over again, which is the
  harmless direction to be wrong in.
- The response carries the new handshake's `availableCommands` and `configOptions`.
- The transcript has no size budget; a conversation larger than the receiving model's context fails
  at the provider.

A provider session Ora rebuilds because the agent could not restore it (see
[Agent runtime](agent-runtime.md#session-lifecycle)) goes through the same handoff pipeline, using
a neutral rebuild preamble (instead of claiming a different coding agent) unless an unsettled
cross-agent switch is still owed across the restart. The rebuilt binding stays out of the row until
the first handoff-settling prompt is accepted (including an empty history that injects no
transcript; a history read failure does not settle); once the row update succeeds, the runtime
appends `AgentSwitched` (`from == to`) followed by a single `HandoffDelivered` to history
(including when settling an earlier cross-agent switch that rebuilt on restart) so rotated provider
ids stay traceable without changing `SCHEMA_VERSION`. If the row update fails, neither line is
written; if the process crashes between the two lines, the next restart re-delivers the transcript
once in the safe direction.

## Session branching

Ordinary chat sessions can branch from a completed turn (`forkKind: after_turn`, cutoff `TurnEnded.seq + 1`) or
from editing a previously sent user message (`forkKind: edit`, cutoff is the first record `seq` of that user
message in the opened session). Both create snapshots without rewriting the parent history.

An explicit branch gets a separate numbered sidebar entry. An edit stays in the same entry (`entryId`),
even when editing an inherited question. Switch versions at the question to revisit the original path.
The entry keeps its source link and manual name. Later edits reuse the title or retained first question.
Replacing the root first question opens one Agent title acquisition window.

- **Stable anchors.** `LoadSessionEvent` carries `seq` on replayed updates and `TurnEnded`; live prompts
  report `PromptAccepted { turnId, userMessageSeq, handoffSettled }` once the provider accepts the request
  (distinct from `TurnStarted`, which precedes sending), and `Completed` carries `turnEndedSeq`. Clients use
  these persisted anchors rather than transient `ChatTurn.id` values.
- **Snapshot and lineage.** The child history starts with its own `Meta` at seq 0 and copies the opened
  session's records with `seq < cutoffSeq` while excluding parent `Meta`, `AgentSwitched`, and
  `HandoffDelivered`. `Gap` records survive; unreadable parent lines add a supplementary `Gap` after the copied
  prefix without overwriting any existing `seq`. The SQLite `sessions` row stores `root_session_id`,
  `parent_session_id`, `fork_from_seq` (lineage anchor in the original producer), `cutoff_seq` (exclusive
  snapshot cutoff in the currently opened session), `fork_mode` (`transcript_rebuild`), and `fork_kind`;
  `session_source_ranges` stores independent half-open `[start_seq, end_seq)` provenance over actual inherited
  records so prefix edits resolve their original producer even after the parent is deleted. Consecutive edits
  of the same first replacement message remain siblings under the original parent and anchor.
- **Branch handoff and budget.** A child with a non-empty inherited prefix (determined by source ranges) owes a
  branch transcript until an effective `HandoffDelivered` is recorded. A delivery followed by a turn that ends
  with `failure` and no output is ineffective and reopens the debt across restarts; user cancellation still
  settles delivery. The debt is detected from the record across restarts and before first delivery takes
  priority even if the session switches agents. Branch transcripts render only visible text, tool names and
  outcomes, and attachment placeholders, explicitly note that workspace files are not rolled back, and enforce
  the fixed 128 KiB UTF-8 byte budget over the final pre-send text by keeping recent complete turns, summarizing
  earlier turns with a bounded user prefix and omitted assistant body, and folding the oldest turns into an
  explicit omitted-range notice. If even the newest turn cannot fit, the prompt is blocked before recording or
  sending so the composer input is preserved. Regular cross-agent switches and same-agent rebuilds are
  unchanged.
- **Runtime and UI guardrails.** Branching requires a standalone chat session not currently streaming or
  awaiting permissions; creation is atomic, rejects concurrent in-flight forks of the same session, retries
  transient provider startup at most twice, and cleans up the child row, history file, and provider session on
  failure. Branch creation first writes a `<session-id>.jsonl.pending` marker, stages the snapshot as
  `.jsonl.tmp`, atomically renames it, commits it with the session row, and clears the marker after
  the commit. Startup removes `.jsonl.tmp` leftovers and removes a snapshot together with its marker
  only while the pending marker is still present and its session has no visible row; leftover
  markers for committed sessions are cleared, while histories without a pending marker are never
  deleted, so a missing database or an older restored backup cannot erase committed history. The UI checks workspace Git state and post-fork tool calls
  asynchronously (bounded by a short timeout, reporting unknown on timeout) to ask once for non-rollback
  acknowledgement. After an edit-resend,
  a confirmed pre-acceptance failure restores the draft and discards the unused snapshot. Uncertain edits
  stay hidden pending automatic recheck on reopen or manual recheck. In-flight edits are excluded.
  Recovery needs delivery evidence or an own reply after the new question. Inherited replies alone do
  not prove acceptance. Failure after acceptance keeps the version. Editing restores inline images and validates
  non-empty, changed input; historic Skill picks prompt reselection.

## Degraded history

A history that skips records is more dangerous than one that stops, because the gap is invisible to
whoever replays it. A failed write therefore stops recording that session:

- A turn already streaming finishes; the agent's work is real whether or not the file kept it.
- A turn whose own prompt could not be recorded is refused before the agent is called.
- The Session moves to `historyState: degraded` with the OS reason, and later prompts fail with
  `session_history_degraded` until it is resumed.
- `resumeSessionHistory` appends a `Gap` record naming what interrupted the file before accepting new
  content, then makes the Session writable again. It records the loss; it does not restore it.
- A history file that cannot be read at all degrades the Session the same way, because appending
  without knowing which positions are used would overwrite them. A load whose history cannot be read
  fails instead of showing an empty conversation.

## Deletion

Entry deletion checks the confirmed version IDs and acceptance flags, stops every live member and
revalidates membership in the soft-delete transaction. A stale confirmation or failed stop cancels deletion.
Independent branches survive. The transaction queues history removal. Startup retries unfinished cleanup.
Task and project cascades collect IDs before deletion and remove files on a best-effort basis.

ACP `session/delete` is used only to roll back a provider session that never
became visible; user-visible provider sessions are closed, never deleted, so provider-side history
survives. Reading a conversation does not make it `Running`, so only sessions actually attached hold a
task or project deletion off.
