# ora-session-store

Read-only projections of the conversations other agents kept on this machine.

Ora is not the only place its users talk to agents. Claude Code, OpenCode, Pi Agent, and
CodeAgentCLI each keep their own session store, and a user who worked in a terminal expects to
find that history in Ora. This crate derives listable summaries and transcript views from those
stores without ever writing to them.

## Responsibilities

- Resolve where each agent keeps sessions, honouring the same environment variables the agent's
  CLI reads (`CLAUDE_CONFIG_DIR`, `OPENCODE_DB`, `XDG_DATA_HOME`, `PI_CODING_AGENT_SESSION_DIR`,
  `PI_CODING_AGENT_DIR`, `CODEAGENT3_CONFIG_DIR`, and home directories).
- Expose open harness identifiers (`HARNESS_CLAUDE_CODE`, `HARNESS_OPENCODE`, `HARNESS_PI`,
  `HARNESS_CODEAGENTCLI`), static metadata via `known_harnesses()`, and CLI resume fragments via
  `resume_cli_command()`.
- Read Claude Code's append-only JSONL (skipping in-flight trailing lines, deduplicating usage
  by `message.id`, parsing inline images, and merging subagent transcripts).
- Read OpenCode's SQLite database in either its 1.x or 2.x layout without taking locks.
- Read Pi Agent's tree-structured v3 JSONL (projecting the latest active leaf back to root,
  counting branches, skipping oversized toolResult blobs during list scans, and parsing images).
- Read CodeAgentCLI's append-only JSONL (`$CODEAGENT3_CONFIG_DIR` / `~/.cac`, normalizing mixed
  timezone timestamps to UTC, distinguishing `isUserPrompt` from `toolUseResult`, and merging
  streamed `message.id` rows).

## Non-responsibilities

- No writes: never creates, modifies, renames, or deletes files in an agent's store.
- No processes: never launches an agent CLI to ask for its history.
- No public contract or error mapping: `ora-backend` owns the DTOs and status mapping.

## Public boundary

`resolve_stores(&lookup)` discovers every installed store and returns `Vec<NativeStore>`.
`NativeStore` implements `NativeSessionStore` (`harness_id`, `list_sessions`,
`read_transcript`). `known_harnesses()` lists every supported harness so higher layers stay
data-driven as more agents (such as Codex) are added.

## File layout

- `claude.rs`: Claude Code discovery, summary scan, transcript, image, and subagent reading.
- `codeagent.rs`: CodeAgentCLI (`$CODEAGENT3_CONFIG_DIR` / `~/.cac`) discovery, UTC timestamp normalization, `isUserPrompt` vs `toolUseResult` filtering, `message.id` chunk merging, and subagent reading.
- `opencode.rs`: OpenCode 1.x/2.x readers, schema detection, and SQL paging for 2.x.
- `pi.rs`: Pi Agent v3 discovery, summary scan, active-branch projection, and image parsing.
- `sqlite.rs`: lock-free `immutable=1` connection and WAL snapshot copy.
- `json.rs`: line-oriented JSONL reader tolerating in-flight trailing writes.
- `tests/golden_fixtures.rs`: redacted real-world fixtures for Claude Code, OpenCode, Pi Agent, and CodeAgentCLI.

See [Native Sessions](../../docs/agents/native-sessions.md) for the user-facing behaviour.
