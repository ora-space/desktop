import { leaveSettings } from "./settings-leave";
import { leaveWorkflowEditor } from "./workflow-editor-leave";

/**
 * Reads a reminder's target and closes what would cover it: Settings, then the workflow editor,
 * each through its own flow, so neither drops unsaved work. Resolves the target to navigate to, or
 * `null` when navigation must not go on.
 *
 * Closing Settings can wait on the user's answer and closing the editor on a save, so each wait is
 * followed by a check that this is still the click to serve, before anything else is closed.
 */
export async function leaveForTarget<T>(
  readTarget: () => Promise<T | null>,
  isLatestClick: () => boolean,
): Promise<T | null> {
  const target = await readTarget();
  if (target === null || !isLatestClick()) return null;
  if (!(await leaveSettings()) || !isLatestClick()) return null;
  if (!(await leaveWorkflowEditor()) || !isLatestClick()) return null;
  return target;
}
