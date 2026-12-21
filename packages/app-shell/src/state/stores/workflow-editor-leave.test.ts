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

  /**
   * One editor inside a host that mounts it only while the pane flag is open, like
   * `WorkspaceView`: closing the flag unmounts the editor, so its layout-effect cleanup clears
   * the registration before the guard's continuation runs. An editor that already unmounted
   * never runs that cleanup a second time, so a late leave from it cannot clear a newer
   * editor's registration.
   */
  function createHostedEditor(flush: () => Promise<void> = async () => {}) {
    const leave = vi.fn(async () => {
      await flush();
      useUiStore.getState().setWorkflowEditorOpen(false);
      host.unmount();
    });
    const host = {
      mounted: false,
      mount() {
        host.mounted = true;
        registerWorkflowEditorLeave(leave);
      },
      unmount() {
        if (!host.mounted) return;
        host.mounted = false;
        registerWorkflowEditorLeave(null);
      },
    };
    return { host, leave };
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

  it("reports success when the host unmounts the editor as the flag closes", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    const editor = createHostedEditor();
    editor.host.mount();

    // The leave closes the flag, the host unmounts the editor, and its cleanup clears the
    // registration: all of that happens before this continuation runs.
    await expect(leaveWorkflowEditor()).resolves.toBe(true);

    expect(editor.leave).toHaveBeenCalledTimes(1);
    expect(editor.host.mounted).toBe(false);
    expect(useUiStore.getState().workflowEditorOpen).toBe(false);
  });

  it("blocks a stale leave while the reopened editor is still mounted", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    const { gate, release } = deferred();
    const stale = createHostedEditor(async () => {
      await gate;
    });
    stale.host.mount();
    const pending = leaveWorkflowEditor();

    // Another pane closes the editor and the user reopens it while the first save is writing.
    stale.host.unmount();
    const reopened = createHostedEditor();
    reopened.host.mount();
    release();

    await expect(pending).resolves.toBe(false);
    expect(stale.leave).toHaveBeenCalledTimes(1);
    expect(reopened.leave).not.toHaveBeenCalled();
    // The reopened editor still owns a draft, so the stale flush must not authorize navigation.
    expect(reopened.host.mounted).toBe(true);
  });

  it("tells the leave flow whether its registration is still the mounted one", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    const { gate, release } = deferred();
    let currentBefore = false;
    let currentAfter = true;
    const leave = vi.fn(async (isCurrent: () => boolean) => {
      currentBefore = isCurrent();
      await gate;
      currentAfter = isCurrent();
      if (isCurrent()) {
        useUiStore.getState().setWorkflowEditorOpen(false);
      }
    });
    registerWorkflowEditorLeave(leave);
    const pending = leaveWorkflowEditor();

    // The user reopens the editor while the first save is still writing.
    const reopened = vi.fn(async () => {});
    registerWorkflowEditorLeave(reopened);
    release();

    await expect(pending).resolves.toBe(false);
    expect(leave).toHaveBeenCalledTimes(1);
    expect(reopened).not.toHaveBeenCalled();
    expect(currentBefore).toBe(true);
    expect(currentAfter).toBe(false);
    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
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
