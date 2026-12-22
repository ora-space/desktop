# ora-session-store

Read-only projections of the conversations other agents kept on this machine.

Ora is not the only place its users talk to agents. Claude Code, OpenCode, Pi Agent, and
CodeAgentCLI each keep their own session store, and a user who worked in a terminal expects to
find that history in Ora. This crate derives listable summaries and transcript views from those
stores without ever writing to them. All four agents are machine-verified; CodeAgentCLI's
layout and resume command were verified against `1.2615.02.05` on Windows (circus#1726).
Ownership of native sessions (which ones Ora created) is not decided here: the backend
proves it from Ora's binding history. For `codeagentcli` that proof currently fails closed
harness-wide until the official plugin's ACP-id-to-store-id mapping is verified
(circus#1967): the backend marks its unproven rows `unknown` and refuses resume commands.

## Responsibilities

- Resolve where each agent keeps sessions, honouring the same environment variables the agent's
  CLI reads (`CLAUDE_CONFIG_DIR`, `OPENCODE_DB`, `XDG_DATA_HOME`, `PI_CODING_AGENT_SESSION_DIR`,
  `PI_CODING_AGENT_DIR`, `CODEAGENT3_CONFIG_DIR`, and home directories).
- Expose open harness identifiers (`HARNESS_CLAUDE_CODE`, `HARNESS_OPENCODE`, `HARNESS_PI`,
  `HARNESS_CODEAGENTCLI`), static metadata via `known_harnesses()`, and CLI resume fragments
  via `resume_cli_command()`.
- Read Claude Code's append-only JSONL (skipping in-flight trailing lines, deduplicating usage
  by `message.id`, parsing inline images, and merging subagent transcripts).
- Read OpenCode's SQLite database in either its 1.x or 2.x layout without taking locks; a
  database with neither session table is reported as `UnsupportedLayout`, never listed as empty.
- Read Pi Agent's tree-structured v3 JSONL (projecting the latest active leaf back to root,
  counting branches, skipping oversized toolResult blobs during list scans, and parsing images).
- Read CodeAgentCLI's append-only JSONL (lossy encoded project directories with the authoritative
  `cwd` taken from records, mixed local-offset/UTC timestamps normalized to UTC, streamed
  assistant chunks merged by `message.id` with usage taken from the LAST chunk because the
  first carries zeros, `isUserPrompt`/`toolUseResult` role discrimination, subagent transcripts
  merged by timestamp with the `.meta.json` `description` as display label and the file stem
  as stable grouping id, and `file-history-snapshot`/`stop_hook_summary` bookkeeping skipped).
- Keep JSONL reading byte-oriented: a tail window may start inside a multi-byte character and a
  corrupted line is skipped like a malformed one, so neither fails the whole harness list.
- Enforce the declared hard limits: at most `MAX_LIST_SESSIONS` (2000) newest rows per harness,
  a `MAX_TRANSCRIPT_FILE_BYTES` (64 MiB) tail window per JSONL file and a
  `MAX_TRANSCRIPT_SESSION_BYTES` (128 MiB) session budget for multi-file Claude Code and
  CodeAgentCLI transcripts (main first, subagents newest-mtime first, older subagents dropped
  whole), a `MAX_SNAPSHOT_BYTES` (256 MiB) cap on the main-database + WAL snapshot copy, and
  bounded list scans (`MAX_LIST_SCAN_FILE_BYTES` 8 MiB head/tail windows per file — identity
  columns from the head window only, `cwd` may fall back to the tail —
  `MAX_LIST_SCAN_TOTAL_BYTES` 256 MiB per harness query, newest-mtime first); each overflow
  degrades explicitly (`truncated` / `statsTruncated` flags, `StoreTooLarge`) instead of
  reading without bound.
- Refuse a snapshot whose source changed between the two file copies (`SnapshotInconsistent`),
  so a mixed-generation copy is never served.
- `NativeSessionReader` owns the host lifecycle caches: an in-memory JSONL transcript cache
  (`MAX_TRANSCRIPT_CACHE_BYTES` 128 MiB source bytes, LRU, 30 s idle / 120 s absolute active
  expiry, candidate-list and readability validation, same-key miss coalescing) and the
  OpenCode snapshot cache (256 MiB / 4 entries LRU, 15 s idle / 60 s absolute active expiry),
  plus the 5 s active sweeper stopped and cleared on shutdown. Snapshots live only in the
  current user's application cache directory under `native-session-snapshots/` with 0700
  directories and 0600 files, are reused only for an identical full fingerprint (including
  both DB and WAL modification times), and are cleaned by invalidation, eviction, expiry,
  normal shutdown and the next startup's terminated-instance sweep (OS exclusive per-instance
  liveness lock; hidden staging publication).

## Non-responsibilities

- No writes: never creates, modifies, renames, or deletes files in an agent's store.
- No processes: never launches an agent CLI to ask for its history.
- No public contract or error mapping: `ora-backend` owns the DTOs and status mapping.
- No ownership decisions: whether a native session was created by Ora is proven by the backend
  from Ora's binding history, never inferred from directory shape here.

## Public boundary

`resolve_stores(&lookup)` discovers every installed store and returns `Vec<NativeStore>`.
`NativeStore` implements `NativeSessionStore` (`harness_id`, `list_sessions`, `session_summary`,
`read_transcript`); `NativeSessionReader` wraps the same operations with the host-owned
transcript and snapshot caches, lifecycle sweeper and shutdown hook, and `NativeSessionReaderConfig`
injects limits, policies, clock, snapshot root and sweep interval for deterministic tests.
`list_sessions` returns a `SessionListRead` carrying the `truncated` flag,
`session_summary` reads one session's own record without scanning the store, and transcripts carry
their own `truncated` flag when a byte window was applied. Transcript paging cursors count source
records (entries for JSONL, conversation rows for OpenCode), so rows that render nothing still
advance them and no page skips what it never showed.
`known_harnesses()` lists every supported harness so higher layers stay data-driven as more
agents (such as Codex) are added.

## File layout

- `claude.rs`: Claude Code discovery, summary scan, transcript, image, and subagent reading.
- `opencode.rs`: OpenCode 1.x/2.x readers, schema detection, and SQL paging for 2.x. A finished
  tool call is emitted as `ToolUse` plus its `ToolResult`, so the reader keeps the call's name
  and input next to its output.
- `pi.rs`: Pi Agent v3 discovery, summary scan, active-branch projection, and image parsing.
- `codeagent.rs`: CodeAgentCLI discovery, summary scan, role discrimination, and subagent file
  filtering.
- `codeagent/transcript.rs`: streamed-chunk merging by `message.id`, last-chunk usage accounting,
  subagent interleaving, and content-block projection.
- `sqlite.rs`: lock-free `immutable=1` connection and full source fingerprint (DB/WAL lengths,
  modification times and header fields). The WAL is located by SQLite's own rule
  (`<database file name>-wal`, whatever the database is called).
- `transcript_budget.rs` / `transcript_cache.rs` / `transcript_page.rs`: shared 128 MiB session
  budget planning, byte-accounted LRU/TTL transcript cache with miss coalescing, and shared
  page assembly with fresh CodeAgentCLI sidecar labels.
- `reader.rs`: `NativeSessionReader` lifecycle object combining both caches, active sweeper,
  explicit sweeps and shutdown.
- `snapshot.rs` + `snapshot/`: owner-private snapshot root, OS-locked instance lifecycle,
  startup sweep, fingerprinted reuse/LRU/TTL cache and deferred directory cleanup.
- `json.rs`: byte-oriented JSONL reader tolerating in-flight trailing writes and undecodable
  lines, with a capped tail-window open for transcript and list reads.
- `tests/golden_fixtures.rs`: redacted real-world fixtures for Claude Code, OpenCode, Pi Agent,
  and CodeAgentCLI.
- `tests/hard_limits.rs`: boundary tests for the list, transcript-byte, and snapshot caps.
- `tests/session_budget.rs`: the D1 128 MiB session-budget boundary table for Claude Code
  and CodeAgentCLI, mtime ordering, internal-prefix filtering and Pi exact-window boundaries.

See [Native Sessions](../../docs/agents/native-sessions.md) for the user-facing behaviour.
