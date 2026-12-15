# Settings

English | [中文](settings.zh.md)

Settings are user preferences stored in the SQLite `user_config` key/value table. `ora-db` only reads
and writes raw values; typed interpretation, defaults and validation belong to the application
layer (`crates/application/src/user_config.rs`) and, for the worktree root, to the Backend. The
Backend `Settings` interface schedules persistence on the blocking executor, and a malformed stored
value fails explicitly instead of being coerced. The frontend keeps no second copy of any
preference.

| Key | Meaning | Operations |
|---|---|---|
| `developer_mode` | Reveals developer-only controls | `getDeveloperMode`, `setDeveloperMode` |
| `log_level` | Process-wide runtime log level | `getRuntimeLogLevel`, `setRuntimeLogLevel` |
| `network_proxy_mode` | System, Manual or Direct | `getProxySettings`, `setProxySettings`, `clearProxySettings` |
| `network_proxy_settings` | Optional host-level HTTP proxy | `getProxySettings`, `setProxySettings`, `clearProxySettings`, `checkProxySettings` |
| `network_proxy_check_url` | Last explicitly confirmed HTTP(S) probe URL | `getProxyCheckUrl`, `setProxyCheckUrl` |
| `notification_preferences` | Which chat and workflow reminders are shown | `getNotificationPreferences`, `setNotificationPreferences` |
| `worktree_root` | Creation root for new task worktrees | Native `get_worktree_root`, `set_worktree_root` |

## Developer mode and developer options

The Developer options category is always visible so the switch can always be reached. When the
initial read fails the switch stays disabled, developer-only controls stay hidden and the page
offers retry; a failed update keeps the last backend response.

With developer mode on, the page reveals the runtime log-level selector; turning it off hides and
unmounts it without navigating away. Plugin log levels and plugin log downloads appear in the plugin
management menu under the same condition, see [Plugin logging](../plugins/plugin-logging.md).

**Export all logs** does not require developer mode: it sits at the top of Settings → Developer
options (above the developer-mode switch and log-level selector) and is always available on hosts
that expose the capability. It writes every retained Ora and plugin log into one ZIP through the
native save dialog, and the notice beside it says the logs can contain local paths, proxy addresses,
internal IPs, visited URLs and plugin content, and that logs written before the redaction fixes may
still contain credentials, tokens or signatures.

Developer mode controls discoverability only. It grants no permission and changes no transport
authorization.

## Log level

A change applies to the current process immediately and is persisted in `user_config.log_level`.
The selector shows the authoritative effective level, and Trace carries a high-volume warning.
Startup restores the persisted level and defaults to `debug` only when unset (an explicitly saved
`info` stays `info`); environment
variables have no effect. Update ordering and rollback are described in
[Logging](../core/logging.md#desktop-configuration).

## Network proxy

Desktop defaults to **Follow system proxy**. **Manual proxy** also accepts a host, port and optional
HTTP Basic credentials. **Direct connection** ignores proxy settings and environment variables.
An existing manual configuration remains selected on upgrade. Changing mode retains the manual
endpoint, and an older Desktop version continues to use that endpoint after downgrade. Clear
explicitly removes the saved endpoint and restores the default mode.

On Windows, System reads the current user's static WinHTTP configuration. When automatic
detection is the only setting, Ora connects directly and skips WPAD. An explicit PAC URL without
a static proxy produces an unsupported-configuration error. On Linux, System reads GNOME static
settings through GIO when a persistent backend is available and otherwise honors `HTTP_PROXY`,
`HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY`. Windows integrated proxy authentication is outside
this version's support. Loopback and system bypass targets go directly.
Connection or proxy resolution failures are reported without retrying the request directly.

These rules apply to Desktop updates and marketplace sources that opt in
([Marketplace](../plugins/marketplace.md)). The connection test follows redirects using the
selected mode and resolves the route for each destination. A final HTTP 2xx response succeeds
and shows the final route. Other HTTP responses show the status, and HTTP 407 reports a proxy
authentication failure.
Enter a hostname or paste a full proxy address into the Host field. For example,
`http://127.0.0.1:7890/` fills in the host and fills in the port if the Port field is empty.
If a different port is already set, Ora keeps it and shows the port from the pasted address,
along with any error for the current port. If the address has no port and the Port field is
empty, enter a port before checking or saving. Credentials in the address move to the Username
and Password fields.
Pasting a URL preserves explicitly encoded username spaces and literal percent signs in credentials.
HTTP is the default.
The `https://`, `socks5://`, and `socks5h://` prefixes are kept, and `https://` uses TLS to
connect to the proxy itself. A trailing slash is allowed. Paths, query strings, fragments,
and other schemes are rejected. Internationalized SOCKS hostnames are converted to ASCII for
DNS. Saving validates the address and stores the normalized host, port, and credentials in
separate fields.
Checking uses the current form and Desktop updates use
saved settings. In manual mode, a final direct response cannot confirm the proxy.

## Notifications

Desktop reminds you when a chat or a workflow stops and waits for you, or a workflow run ends:

- an ordinary chat session's turn ends: the reply finished, was cut off, was refused, or failed;
- a workflow node stops to wait for you to continue, confirm, or handle a problem;
- a workflow run succeeds, or fails with no automatic retry left.

A turn or a run you stopped yourself does not remind you, and neither does a run that Ora marks as
failed at startup because it was interrupted. Sessions that belong to a workflow node or a
scheduled run do not remind you as chats either; the node or the scheduled task reminds instead.

How the reminder appears depends on whether Ora's main window is the foreground window, not on
whether it is visible. A window covered by another application counts as not in the foreground.

| Main window | What you are looking at | Reminder |
|---|---|---|
| Not in the foreground | Anything | A system notification, and a notice kept for when you return |
| In the foreground | Something else | An in-app notice with **View** |
| In the foreground | That session, that node on the workflow run's stage, or, for a run that ended, any view of that run | None |

On Windows, clicking a system notification while it is still on screen brings Ora to the foreground
and opens the session, or the workflow run with that node on its stage. A run that succeeded opens
on its result. A run that failed opens the node that ended it, in the loop or iteration round where
it failed; if the run has been resumed or restarted since, it opens that node's current state. When
no single node caused the failure, or the node no longer exists, it opens the result. A newer
notification for the same session or node, or for the end of the same run, replaces the older one on
screen; a run's end and its nodes do not replace each other. A notification clicked from the
notification centre after it was put away may not reach Ora; switch back to Ora and use the notice
in the app. On Linux a system notification never opens its target.

When Ora comes back to the foreground, each kept notice appears in the app unless you are already
looking at its session, node or ended run, or its notification was just clicked. A workflow run's
overview does not count as looking at a node; the node must be on the run's stage, whether you
picked it or the stage moved to it on its own. A node inside a loop counts only in the round it is
waiting in, and clicking its notification opens that round. Ora keeps at most 20 such notices: a
newer one for the same session, node or run end replaces the older one, and the oldest is dropped
beyond 20. A click with Settings open closes Settings first, asking about unsaved plugin
configuration the way closing it by hand does. If a click or **View** cannot open the target (it was
deleted, it could not be read, the workflow editor could not save its draft, or you kept Settings
open), the notice appears again. Kept notices and notices shown again stay until you close them or
open their target.

The notification names the project for a chat, and the run and the node for a workflow. It never
includes the session title, the reply, tool input, a run's output or error messages, because system
notifications can appear on the lock screen and stay in the notification centre. Each fact reminds
at most once.

Settings → Notifications has **Chat and workflow reminders** and, under it, **Chat turn ended**,
**Workflow waiting for you** and **Workflow run ended**. All are on by default. Turning off the
first silences every category and keeps their own values for when it is turned back on. These
switches do not affect scheduled task notifications. Reminders are a convenience, not a record: one
missed while Ora was closed or its event stream was reconnecting is not shown later.

Scheduled task notifications (a run started, failed or timed out, or an occurrence was missed)
follow the same foreground rule and the same click behaviour: a start opens the run's session, the
others open the task's run history. Unlike chat and workflow reminders they are shown even while
that session or history is on screen, so no failure goes unannounced. Also unlike them, failures and
misses recorded while Ora was closed or its event stream was reconnecting are announced once Ora is
connected again; several for one task leave only the newest notification.

## Cloud connection

The server address (a normalized origin) is stored as `user_config.cloud_server`; the sign-in token is
not here but in the operating system's secure store. Address rules, sign-in and the token are
described in [Desktop host](desktop-host.md#cloud-connection).

## Worktree root

The worktree root lives in Settings → Data & privacy. It must be an absolute path to an existing
directory and defaults to `~/.ora/worktrees`. It is a creation target only, see
[Desktop host](desktop-host.md#persistent-paths).

## Marketplace sources

Marketplace sources are managed in Settings → Plugins → Manage marketplace. The dialog's behavior
and the source fields are described in [Marketplace](../plugins/marketplace.md#sources).

## Upgrades and read failures

When the initial proxy read fails, Settings shows an error and retry action instead of an empty editor that could overwrite the saved value. A background read failure keeps the current draft visible and disables save, clear and connection checks until retry succeeds.

Preference migration retains legacy agent selections. A legacy package name is resolved to its full namespaced identity only when exactly one installed agent matches; ambiguous or absent selections remain unchanged.

Only a newly created database requests default marketplace source seeding. Existing empty lists, including those created by older releases without a deletion marker, survive upgrades and restarts. First-install initialization also respects sources supplied by a distributor.

Fresh-install provenance is committed with migration bookkeeping before schema steps. Interrupted
migrations or distribution initialization resume their pending work on restart; source seeding
does not depend on the distribution's optional first-install SQL.

Connection checks default to `https://google.com`, with an editable URL. A failed check describes
reachability of that URL, which can depend on the site or network; it does not invalidate or change
saved proxy settings. Background read failures keep an open check dialog and its URL draft while
blocking checks until recovery.

Confirming a check saves its HTTP(S) URL separately in `user_config` before probing, even if the
target is unreachable. Cancelling discards the current draft and reopening restores the saved URL;
restarts and upgrades retain it. Only a missing preference uses the Google default. Read failures
remain errors, and a failed URL save keeps the draft and skips the probe. Confirming a URL does not
save or clear proxy credentials.
