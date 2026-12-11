import { useUiStore } from "./ui-store";

/**
 * The mounted workflow editor's own save-then-close flow. Shared state never closes a
 * mounted editor by itself: a store-only close unmounts the editor and leaves an unsaved
 * draft to a best-effort write on unmount, which loses the draft when that write fails.
 */
export type WorkflowEditorLeave = () => Promise<void>;

let mountedLeave: WorkflowEditorLeave | null = null;

/** Records which mounted editor owns draft flushing, or clears it when the editor unmounts. */
export function registerWorkflowEditorLeave(
  leave: WorkflowEditorLeave | null,
): void {
  mountedLeave = leave;
}

/**
 * Closes the workflow editor through the mounted editor's save-then-close flow.
 *
 * Returns false while the editor keeps an unsaved draft (or its leave flow failed before
 * reporting), so a caller must not navigate away and unmount it. Returns true when the
 * editor is already closed, when no mounted editor owns a draft, or when the editor's own
 * leave flow closed it.
 */
export async function leaveWorkflowEditor(): Promise<boolean> {
  if (!useUiStore.getState().workflowEditorOpen) return true;
  const leave = mountedLeave;
  if (leave === null) {
    // No mounted editor owns a draft: render recovery or another pane already unmounted
    // it, so only the stale flag is left to clear.
    useUiStore.getState().setWorkflowEditorOpen(false);
    return true;
  }
  try {
    await leave();
  } catch {
    // The editor still holds the draft; keep it mounted rather than navigate blind.
    return false;
  }
  return !useUiStore.getState().workflowEditorOpen;
}
