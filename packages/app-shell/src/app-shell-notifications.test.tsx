import { act, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createChatStore } from "@ora/chat";
import type {
  AppEvent,
  ScheduledTask,
  ScheduledTaskHistoryEntry,
  Session,
  Workspace,
} from "@ora/contracts";
import { AppShell } from "./app-shell";
import { appI18n } from "./i18n/i18n-instance";
import {
  createTestClient,
  type TestHandlers,
} from "./test/contracts-transport";
import {
  createWorkspaceMemory,
  workspaceHandlers,
} from "./test/memory/workspaces";
import { createSessionMemory, sessionHandlers } from "./test/memory/sessions";
import {
  agentRuntimeHandlers,
  createAgentRuntimeMemory,
} from "./test/memory/agent-runtime";
import { createPluginMemory, pluginHandlers } from "./test/memory/plugins";
import { agentHandlers, createAgentMemory } from "./test/memory/agents";
import { createSkillMemory, skillHandlers } from "./test/memory/skills";
import { createSettingsMemory, settingsHandlers } from "./test/memory/settings";
import {
  createWorkflowMemory,
  workflowHandlers,
} from "./test/memory/workflows";
import { createStubPlatform } from "./test/stub-platform";
import type {
  DesktopNotificationOptions,
  NavigableNotification,
  NotificationActivation,
} from "./platform";
import { useUiStore } from "./state/stores/ui-store";
import { useWorkspaceSelectionStore } from "./state/stores/workspace-selection-store";

/** State for the shell surfaces this test mounts; no unrelated fixtures are initialized. */
function createFixtureState() {
  return {
    ...createWorkspaceMemory(),
    ...createSessionMemory(),
    ...createAgentRuntimeMemory(),
    ...createPluginMemory(),
    ...createAgentMemory(),
    ...createSkillMemory(),
    ...createSettingsMemory(),
    ...createWorkflowMemory(),
  };
}

/**
 * Streams `ready`, then `events`, then stays open until the shell unmounts, the way the host's
 * application event stream does.
 */
function streamOf(...events: AppEvent[]) {
  return async function* (
    _request: unknown,
    options?: { signal?: AbortSignal },
  ): AsyncGenerator<AppEvent> {
    yield { type: "ready" };
    yield* events;
    await new Promise<void>((resolve) => {
      const signal = options?.signal;
      if (signal === undefined || signal.aborted) {
        resolve();
        return;
      }
      signal.addEventListener("abort", () => resolve(), { once: true });
    });
  };
}

/** Streams one chat attention fact. */
const streamWithOneFact = streamOf({
  type: "attention_required",
  key: "session:session-1:7",
  target: { kind: "session", sessionId: "session-1" },
  kind: "turn_completed",
});

/**
 * No scheduled tasks. The startup pass over them is shared by every shell of this file, so one that
 * waits to retry a missing handler would hold up the reminders of the next test.
 */
const noScheduledTasks: TestHandlers = {
  listScheduledTasks: async () => ({ tasks: [] }),
};

/** A host with navigable notifications whose main window is not in the foreground. */
function unfocusedNavigableHost() {
  const show = vi.fn<(notification: NavigableNotification) => Promise<boolean>>(
    async () => true,
  );
  const pluginShow = vi.fn<
    (options: DesktopNotificationOptions) => Promise<boolean>
  >(async () => true);
  const clickListeners: Array<(activation: NotificationActivation) => void> =
    [];
  return {
    show,
    pluginShow,
    /** Delivers a click on `shown` the way the host does. */
    click: (shown: NavigableNotification) =>
      act(() => {
        for (const listener of clickListeners) {
          listener({ key: shown.key, target: shown.target });
        }
      }),
    platform: {
      ...createStubPlatform(),
      desktopNotifications: { show: pluginShow },
      navigableNotifications: {
        show,
        onActivated: (
          listener: (activation: NotificationActivation) => void,
        ) => {
          clickListeners.push(listener);
          return () => undefined;
        },
      },
      windowFocus: {
        isFocused: async () => false,
        onFocusChanged: () => () => undefined,
      },
    },
  };
}

const SCHEDULED_TASK: ScheduledTask = {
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

const FAILED_RUN: ScheduledTaskHistoryEntry = {
  kind: "run",
  id: "run-1",
  scheduledAt: 2_000n,
  revision: 1n,
  status: "failed",
  sessionId: null,
  worktreePath: null,
  worktreeTaskId: null,
  failureReason: "timeout",
  verdict: null,
  verdictDetail: null,
  verdictAt: null,
  createdAt: 2_000n,
  updatedAt: 5_000n,
};

beforeEach(async () => {
  window.localStorage.clear();
  await act(() => appI18n.changeLanguage("en"));
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("AppShell reminders", () => {
  // The event subscription lives above the shell content; it must still reach the host the shell
  // was given, or an unfocused window never shows the system notification (review of #935, P1-1).
  it("hands a fact that arrives while the window is unfocused to the host's notifications", async () => {
    const state = createFixtureState();
    const handlers: TestHandlers = {
      ...workspaceHandlers(state),
      ...sessionHandlers(state),
      ...agentRuntimeHandlers(state),
      ...pluginHandlers(state),
      ...agentHandlers(state),
      ...skillHandlers(state),
      ...settingsHandlers(state),
      ...workflowHandlers(state),
      ...noScheduledTasks,
      watchAppEvents: streamWithOneFact,
    };
    const client = createTestClient(handlers);
    const show = vi.fn<
      (options: DesktopNotificationOptions) => Promise<boolean>
    >(async () => true);
    const focusListeners: Array<(focused: boolean) => void> = [];
    const platform = {
      ...createStubPlatform(),
      desktopNotifications: { show },
      windowFocus: {
        isFocused: async () => false,
        onFocusChanged: (listener: (focused: boolean) => void) => {
          focusListeners.push(listener);
          return () => undefined;
        },
      },
    };
    // The page itself claims focus: only the host's answer may decide the channel.
    vi.spyOn(document, "hasFocus").mockReturnValue(true);

    const { unmount } = render(
      <AppShell
        client={client}
        chatStore={createChatStore(client.session)}
        platform={platform}
        user={{ name: "Eric", email: "eric@example.com" }}
      />,
    );

    await waitFor(() => expect(show).toHaveBeenCalledTimes(1));
    expect(focusListeners.length).toBeGreaterThan(0);
    unmount();
  });

  // A host with navigable notifications must get the fact on that path and its clicks must open
  // the target; otherwise a plugin fallback or a missing click subscription would pass unseen
  // (owner review of ora-space/desktop#938).
  it("shows a fact as a navigable notification and opens its target when it is clicked", async () => {
    const state = createFixtureState();
    state.projects = [{ id: "project-1", name: "Payments" }];
    const workspace: Workspace = {
      id: "workspace-1",
      projectId: "project-1",
      kind: "isolated",
      lifecycle: "active",
      directory: { kind: "remote" },
    };
    state.workspaces = [workspace];
    state.tasks = [
      {
        id: "task-1",
        projectId: "project-1",
        workspaceId: "workspace-1",
        title: "Task",
      },
    ];
    const session: Session = {
      id: "session-1",
      workspaceId: "workspace-1",
      title: "Session",
      agentRef: "ora-space/codex",
      status: "stopped",
      historyState: { type: "writable" },
      mcpSelection: { mode: "automatic" },
    };
    state.sessions = [session];
    const client = createTestClient({
      ...workspaceHandlers(state),
      ...sessionHandlers(state),
      ...agentRuntimeHandlers(state),
      ...pluginHandlers(state),
      ...agentHandlers(state),
      ...skillHandlers(state),
      ...settingsHandlers(state),
      ...workflowHandlers(state),
      ...noScheduledTasks,
      watchAppEvents: streamWithOneFact,
    });
    const { platform, show, pluginShow, click } = unfocusedNavigableHost();
    useWorkspaceSelectionStore.getState().clearSelection();

    const { unmount } = render(
      <AppShell
        client={client}
        chatStore={createChatStore(client.session)}
        platform={platform}
        user={{ name: "Eric", email: "eric@example.com" }}
      />,
    );
    await waitFor(() => expect(show).toHaveBeenCalledTimes(1));
    const shown = show.mock.calls[0][0];
    click(shown);
    await waitFor(() =>
      expect(useWorkspaceSelectionStore.getState().selection.sessionId).toBe(
        "session-1",
      ),
    );
    const pluginCalls = pluginShow.mock.calls.length;
    unmount();

    expect([shown, pluginCalls]).toEqual([
      {
        key: "session:session-1:7",
        target: "session:session-1",
        group: "chat",
        title: "Payments",
        body: "Replied, waiting for you",
      },
      0,
    ]);
  });

  // Scheduled tasks reach the presenter by their own route: live events, and the startup pass for
  // what happened while Ora was closed. Either could be left unwired unseen (owner review of
  // ora-space/desktop#955).
  it.each([
    {
      route: "a live event",
      history: [] as ScheduledTaskHistoryEntry[],
      events: [
        {
          type: "scheduled_task",
          kind: "run_finished",
          taskId: "scheduled-1",
          runId: "run-1",
          status: "failed",
          failureReason: "timeout",
        },
      ] as AppEvent[],
    },
    {
      route: "the startup pass",
      history: [FAILED_RUN],
      events: [] as AppEvent[],
    },
  ])(
    "shows a scheduled task failure from $route and opens its history when it is clicked",
    async ({ history, events }) => {
      // An earlier run of the app; a first run would adopt the history without reminding.
      window.localStorage.setItem("ora.scheduledTaskFactsSeenInitialized", "1");
      useUiStore.setState({
        scheduledTasksOpen: false,
        scheduledTaskHistoryRequest: null,
      });
      const state = createFixtureState();
      const client = createTestClient({
        ...workspaceHandlers(state),
        ...sessionHandlers(state),
        ...agentRuntimeHandlers(state),
        ...pluginHandlers(state),
        ...agentHandlers(state),
        ...skillHandlers(state),
        ...settingsHandlers(state),
        ...workflowHandlers(state),
        listScheduledTasks: async () => ({ tasks: [SCHEDULED_TASK] }),
        listScheduledTaskHistory: async () => ({ entries: history }),
        watchAppEvents: streamOf(...events),
      });
      const { platform, show, pluginShow, click } = unfocusedNavigableHost();

      const { unmount, findByRole } = render(
        <AppShell
          client={client}
          chatStore={createChatStore(client.session)}
          platform={platform}
          user={{ name: "Eric", email: "eric@example.com" }}
        />,
      );
      await waitFor(() => expect(show).toHaveBeenCalledTimes(1));
      const shown = show.mock.calls[0][0];
      click(shown);
      const dialog = await findByRole("dialog");
      const opened = dialog.textContent;
      const pluginCalls = pluginShow.mock.calls.length;
      unmount();

      expect([shown, pluginCalls]).toEqual([
        {
          key: "scheduled:run:scheduled-1:run-1",
          target: "scheduled-task:scheduled-1",
          group: "scheduled_task",
          title: appI18n.t("scheduledTask.notificationFailedTitle"),
          body: `Daily review · ${appI18n.t("scheduledTask.failureReason.timeout")}`,
        },
        0,
      ]);
      expect(opened).toContain("Daily review");
    },
  );
});
