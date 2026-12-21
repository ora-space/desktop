import { useUiStore } from "./ui-store";

/**
 * The mounted workflow editor's own save-then-close flow. Shared state never closes a
 * mounted editor by itself: a store-only close unmounts the editor and leaves an unsaved
 * draft to a best-effort write on unmount, which loses the draft when that write fails.
 *
 * `isCurrent` reports whether the registration that started this leave still owns the
 * mounted editor. It is checked after the draft flush, before closing the editor, so a late
 * save from an unmounted editor cannot close a reopened one.
 */
export type WorkflowEditorLeave = (isCurrent: () => boolean) => Promise<void>;

/**
 * One mounted editor's claim on draft flushing. Identity is per registration, so a reopened
 * editor never inherits the in-flight leave of the editor it replaced.
 */
interface Registration {
  leave: WorkflowEditorLeave;
}

let mounted: Registration | null = null;
let inFlight: { registration: Registration; promise: Promise<boolean> } | null =
  null;

/**
 * Records which mounted editor owns draft flushing, or clears it when the editor unmounts.
 *
 * Returns a predicate that reports whether this registration is still the mounted one, so the
 * editor's own Back controls share the identity check the shared leave guard uses.
 */
export function registerWorkflowEditorLeave(
  leave: WorkflowEditorLeave | null,
): () => boolean {
  if (leave === null) {
    mounted = null;
    return () => false;
  }
  const registration: Registration = { leave };
  mounted = registration;
  return () => mounted === registration;
}

/** Runs one leave flow and reports whether navigation may proceed. */
async function runLeave(registration: Registration): Promise<boolean> {
  try {
    await registration.leave(() => mounted === registration);
  } catch {
    // The editor still holds the draft; keep it mounted rather than navigate blind.
    return false;
  }
  // A flush can finish after the user reopened the editor: a *different* mounted editor still
  // owns a draft, so this leave must not authorize navigation. `null` is not another editor: the
  // leave that started here normally closes the flag itself, the host unmounts that editor, and
  // its layout-effect cleanup clears the registration before this continuation runs.
  if (mounted !== null && mounted !== registration) return false;
  return !useUiStore.getState().workflowEditorOpen;
}

/**
 * Closes the workflow editor through the mounted editor's save-then-close flow.
 *
 * Returns false while the editor keeps an unsaved draft (or its leave flow failed before
 * reporting), so a caller must not navigate away and unmount it. Returns true when the
 * editor is already closed, when no mounted editor owns a draft, or when the editor's own
 * leave flow closed it.
 *
 * Concurrent callers share one in-flight leave per mounted editor, and a leave only reports
 * success while no other editor has taken over the mount: a flush that finishes while the user
 * has a reopened editor mounted never authorizes navigation.
 */
export async function leaveWorkflowEditor(): Promise<boolean> {
  if (!useUiStore.getState().workflowEditorOpen) return true;
  const registration = mounted;
  if (registration === null) {
    // No mounted editor owns a draft: render recovery or another pane already unmounted
    // it, so only the stale flag is left to clear.
    useUiStore.getState().setWorkflowEditorOpen(false);
    return true;
  }
  // A second notification click while this editor's save is still running shares the one
  // in-flight leave instead of forcing a second write that could close a reopened editor.
  const pending = inFlight;
  if (pending !== null && pending.registration === registration) {
    return pending.promise;
  }
  const promise = runLeave(registration);
  inFlight = { registration, promise };
  try {
    return await promise;
  } finally {
    if (inFlight?.promise === promise) inFlight = null;
  }
}
