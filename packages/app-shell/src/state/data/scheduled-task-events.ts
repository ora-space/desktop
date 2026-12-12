import type {
  ContractsClient,
  ScheduledTask,
  ScheduledTaskEvent,
} from "@ora/contracts";
import type { QueryClient } from "@tanstack/react-query";
import { appI18n } from "../../i18n/i18n-instance";
import { scheduledTaskKeys } from "../hooks/use-scheduled-tasks";
import { useUiStore } from "../stores/ui-store";
import { leaveWorkflowEditor } from "../stores/workflow-editor-leave";
import { useWorkspaceSelectionStore } from "../stores/workspace-selection-store";
import type {
  Reminder,
  ReminderSink,
} from "../notifications/reminder-presenter";
import { invalidateSessions } from "./sessions";

/** Reads the scheduled task name from the definition cache without re-querying. */
async function taskName(
  queryClient: QueryClient,
  client: ContractsClient,
  taskId: string,
): Promise<string> {
  const tasks =
    queryClient.getQueryData<ScheduledTask[]>(scheduledTaskKeys.all) ??
    (await queryClient
      .fetchQuery({
        queryKey: scheduledTaskKeys.all,
        queryFn: () => client.scheduledTask.list({}).then((r) => r.tasks),
      })
      .catch(() => []));
  return tasks.find((task) => task.id === taskId)?.name ?? taskId;
}

/**
 * Opens the Scheduled Task pane at one task's run history.
 *
 * Opening the pane unmounts the workflow editor, so the editor leaves through its own
 * save flow first: a draft that cannot be written keeps the editor and blocks navigation
 * instead of being dropped by the unmount's best-effort save. Resolves whether it opened.
 */
export async function openTaskHistory(taskId: string): Promise<boolean> {
  if (!(await leaveWorkflowEditor())) return false;
  useUiStore.getState().openScheduledTaskHistory({ taskId });
  return true;
}

/** Leaves any session-only overlay pane and opens the run's session in its worktree. */
async function openRunSession(
  sessionId: string,
  worktreeTaskId: string,
  projectId: string,
): Promise<boolean> {
  if (!(await leaveWorkflowEditor())) return false;
  const ui = useUiStore.getState();
  ui.setScheduledTasksOpen(false);
  ui.setNativeSessionsOpen(false);
  ui.expandProject(projectId);
  ui.expandTask(worktreeTaskId);
  useWorkspaceSelectionStore
    .getState()
    .selectSession(sessionId, worktreeTaskId, projectId);
  return true;
}

/**
 * A Scheduled Task reminder. Every start, failure and miss is announced, even while its
 * history is on screen (desktop notification ADR D8), so looking at the target never
 * silences one.
 */
function scheduledReminder(fields: {
  key: string;
  target: string;
  tone: Reminder["tone"];
  title: string;
  body: string;
  open: () => Promise<boolean>;
}): Reminder {
  return {
    ...fields,
    group: "scheduled_task",
    viewing: "always_remind",
    isViewing: () => false,
  };
}

/**
 * Presents one failed or missed Scheduled Task fact. `key` is the fact's identity; the
 * reminder opens the task's run history and replaces an older one for the same task.
 */
export function presentFailedScheduledFact(
  reminders: ReminderSink,
  fact: { key: string; taskId: string; title: string; body: string },
): void {
  reminders.present(
    scheduledReminder({
      key: fact.key,
      target: `scheduled-task:${fact.taskId}`,
      tone: "error",
      title: fact.title,
      body: fact.body,
      open: () => openTaskHistory(fact.taskId),
    }),
  );
}

/**
 * Surfaces one persisted Scheduled Task fact to the user.
 *
 * Facts arrive only after the backend committed them. How the reminder appears (an in-app
 * toast, or a system notification plus a pending entry while the main window is not in the
 * foreground) is the presenter's decision (ADR D4, D8).
 */
export async function surfaceScheduledTaskEvent(
  reminders: ReminderSink,
  event: ScheduledTaskEvent,
  queryClient: QueryClient,
  client: ContractsClient,
): Promise<void> {
  queryClient.invalidateQueries({
    queryKey: scheduledTaskKeys.history(event.taskId),
  });
  const t = appI18n.t.bind(appI18n);
  const name = await taskName(queryClient, client, event.taskId);

  if (event.kind === "run_started") {
    invalidateSessions(queryClient);
    reminders.present(
      scheduledReminder({
        key: `scheduled:started:${event.sessionId}`,
        target: `scheduled-session:${event.sessionId}`,
        tone: "success",
        title: t("scheduledTask.notificationStartedTitle"),
        body: t("scheduledTask.notificationStartedBody", { name }),
        open: () =>
          openRunSession(
            event.sessionId,
            event.worktreeTaskId,
            event.projectId,
          ),
      }),
    );
    return;
  }

  if (event.kind === "run_finished") {
    if (event.status !== "failed") {
      // The ADR notifies starts, failures, and misses; successes stay in history.
      return;
    }
    const reason = event.failureReason
      ? t(`scheduledTask.failureReason.${event.failureReason}`)
      : t("scheduledTask.failureReason.execution_error");
    presentFailedScheduledFact(reminders, {
      key: `scheduled:run:${event.runId}`,
      taskId: event.taskId,
      title: t("scheduledTask.notificationFailedTitle"),
      body: `${name} · ${reason}`,
    });
    return;
  }

  const reason = t(`scheduledTask.historyReason.${event.reason}`);
  presentFailedScheduledFact(reminders, {
    key: `scheduled:missed:${event.taskId}:${event.scheduledAt}`,
    taskId: event.taskId,
    title: t("scheduledTask.notificationMissedTitle"),
    body: `${name} · ${reason}`,
  });
}
