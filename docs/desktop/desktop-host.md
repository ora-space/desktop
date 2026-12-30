# Desktop Host

English | [中文](desktop-host.zh.md)

`apps/desktop/src-tauri` (`ora-desktop`) is the native Tauri host. It bootstraps the shared
`ora-backend::Backend`, exposes commands to the frontend, owns native windows and dialogs, and
adapts operating-system capabilities: file-manager handoff, opening URLs in the system browser,
plugin surface webviews and self-update. It owns no domain persistence or agent semantics; those
stay in the backend and contract crates. Crate-level details are in
[`apps/desktop/src-tauri/README.md`](../../apps/desktop/src-tauri/README.md).

## Startup

1. `--help`/`-h` and `--version`/`-V` print and exit before any window, database or plugin runtime
   opens. Any other argument is a normal graphical launch.
2. The data root is `ORA_DATA_DIR` when set (relative values resolve against the cwd), otherwise
   Tauri's `app_data_dir` for the identifier `space.ora.desktop`.
3. Desktop takes an exclusive `instance.lock` in the data root without waiting and holds it until
   the process exits; the OS releases it on exit or crash. A second launch focuses the existing
   window and exits without opening the database, writing why it left to stdout or the parent
   console. Startup work that assumes no other live process, such as the workflow boot sweep, runs
   only after the lock is held.
4. Logging is initialized (see [Logging](../core/logging.md)), then the `ora-reaper` sidecar starts,
   then the Backend opens: SQLite bootstrap, Skill storage reconciliation, plugin discovery, agent
   supervisors and workflow run recovery.

## Process cleanup

`ora-reaper` is a sidecar built from the same source revision. Every process created through the
production `TokioProcessSpawner` is registered with it over a private parent-liveness pipe. Normal
shutdown first releases process owners, then asks the reaper to force-kill survivors and waits up to
five seconds for cleanup confirmation. If Desktop exits or crashes before confirmation, the independent
reaper continues cleanup and retains its generation lock until registered process trees have stopped.
A restarted Desktop can start ordinary work while destructive worktree operations remain blocked by
the older generation lock. Process trees are a Unix process group or a Windows Job Object. See
[`crates/process/README.md`](../../crates/process/README.md).

## Command layer

Command implementations live in `apps/desktop/src-tauri/src/commands/` by domain. Desktop owns the
build-time binding catalog in `bindings.rs` and `bindings/`: each unary binding names a logical
operation, its Rust handler and an explicit Webview permission; stream operations name a domain
startup handler and reuse the shared `stream_contract`/`cancel_contract_stream` pair. `task
export-contracts` joins this catalog with the logical operation catalog and generates the private
TypeScript map, typed stream routes, `app_commands.rs` and the permission files; ordinary Tauri
builds consume the checked-in output and never run `xtask`. See
[Frontend contracts](../core/frontend-contracts.md).

Access is granted per Webview label through `capabilities/`:

| Label              | May invoke                                                             |
| ------------------ | ---------------------------------------------------------------------- |
| `main`             | Every registered command                                               |
| `plugin-webview:*` | `plugin_webview_invoke` only, see [Surfaces](../plugins/surfaces.md)   |
| `remote-webview:*` | Nothing: no capability targets the label, so the page has no Tauri IPC |

`build.rs` cross-checks the registry against `permissions/main-commands.toml`, so a registered
command cannot escape ACL enforcement.

### Request execution

A shared wrapper assigns a canonical request id, opens the request span, invokes the domain call,
projects any backend error to `{ code, params, requestId }` and records at most one completion
event. Commands call narrow Backend domain handles (`backend.workspaces()`, `backend.plugins()`,
`backend.sessions()`, `backend.workflow_runs()`, `backend.settings()`, and so on) rather than root
forwarding methods; the handles own their concurrency, locks and post-commit work, so Desktop never
sequences a domain's state transitions itself. Blocking domain work runs on the blocking executor.

The asynchronous executor (`run_async_backend`) takes every domain call as an already boxed future.
Tauri constructs each async command's future on the main thread inside the WebView IPC callback,
whose stack is small and already partly used; a deep domain future (the marketplace install chain
monomorphizes into hundreds of KB) would overflow it before the runtime polls it. Boxing keeps the
command future pointer-sized, and Desktop tests pin the plugin transfer commands against an explicit
future-size budget.

Streams are described in [Streams and cancellation](../core/streams.md).

### Native commands

Besides the generated contract commands, Desktop registers native commands that have no SDK
operation:

| Command                                                                       | Purpose                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| ----------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `stream_contract`, `cancel_contract_stream`                                   | Shared stream transport                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `get_worktree_root`, `set_worktree_root`                                      | Where new task worktrees are created                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `resolve_task_cwd`, `resolve_workspace_cwd`                                   | The live working directory of a task or Workspace                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| `chat_document`                                                               | Main window only. Save As requires a native destination and refuses overwrites. Copy requires confirmation and accepts up to 1 MiB of UTF-8 text. On focus, mounted links compare size and modification time after external open and prompt the user to request a reread. No message is sent automatically.                                                                                                                                                                                                                                   |
| `open_location`                                                               | Reveal a path in the system file manager (`explorer /select,`, `open -R`) instead of opening it with the default editor; directories open as folder windows. On Windows, all chat handoffs to native apps (including relative references) reject network drives, UNC paths, reparse points and traversal. Document uses registered handlers for common documents and images, opens folders in Explorer and reveals other files (including HTML). Workspace and export navigation still allow shares and junctions. VS Code requires Code.exe. |
| `open_external_url`                                                           | Open an `http(s)`/`mailto` URL in the system browser; other schemes are `InvalidRequest`                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `write_workflow_export`, `read_workflow_import`                               | Workflow file export and import                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `export_logs`, `export_session_diagnostics`                                   | Write a ZIP of every retained Ora and plugin log (plus one session's raw history) to a destination chosen in the save dialog; one export at a time, atomic publish, allowlisted sources only; logs failures through `RequestLifecycle` without destination paths and returns typed contract error codes (`diagnostic_export_*`)                                                                                                                                                                                                               |
| `download_plugin_log`                                                         | Copy one plugin's log to a destination chosen in the save dialog                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `surface_*`, `plugin_webview_invoke`                                          | Plugin surfaces, see [Surfaces](../plugins/surfaces.md)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `is_new_installation`                                                         | Whether this process created the database, see [Release notes](../development/release-notes.md#display)                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `get_desktop_update_status`, `check_desktop_update`, `install_desktop_update` | See [Desktop updates](#desktop-updates)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |

## Persistent paths

| Data                                                 | Location                                    |
| ---------------------------------------------------- | ------------------------------------------- |
| SQLite database (including `user_config`)            | `<data root>/ora.sqlite3`                   |
| Pre-`0025` SQLite upgrade backup                     | `<data root>/ora.sqlite3.pre-0025.bak`      |
| Logs                                                 | `<data root>/logs/ora.log`                  |
| Session history                                      | `<data root>/sessions/`                     |
| Scheduled run artifacts                              | `<data root>/scheduled-artifacts/<run id>/` |
| Skill packages                                       | `<data root>/atoms/skills/`                 |
| Instance lock                                        | `<data root>/instance.lock`                 |
| Plugins, marketplace sources, plugin data and logs   | `~/.ora/plugins/`                           |
| Default worktree root                                | `~/.ora/worktrees`                          |
| Downloaded update packages                           | `~/.ora/cache/desktop-updates/v2/`          |
| Installation id (only for an internal update server) | `~/.ora/install-id`                         |

The worktree root is non-sensitive configuration chosen in Settings → Data & privacy; it must be an
absolute path to an existing directory. It is only a creation target: a new value affects task
creations that start afterwards, and existing worktrees are never moved or recomposed from it, see
[Tasks and worktrees](../workspaces/tasks-and-worktrees.md).

With `ORA_DATA_DIR` set, relative project and Workspace locations in the database resolve against
the data root's parent (the repository root under `task run:desktop`), not the process cwd, because
`tauri dev` starts in `apps/desktop/src-tauri`.

## Desktop updates

Releases ship for Windows (NSIS installer) and Linux (AppImage and `deb`). macOS is no longer
supported: v0.6.0 was the last macOS release, and the manifest has no macOS entry, so a macOS
installation stays on v0.6.0.

Public release builds check the signed static manifest
`https://github.com/ora-space/desktop/releases/latest/download/latest.json`; an internal build checks
the one endpoint it was packaged with (see [Internal packages](../development/releasing.md#internal-packages)).
Every check uses the user's configured proxy. Tauri's updater selects the current OS and architecture
and verifies the signature; the Desktop service stores verified packages in an identity-addressed
cache so a package downloaded by an earlier process is reused (after re-verifying it against the
configured public key) instead of downloaded again. Development builds keep the commands for tests
but register no network work.

Each installation checks about once an hour at a time of its own, so clients neither reach the
server in the same second nor start downloading a new release together:

| When                                                                      | Next check                      |
| ------------------------------------------------------------------------- | ------------------------------- |
| Start                                                                     | 1 to 5 minutes later            |
| Any check ends (scheduled, manual, or a queued retry; successful or not)  | 48 to 72 minutes after it ended |
| A check ends asked to wait for a download slot                            | At the retry time it was given  |
| The computer wakes, or the network returns, after the next check fell due | 0 to 5 minutes later            |

Each interval is drawn afresh, so computers that started together drift apart within a few rounds.
Scheduled checks are therefore at least 48 minutes apart, with four exceptions: the first check after
start, the catch-up after waking, a manual check, and the retry of a queued download (each still
restarts the interval when it ends). The due time is kept in wall-clock time and compared every
minute, because a monotonic timer may stop while Windows sleeps. A failed check does not shorten the
interval: after a server outage every client returns at its own pace. A package that is already
`Ready` keeps being checked hourly, to learn of a newer release.

An internal update server may admit downloads, so that hundreds of clients do not saturate its
storage at once. Public builds do none of this: their endpoint has no `{{install_id}}`, so they send
no installation id, and the public manifest has no ticket field, so they request no tickets.

- An endpoint may contain `{{install_id}}`, which Desktop replaces with this installation's id before
  each check; the updater fills in `{{target}}`, `{{arch}}` and `{{current_version}}`. The id is a
  random UUID created on first need in `~/.ora/install-id`. It is unrelated to any account and
  survives reinstalling Desktop; deleting that one file resets it, and the next check creates a new
  one without restarting Desktop. Builds whose endpoint has no placeholder never create it, and a
  manifest that requires a ticket from such an endpoint fails the check.
- A manifest with `"download": {"ticket": true}` makes Desktop ask for a ticket right before it would
  download, never when it reuses a cached package. The ticket resource sits beside the manifest
  resource: the first configured endpoint without its query, with its last path segment `latest`
  replaced by `tickets` (so `https://ora.example.com/api/v2/desktop-updates/latest?…` asks
  `…/desktop-updates/tickets`). Desktop never builds the path itself; the Cloud serves these routes only
  at the root of its domain. An endpoint whose path does not end in `/latest` fails the ticket step,
  and with it the check. Desktop posts the
  installation id, version and target. A manual check goes through the same admission. Ticket and
  report requests use the same proxy policy as the manifest request.
- Such a manifest's package `url` points at the update server, which checks the ticket and redirects
  to a short-lived object-storage link; the updater follows the redirect as for any package. Without
  a valid ticket the server refuses the download.
- With a ticket, Desktop downloads and then reports `result`, `bytes`, `durationMs` (download and
  signature verification time, excluding writing to disk) and, for a failure, an `error` word (`timeout`, `network`,
  `http_<status>`, `signature`) to `<tickets>/<ticket>/report`. The report is best effort and retried
  once. A download that is under way when its ticket expires still finishes and is reported. A
  reported ticket is spent: another download needs a new ticket.
- Asked to wait, Desktop publishes `Queued` with the time it asks again, and checks again after the
  server's `retryAfter` stretched by a random 0.9 to 1.1 and kept within 30 seconds and 6 hours. No
  hourly check runs before then; if that check is asked to wait again, the next one moves to the new
  time, otherwise the hourly interval resumes. This
  is not "no update": a package that is already `Ready` stays `Ready` and installable meanwhile. The
  settings sidebar says that the queued release is retried in about N minutes; the queue keeps no
  order, so the retry may be asked to wait again.
- A ticket request that fails fails the check, which waits for the next scheduled one; Desktop never
  downloads without the ticket. This includes `409 version_not_active`, which the server answers when
  it replaced the release meanwhile: the next scheduled check learns the new release.

- A package already downloaded stays installable when a later check fails; `Failed` is reported only
  when nothing was installable. `Failed` names whether the check or the installation failed (with
  the version for an installation), and the shell titles it from that. The settings sidebar and the
  release notes page show the failure; the page also shows its reason and a failed installation,
  and lets the user retry.
- A confirmed installation fails in one of two ways. When the platform installer refuses the
  package, the release returns to `Ready` with its package so the user can retry, and the shell
  reports the rejected command. When the package no longer passes its last verification before the
  installer, it is removed and `Failed` names the installation.
- A confirmation whose release a background check replaced before the installation started is
  refused with the public `Conflict` error `desktop_update_release_replaced` and logged at WARN. The
  replacement is already `Ready`, so the shell does not report a failure. The shell accepts no
  second confirmation until the host has answered the first.
- An installation request waits for any in-progress check, download, or installation to finish; if
  the same version is still `Ready` afterwards, it installs as usual. Only when nothing is `Ready`
  once the request can proceed — a check withdrew the release or discarded its package, or an
  earlier installation already finished — does the host refuse it with the public `Conflict` error
  `desktop_update_no_pending_update` and log it at WARN. The shell does not report a failure and
  shows the status the host has published.
- Linux releases ship an AppImage, so a `deb`/`rpm` installation or a bare executable reports
  `ManualUpdate` with a reason before any download, and the shell points the user to the release
  instead of offering an install.
- `Ready` and `ManualUpdate` carry the manifest's release notes, see
  [Release notes](../development/release-notes.md#before-an-update).
- The updater public key is in `apps/desktop/src-tauri/tauri.conf.json`; release builds need the
  matching private key in the GitHub Actions secret `TAURI_SIGNING_PRIVATE_KEY`.

Status changes are emitted as `desktop-update-status-changed`. The lifecycle, cache layout and
invariants are in [`src/update/README.md`](../../apps/desktop/src-tauri/src/update/README.md).

## Cloud connection

Desktop can sign in to a self-hosted Cloud server and call its API as the user's company account;
without a connection, while signed out or while the server is unreachable, local sessions, agents and
workspaces work as usual. One coordinator in the host (`src/cloud_connection/`) owns all of it: the
server address, the sign-in transaction, the token and the state. The main webview sees only the
server, the account's display name and the state, through five commands (`cloudConnection.get` /
`setServer` / `startLogin` / `cancelLogin` / `logout`) and the `cloud-connection-changed` event;
plugin webviews get neither.

- **Address**: entered in Settings → Cloud connection and normalized to an origin
  (`https://host[:port]`, lowercase host, default port dropped; a bare host gets `https://`). A path,
  query or fragment, as in a link pasted from the browser, is dropped; a user name or password is
  refused; plain http is accepted only for this computer (`127.0.0.0/8`, `::1`, `localhost`). The
  address is not secret and is stored as `user_config.cloud_server`; clearing it stores an empty
  value rather than deleting the key, so "cleared" stays distinct from "never set". Changing or
  clearing it cancels a sign-in in progress, deletes the old token and asks the old server to revoke
  it; `setServer` answers whether that server confirmed, and the panel shows the same "not
  confirmed" notice as a sign-out when it did not.
- **Build-time default address**: a build compiled with `ORA_DEFAULT_CLOUD_SERVER` set uses it, once
  normalized, when the address was never set: at startup it is written into
  `user_config.cloud_server` and from then on is an ordinary saved address, so a later build with a
  different default never moves an existing installation to another origin. An invalid value, or
  one that cannot be saved, is ignored and logged. It never signs in by itself. The source never
  names a deployment and public CI sets nothing, so public artifacts and Releases carry no address;
  only an internal release build sets the variable.
- **Sign-in** (RFC 8252): the host listens on `/callback` at a system-chosen port on `127.0.0.1`,
  creates a `state` and a PKCE verifier, and opens `<server>/desktop/authorize` in the system browser
  with the loopback redirect URI, the `state` and the S256 challenge. Once the server's page, which
  requires a web session, has been approved by a person, the browser returns to the loopback address
  with a one-time code. The loopback does not answer that request until the exchange has settled (at
  most 10 seconds), then redirects the browser to `<server>/desktop/authorize/done?result=signed-in`
  or `?result=failed`. Each accepted connection is served by its own detached task, not by the
  listener, and the answer travels with the uncancellable exchange task, so a sign-in cancelled,
  timed out, replaced, signed out or switched to another server meanwhile still sends a browser
  that already connected to `failed` instead of resetting it.
  Past 10 seconds the browser gets a static local page that claims nothing. Cancelling on the
  approval page returns with `error=access_denied`, ends the sign-in as denied and redirects to
  `?result=cancelled`; any other `error`, or no code, ends it as denied and redirects to
  `?result=failed`. The result URL carries nothing but `result`. A request with the wrong path or
  `state` gets 404 and does not end the transaction. The host exchanges the code, the verifier and the same redirect URI at
  `POST /auth/desktop/token`. A transaction times out after five minutes, can be cancelled and is the
  only one at a time; success, failure, cancellation, timeout and exit all close the listener.
- **Token**: kept only in host memory and the operating system's secure store, never in SQLite, the
  webview, logs or URLs. An entry belongs to the operating-system user and one server origin. On Linux
  it is a Secret Service item (service `space.ora.desktop.cloud`, account the origin); on Windows it is
  a generic Credential Manager credential named `<origin>.space.ora.desktop.cloud`, written with
  `CRED_PERSIST_LOCAL_MACHINE` so it stays on this computer and does not roam with a roaming profile.
  The entry is keyed only by the operating-system user and origin, so a debug build (`task run:desktop`
  sets its own `ORA_DATA_DIR`, hence its own local settings) and the packaged app share it: signing in
  or out of the same origin in a debug build overwrites or deletes the packaged app's entry. The
  single-instance plugin, keyed by the app identifier, keeps the two from running at once. When the secure store is unusable the state is `storageUnavailable` with
  the reason and Cloud features are off; there is no plain-text fallback, and a token the store
  refused right after the exchange is revoked on the server (best effort).
- **Requests and expiry**: requests with the token go only to the saved origin and follow no
  redirects; certificates are checked with the platform verifier, and the proxy comes from the
  environment (`NO_PROXY` and loopback connect directly, and reqwest's own proxy lookup is off), not
  from the proxy setting that applies to marketplace sources. Only `401` ends the session: the state
  becomes `needsSignIn` and the token is deleted, but only when that answer ended the session it was
  asked about, so a late `401` for an older token never deletes a newer sign-in. Network errors, timeouts, redirects and 5xx only mark it `unreachable` and keep the
  token. The
  token is checked with `GET /api/v1/me` at startup and when the main window regains focus (at most
  once a minute).
- **Shared entry**: the secure-store entry belongs to the OS user and the origin, so another local
  client of the same server can sign in or out through it while Desktop runs. When the window
  regains focus while signed out or `needsSignIn`, Desktop re-reads the entry (at most once a minute)
  and adopts a token it finds, then checks it. Before deleting a rejected token, and before writing a
  changed display name back, it re-reads the entry: if it holds another token by then, that token is
  adopted and checked instead, and the entry is left as the other client wrote it.
- **Back to the front**: a completed sign-in restores, shows and focuses the main window; when the
  system refuses to move it to the front (Windows foreground rules, some Wayland compositors), the
  window requests attention and its taskbar entry flashes.
- **`ora://` links**: the installer registers the `ora` scheme (NSIS and deb; an AppImage without
  desktop integration and debug builds do not). Opening any `ora://` link only raises the main
  window: a running instance receives it as a second launch through the single-instance plugin,
  which hands Windows foreground permission to it first, and ignores its path and parameters; with
  no instance running it is a normal start. The Cloud result page links to `ora://open` after a
  successful sign-in.
- **Sidebar account**: signed in, the sidebar's account chip shows the Ora display name and the
  server host (or "Cloud unreachable"), and opens Settings → Cloud connection. Not signed in, it
  shows the Git name with "Not signed in to Ora" and a compact **Sign in** button beside it: with an
  address saved the button starts the sign-in in the browser, without one it opens Settings → Cloud
  connection. An expired sign-in reads "Ora sign-in expired" with **Sign in again**, a failed one
  "Sign-in didn't finish" (declining in the browser is not a failure), and a sign-in in progress
  offers **Cancel**. When the secure store is unavailable the chip says the sign-in cannot be kept
  and offers no button. The Cloud connection panel also shows the Git identity, labelled as the
  identity commits are authored with. Avatars are the first character of the name.
- **Sign-out**: the local token is deleted first, then `POST /auth/desktop/logout` is called; when the
  server is unreachable the device is still signed out, and the panel says the server did not confirm
  the revocation. When the secure store refuses the delete, the server is still asked to revoke and the
  state is `storageUnavailable` instead of signed out.

## Bundled sidecars

Release builds bundle ripgrep and Deno next to the executable and resolve them at startup; Desktop
stops before creating application state if one is missing. Debug builds resolve `rg` and `deno` from
`PATH`. How the sidecars are downloaded and verified is in [Sidecars](../operations/sidecars.md).
