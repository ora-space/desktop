import { leaveSettings } from "./settings-leave";
import { useUiStore } from "./ui-store";
import { leaveWorkflowEditor } from "./workflow-editor-leave";

/**
 * Reads a reminder's target and closes what would cover it: Settings, then the workflow editor,
 * each through its own flow, so neither drops unsaved work. Resolves the target to navigate to, or
 * `null` when navigation must not go on.
 *
 * Closing Settings can wait on the user's answer and closing the editor on a save, so each wait is
 * followed by a check that this is still the click to serve and that Settings was not opened again,
 * before anything else is closed.
 */
export async function leaveForTarget<T>(
  readTarget: () => Promise<T | null>,
  isLatestClick: () => boolean,
): Promise<T | null> {
  const mayGoOn = () => isLatestClick() && !useUiStore.getState().settingsOpen;
  let target = await readTarget();
  if (target === null || !isLatestClick()) return null;
  if (useUiStore.getState().settingsOpen) {
    if (!(await leaveSettings())) return null;
    // The prompt can stay up for minutes, long enough for the target to be deleted.
    target = await readTarget();
    if (target === null || !mayGoOn()) return null;
  }
  if (!(await leaveWorkflowEditor()) || !mayGoOn()) return null;
  return target;
}
