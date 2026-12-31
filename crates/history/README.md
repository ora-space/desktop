# ora-history

Ora's durable record of what a conversation was.

Ora is an ACP client, so the model context behind a session lives inside the agent CLI serving it. Owning the transcript separately is what lets a conversation outlive one provider: it can be replayed without asking the agent to recite it, and it can be handed to a different agent entirely.

## Responsibilities

- Assemble a live ACP `SessionUpdate` stream into settled history records, merging streamed chunks into whole messages.
- Append those records to one append-only JSONL file per Ora session.
- Read a file back into conversation order, tolerating a write that a crash cut short.
- Render a recorded conversation as the handoff block sent to a different agent CLI.

## Non-responsibilities

- No ACP work. The crate never speaks to a provider, and nothing here decides when a session loads, prompts, or switches.
- No database access. Session rows, their lifecycle, and their degraded-write state belong to `ora-backend` and `ora-db`.
- No policy. Which agent a conversation moves to, and when a transcript is injected, is the runtime's decision.

## Public boundary

`HistoryAssembler` turns updates into `AssembledRecord`s. `HistoryWriter` appends them and `remove_session_history` deletes a file. `read_session_history` returns a `SessionHistory` whose `HistoryIntegrity` says whether every complete line survived decoding. `render_handoff` turns one into the handoff block a new provider binding receives for a given `HandoffReason`, `pending_handoff_reason` reports whether and why the current binding still owes one, and `binding_needs_handoff` answers the boolean form. `history_path` derives where a session's file lives, `mark_branch_snapshot_committed` clears the pending marker after a branch's session row commits, and `remove_uncommitted_history_files` reclaims interrupted pending branch snapshots, `.jsonl.tmp` staging files, and leftover markers without touching unmarked histories or unrelated files. Everything else is private.

## File layout

`<root>/<id[0..2]>/<id[2..4]>/<session-id>.jsonl`, sharded the way Git shards its object store. Session identifiers are random UUID v4 values, so the leading hex characters distribute evenly. The path is derived, never stored: a recorded location would be a second thing that can disagree about where a session's history lives.

## Record model

Every line is a `HistoryLine`: a local RFC 3339 timestamp, a position, and one `HistoryRecord`.

New files identify schema version 2. Version 2 adds optional `toolTiming` to an `Update`: `startedAt` is a local RFC 3339 anchor and terminal snapshots may also carry monotonic `durationMs`. The reader accepts version 1, version 2, and mixed append histories; absent timing decodes as `None`, so no database migration or JSONL rewrite is required. Writers may append timed records to an existing version 1 file, and older writers may append records without timing to a version 2 file because the field is additive and optional.

`Update` carries assembled ACP updates — one per settled message, thought, tool call, or plan — so replaying a file reproduces the conversation with no chunk merging on the read side. `Meta` opens the file. `TurnEnded` closes a prompt turn with its stop reason, which is the one thing provider replay never carried: without it a cancelled turn is indistinguishable from a completed one. `AgentSwitched` records a rebind onto a new provider session (either a move to another CLI or a same-agent rebuild with `from == to`), and `HandoffDelivered` records that the provider session named by the switch or rebuild was given the transcript. `Gap` marks content a failed write lost.

An automatic resend appends `{"type":"promptRetried"}` inside the same user turn. Cancel-drain updates retain their original position before the boundary. Tools in a retried turn keep the status the agent reported, including at a clean `EndTurn`. A new opening can reuse a tool ID after the boundary.

The format stays at version 2 because the reader decodes individual records, and existing files can receive a boundary without changing their header or rewriting prior lines. New readers use the original turn window for files without a boundary. Older builds cannot decode `promptRetried`: after a downgrade, or when sharing a data root, an old reader marks a history containing it `Damaged`. Deriving a parked node’s completion from that history adds `history_integrity_gap`.

**重试记录与版本兼容。** 自动重发在同一用户回合内追加 `{"type":"promptRetried"}`。取消排空阶段的更新归入旧尝试，新尝试可用相同 ID 重新发起工具调用。重试回合在 `EndTurn` 时保留工具实际报告的状态。文件继续使用版本 2，读取器逐条解码，新边界可追加到旧文件，无需改写文件头或既有记录。没有边界时沿用原回合窗口。降级或让旧版共享数据目录时，旧版无法解析 `promptRetried`，会将包含该记录的历史判为 `Damaged`，据此生成的节点停靠快照含 `history_integrity_gap`。

Agent identities are stored as the same namespaced text the database uses, not as Rust variant names, so an archived file does not depend on how the enum is spelled today.

## Invariants

- **Single writer.** Exactly one writer may exist per file, guaranteed structurally: the session's runtime actor owns it and serializes every operation on that session. Two Ora processes sharing one data root would violate this and is not supported.
- **Positions, not file order, define the timeline.** Records are appended when they settle rather than when they appeared, so a tool call that opened early and finished late is written after a message that started later. Readers sort on the position to repair this.
- **A repeated position means a correction.** A tool call that changes after being written is appended again under its original position. Readers keep the last record for a position.
- **Chunks are never stored.** A message reaches the file once, whole. Text merges by ACP `messageId`; a changed id settles the previous message. Text carrying no id has no identity to merge on, so contiguity stands in for one: the run is closed by any entry that takes its own position — a tool call, a plan, an image — and otherwise by the turn ending. Without that, an agent omitting `messageId` would collapse a whole turn's text into one record anchored at its first chunk, recorded ahead of every tool call it describes.
- **Timing does not defeat compaction.** Pending and running tool updates remain in memory and are not appended merely to preserve their timestamps. The pending tool snapshot retains its first observed start, and only the settled tool record carries timing. A direct terminal update has no trustworthy start and therefore carries no timing; missing data is never inferred from record append time.
- **A tool call is settled only by evidence, never by assumption.** ACP does not require an agent to report a terminal status, and one that simply moves on leaves the call frozen at `pending` or `in_progress` — a state no reader can tell apart from work still in flight. In a turn without an automatic retry, a normal parent turn end is evidence the call it left open ran to completion, and only there is it recorded as completed. Every other ending cut the turn short, so the unfinished status stands and `TurnEnded` carries the reason; the runtime records a broken connection and a failed prompt as cancelled, so those are covered by the same rule. A terminal status the agent did report is never reinterpreted. The inference is deliberate and lossy: a completed status in the file may be the agent's report or Ora's, and the two are not distinguishable after the fact.

## Failure semantics

- A missing file is an empty history, not an error. A session that was never prompted has nothing recorded, and neither does one created before Ora owned its own history.
- The reader silently discards a final line that lacks a newline and cannot be decoded, as an interrupted write can leave such a tail. Before the next append, the writer truncates that tail or adds the missing newline if the final record decodes successfully. Any other unparseable line is omitted and returns `HistoryIntegrity::Damaged` with its count. Its logical position is deliberately not guessed: append order is not timeline order, and an unreadable line may have corrected a position that still has an older valid record.
- Writes are flushed, not synced. Losing the last records to a power cut is an accepted trade for keeping a long turn's appends off the disk's latency path.
- Deleting a session's history removes its file and leaves its two shard directories in place. They are shared with every other session whose identifier starts the same way, so removing one that looks empty would race a session being created alongside it.
- Branch creation first creates `<session-id>.jsonl.pending`, then stages the snapshot as `<session-id>.jsonl.tmp`, atomically renames it into place, commits the child session row, and only then clears the marker with `mark_branch_snapshot_committed` (session history deletion also removes any pending marker). Startup cleanup removes leftover `.jsonl.tmp` staging files, removes a `.jsonl` snapshot together with its marker only while the marker is present and the derived session id has no visible row, and clears leftover markers whose session row is visible. A `.jsonl` without a pending marker is never deleted, so a missing database or a restored older backup cannot erase committed history; unrelated files under the sessions root are ignored.
- Every write error is a reason to stop writing that session, never to retry silently. A history that skips records is more dangerous than one that stops, because the gap is invisible to whoever replays it — see the degraded-write handling in [ACP Agent Runtime](../../docs/agents/agent-runtime.md).

## Handoff rendering

ACP cannot install a conversation into an agent: `session/new` takes no context and `session/prompt` takes a single user turn. Every recorded turn therefore collapses into one user message, and the receiving agent sees a transcript it is being shown rather than one it took part in. The preamble exists to say so.

The transcript keeps user messages and assistant replies in full and reduces each tool call to its title and outcome. Reasoning, tool inputs and outputs, plans, and session chrome are dropped: they belong to the agent that produced them, are stale on arrival, or would crowd out the conversation itself. Text that contains the block's own markers is neutralized so a transcript cannot close the section wrapping it. A damaged history is labelled incomplete with the unreadable-record count and unknown placement, even when no conversation record survived, so the successor never receives a partial transcript described as complete.

There is no size budget. A long conversation can exceed the receiving model's context window, and that failure surfaces from the provider.

`binding_needs_handoff` and `pending_handoff_reason` answer whether the agent currently bound to a session has been shown what came before it (and whether an unsettled debt originated from a cross-agent switch or a same-agent rebuild), reading the records after the most recent `HandoffDelivered`: `HandoffDelivered` closes every switch before it, while an unsettled `AgentSwitched` keeps the debt open (`from != to` yields `CrossAgentSwitch`; only `from == to` yields `SameAgentRebuild`). A user turn deliberately settles nothing. The runtime records a prompt before sending it, so a user turn sitting after a switch is equally consistent with a delivered transcript and with a `session/prompt` that never left the process — reading it as proof of delivery is what would lose a transcript permanently. A switch or same-agent rebuild whose delivery the file cannot prove is therefore read as still owed, because handing a transcript over twice costs a repeated history while skipping it leaves an agent answering a conversation it cannot see. Same-agent rebuilds append `AgentSwitched` (`from == to`) followed by `HandoffDelivered` once the first handoff-settling prompt is accepted (even when history is empty and carries no transcript) and the row update succeeds, so a crash between the two lines also fails safe by re-delivering once with the neutral rebuild preamble (unless an earlier unsettled cross-agent switch is still open, in which case the cross-agent preamble is kept). A file with no switch at all owes nothing: there is no binding to bring up to date.

## Interactions

`ora-backend`'s agent runtime owns every instance of these types, supplies the clock, and decides when to write, replay, hand off, or delete. The official `agent-client-protocol-schema` crate supplies the ACP vocabulary the records are built from, `ora-contracts` supplies Ora's application events, and `ora-domain` supplies the CLI identity. See [ACP Agent Runtime](../../docs/agents/agent-runtime.md).
