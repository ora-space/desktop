# update

Desktop application self-update orchestration around Tauri's signed updater plugin.

## Responsibilities

- Own the Desktop-side lifecycle of software updates: when to check, when to download, when the
  user may install, and what the main webview is told about it.
- Decide when to check: about once an hour at a time of this installation's own, kept in
  wall-clock time by `schedule::CheckTimer` and compared on a one-minute tick that runs on a
  Desktop-scoped `ora_scheduler::Scheduler`.
- Admit a download through the update server's tickets when the fresh manifest carries
  `"download": {"ticket": true}`, report how the admitted download ended, and check again at the time a
  server-requested wait ends.
- Fill this installation's id (`~/.ora/install-id`, read on every use and created when missing or
  damaged, so deleting only that file resets it without a restart) into an endpoint's `{{install_id}}` placeholder before each check.
- Persist a downloaded package in the identity-addressed `~/.ora/cache/desktop-updates/v2/`
  store, recover it after a process restart, and drop it once the running build supersedes it.
- Read the unsigned release notes a manifest may carry, apart from the check, so they are only ever
  shown or hidden and never change an update outcome.
- Decide whether the running installation is one the updater is allowed to replace in place.
- Issue version-bound, process-local confirmation references for the backend's current work impact.

## Non-responsibilities

- Update transport, manifest parsing, version comparison, and artifact selection belong to
  `tauri_plugin_updater`. The plugin verifies fresh downloads; recovery verifies persisted bytes
  again with `minisign-verify` and the same public key from Tauri configuration. The local SHA-256
  record detects corruption but is never treated as a signature or trust source.
- Release artifact production and `latest.json` generation belong to the build workflow.
- Proxy configuration is owned by the backend user configuration; this module only reads it.

## Boundaries

- The ticket resource sits beside the manifest resource of the first configured updater endpoint:
  its query is dropped and its last path segment, which must be `latest`, becomes `tickets`; a
  report goes to `<tickets>/<ticket>/report`. The client names no path of its own, so tickets
  always go to the server and path the manifest came from; the Cloud serves these routes only at
  the root of its domain, and the download address comes from the manifest. An endpoint whose path
  does not end in `/latest` fails the ticket step and so the check.
  An internal build is packaged with exactly one endpoint. Ticket and report requests are routed by
  the same proxy policy as the manifest request.
- Public builds neither send an installation id (their endpoint has no placeholder, and the id is
  never created) nor request tickets (the public manifest has no ticket field).
- `UpdateService` is the only public entry point besides the Tauri commands for status, work
  impact and confirmation, install, and an on-demand check. `DesktopUpdateStatus` and
  `ManualUpdateReason` are the wire contract shared with
  `packages/app-shell/src/platform/types.ts`.
- `DesktopUpdateMode` lets the composition root disable network work in development builds while
  keeping the commands and the state machine reachable from tests. Disabled mode starts no tick
  loop.
- The state machine lives in `UpdateEngine`, which reaches the Tauri updater, the running package's
  version, and the webview only through the `UpdateHost` and `OfferedPackage` traits.
  `UpdateService` supplies the Tauri implementations, the scheduler registrations, and the restart
  after an installation; tests drive the engine with a scripted host.

## Lifecycle

1. `UpdateService::start` opens the versioned artifact store, removes interrupted staging entries,
   discards releases the running build already includes, and — in `Enabled` mode — starts the tick
   loop. The first check falls due one to five minutes after start; every check that ends, whether
   scheduled or manual, successful or not, draws the next one 48 to 72 minutes later — except a
   check the server asked to wait, whose next check is the retry time it was given (30 seconds to 6
   hours). A tick that finds a check overdue by more than two minutes (the computer slept) moves it
   to a random point in the next five minutes instead of running it at once, and a clock that reads
   more than two minutes earlier than when the due time was chosen (the clock was set back) draws
   it again.
2. Each check rebuilds the updater so a proxy the user changed since the last check is picked up,
   then asks the plugin for an update.
3. A fresh manifest identity is matched against committed artifacts. Matching bytes are checked
   against their record and the fresh signature and reused; otherwise the plugin downloads and
   verifies a package. When the manifest requires a ticket, it is requested only now, right before
   the download. Granted, the download runs — the package URL points at the update server, which
   checks the ticket and redirects to a short-lived object-storage link that the updater follows —
   and its result, byte count and duration (download and signature verification, excluding writing
   to disk) are reported to
   `<tickets>/<ticket>/report`, retried once and otherwise dropped. A reported ticket is spent. Asked to wait, the check ends `Queued` with the retry time —
   the server's `retryAfter` stretched by 0.9–1.1 and kept within 30 seconds and 6 hours — and the
   timer's next due time becomes that retry time instead of the hourly interval, so no periodic
   check runs before it. A retry that is queued again moves to the new retry time; any other
   outcome resumes the 48–72 minute interval.
4. A new package and record are prepared below `staging/` and the whole directory is renamed into
   `entries/<artifact-id>/`. Only after that commit does it replace an older ready artifact.
5. Preparing a confirmation reads the backend's application-wide work impact and returns a
   process-local reference for the exact release and admitted work.
6. `install` validates the reference under the update operation lock, atomically obtains the
   backend's installation admission, then re-reads and re-verifies the committed artifact before
   handing the bytes to the plugin. Any failure releases admission; successful handoff retains it
   until process exit. Non-Windows platforms restart; Windows is terminated by the installer.

## Invariants

- Only one update operation runs at a time. A tick and a manual check can overlap in principle, so
  both go through the same asynchronous operation lock; a tick also starts nothing while any check
  is running, so checks do not queue up behind a long download.
- The timer counts a check as ended when its future ends, including when it is dropped, so a
  cancelled check never holds later ticks back. Failures do not shorten the interval.
- Scheduled checks are at least 48 minutes apart. The exceptions are the first check after start,
  the catch-up after waking, manual checks, and the retry of a queued download; each of them still
  chooses the next due time when it ends. A queued check is retried by the same tick, at the
  server's time even when that is hours away, and never earlier by a periodic check.
- A check that needs a ticket from an endpoint without `{{install_id}}` fails as a configuration
  error; the id is never created or sent for an endpoint that did not ask for it.
- Runtime status and installable data occupy one `RuntimeUpdateState`; `Ready` cannot exist without
  the matching installer handle, fresh manifest descriptor, and verified artifact reference.
- A wait for a download slot is never "no update": it neither withdraws a ready package nor clears
  the artifact store. A check that started from `Ready` stays `Ready` and installable; otherwise it
  publishes `Queued`. Nothing is downloaded without a granted ticket when the manifest requires one,
  and a cached package is reused without one.
- A package already ready in this process stays advertised across a failed replacement check.
  The old entry remains untouched until a replacement directory is completely committed.
- A package left by an earlier process is not trusted from its record alone. A fresh manifest must
  match its release, target, bundle kind, signature fingerprint, and trust-root fingerprint, after
  which the bytes are re-verified and reused without another download.
- Raw manifest values never form cache paths. Entry names are SHA-256 content addresses, payload
  names come from the trusted bundle enum, and incomplete work remains isolated under `staging/`.

## Failure semantics

- `Failed` names the operation that failed: `check` for fetching, downloading, or verifying a
  release before it is offered, and `install` with the confirmed version for its last
  verification. The webview titles a failure from this field and keeps no history of its own.
- A failed ticket request (transport, any non-success status, or an unexpected body) fails the check
  like a failed manifest request, including `409 version_not_active` from a server that replaced the
  release meanwhile; the next scheduled check learns the new release. A download that fails after admission is reported as failed with an
  `error` word (`timeout`, `network`, `http_<status>`, `signature`) before the check fails.
- A failed check is logged and surfaced as a failed `check` only when nothing installable in the
  current process still verifies. A persisted candidate is retained for a later reconciliation
  retry. The log and the surfaced message carry the whole cause chain.
- A plugin installation failure restores `Ready` and keeps the verified artifact so the user can
  retry; the webview reports it from the rejected install command. A package that fails the
  pre-install record, digest, or signature checks is removed and transitions to a failed `install`
  instead of advertising a broken retry.
- A confirmation for a release that a background check has since replaced is refused with
  `UpdateError::ReleaseReplaced`, which the install command maps to the public `Conflict` error
  `desktop_update_release_replaced`, logged at WARN. The replacement stays `Ready` and is never
  installed on that confirmation; the webview ignores the refusal because the new `Ready` already
  reached it.
- An installation request waits for any in-progress check, download, or installation to finish; if
  the same version is still `Ready` afterwards, it additionally validates the work confirmation.
  Changed or unknown impact refuses admission and asks the webview to query again. A confirmation that finds
  nothing `Ready` once it can proceed — a check withdrew the release or discarded its package, or
  an earlier installation already finished — is refused with `UpdateError::NoPendingUpdate`, mapped
  to the public `Conflict` error `desktop_update_no_pending_update` and logged at WARN. The webview
  ignores it and follows the status the host has published.
- An installation that the updater cannot perform — a `deb` or `rpm` package, or a bare executable
  on Linux — is reported as `ManualUpdate` before any download is spent, because the static
  manifest only advertises an AppImage for Linux.

## Interactions

- `crate::state::DesktopState` holds the service; `crate::lib` builds it in the composition root.
- `ora_scheduler` runs the tick loop.
- `ora_backend::Backend` provides the network proxy settings read before every check.
