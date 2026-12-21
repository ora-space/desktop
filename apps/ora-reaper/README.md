# ora-reaper

`ora-reaper` is the process-cleanup sidecar shipped with Ora Desktop and with the Node.

Ora starts the sidecar before constructing the backend. Every OS process created through the
production `TokioProcessSpawner` is registered synchronously and unregistered after its direct
child exits. During an orderly shutdown, Ora asks the sidecar to terminate any remaining process
trees. Desktop waits up to five seconds for its final cleanup and then exits. The independent
sidecar retains its generation lock until the remaining registered process trees have stopped;
a new Desktop instance can start ordinary work while destructive worktree operations remain
blocked by that lock. If Ora crashes or exits before acknowledgement, closing the inherited IPC
pipe preserves the same cleanup responsibility. On Unix, SIGTERM, SIGINT and SIGHUP run it too
before the sidecar exits, so the sidecar can be stopped safely with SIGTERM; see
[`ora-process`](../../crates/process/README.md#lifecycle-guarantees).
Force-killing the reaper itself with SIGKILL on Unix can release the generation lock while
registered process groups remain alive. Those unobservable survivors are treated as external
processes.

`ora-node` starts the same sidecar for the Git commands it runs, so that Git does not outlive a
killed Node; its Agent session processes stay out of it. A Node that cannot start the sidecar does
not start, see [Node](../../docs/node/node.md#execution-and-recovery). Orderly Node shutdown
continues to wait for sidecar cleanup.

The sidecar deliberately owns no application behavior, persistence, or restart policy. Its only
interface is the private, version-locked protocol implemented by `ora-process`; its parent and the
sidecar are always built and shipped from the same source revision.
