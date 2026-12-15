import { beforeEach, describe, expect, it, vi } from "vitest";
import { QueryClient } from "@tanstack/react-query";
import { toast } from "@ora/ui";
import type {
  ScheduledTask,
  ScheduledTaskEvent,
  ScheduledTaskHistoryEntry,
  Session,
  Task,
} from "@ora/contracts";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import { createTestQueryClient } from "../../test/hook-harness";
import type { PlatformAdapter } from "../../platform";
import { createAppReminderPresenter } from "../notifications/app-reminders";
import type {
  FocusSource,
  ReminderSink,
} from "../notifications/reminder-presenter";
import { scheduledTaskKeys } from "../hooks/use-scheduled-tasks";
import { registerSettingsLeave } from "../stores/settings-leave";
import { useUiStore } from "../stores/ui-store";
import { registerWorkflowEditorLeave } from "../stores/workflow-editor-leave";
import { useWorkspaceSelectionStore } from "../stores/workspace-selection-store";
import { surfaceScheduledTaskEvent } from "./scheduled-task-events";
import { sessionKeys } from "./sessions";
import { workspaceKeys } from "./workspace";
import { markScheduledTaskHistorySeen } from "./scheduled-task-startup-surface";

/** The click Sonner hands a toast action; the shell prevents its default close. */
const viewClick = { preventDefault: () => undefined };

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

const RUN_SESSION: Session = {
  id: "session-1",
  workspaceId: "workspace-1",
  agentRef: "ora-space/codex",
  status: "running",
  title: "Daily review",
  historyState: { type: "writable" },
  mcpSelection: { mode: "automatic" },
};

const RUN_WORKTREE: Task = {
  id: "worktree-task-1",
  projectId: "project-1",
  workspaceId: "workspace-1",
  title: "Daily review",
};

/** A focus source the test drives; it starts in the state the presenter was built with. */
function focusDouble(focused: boolean) {
  let listener: (next: boolean) => void = () => undefined;
  const source: FocusSource = {
    isFocused: async () => focused,
    onFocusChanged: (next) => {
      listener = next;
      return () => undefined;
    },
  };
  return { source, change: (next: boolean) => listener(next) };
}

/**
 * The app's real presenter over a host that only has plain notifications, with the main
 * window in the foreground unless `focused` is false.
 */
function createPlatform(focused = true): {
  reminders: ReminderSink;
  show: ReturnType<typeof vi.fn>;
  focus: ReturnType<typeof focusDouble>;
} {
  const show = vi.fn().mockResolvedValue(true);
  const focus = focusDouble(focused);
  const platform = {
    desktopNotifications: { show },
  } as unknown as PlatformAdapter;
  return {
    show,
    focus,
    reminders: createAppReminderPresenter(platform, focus.source, focused),
  };
}

/** The backend lists navigation confirms its target against, all holding the target. */
const TARGETS: TestHandlers = {
  listScheduledTasks: async () => ({ tasks: [TASK] }),
  listSessions: async () => ({ sessions: [RUN_SESSION] }),
  listTasks: async () => ({ tasks: [RUN_WORKTREE] }),
};

async function surface(
  reminders: ReminderSink,
  event: ScheduledTaskEvent,
  targets: TestHandlers = TARGETS,
): Promise<void> {
  const queryClient = createTestQueryClient();
  queryClient.setQueryData(scheduledTaskKeys.all, [TASK]);
  const client = createTestClient(targets);
  await surfaceScheduledTaskEvent(reminders, event, queryClient, client);
}

describe("scheduled task event surfacing", () => {
  let successToast: ReturnType<typeof vi.spyOn>;
  let errorToast: ReturnType<typeof vi.spyOn>;

  beforeEach(() => {
    vi.restoreAllMocks();
    successToast = vi.spyOn(toast, "success").mockImplementation(() => "id");
    errorToast = vi.spyOn(toast, "error").mockImplementation(() => "id");
    registerWorkflowEditorLeave(null);
    registerSettingsLeave(null);
    useUiStore.setState({
      settingsOpen: false,
      scheduledTasksOpen: false,
      nativeSessionsOpen: false,
      workflowEditorOpen: false,
      scheduledTaskHistoryRequest: null,
    });
    useWorkspaceSelectionStore.getState().clearSelection();
  });

  it("announces a started run with a toast that closes native sessions and navigates to the new session", async () => {
    useUiStore.setState({ nativeSessionsOpen: true });
    const { reminders, show } = createPlatform();

    await surface(reminders, {
      kind: "run_started",
      taskId: "scheduled-1",
      sessionId: "session-1",
      worktreeTaskId: "worktree-task-1",
      projectId: "project-1",
    });

    expect(successToast).toHaveBeenCalledTimes(1);
    const action = successToast.mock.calls[0]?.[1]?.action;
    expect(action).toBeDefined();
    await action?.onClick(viewClick);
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

  it("sends the OS notification for a started run only while the window is not in the foreground", async () => {
    const { reminders, show, focus } = createPlatform(false);

    await surface(reminders, {
      kind: "run_started",
      taskId: "scheduled-1",
      sessionId: "session-1",
      worktreeTaskId: "worktree-task-1",
      projectId: "project-1",
    });

    expect(show).toHaveBeenCalledTimes(1);
    expect(show.mock.calls[0]?.[0]?.title).toContain("定时任务已开始");
    // The toast must not fire yet, or it would expire while the user looks elsewhere.
    expect(successToast).not.toHaveBeenCalled();

    // Regaining focus still yields the navigation entry a notification-centre click may not.
    focus.change(true);
    expect(successToast).toHaveBeenCalledTimes(1);
    const action = successToast.mock.calls[0]?.[1]?.action;
    await action?.onClick(viewClick);
    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      sessionId: "session-1",
      taskId: "worktree-task-1",
      projectId: "project-1",
    });
  });

  it("keeps a failed fact's navigation entry until the window is in the foreground again", async () => {
    const { reminders, show, focus } = createPlatform(false);

    await surface(reminders, {
      kind: "run_finished",
      taskId: "scheduled-1",
      runId: "run-1",
      status: "failed",
      failureReason: "timeout",
    });

    expect(show).toHaveBeenCalledTimes(1);
    expect(errorToast).not.toHaveBeenCalled();

    focus.change(true);
    expect(errorToast).toHaveBeenCalledTimes(1);
    expect(errorToast.mock.calls[0]?.[1]?.description).toContain(
      "失败：运行超时",
    );
  });

  it("treats a covered window as not in the foreground even though the page stays visible", async () => {
    Object.defineProperty(document, "visibilityState", {
      value: "visible",
      configurable: true,
    });
    const { reminders, show } = createPlatform(false);

    await surface(reminders, {
      kind: "occurrence_missed",
      taskId: "scheduled-1",
      scheduledAt: 1_000n,
      reason: "app_not_running",
    });

    expect([show.mock.calls.length, errorToast.mock.calls.length]).toEqual([
      1, 0,
    ]);
  });

  it("still announces a failure while the user is looking at that task's history", async () => {
    useUiStore.getState().openScheduledTaskHistory({ taskId: "scheduled-1" });
    const { reminders, show } = createPlatform();

    await surface(reminders, {
      kind: "run_finished",
      taskId: "scheduled-1",
      runId: "run-1",
      status: "failed",
      failureReason: "timeout",
    });

    expect([errorToast.mock.calls.length, show.mock.calls.length]).toEqual([
      1, 0,
    ]);
  });

  it("announces a failed run without notifying successful or cancelled runs", async () => {
    const { reminders, show } = createPlatform();

    await surface(reminders, {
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

    await surface(reminders, {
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
    const { reminders } = createPlatform();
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
          reminders,
          failedEvent,
          queryClient,
          client,
        );
      }
    }

    expect(errorToast).toHaveBeenCalledTimes(1);
  });

  it("keeps the reminder when the run's worktree was discarded before the click", async () => {
    const { reminders } = createPlatform();
    const selectionBefore = useWorkspaceSelectionStore.getState().selection;
    const dismiss = vi.spyOn(toast, "dismiss");

    await surface(
      reminders,
      {
        kind: "run_started",
        taskId: "scheduled-1",
        sessionId: "session-1",
        worktreeTaskId: "worktree-task-1",
        projectId: "project-1",
      },
      {
        ...TARGETS,
        listSessions: async () => ({ sessions: [] }),
        listTasks: async () => ({ tasks: [] }),
      },
    );
    await successToast.mock.calls[0]?.[1]?.action?.onClick(viewClick);

    expect(useWorkspaceSelectionStore.getState().selection).toEqual(
      selectionBefore,
    );
    // Shown again as the way to retry instead of being closed as delivered.
    expect([successToast.mock.calls.length, dismiss.mock.calls.length]).toEqual(
      [2, 0],
    );
  });

  // The runtime discards unmodified worktrees by itself, so the app's lists can still name a
  // target that is gone, and the app serves them from cache for a while.
  it("reads targets from the backend even while the cached lists look fresh", async () => {
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false, staleTime: Infinity } },
    });
    const client = createTestClient({
      listScheduledTasks: async () => ({ tasks: [] }),
      listSessions: async () => ({ sessions: [RUN_SESSION] }),
      listTasks: async () => ({ tasks: [] }),
    });
    const { reminders } = createPlatform();
    queryClient.setQueryData(scheduledTaskKeys.all, [TASK]);
    await surfaceScheduledTaskEvent(
      reminders,
      {
        kind: "run_started",
        taskId: "scheduled-1",
        sessionId: "session-1",
        worktreeTaskId: "worktree-task-1",
        projectId: "project-1",
      },
      queryClient,
      client,
    );
    await surfaceScheduledTaskEvent(
      reminders,
      {
        kind: "run_finished",
        taskId: "scheduled-1",
        runId: "run-1",
        status: "failed",
        failureReason: "timeout",
      },
      queryClient,
      client,
    );
    queryClient.setQueryData(sessionKeys.sessions, [RUN_SESSION]);
    queryClient.setQueryData(workspaceKeys.tasks, [RUN_WORKTREE]);

    await successToast.mock.calls[0]?.[1]?.action?.onClick(viewClick);
    await errorToast.mock.calls[0]?.[1]?.action?.onClick(viewClick);

    expect([
      useWorkspaceSelectionStore.getState().selection.sessionId,
      useUiStore.getState().scheduledTaskHistoryRequest,
    ]).toEqual([null, null]);
  });

  it.each([
    ["the task was deleted", async () => ({ tasks: [] })],
    [
      "the task list cannot be read",
      async () => {
        throw new Error("unavailable");
      },
    ],
  ])("keeps the reminder when %s before the click", async (_case, list) => {
    const { reminders } = createPlatform();
    const dismiss = vi.spyOn(toast, "dismiss");

    await surface(
      reminders,
      {
        kind: "run_finished",
        taskId: "scheduled-1",
        runId: "run-1",
        status: "failed",
        failureReason: "timeout",
      },
      { ...TARGETS, listScheduledTasks: list },
    );
    await errorToast.mock.calls[0]?.[1]?.action?.onClick(viewClick);

    expect(useUiStore.getState().scheduledTaskHistoryRequest).toBeNull();
    expect([errorToast.mock.calls.length, dismiss.mock.calls.length]).toEqual([
      2, 0,
    ]);
  });

  it.each([
    {
      slow: "the run's session",
      targets: (wait: Promise<void>): TestHandlers => ({
        ...TARGETS,
        listTasks: async () => {
          await wait;
          return { tasks: [RUN_WORKTREE] };
        },
      }),
      clicks: ["started", "failed"] as const,
      shown: { scheduledTasksOpen: true, sessionId: null },
    },
    {
      slow: "the task's history",
      targets: (wait: Promise<void>): TestHandlers => ({
        ...TARGETS,
        listScheduledTasks: async () => {
          await wait;
          return { tasks: [TASK] };
        },
      }),
      clicks: ["failed", "started"] as const,
      shown: { scheduledTasksOpen: false, sessionId: "session-1" },
    },
  ])(
    "stays on the target clicked last when reading $slow finishes late",
    async ({ targets, clicks, shown }) => {
      const { reminders } = createPlatform();
      let finishRead: () => void = () => undefined;
      const slowRead = new Promise<void>((resolve) => {
        finishRead = resolve;
      });
      await surface(
        reminders,
        {
          kind: "run_started",
          taskId: "scheduled-1",
          sessionId: "session-1",
          worktreeTaskId: "worktree-task-1",
          projectId: "project-1",
        },
        targets(slowRead),
      );
      await surface(
        reminders,
        {
          kind: "run_finished",
          taskId: "scheduled-1",
          runId: "run-1",
          status: "failed",
          failureReason: "timeout",
        },
        targets(slowRead),
      );
      const view = {
        started: successToast.mock.calls[0]?.[1]?.action,
        failed: errorToast.mock.calls[0]?.[1]?.action,
      };

      const earlier = view[clicks[0]]?.onClick(viewClick);
      await view[clicks[1]]?.onClick(viewClick);
      const afterLastClick = {
        scheduledTasksOpen: useUiStore.getState().scheduledTasksOpen,
        sessionId: useWorkspaceSelectionStore.getState().selection.sessionId,
      };
      // The user opens the editor before the earlier click's read finishes.
      useUiStore.getState().setWorkflowEditorOpen(true);
      const leave = vi.fn(async () => {
        useUiStore.getState().setWorkflowEditorOpen(false);
      });
      registerWorkflowEditorLeave(leave);
      finishRead();
      await earlier;

      expect([
        afterLastClick,
        useWorkspaceSelectionStore.getState().selection.sessionId,
        useUiStore.getState().workflowEditorOpen,
        leave.mock.calls.length,
      ]).toEqual([shown, shown.sessionId, true, 0]);
    },
  );

  it.each([
    {
      clicks: ["started", "failed"] as const,
      shown: { history: { taskId: "scheduled-1" }, sessionId: null },
    },
    {
      clicks: ["failed", "started"] as const,
      shown: { history: null, sessionId: "session-1" },
    },
  ])(
    "opens only the $clicks.1 reminder when both were clicked while the editor was saving",
    async ({ clicks, shown }) => {
      useUiStore.setState({ workflowEditorOpen: true });
      let finishSave: () => void = () => undefined;
      const saving = new Promise<void>((resolve) => {
        finishSave = resolve;
      });
      const leave = vi.fn(async () => {
        await saving;
        useUiStore.getState().setWorkflowEditorOpen(false);
      });
      registerWorkflowEditorLeave(leave);
      const { reminders } = createPlatform();
      await surface(reminders, {
        kind: "run_started",
        taskId: "scheduled-1",
        sessionId: "session-1",
        worktreeTaskId: "worktree-task-1",
        projectId: "project-1",
      });
      await surface(reminders, {
        kind: "run_finished",
        taskId: "scheduled-1",
        runId: "run-1",
        status: "failed",
        failureReason: "timeout",
      });
      const view = {
        started: successToast.mock.calls[0]?.[1]?.action,
        failed: errorToast.mock.calls[0]?.[1]?.action,
      };

      const earlier = view[clicks[0]]?.onClick(viewClick);
      await vi.waitFor(() => expect(leave).toHaveBeenCalledTimes(1));
      const later = view[clicks[1]]?.onClick(viewClick);
      finishSave();
      await Promise.all([earlier, later]);

      expect({
        history: useUiStore.getState().scheduledTaskHistoryRequest,
        sessionId: useWorkspaceSelectionStore.getState().selection.sessionId,
      }).toEqual(shown);
    },
  );

  it("announces a missed occurrence and deep-links to task history while closing native sessions", async () => {
    useUiStore.setState({ nativeSessionsOpen: true });
    const { reminders, show } = createPlatform();

    await surface(reminders, {
      kind: "occurrence_missed",
      taskId: "scheduled-1",
      scheduledAt: 1_000n,
      reason: "app_not_running",
    });

    expect(errorToast).toHaveBeenCalledTimes(1);
    const action = errorToast.mock.calls[0]?.[1]?.action;
    await action?.onClick(viewClick);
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
    const dismiss = vi.spyOn(toast, "dismiss");
    const leave = vi.fn().mockResolvedValue(undefined);
    registerWorkflowEditorLeave(leave);
    const { reminders } = createPlatform();

    await surface(reminders, {
      kind: "run_started",
      taskId: "scheduled-1",
      sessionId: "session-1",
      worktreeTaskId: "worktree-task-1",
      projectId: "project-1",
    });

    await successToast.mock.calls[0]?.[1]?.action?.onClick(viewClick);

    expect(leave).toHaveBeenCalledTimes(1);
    expect(useUiStore.getState()).toMatchObject({
      scheduledTasksOpen: false,
      nativeSessionsOpen: true,
      workflowEditorOpen: true,
    });
    expect(useWorkspaceSelectionStore.getState().selection).toEqual(
      selectionBefore,
    );
    // The refusal shows the reminder again instead of closing it as delivered.
    expect([successToast.mock.calls.length, dismiss.mock.calls.length]).toEqual(
      [2, 0],
    );

    registerWorkflowEditorLeave(async () => {
      useUiStore.getState().setWorkflowEditorOpen(false);
    });
    await successToast.mock.calls[1]?.[1]?.action?.onClick(viewClick);
    expect([
      useWorkspaceSelectionStore.getState().selection.sessionId,
      successToast.mock.calls.length,
      dismiss.mock.calls.length,
    ]).toEqual(["session-1", 2, 1]);
  });

  it("navigates to the new session after the editor's own leave flow closed it", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    registerWorkflowEditorLeave(async () => {
      useUiStore.getState().setWorkflowEditorOpen(false);
    });
    const { reminders } = createPlatform();

    await surface(reminders, {
      kind: "run_started",
      taskId: "scheduled-1",
      sessionId: "session-1",
      worktreeTaskId: "worktree-task-1",
      projectId: "project-1",
    });

    const action = successToast.mock.calls[0]?.[1]?.action;
    await action?.onClick(viewClick);

    expect(useUiStore.getState().workflowEditorOpen).toBe(false);
    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      sessionId: "session-1",
      taskId: "worktree-task-1",
      projectId: "project-1",
    });
  });

  it("keeps the workflow editor and skips opening history when its draft cannot be saved", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    const dismiss = vi.spyOn(toast, "dismiss");
    const leave = vi.fn().mockResolvedValue(undefined);
    registerWorkflowEditorLeave(leave);
    const { reminders } = createPlatform();

    await surface(reminders, {
      kind: "occurrence_missed",
      taskId: "scheduled-1",
      scheduledAt: 1_000n,
      reason: "app_not_running",
    });

    const action = errorToast.mock.calls[0]?.[1]?.action;
    await action?.onClick(viewClick);

    expect(leave).toHaveBeenCalledTimes(1);
    expect(useUiStore.getState()).toMatchObject({
      scheduledTasksOpen: false,
      workflowEditorOpen: true,
    });
    expect(useUiStore.getState().scheduledTaskHistoryRequest).toBeNull();
    expect([errorToast.mock.calls.length, dismiss.mock.calls.length]).toEqual([
      2, 0,
    ]);

    registerWorkflowEditorLeave(async () => {
      useUiStore.getState().setWorkflowEditorOpen(false);
    });
    await errorToast.mock.calls[1]?.[1]?.action?.onClick(viewClick);
    expect([
      useUiStore.getState().scheduledTaskHistoryRequest,
      errorToast.mock.calls.length,
      dismiss.mock.calls.length,
    ]).toEqual([{ taskId: "scheduled-1" }, 2, 1]);
  });

  // Settings would cover the session or the history, and may hold unsaved plugin configuration.
  it("keeps both reminders while the user keeps Settings open, and opens their targets once it closes", async () => {
    useUiStore.setState({ settingsOpen: true });
    const dismiss = vi.spyOn(toast, "dismiss");
    registerSettingsLeave(async () => false);
    const { reminders } = createPlatform();
    await surface(reminders, {
      kind: "run_started",
      taskId: "scheduled-1",
      sessionId: "session-1",
      worktreeTaskId: "worktree-task-1",
      projectId: "project-1",
    });
    await surface(reminders, {
      kind: "occurrence_missed",
      taskId: "scheduled-1",
      scheduledAt: 1_000n,
      reason: "app_not_running",
    });
    const state = () => ({
      settingsOpen: useUiStore.getState().settingsOpen,
      sessionId: useWorkspaceSelectionStore.getState().selection.sessionId,
      history: useUiStore.getState().scheduledTaskHistoryRequest,
      shown: [successToast.mock.calls.length, errorToast.mock.calls.length],
      dismissed: dismiss.mock.calls.length,
    });

    await successToast.mock.calls[0]?.[1]?.action?.onClick(viewClick);
    await errorToast.mock.calls[0]?.[1]?.action?.onClick(viewClick);
    const kept = state();

    registerSettingsLeave(async () => {
      useUiStore.getState().setSettingsOpen(false);
      return true;
    });
    await successToast.mock.calls[1]?.[1]?.action?.onClick(viewClick);
    const sessionOpened = state();
    useUiStore.setState({ settingsOpen: true });
    await errorToast.mock.calls[1]?.[1]?.action?.onClick(viewClick);

    expect([kept, sessionOpened, state()]).toEqual([
      {
        settingsOpen: true,
        sessionId: null,
        history: null,
        shown: [2, 2],
        dismissed: 0,
      },
      {
        settingsOpen: false,
        sessionId: "session-1",
        history: null,
        shown: [2, 2],
        dismissed: 1,
      },
      {
        settingsOpen: false,
        sessionId: "session-1",
        history: { taskId: "scheduled-1" },
        shown: [2, 2],
        dismissed: 2,
      },
    ]);
  });

  it("opens task history after the editor's own leave flow closed it", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    registerWorkflowEditorLeave(async () => {
      useUiStore.getState().setWorkflowEditorOpen(false);
    });
    const { reminders } = createPlatform();

    await surface(reminders, {
      kind: "occurrence_missed",
      taskId: "scheduled-1",
      scheduledAt: 1_000n,
      reason: "app_not_running",
    });

    const action = errorToast.mock.calls[0]?.[1]?.action;
    await action?.onClick(viewClick);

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
    const { reminders } = createPlatform();

    await surface(reminders, {
      kind: "run_started",
      taskId: "scheduled-1",
      sessionId: "session-1",
      worktreeTaskId: "worktree-task-1",
      projectId: "project-1",
    });
    await surface(reminders, {
      kind: "occurrence_missed",
      taskId: "scheduled-1",
      scheduledAt: 1_000n,
      reason: "app_not_running",
    });

    const started =
      successToast.mock.calls[0]?.[1]?.action?.onClick?.(viewClick);
    const missed = errorToast.mock.calls[0]?.[1]?.action?.onClick?.(viewClick);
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
    const { reminders } = createPlatform();

    await surface(reminders, {
      kind: "occurrence_missed",
      taskId: "scheduled-1",
      scheduledAt: 1_000n,
      reason: "app_not_running",
    });

    const pending = errorToast.mock.calls[0]?.[1]?.action?.onClick?.(viewClick);
    await vi.waitFor(() => expect(leave).toHaveBeenCalledTimes(1));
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
