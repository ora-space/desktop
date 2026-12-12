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

  /** A promise whose settlement the test controls, to hold one leave flow in flight. */
  function deferred(): { gate: Promise<void>; release: () => void } {
    let release: () => void = () => {};
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    return { gate, release };
  }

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

  it("shares one in-flight leave between concurrent notification clicks", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    const { gate, release } = deferred();
    const leave = vi.fn(async () => {
      await gate;
      useUiStore.getState().setWorkflowEditorOpen(false);
    });
    registerWorkflowEditorLeave(leave);

    const first = leaveWorkflowEditor();
    const second = leaveWorkflowEditor();
    release();

    await expect(first).resolves.toBe(true);
    await expect(second).resolves.toBe(true);
    expect(leave).toHaveBeenCalledTimes(1);
  });

  it("reports one failed in-flight leave to every concurrent click", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    const { gate, release } = deferred();
    const leave = vi.fn(async () => {
      await gate;
      throw new Error("draft flush crashed");
    });
    registerWorkflowEditorLeave(leave);

    const first = leaveWorkflowEditor();
    const second = leaveWorkflowEditor();
    release();

    await expect(first).resolves.toBe(false);
    await expect(second).resolves.toBe(false);
    expect(leave).toHaveBeenCalledTimes(1);
    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
  });

  it("blocks navigation when the editor that started the leave is no longer mounted", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    const { gate, release } = deferred();
    const leave = vi.fn(async () => {
      await gate;
      useUiStore.getState().setWorkflowEditorOpen(false);
    });
    registerWorkflowEditorLeave(leave);
    const pending = leaveWorkflowEditor();

    // The user reopens the editor while the first save is still writing.
    const reopened = vi.fn().mockResolvedValue(undefined);
    registerWorkflowEditorLeave(reopened);
    release();

    await expect(pending).resolves.toBe(false);
    expect(leave).toHaveBeenCalledTimes(1);
    expect(reopened).not.toHaveBeenCalled();
  });

  it("routes a click during a stale flush through the newly mounted editor", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    const { gate, release } = deferred();
    const leave = vi.fn(async () => {
      await gate;
      useUiStore.getState().setWorkflowEditorOpen(false);
    });
    registerWorkflowEditorLeave(leave);
    const stale = leaveWorkflowEditor();

    const reopened = vi.fn(async () => {
      useUiStore.getState().setWorkflowEditorOpen(false);
    });
    registerWorkflowEditorLeave(reopened);
    const second = leaveWorkflowEditor();
    release();

    await expect(second).resolves.toBe(true);
    await expect(stale).resolves.toBe(false);
    expect(leave).toHaveBeenCalledTimes(1);
    expect(reopened).toHaveBeenCalledTimes(1);
  });

  it("starts a fresh leave after the previous one settled", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    const leave = vi.fn(async () => {
      useUiStore.getState().setWorkflowEditorOpen(false);
    });
    registerWorkflowEditorLeave(leave);

    await expect(leaveWorkflowEditor()).resolves.toBe(true);
    useUiStore.setState({ workflowEditorOpen: true });
    await expect(leaveWorkflowEditor()).resolves.toBe(true);

    expect(leave).toHaveBeenCalledTimes(2);
  });
});
