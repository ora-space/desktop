import { beforeEach, describe, expect, it, vi } from "vitest";
import { toast } from "@ora/ui";
import type {
  ScheduledTask,
  ScheduledTaskEvent,
  ScheduledTaskHistoryEntry,
} from "@ora/contracts";
import { createTestClient } from "../../test/contracts-transport";
import { createTestQueryClient } from "../../test/hook-harness";
import type { PlatformAdapter } from "../../platform";
import { scheduledTaskKeys } from "../hooks/use-scheduled-tasks";
import { useUiStore } from "../stores/ui-store";
import { registerWorkflowEditorLeave } from "../stores/workflow-editor-leave";
import { useWorkspaceSelectionStore } from "../stores/workspace-selection-store";
import { surfaceScheduledTaskEvent } from "./scheduled-task-events";
import { markScheduledTaskHistorySeen } from "./scheduled-task-startup-surface";

function failedHistory(id: string): ScheduledTaskHistoryEntry {
  return {
    kind: "run",
    id,
    scheduledAt: 2_000n,
    revision: 1n,
    status: "failed",
    sessionId: "session-1",
    worktreePath: null,
    worktreeTaskId: null,
    failureReason: "timeout",
    verdict: null,
    verdictDetail: null,
    verdictAt: null,
    createdAt: 2_000n,
    updatedAt: 5_000n,
  };
}

const TASK: ScheduledTask = {
  id: "scheduled-1",
  name: "Daily review",
  enabled: true,
  schedule: { kind: "daily", hour: 9, minute: 30 },
  executionLocation: "local",
  projectId: "project-1",
  agentRef: "ora-space/codex",
  model: null,
  prompt: "Review the current changes",
  revision: 1n,
  approval: { policy: "full_auto_in_worktree", consentedAt: 10n },
  worktreeBaseBranch: "main",
  createdAt: 10n,
  updatedAt: 10n,
};

function createPlatform(): {
  platform: PlatformAdapter;
  show: ReturnType<typeof vi.fn>;
} {
  const show = vi.fn().mockResolvedValue(true);
  return {
    show,
    platform: {
      desktopNotifications: { show },
    } as unknown as PlatformAdapter,
  };
}

async function surface(
  platform: PlatformAdapter | null,
  event: ScheduledTaskEvent,
): Promise<void> {
  const queryClient = createTestQueryClient();
  queryClient.setQueryData(scheduledTaskKeys.all, [TASK]);
  const client = createTestClient({
    listScheduledTasks: async () => ({ tasks: [TASK] }),
  });
  await surfaceScheduledTaskEvent(platform, event, queryClient, client);
}

function setVisibility(state: DocumentVisibilityState): void {
  Object.defineProperty(document, "visibilityState", {
    value: state,
    configurable: true,
  });
}

describe("scheduled task event surfacing", () => {
  let successToast: ReturnType<typeof vi.spyOn>;
  let errorToast: ReturnType<typeof vi.spyOn>;

  beforeEach(() => {
    vi.restoreAllMocks();
    successToast = vi.spyOn(toast, "success").mockImplementation(() => "id");
    errorToast = vi.spyOn(toast, "error").mockImplementation(() => "id");
    setVisibility("visible");
    registerWorkflowEditorLeave(null);
    useUiStore.setState({
      scheduledTasksOpen: false,
      nativeSessionsOpen: false,
      workflowEditorOpen: false,
      scheduledTaskHistoryRequest: null,
    });
    useWorkspaceSelectionStore.getState().clearSelection();
  });

  it("announces a started run with a toast that closes native sessions and navigates to the new session", async () => {
    useUiStore.setState({ nativeSessionsOpen: true });
    const { platform, show } = createPlatform();

    await surface(platform, {
      kind: "run_started",
      taskId: "scheduled-1",
      sessionId: "session-1",
      worktreeTaskId: "worktree-task-1",
      projectId: "project-1",
    });

    expect(successToast).toHaveBeenCalledTimes(1);
    const action = successToast.mock.calls[0]?.[1]?.action;
    expect(action).toBeDefined();
    await action?.onClick();
    const selection = useWorkspaceSelectionStore.getState().selection;
    expect(selection).toMatchObject({
      sessionId: "session-1",
      taskId: "worktree-task-1",
      projectId: "project-1",
    });
    expect(useUiStore.getState()).toMatchObject({
      scheduledTasksOpen: false,
      nativeSessionsOpen: false,
      workflowEditorOpen: false,
    });
    expect(show).not.toHaveBeenCalled();
  });

  it("sends the OS notification for a started run only while the window is hidden", async () => {
    setVisibility("hidden");
    const { platform, show } = createPlatform();

    await surface(platform, {
      kind: "run_started",
      taskId: "scheduled-1",
      sessionId: "session-1",
      worktreeTaskId: "worktree-task-1",
      projectId: "project-1",
    });

    expect(show).toHaveBeenCalledTimes(1);
    expect(show.mock.calls[0]?.[0]?.title).toContain("定时任务已开始");
    // The hidden-window toast must not fire yet, or it would expire unseen.
    expect(successToast).not.toHaveBeenCalled();

    // Regaining focus still yields the navigation entry the OS notification cannot carry.
    setVisibility("visible");
    document.dispatchEvent(new Event("visibilitychange"));
    await Promise.resolve();
    expect(successToast).toHaveBeenCalledTimes(1);
    const action = successToast.mock.calls[0]?.[1]?.action;
    await action?.onClick();
    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      sessionId: "session-1",
      taskId: "worktree-task-1",
      projectId: "project-1",
    });
  });

  it("keeps a failed fact's navigation entry until the window is visible again", async () => {
    setVisibility("hidden");
    const { platform, show } = createPlatform();

    await surface(platform, {
      kind: "run_finished",
      taskId: "scheduled-1",
      runId: "run-1",
      status: "failed",
      failureReason: "timeout",
    });

    expect(show).toHaveBeenCalledTimes(1);
    expect(errorToast).not.toHaveBeenCalled();

    setVisibility("visible");
    document.dispatchEvent(new Event("visibilitychange"));
    await Promise.resolve();
    expect(errorToast).toHaveBeenCalledTimes(1);
    expect(errorToast.mock.calls[0]?.[1]?.description).toContain(
      "失败：运行超时",
    );
  });

  it("announces a failed run without notifying successful or cancelled runs", async () => {
    const { platform, show } = createPlatform();

    await surface(platform, {
      kind: "run_finished",
      taskId: "scheduled-1",
      runId: "run-1",
      status: "failed",
      failureReason: "timeout",
    });
    expect(errorToast).toHaveBeenCalledTimes(1);
    expect(errorToast.mock.calls[0]?.[1]?.description).toContain(
      "失败：运行超时",
    );

    await surface(platform, {
      kind: "run_finished",
      taskId: "scheduled-1",
      runId: "run-1",
      status: "succeeded",
      failureReason: null,
    });
    expect(successToast).not.toHaveBeenCalled();
    expect(errorToast).toHaveBeenCalledTimes(1);
    expect(show).not.toHaveBeenCalled();
  });

  it("never toasts the same failed fact twice", async () => {
    const { platform } = createPlatform();
    const queryClient = createTestQueryClient();
    const client = createTestClient({
      listScheduledTaskHistory: async () => ({
        entries: [failedHistory("run-1")],
      }),
    });
    const failedEvent = {
      kind: "run_finished",
      taskId: "scheduled-1",
      runId: "run-1",
      status: "failed",
      failureReason: "timeout",
    } as const;

    // The hook order claims the fact through the history-backed ledger before surfacing;
    // a second delivery of the same event claims nothing and must stay silent.
    for (let delivery = 0; delivery < 2; delivery += 1) {
      const shouldSurface = await markScheduledTaskHistorySeen(
        client,
        queryClient,
        failedEvent,
      );
      if (shouldSurface) {
        await surfaceScheduledTaskEvent(
          platform,
          failedEvent,
          queryClient,
          client,
        );
      }
    }

    expect(errorToast).toHaveBeenCalledTimes(1);
  });

  it("announces a missed occurrence and deep-links to task history while closing native sessions", async () => {
    useUiStore.setState({ nativeSessionsOpen: true });
    const { platform, show } = createPlatform();

    await surface(platform, {
      kind: "occurrence_missed",
      taskId: "scheduled-1",
      scheduledAt: 1_000n,
      reason: "app_not_running",
    });

    expect(errorToast).toHaveBeenCalledTimes(1);
    const action = errorToast.mock.calls[0]?.[1]?.action;
    await action?.onClick();
    expect(useUiStore.getState()).toMatchObject({
      scheduledTasksOpen: true,
      nativeSessionsOpen: false,
      workflowEditorOpen: false,
    });
    expect(useUiStore.getState().scheduledTaskHistoryRequest).toEqual({
      taskId: "scheduled-1",
    });
    expect(show).not.toHaveBeenCalled();
  });

  it("keeps the workflow editor and skips session navigation when its draft cannot be saved", async () => {
    useUiStore.setState({ workflowEditorOpen: true, nativeSessionsOpen: true });
    const selectionBefore = useWorkspaceSelectionStore.getState().selection;
    const leave = vi.fn().mockResolvedValue(undefined);
    registerWorkflowEditorLeave(leave);
    const { platform } = createPlatform();

    await surface(platform, {
      kind: "run_started",
      taskId: "scheduled-1",
      sessionId: "session-1",
      worktreeTaskId: "worktree-task-1",
      projectId: "project-1",
    });

    const action = successToast.mock.calls[0]?.[1]?.action;
    await action?.onClick();

    expect(leave).toHaveBeenCalledTimes(1);
    expect(useUiStore.getState()).toMatchObject({
      scheduledTasksOpen: false,
      nativeSessionsOpen: true,
      workflowEditorOpen: true,
    });
    expect(useWorkspaceSelectionStore.getState().selection).toEqual(
      selectionBefore,
    );
  });

  it("navigates to the new session after the editor's own leave flow closed it", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    registerWorkflowEditorLeave(async () => {
      useUiStore.getState().setWorkflowEditorOpen(false);
    });
    const { platform } = createPlatform();

    await surface(platform, {
      kind: "run_started",
      taskId: "scheduled-1",
      sessionId: "session-1",
      worktreeTaskId: "worktree-task-1",
      projectId: "project-1",
    });

    const action = successToast.mock.calls[0]?.[1]?.action;
    await action?.onClick();

    expect(useUiStore.getState().workflowEditorOpen).toBe(false);
    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      sessionId: "session-1",
      taskId: "worktree-task-1",
      projectId: "project-1",
    });
  });

  it("keeps the workflow editor and skips opening history when its draft cannot be saved", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    const leave = vi.fn().mockResolvedValue(undefined);
    registerWorkflowEditorLeave(leave);
    const { platform } = createPlatform();

    await surface(platform, {
      kind: "occurrence_missed",
      taskId: "scheduled-1",
      scheduledAt: 1_000n,
      reason: "app_not_running",
    });

    const action = errorToast.mock.calls[0]?.[1]?.action;
    await action?.onClick();

    expect(leave).toHaveBeenCalledTimes(1);
    expect(useUiStore.getState()).toMatchObject({
      scheduledTasksOpen: false,
      workflowEditorOpen: true,
    });
    expect(useUiStore.getState().scheduledTaskHistoryRequest).toBeNull();
  });

  it("opens task history after the editor's own leave flow closed it", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    registerWorkflowEditorLeave(async () => {
      useUiStore.getState().setWorkflowEditorOpen(false);
    });
    const { platform } = createPlatform();

    await surface(platform, {
      kind: "occurrence_missed",
      taskId: "scheduled-1",
      scheduledAt: 1_000n,
      reason: "app_not_running",
    });

    const action = errorToast.mock.calls[0]?.[1]?.action;
    await action?.onClick();

    expect(useUiStore.getState()).toMatchObject({
      scheduledTasksOpen: true,
      workflowEditorOpen: false,
    });
    expect(useUiStore.getState().scheduledTaskHistoryRequest).toEqual({
      taskId: "scheduled-1",
    });
  });

  it("saves the draft once when two notification entries are clicked during one pending flush", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    let release: () => void = () => {};
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const leave = vi.fn(async () => {
      await gate;
      useUiStore.getState().setWorkflowEditorOpen(false);
    });
    registerWorkflowEditorLeave(leave);
    const { platform } = createPlatform();

    await surface(platform, {
      kind: "run_started",
      taskId: "scheduled-1",
      sessionId: "session-1",
      worktreeTaskId: "worktree-task-1",
      projectId: "project-1",
    });
    await surface(platform, {
      kind: "occurrence_missed",
      taskId: "scheduled-1",
      scheduledAt: 1_000n,
      reason: "app_not_running",
    });

    const started = successToast.mock.calls[0]?.[1]?.action?.onClick?.();
    const missed = errorToast.mock.calls[0]?.[1]?.action?.onClick?.();
    release();
    await Promise.all([started, missed]);

    expect(leave).toHaveBeenCalledTimes(1);
  });

  it("skips navigation when the editor was reopened before the pending save finished", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    let release: () => void = () => {};
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const leave = vi.fn(async () => {
      await gate;
      useUiStore.getState().setWorkflowEditorOpen(false);
    });
    registerWorkflowEditorLeave(leave);
    const { platform } = createPlatform();

    await surface(platform, {
      kind: "occurrence_missed",
      taskId: "scheduled-1",
      scheduledAt: 1_000n,
      reason: "app_not_running",
    });

    const pending = errorToast.mock.calls[0]?.[1]?.action?.onClick?.();
    // The user reopens the editor while the first save is still writing.
    const reopened = vi.fn().mockResolvedValue(undefined);
    registerWorkflowEditorLeave(reopened);
    release();
    await pending;

    expect(leave).toHaveBeenCalledTimes(1);
    expect(reopened).not.toHaveBeenCalled();
    expect(useUiStore.getState().scheduledTasksOpen).toBe(false);
    expect(useUiStore.getState().scheduledTaskHistoryRequest).toBeNull();
  });
});
