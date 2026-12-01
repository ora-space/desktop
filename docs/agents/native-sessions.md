# Native Sessions

English | [中文](native-sessions.zh.md)

Ora can show conversations that Claude Code, OpenCode, Pi Agent, and CodeAgentCLI stored on this
machine, including ones that were never started from Ora. The view is read-only: Ora never writes
to an agent's files, never starts an agent process to read them, and does not adopt a native
session as an Ora session. From a native session the user can read the formatted transcript and
copy the command that resumes it in its own agent's CLI.

This is distinct from [Session history](session-history.md), which covers Ora's own recorded
conversations. Native sessions are identified by `(harness, nativeSessionId)` where `harness`
is an open stable identifier (`"claude_code"`, `"opencode"`, `"pi"`, `"codeagentcli"`, and future
harnesses), paired with dynamic descriptors so adding new agents requires no frontend enum
changes.

## Where the data comes from

Each agent owns its store. Ora resolves the same locations the agent's CLI uses:

| Agent        | Location                                                                                                 | Format                                                                                                                                                         |
| ------------ | -------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Claude Code  | `$CLAUDE_CONFIG_DIR`, else `~/.claude`, then `projects/<encoded-cwd>/<session-uuid>.jsonl`               | Append-only JSONL; subagent transcripts in a sibling `<session-uuid>/subagents/agent-<id>.jsonl` directory                                                     |
| OpenCode     | `$OPENCODE_DB`, else `$XDG_DATA_HOME/opencode/opencode.db` (XDG on every platform, including Windows)    | SQLite in WAL mode; 1.x `session`/`message`/`part`, 2.x `session_v2`/`session_message`                                                                         |
| Pi Agent     | `$PI_CODING_AGENT_SESSION_DIR`, else `$PI_CODING_AGENT_DIR/sessions`, else `~/.pi/agent/sessions/<cwd>/` | Tree-structured v3 JSONL (`id`/`parentId`); active branch is projected from the latest leaf back to root                                                       |
| CodeAgentCLI | `$CODEAGENT3_CONFIG_DIR`, else `~/.cac`, then `projects/<encoded-cwd>/<session-uuid>.jsonl`              | Append-only JSONL (`uuid`/`parentUuid`); distinguishes `isUserPrompt` vs `toolUseResult`, normalizes mixed timezones to UTC, merges streamed `message.id` rows |

A store is discovered on every request rather than cached, so an agent installed while Desktop
is running appears without a restart. The list response returns `harnesses[]` descriptors with
each agent's display name, session count, and availability status (`available`, `not_installed`,
`unsupported_layout`, `read_failed`), so the filter menu stays dynamic and never crowds the
header as more agents are added.

## Reading without disturbing the agent

- **Claude Code, Pi Agent, and CodeAgentCLI JSONL** are read line by line; a trailing line
  without a newline is an in-flight write and is skipped until complete.
- **OpenCode SQLite** is opened with `immutable=1`, taking no locks and creating no `-shm`
  sidecar; when a non-empty WAL is present, the database and WAL are copied to a private
  snapshot directory for the duration of the read.

## Presentation and formatting

- **Two-pane layout**: entering Local Sessions replaces the workspace tree in the resizable
  left sidebar with a virtualized, time-grouped session list (search, multi-select Agent
  filter, project filter, and a toggle for zero-message empty sessions), leaving the main pane
  full-width for reading.
- **Readable transcripts**: user prompts and assistant replies render with Ora's
  `MarkdownDocument` (GFM + Shiki highlighting). Agent-injected XML context blocks
  (`<available_skills>`, `<system-reminder>`, etc.) collapse into an expandable chip above the
  prompt. Consecutive thinking and paired tool calls group into a collapsible activity timeline
  with colored line diffs for file edits, terminal styling for shell commands, and clickable
  inline previews for image attachments.

## Resuming in the agent

The resume command is rendered by the backend with shell-specific quoting:
`claude --resume <id>`, `opencode --session <id>`, `pi --session <id>`, or
`cac --resume <id>`, preceded by a change to the session's working directory. The header action
copies the host OS shell command in one click, with a dropdown to inspect the full command or
switch between PowerShell and POSIX shells.

## Scope

Read-only. Ora does not delete, rename, or modify native sessions, does not continue one
inside Ora, and does not carry a native session over to another agent.

Implementation: [`ora-session-store`](../../crates/session-store/README.md) reads the stores;
`crates/backend/src/native_session.rs` maps them onto `crates/contracts/src/native_session.rs`;
the `native-sessions` feature in `packages/app-shell` renders the sidebar list and reader.
