# Native Sessions

English | [中文](native-sessions.zh.md)

Ora can show conversations that Claude Code, OpenCode, Pi Agent, and CodeAgentCLI stored on
this machine, including ones that were never started from Ora. The view is read-only: Ora
never writes to an agent's files, never starts an agent process to read them, and does not
adopt a native session as an Ora session. From a native session the user can read the
formatted transcript and copy the command that resumes it in its own agent's CLI — unless
Ora created that session itself (see below).

All four agents joined after verification on real machines; CodeAgentCLI's storage layout and
resume command were verified against CodeAgentCLI `1.2615.02.05` on Windows (circus#1726).
Further agents join through the same open contract without frontend changes.

This is distinct from [Session history](session-history.md), which covers Ora's own recorded
conversations. Native sessions are identified by `(harness, nativeSessionId)` where `harness`
is an open stable identifier (`"claude_code"`, `"opencode"`, `"pi"`, `"codeagentcli"`, and
future harnesses), paired with dynamic descriptors so adding new agents requires no frontend
enum changes.

## Where the data comes from

Each agent owns its store. Ora resolves the same locations the agent's CLI uses:

| Agent        | Location                                                                                                 | Format                                                                                                                                                                                                                                                                                                                                                                                                 |
| ------------ | -------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Claude Code  | `$CLAUDE_CONFIG_DIR`, else `~/.claude`, then `projects/<encoded-cwd>/<session-uuid>.jsonl`               | Append-only JSONL; subagent transcripts in a sibling `<session-uuid>/subagents/agent-<id>.jsonl` directory                                                                                                                                                                                                                                                                                             |
| OpenCode     | `$OPENCODE_DB`, else `$XDG_DATA_HOME/opencode/opencode.db` (XDG on every platform, including Windows)    | SQLite in WAL mode; 1.x `session`/`message`/`part`, 2.x `session_v2`/`session_message`                                                                                                                                                                                                                                                                                                                 |
| Pi Agent     | `$PI_CODING_AGENT_SESSION_DIR`, else `$PI_CODING_AGENT_DIR/sessions`, else `~/.pi/agent/sessions/<cwd>/` | Tree-structured v3 JSONL (`id`/`parentId`); active branch is projected from the latest leaf back to root                                                                                                                                                                                                                                                                                               |
| CodeAgentCLI | `$CODEAGENT3_CONFIG_DIR`, else `~/.cac`, then `projects/<encoded-cwd>/<session-uuid>.jsonl`              | Append-only JSONL; subagent transcripts in a sibling `<session-uuid>/subagents/agent-<agentId>.jsonl` (each beside a `.meta.json` sidecar whose `description` labels the subagent block while the file stem stays the grouping key); oversized tool outputs spill to `<session-uuid>/tool-results/` while the record keeps a pointer plus a 2KB preview, rendered as-is without reading the spill file |

A store is discovered on every request rather than cached, so an agent installed while Desktop
is running appears without a restart. The list response returns `harnesses[]` descriptors with
each agent's display name, returned session count, availability status (`available`,
`not_installed`, `unsupported_layout`, `read_failed`), and `truncationReason` (`none` when the
list is complete, `session_cap` when the row cap dropped older sessions, `scan_budget` when
the per-query scan budget dropped the remaining files), so the filter
menu stays dynamic and never crowds the header as more agents are added.

## Reading without disturbing the agent

- **Claude Code, Pi Agent, and CodeAgentCLI JSONL** are read line by line; a trailing line
  without a newline is an in-flight write and is skipped until complete. CodeAgentCLI's
  directory names are a lossy encoding of the working directory and are never decoded: the
  authoritative `cwd` comes from the records themselves. Streamed assistant chunks sharing one
  `message.id` merge into a single message, and usage is taken from each message's last chunk
  (the first chunk carries zero usage on real machines). Claude Code and CodeAgentCLI sessions
  may consist of a main file plus subagent files: each file keeps its own 64 MiB tail window,
  and one transcript request additionally stays within a 128 MiB session budget. The main file
  is read first (up to 64 MiB), then subagent files are admitted in descending source mtime
  order (path ascending on ties, unreadable mtime treated as Unix epoch), so only older
  subagents are dropped whole once the budget is exhausted; the newest oversized subagent is
  windowed rather than dropped. `truncated: true` is reported when an admitted file is
  windowed, a concurrent append exhausts the remaining read budget before EOF, or any subagent is
  dropped; an exact limit reached at EOF is not truncated. Dropped older
  subagents still contribute to the `generation` fingerprint. CodeAgentCLI's `.meta.json`
  subagent labels are re-read from the current sidecar on every response (falling back to the
  file stem) and are not stored in cached parse results.
- **JSONL transcript cache**: the host native-session reader owns an in-memory cache of fully
  parsed Claude Code, CodeAgentCLI, and Pi Agent transcripts keyed by harness, storage root,
  session id, and parse limits. Entries are charged the source window bytes they read (at most
  128 MiB total, LRU eviction, exact caps preserved), expire actively after 30 s idle or 120 s
  from write time (hits refresh only the idle timer), and are swept every 5 s by a task owned by
  the reader lifecycle (stopped and cleared on exit). Entries are reused only when the current
  pre-read `(path, len, mtime)` candidate list (including budget-dropped subagents) equals the
  recorded list and every admitted file can still be opened read-only; parsing is only cached
  when a post-parse re-read matches the pre-read candidates. Misses for the same key merge into
  one parse, failures are never cached, and a hit returns the same entries, usage, skipped
  count, `truncated`, and `generation` as an uncached read.
- **OpenCode SQLite** is opened with `immutable=1`, taking no locks and creating no `-shm`
  sidecar when there is no non-empty WAL. When a non-empty WAL is present, the database and WAL
  are copied into the current user's application cache directory under the Ora-owned
  `native-session-snapshots/` subtree; directories are 0700 and files 0600 (Windows: current
  user only), explicitly reset after copying because `fs::copy` preserves source permissions.
  Snapshots are reused inside the same process only for an identical full source fingerprint
  (including both DB and WAL modification times), capped at 256 MiB / 4 entries LRU, expired
  actively after 15 s idle or 60 s from copy time (hits do not extend the absolute cap), and
  removed on fingerprint invalidation, WAL disappearance or zero-byte WAL, eviction, expiry, and
  normal exit; in-flight connections keep their shared snapshot until the last one closes. Each
  process holds an OS exclusive liveness lock on a hidden staging holder published with the
  instance directory; the next startup sweeps only published instance directories whose lock
  can be acquired, skipping live, staging, link, or unrecognized entries, and cleanup failures
  only log warnings without blocking startup or reads.

## Sessions Ora created itself

Desktop starts Claude Code and OpenCode without isolating their data directories, so native
sessions created inside Ora sessions land in the same stores as terminal sessions. The browser
tells them apart using Ora's binding facts — each Ora session's current binding plus its
binding history segments, including ids that were rotated away — matched against the native
session id for the same harness. Directory shape is never used as evidence.

- Ora-created sessions stay in the list with an **Ora** badge; they are not hidden.
- They get **no resume command**: the backend refuses to render one, and the reader shows a
  hint to continue in the corresponding Ora session instead. Resuming such a session from a
  terminal would double-write it against Ora.
- Ownership is keyed by the **full source-derived agent reference** (`official/ora-space.claude`,
  `official/ora-space.opencode`); same-identifier plugins from other sources are different
  plugins and never match. Binding history is streamed line-by-line (skipping conversation
  `Update` bodies) with an in-process `(path, len, mtime)` read-only cache, bounded by a 1 MiB
  line buffer, an 8 MiB matched-binding budget, and a 1 GiB abnormal-file protection cap.
  Oversized non-binding lines are validated in constant memory (UTF-8, object start, bounded
  nesting and top-level tokens); violations fail closed. When
  any visible session's binding history cannot be fully read (missing, empty, corrupted, or
  hitting one of those caps), unmatched sessions are marked **ownership unverified**
  (`origin: "unknown"`, never "external") and every resume command is refused. A binding under
  an unregistered agent blocks only the sessions whose id equals that binding's session id;
  other sessions stay resumable.

CodeAgentCLI currently **fails closed harness-wide**: the official CodeAgent plugin
(`official/ora-space.codeagent`) writes Ora-created sessions into the same `~/.cac/projects`
store on non-managed installs, and the equivalence between its ACP session ids and the store's
file ids has not been verified with the real plugin. Until that verification registers a
mapping (circus#1967), every codeagentcli session that cannot be proven Ora-created is marked
**ownership unverified** (`origin: "unknown"`, never "external"), and the backend refuses
resume commands for the whole harness rather than risking a double write.

## Hard limits

Browsing local history is bounded; exceeding a limit degrades explicitly instead of reading
without bound:

| Resource                          | Limit                           | Degradation                                                                                                                                                  |
| --------------------------------- | ------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| List rows per harness             | 2000, newest activity first     | Older rows dropped; descriptor `truncationReason: "session_cap"`; sidebar notice                                                                             |
| List metadata scan per JSONL file | 8 MiB (4 MiB head + 4 MiB tail) | Identity from the head (`cwd` may fall back to the tail), last activity from the tail; counts/usage are lower bounds (`statsTruncated`, shown as "at least") |
| Total list scan per harness query | 256 MiB, newest files first     | Remaining files dropped; descriptor `truncationReason: "scan_budget"`; sidebar notice                                                                        |
| Bytes read per JSONL transcript   | 64 MiB per file; 128 MiB per multi-file session | Per-file tail window plus 128 MiB session budget (main first, subagents newest-mtime first); `truncated: true` when windowed, dropped, or budget-exceeded, including concurrent appends that exhaust the remaining budget mid-read (an exact limit reached at EOF is not truncated); reader notice |
| JSONL transcript cache            | 128 MiB source bytes, 30 s idle / 120 s absolute | LRU eviction; active 5 s sweep; candidate/readability validation on hit; cleared on exit; entries reused only for the identical pre-read candidate list |
| SQLite snapshot copy (main + WAL) | 256 MiB combined                | Nothing copied or opened; harness status `read_failed`                                                                                                       |
| SQLite snapshot cache             | 256 MiB copied bytes / 4 entries, 15 s idle / 60 s absolute | LRU eviction; active 5 s sweep; deleted on invalidation, eviction, expiry, exit and next-startup sweep of terminated instances; in-flight connections defer deletion |
| Transcript entries per page       | 500 (default 200)               | Larger requests rejected                                                                                                                                     |

The full history always remains with the owning agent; use its own CLI to read beyond these
limits.

Every degradation names the agents it affects instead of degrading silently. The list shows
one notice per reason — `session_cap` (the 2000-row cap dropped older sessions) and
`scan_budget` (the 256 MiB scan budget dropped the remaining files) — plus separate notices
for harnesses whose store could not be read (`read_failed`) and whose directory layout is not
supported (`unsupported_layout`). None of these notices suggest searching inside Ora for what
was dropped: dropped rows and unscanned files are readable only in the owning agent's CLI.

## Presentation and formatting

- **Two-pane layout**: entering Local Sessions replaces the workspace tree in the resizable
  left sidebar with a virtualized, time-grouped session list (search, multi-select Agent
  filter, project filter, and a toggle for zero-message empty sessions), leaving the main pane
  full-width for reading.
- **Readable transcripts**: user prompts and assistant replies render with Ora's
  `MarkdownDocument` (GFM + Shiki highlighting). Agent-injected XML context blocks
  (`<available_skills>`, `<system-reminder>`, etc.) collapse into an expandable chip above the
  prompt. Consecutive thinking and paired tool calls group into a collapsible activity timeline
  with colored line diffs for file edits and terminal styling for shell commands. Subagent
  blocks are grouped by their stable transcript file stem (`agent-<agentId>`) and labeled with
  the `.meta.json` description when present, falling back to that stem when the sidecar is
  missing or unreadable. Only images
  embedded in the session record render (with click-to-preview); any other image source shows
  a placeholder whose title keeps the original URL and is never requested, because the main
  WebView has no CSP. Links open only `http:`, `https:`, or `mailto:` destinations; a rejected
  destination renders without an `href` instead of falling back to the current page.
- **Bounded diffs and tool output**: file edits render through the same `DiffView` Ora's own
  chat uses. Before running the synchronous line diff it caps the input at 800 lines and
  100,000 characters and shows an explicit "diff too large" notice instead of freezing the
  UI; the cap applies to Ora's own main-chat tool-call blocks as well, not only to native
  sessions. Above the cap the view still shows what was written: each side renders a bounded
  raw preview (first 200 lines and 20,000 characters, sliced without splitting the whole
  string) plus a copy control that hands over that side's complete content, so an oversized
  write never degrades into a notice with nothing to read. Tool and shell output, and an
  ordinary tool's raw input, are folded behind a bounded block (first 400 lines and 64,000
  characters) with an explicit control to show the full output.
- **Paging with a generation token**: transcripts load page by page, and every page carries a
  `generation` token (Claude Code and CodeAgentCLI main and subagent file stamps, Pi file
  stamps plus the active leaf id, OpenCode's session-level fingerprint). When a later page
  reports a different generation than the first one, the reader drops the pages read so far,
  resets to page 1, and shows a notice that the session was updated while paging. That notice
  belongs to the drift that triggered the reset; switching away or reopening the session later
  does not replay it.

## Resuming in the agent

For sessions Ora did not create, the resume command is rendered by the backend with
shell-specific quoting: `claude --resume <id>`, `opencode --session <id>`, or
`pi --session <id>`, preceded by a change to the session's working directory. The header
action copies the host OS shell command in one click, with a dropdown to inspect the full
command or switch between PowerShell and POSIX shells. CodeAgentCLI's resume form is
`codeagent --sessions <id>` (real-machine verified; it resumes directly in the session's
original working directory and asks interactively whether to switch when run elsewhere, so
the command always prefixes the directory change), but until the ownership mapping is
verified and registered the backend refuses to render it for that harness (see the
fail-closed note above).

The request names only the session and the shell. The working directory is read from the
agent's own record for that session, never taken from the caller, and is refused when it is
empty or contains control characters. Session ids that are not plain tokens (anything a shell
or the agent's CLI could read as syntax, including a leading `-`) are refused too. The POSIX
form is `cd -- '<dir>' && …` (the `--` keeps a directory that starts with `-` a path;
backslashes are kept as the filename characters they are on POSIX); the PowerShell form is
`Set-Location -LiteralPath '<dir>' -ErrorAction Stop; …` with every single quote PowerShell
recognizes — `'` and the typographic `‘ ’ ‚ ‛` — doubled, so a directory such as `Bob’s project`
reproduces exactly and nothing in a name can end the quoted string. `-ErrorAction Stop` makes a
moved or deleted directory a terminating error, so the agent command after it never runs in
whatever directory the shell happens to be in.

The resume command is fetched on demand — when the preview is opened, when the shell is
switched, or when copy is clicked — never merely because a session is selected, and a refused
request is never retried. When the backend refuses (`invalid_request` for a session Ora
created, one with unverified ownership, or one whose recorded working directory is unusable;
`native_session_unsupported_layout` when the agent's store layout is not supported;
`native_session_not_found` when the agent's store no longer holds it; any other typed error),
the reader shows the reason in place and disables both copy and preview. Sessions Ora created
and sessions whose ownership is unverified never request a command at all.

The sidebar refresh re-reads the list and resets the open transcript back to page 1, because
agent files change outside Ora's event stream; cached resume commands are dropped in the same
pass, so a changed ownership or directory fact is never served stale.

## Scope

Read-only. Ora does not delete, rename, or modify native sessions, does not continue one
inside Ora, and does not carry a native session over to another agent.

Implementation: [`ora-session-store`](../../crates/session-store/README.md) reads the stores;
`crates/backend/src/native_session.rs` maps them onto `crates/contracts/src/native_session.rs`
and proves ownership from the session repository; the `native-sessions` feature in
`packages/app-shell` renders the sidebar list and reader.
