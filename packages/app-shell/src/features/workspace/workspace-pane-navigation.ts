import { useUiStore } from "../../state/stores/ui-store";
import { leaveWorkflowEditor } from "../../state/stores/workflow-editor-leave";

/**
 * Opens another workspace pane from the sidebar only after the mounted workflow editor
 * has left through its own save-then-close flow. A failed flush keeps the editor (and
 * the editor's save error visible) and reports false, so the target pane stays closed.
 */
async function openPaneAfterLeavingEditor(open: () => void): Promise<boolean> {
  if (!(await leaveWorkflowEditor())) return false;
  open();
  return true;
}

/** Opens the Scheduled Task pane from the sidebar after the editor's draft is saved. */
export function openScheduledTasksPane(): Promise<boolean> {
  return openPaneAfterLeavingEditor(() =>
    useUiStore.getState().setScheduledTasksOpen(true),
  );
}

/** Opens the native session browser from the sidebar after the editor's draft is saved. */
export function openNativeSessionsPane(): Promise<boolean> {
  return openPaneAfterLeavingEditor(() =>
    useUiStore.getState().setNativeSessionsOpen(true),
  );
}
