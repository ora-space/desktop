import { beforeEach, describe, expect, it } from "vitest";
import { leaveForTarget } from "./leave-for-target";
import { registerSettingsLeave } from "./settings-leave";
import { useUiStore } from "./ui-store";
import { registerWorkflowEditorLeave } from "./workflow-editor-leave";

/** Mounts Settings and the workflow editor over the target, both willing to close. */
function coverTarget() {
  const ui = useUiStore.getState();
  ui.setSettingsOpen(true);
  ui.setWorkflowEditorOpen(true);
  registerSettingsLeave(async () => {
    useUiStore.getState().setSettingsOpen(false);
    return true;
  });
  registerWorkflowEditorLeave(async () => {
    useUiStore.getState().setWorkflowEditorOpen(false);
  });
}

/** What is still open, with the target navigation may go to. */
async function outcome(target: Promise<string | null>) {
  const resolved = await target;
  const { settingsOpen, workflowEditorOpen } = useUiStore.getState();
  return { target: resolved, settingsOpen, workflowEditorOpen };
}

// What can change while Settings waits for an answer or the editor saves (ora-space/desktop#956
// review).
describe("leaveForTarget", () => {
  beforeEach(() => {
    registerSettingsLeave(null);
    registerWorkflowEditorLeave(null);
    useUiStore.setState({ settingsOpen: false, workflowEditorOpen: false });
  });

  it("closes Settings and the editor, then hands over the target", async () => {
    coverTarget();

    expect(
      await outcome(
        leaveForTarget(
          async () => "target",
          () => true,
        ),
      ),
    ).toEqual({
      target: "target",
      settingsOpen: false,
      workflowEditorOpen: false,
    });
  });

  it("leaves the editor open when a later click came in while Settings was asking", async () => {
    coverTarget();
    let latest = true;
    registerSettingsLeave(async () => {
      latest = false;
      useUiStore.getState().setSettingsOpen(false);
      return true;
    });

    expect(
      await outcome(
        leaveForTarget(
          async () => "target",
          () => latest,
        ),
      ),
    ).toEqual({ target: null, settingsOpen: false, workflowEditorOpen: true });
  });

  it("leaves the editor open when the target was deleted while Settings was asking", async () => {
    coverTarget();
    let stored: string | null = "target";
    registerSettingsLeave(async () => {
      stored = null;
      useUiStore.getState().setSettingsOpen(false);
      return true;
    });

    expect(
      await outcome(
        leaveForTarget(
          async () => stored,
          () => true,
        ),
      ),
    ).toEqual({ target: null, settingsOpen: false, workflowEditorOpen: true });
  });

  it("refuses when Settings was opened again while the target was read or the editor saved", async () => {
    const openSettings = () => useUiStore.getState().setSettingsOpen(true);
    coverTarget();
    let reads = 0;
    const duringRead = await outcome(
      leaveForTarget(
        async () => {
          reads += 1;
          if (reads === 2) openSettings();
          return "target";
        },
        () => true,
      ),
    );

    coverTarget();
    registerWorkflowEditorLeave(async () => {
      useUiStore.getState().setWorkflowEditorOpen(false);
      openSettings();
    });
    const duringSave = await outcome(
      leaveForTarget(
        async () => "target",
        () => true,
      ),
    );

    expect([duringRead, duringSave]).toEqual([
      { target: null, settingsOpen: true, workflowEditorOpen: true },
      { target: null, settingsOpen: true, workflowEditorOpen: false },
    ]);
  });
});
