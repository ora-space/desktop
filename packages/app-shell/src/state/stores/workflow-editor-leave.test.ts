import { beforeEach, describe, expect, it, vi } from "vitest";
import { useUiStore } from "./ui-store";
import {
  leaveWorkflowEditor,
  registerWorkflowEditorLeave,
} from "./workflow-editor-leave";

describe("workflow editor leave guard", () => {
  beforeEach(() => {
    registerWorkflowEditorLeave(null);
    useUiStore.setState({
      workflowEditorOpen: false,
      scheduledTasksOpen: false,
      nativeSessionsOpen: false,
    });
  });

  it("reports navigation is free without touching a closed editor", async () => {
    const leave = vi.fn().mockResolvedValue(undefined);
    registerWorkflowEditorLeave(leave);

    await expect(leaveWorkflowEditor()).resolves.toBe(true);

    expect(leave).not.toHaveBeenCalled();
  });

  it("clears a stale flag when no mounted editor owns a draft", async () => {
    useUiStore.setState({ workflowEditorOpen: true });

    await expect(leaveWorkflowEditor()).resolves.toBe(true);

    expect(useUiStore.getState().workflowEditorOpen).toBe(false);
  });

  it("leaves through the mounted editor and reports success once it closed", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    const leave = vi.fn(async () => {
      useUiStore.getState().setWorkflowEditorOpen(false);
    });
    registerWorkflowEditorLeave(leave);

    await expect(leaveWorkflowEditor()).resolves.toBe(true);

    expect(leave).toHaveBeenCalledTimes(1);
    expect(useUiStore.getState().workflowEditorOpen).toBe(false);
  });

  it("blocks navigation while the mounted editor keeps an unsaved draft", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    const leave = vi.fn().mockResolvedValue(undefined);
    registerWorkflowEditorLeave(leave);

    await expect(leaveWorkflowEditor()).resolves.toBe(false);

    expect(leave).toHaveBeenCalledTimes(1);
    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
  });

  it("blocks navigation when the leave flow rejects before reporting", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    registerWorkflowEditorLeave(
      vi.fn().mockRejectedValue(new Error("draft flush crashed")),
    );

    await expect(leaveWorkflowEditor()).resolves.toBe(false);

    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
  });

  it("stops routing through an editor that unregistered itself", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    const leave = vi.fn().mockResolvedValue(undefined);
    registerWorkflowEditorLeave(leave);
    registerWorkflowEditorLeave(null);

    await expect(leaveWorkflowEditor()).resolves.toBe(true);

    expect(leave).not.toHaveBeenCalled();
    expect(useUiStore.getState().workflowEditorOpen).toBe(false);
  });
});
