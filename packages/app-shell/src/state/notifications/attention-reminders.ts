import type {
  AttentionFact,
  AttentionKind,
  ContractsClient,
  FailedNodeRun,
  NotificationPreferences,
  Project,
  Session,
  Task,
  Workspace,
} from "@ora/contracts";
import type { QueryClient, QueryKey } from "@tanstack/react-query";
import {
  type GraphWorkflowRun,
  latestMemberRoundId,
  locateNodeRun,
  isTerminalRunStatus,
  memberLoopId,
  workflowGraphRecord,
} from "@ora/workflow-runtime";
import { appI18n } from "../../i18n/i18n-instance";
import { sessionKeys } from "../data/sessions";
import { settingsKeys } from "../data/settings";
import { findSessionPlacement, workspaceKeys } from "../data/workspace";
import {
  fetchRealWorkflowRunDetail,
  type RealWorkflowRunDetail,
  workflowRunKeys,
} from "../data/workflow-runs";
import { useRunNodeFocusStore } from "../stores/run-node-focus-store";
import { useUiStore } from "../stores/ui-store";
import { leaveForTarget } from "../stores/leave-for-target";
import { useWorkspaceSelectionStore } from "../stores/workspace-selection-store";
import type { Reminder } from "./reminder-presenter";

/** Data the reminder text and navigation read; the client is the only source. */
export interface AttentionDeps {
  client: ContractsClient;
  queryClient: QueryClient;
}

/**
 * Reads the switches before every reminder; an unreadable value keeps the default, all on.
 * The cached value is authoritative because every save writes its response back.
 */
async function preferences({
  client,
  queryClient,
}: AttentionDeps): Promise<NotificationPreferences | null> {
  try {
    const response = await queryClient.ensureQueryData({
      queryKey: settingsKeys.notificationPreferences,
      queryFn: () => client.notificationPreferences.get({}),
    });
    return response.preferences;
  } catch {
    return null;
  }
}

/** Whether the user's switches allow a reminder of this kind (ADR D7). */
function allowed(
  kind: AttentionKind,
  switches: NotificationPreferences | null,
): boolean {
  if (switches === null) return true;
  if (!switches.chatAndWorkflow) return false;
  switch (kind) {
    case "managed_permission":
    case "turn_completed":
    case "turn_truncated":
    case "turn_refused":
    case "turn_failed":
      return switches.chatTurns;
    case "node_awaiting_input":
    case "node_task_blocked":
    case "node_parked_abnormally":
      return switches.workflowAwaiting;
    case "run_succeeded":
    case "run_failed":
      return switches.workflowRunEnded;
  }
}

/**
 * Reads a list from its cache, fetching once when it is absent or lacks `wanted`: a fact can
 * name a session or task created after the list was last loaded.
 */
async function list<T>(
  queryClient: QueryClient,
  queryKey: QueryKey,
  queryFn: () => Promise<T[]>,
  wanted: (item: T) => boolean,
): Promise<T[]> {
  const cached = queryClient.getQueryData<T[]>(queryKey);
  if (cached?.some(wanted)) return cached;
  try {
    return await queryClient.fetchQuery({ queryKey, queryFn, staleTime: 0 });
  } catch {
    return cached ?? [];
  }
}

/** Where a session lives in the tree, or `null` when it no longer exists. */
async function sessionPlacement(
  deps: AttentionDeps,
  sessionId: string,
): Promise<{ projectId: string; taskId: string | null } | null> {
  const { client, queryClient } = deps;
  const sessions = await list<Session>(
    queryClient,
    sessionKeys.sessions,
    () => client.session.list({}).then((response) => response.sessions),
    (session) => session.id === sessionId,
  );
  const session = sessions.find((candidate) => candidate.id === sessionId);
  if (session === undefined) return null;
  await Promise.all([
    list<Task>(
      queryClient,
      workspaceKeys.tasks,
      () => client.task.list({}).then((response) => response.tasks),
      (task) => task.workspaceId === session.workspaceId,
    ),
    list<Workspace>(
      queryClient,
      workspaceKeys.workspaces,
      () => client.workspace.list({}).then((response) => response.workspaces),
      (workspace) => workspace.id === session.workspaceId,
    ),
  ]);
  const { task, projectId } = findSessionPlacement(queryClient, session);
  if (projectId === undefined) return null;
  return { projectId, taskId: task?.id ?? null };
}

/**
 * The run detail the Theater caches, or `null` when the run cannot be read. Text may use a
 * cached detail; navigation reads it fresh so a deleted run fails instead of opening.
 */
async function runDetail(
  { client, queryClient }: AttentionDeps,
  runId: string,
  read: "cached" | "fresh",
): Promise<RealWorkflowRunDetail | null> {
  const options = {
    queryKey: workflowRunKeys.detail(runId),
    queryFn: () => fetchRealWorkflowRunDetail(client, queryClient, runId),
  };
  try {
    return read === "cached"
      ? await queryClient.ensureQueryData(options)
      : await queryClient.fetchQuery({ ...options, staleTime: 0 });
  } catch {
    return null;
  }
}

/** True while no pane or dialog covers the chat or run view the selection points at. */
function workspaceInView(): boolean {
  const ui = useUiStore.getState();
  return (
    !ui.settingsOpen &&
    !ui.workflowEditorOpen &&
    !ui.scheduledTasksOpen &&
    !ui.nativeSessionsOpen
  );
}

/** Closes the session-only panes that would cover the target once it is selected. */
function revealWorkspace(projectId: string, taskId: string | null): void {
  const ui = useUiStore.getState();
  ui.setScheduledTasksOpen(false);
  ui.setNativeSessionsOpen(false);
  ui.expandProject(projectId);
  if (taskId !== null) ui.expandTask(taskId);
}

const TURN_BODY: Record<
  Extract<
    AttentionKind,
    "turn_completed" | "turn_truncated" | "turn_refused" | "turn_failed"
  >,
  string
> = {
  turn_completed: "notification.turnCompleted",
  turn_truncated: "notification.turnTruncated",
  turn_refused: "notification.turnRefused",
  turn_failed: "notification.turnFailed",
};

/**
 * A chat reminder is titled by its project, never by the session title: titles are usually
 * written by the Agent from the conversation and would put model output on the lock screen.
 */
async function sessionReminder(
  deps: AttentionDeps,
  fact: AttentionFact,
  sessionId: string,
  kind: keyof typeof TURN_BODY,
): Promise<Reminder> {
  const t = appI18n.t.bind(appI18n);
  const placement = await sessionPlacement(deps, sessionId);
  if (!placement) {
    const [sessions, managed] = await Promise.all([
      deps.client.session.list({}),
      deps.client.session.listManaged({}),
    ]).catch(() => [null, null] as const);
    if (
      managed?.chats.some((c) =>
        sessions?.sessions.some(
          (s) => s.id === sessionId && c.workspaceId === s.workspaceId,
        ),
      )
    )
      return managedReminder(deps, fact, sessionId, t(TURN_BODY[kind]));
  }
  const projects =
    placement === null
      ? []
      : await list<Project>(
          deps.queryClient,
          workspaceKeys.projects,
          () =>
            deps.client.project.list({}).then((response) => response.projects),
          (project) => project.id === placement.projectId,
        );
  const projectName = projects.find(
    (project) => project.id === placement?.projectId,
  )?.name;
  return {
    key: fact.key,
    target: `session:${sessionId}`,
    title: projectName ?? t("notification.chatFallbackTitle"),
    body: t(TURN_BODY[kind]),
    group: "chat",
    tone: kind === "turn_failed" ? "error" : "success",
    viewing: "silence_while_viewing",
    isViewing: () =>
      workspaceInView() &&
      useWorkspaceSelectionStore.getState().selection.sessionId === sessionId,
    open: async (isLatestClick) => {
      const current = await leaveForTarget(
        () => sessionPlacement(deps, sessionId),
        isLatestClick,
      );
      if (current === null) return false;
      revealWorkspace(current.projectId, current.taskId);
      const selection = useWorkspaceSelectionStore.getState();
      if (current.taskId === null) {
        selection.selectSessionBeforeTask(sessionId, current.projectId);
      } else {
        selection.selectSession(sessionId, current.taskId, current.projectId);
      }
      return true;
    },
  };
}

/**
 * Selects a run and lets `requestFocus` say what its view shows. The run is read fresh, so a
 * deleted one keeps the reminder instead of opening an empty view.
 */
async function openRun(
  deps: AttentionDeps,
  runId: string,
  isLatestClick: () => boolean,
  requestFocus: (run: GraphWorkflowRun) => void,
): Promise<boolean> {
  const target = await leaveForTarget(async () => {
    const current = await runDetail(deps, runId, "fresh");
    if (current === null) return null;
    // A run started from a task's own Workspace belongs to that task, the way the sidebar
    // selects it: the branch expands, the row highlights, and a new chat lands there.
    const tasks = await list<Task>(
      deps.queryClient,
      workspaceKeys.tasks,
      () => deps.client.task.list({}).then((response) => response.tasks),
      (task) => task.workspaceId === current.workspaceId,
    );
    const taskId = tasks.find(
      (task) => task.workspaceId === current.workspaceId,
    )?.id;
    return { current, taskId };
  }, isLatestClick);
  if (target === null) return false;
  const { current, taskId } = target;
  revealWorkspace(current.projectId, taskId ?? null);
  // Requested before the run is selected so the run view finds it on its first render.
  requestFocus(current.run);
  useWorkspaceSelectionStore
    .getState()
    .selectWorkflowRun(runId, current.projectId, taskId);
  return true;
}

/** Resolves a live worktree conflict holder and navigates through the usual workspace leave guard. */
export async function openWorktreeHolder(
  deps: AttentionDeps,
  kind: "run" | "session",
  id: string,
  isLatestClick: () => boolean,
): Promise<boolean> {
  if (kind === "run") {
    return openRun(deps, id, isLatestClick, () => {});
  }
  const current = await leaveForTarget(
    () => sessionPlacement(deps, id),
    isLatestClick,
  );
  if (current === null) return false;
  revealWorkspace(current.projectId, current.taskId);
  const selection = useWorkspaceSelectionStore.getState();
  if (current.taskId === null) {
    selection.selectSessionBeforeTask(id, current.projectId);
  } else {
    selection.selectSession(id, current.taskId, current.projectId);
  }
  return true;
}

/**
 * Asks for a node, in `roundId` when it is a loop member. An iteration opens on its latest round
 * by itself.
 */
function requestNode(
  run: GraphWorkflowRun,
  nodeId: string,
  roundId: string | null,
): void {
  useRunNodeFocusStore
    .getState()
    .requestFocus(
      run.id,
      nodeId,
      roundId === null ? null : { kind: "loop", roundId },
    );
}

/** The user-written title of a run's node, or `undefined` when it cannot be read or is blank. */
function nodeTitle(
  detail: RealWorkflowRunDetail | null,
  nodeId: string,
): string | undefined {
  if (detail === null) return undefined;
  try {
    // The display projection repairs missing titles with internal IDs. Only a configured title
    // from the frozen source is suitable for the notification body.
    const source: unknown = JSON.parse(detail.snapshotGraph);
    if (typeof source !== "object" || source === null || Array.isArray(source))
      return undefined;
    const graph = workflowGraphRecord(source as Record<string, unknown>);
    if (!Array.isArray(graph?.nodes)) return undefined;
    const node: unknown = graph.nodes.find(
      (entry: unknown) =>
        typeof entry === "object" &&
        entry !== null &&
        "id" in entry &&
        entry.id === nodeId,
    );
    if (typeof node !== "object" || node === null || !("data" in node))
      return undefined;
    const data = node.data;
    if (
      typeof data !== "object" ||
      data === null ||
      !("title" in data) ||
      typeof data.title !== "string"
    )
      return undefined;
    return data.title.trim() || undefined;
  } catch {
    return undefined;
  }
}

/** A node reminder names the run and the node; both are written by the user. */
async function nodeReminder(
  deps: AttentionDeps,
  fact: AttentionFact,
  runId: string,
  nodeId: string,
  kind: "node_awaiting_input" | "node_parked_abnormally" | "node_task_blocked",
  nodeRunId?: string,
): Promise<Reminder> {
  const t = appI18n.t.bind(appI18n);
  const cached = await runDetail(deps, runId, "cached");
  // A loop member waits in one round of its loop, and the stage shows one round at a time. The
  // round is read fresh: the cached run may predate it.
  const inLoop = cached !== null && memberLoopId(cached.run, nodeId) !== null;
  const detail =
    inLoop || nodeRunId !== undefined
      ? await runDetail(deps, runId, "fresh")
      : cached;
  const original =
    detail !== null && nodeRunId !== undefined
      ? locateNodeRun(detail.run, nodeRunId)
      : null;
  const roundId =
    nodeRunId !== undefined
      ? original?.round?.kind === "loop"
        ? original.round.roundId
        : null
      : detail === null
        ? null
        : latestMemberRoundId(detail.run, nodeId);
  const title = nodeTitle(detail, nodeId);
  const awaiting = kind === "node_awaiting_input";
  const body =
    kind === "node_task_blocked"
      ? title === undefined
        ? t("notification.nodeTaskBlockedUnnamed")
        : t("notification.nodeTaskBlocked", { node: title })
      : title === undefined
        ? t(
            awaiting
              ? "notification.nodeAwaitingInputUnnamed"
              : "notification.nodeParkedAbnormallyUnnamed",
          )
        : t(
            awaiting
              ? "notification.nodeAwaitingInput"
              : "notification.nodeParkedAbnormally",
            { node: title },
          );
  return {
    key: fact.key,
    target:
      nodeRunId === undefined
        ? `node:${runId}:${nodeId}`
        : `node:${runId}:${nodeId}:${nodeRunId}`,
    group: "workflow",
    title: detail?.run.name || t("notification.workflowFallbackTitle"),
    body,
    tone: awaiting ? "success" : "error",
    viewing: "silence_while_viewing",
    // Only the node on the run view's Theater stage counts: Overview shows every node's state,
    // but not the conversation or input the node is waiting on.
    isViewing: () => {
      const staged = useRunNodeFocusStore.getState().staged;
      return (
        (nodeRunId === undefined || staged?.blockedNodeRunId === nodeRunId) &&
        workspaceInView() &&
        useWorkspaceSelectionStore.getState().selection.workflowRunId ===
          runId &&
        staged?.runId === runId &&
        staged.nodeId === nodeId &&
        staged.roundId === roundId
      );
    },
    open: (isLatestClick) =>
      openRun(deps, runId, isLatestClick, (run) =>
        // The round the reminder named, as `isViewing` compares it: the loop may have moved on
        // before the click. Unknown only when the run could not be read back then.
        {
          if (nodeRunId !== undefined || kind === "node_task_blocked") {
            const located =
              nodeRunId === undefined ? null : locateNodeRun(run, nodeRunId);
            const focus = useRunNodeFocusStore.getState();
            if (located !== null && located.nodeId === nodeId) {
              focus.requestFocus(
                run.id,
                located.nodeId,
                located.round,
                nodeRunId,
              );
              return;
            }
            // Old reminders and retired attempts do not identify the current container position.
            const node = run.definitionSnapshot.nodes.find(
              (candidate) => candidate.id === nodeId,
            );
            if (
              nodeRunId !== undefined ||
              node === undefined ||
              node.parentId != null ||
              node?.data.containerId != null
            ) {
              if (isTerminalRunStatus(run.status)) focus.requestResult(run.id);
              else focus.requestOverview(run.id);
              return;
            }
          }
          requestNode(run, nodeId, roundId ?? latestMemberRoundId(run, nodeId));
        },
      ),
  };
}

/**
 * Shows what ended the run: the failed node when the fact names one the run still has, otherwise
 * the result. The exact execution comes first, so a member that ran in several rounds opens in
 * the one that failed; a resume or restart may have replaced it, which leaves the node's current
 * state.
 */
function requestRunEnd(
  run: GraphWorkflowRun,
  failed: FailedNodeRun | null,
): void {
  const focus = useRunNodeFocusStore.getState();
  if (
    failed === null ||
    !run.definitionSnapshot.nodes.some((node) => node.id === failed.nodeId)
  ) {
    focus.requestResult(run.id);
    return;
  }
  const ended = locateNodeRun(run, failed.nodeRunId);
  if (ended !== null) {
    focus.requestFocus(run.id, ended.nodeId, ended.round);
    return;
  }
  requestNode(run, failed.nodeId, latestMemberRoundId(run, failed.nodeId));
}

/**
 * A run-end reminder names the run and, for an attributable failure, the node that ended it. It
 * never carries the run's error or output, which can hold model output. Its target is the run
 * alone, so a later end replaces it while reminders for the run's nodes stay.
 */
async function runEndReminder(
  deps: AttentionDeps,
  fact: AttentionFact,
  runId: string,
  failed: FailedNodeRun | null,
  kind: "run_succeeded" | "run_failed",
): Promise<Reminder> {
  const t = appI18n.t.bind(appI18n);
  const detail = await runDetail(deps, runId, "cached");
  const body = () => {
    if (kind === "run_succeeded") return t("notification.runSucceeded");
    if (failed === null) return t("notification.runFailed");
    const title = nodeTitle(detail, failed.nodeId);
    return title === undefined
      ? t("notification.runFailedAtNodeUnnamed")
      : t("notification.runFailedAtNode", { node: title });
  };
  return {
    key: fact.key,
    target: `run:${runId}`,
    group: "workflow",
    title: detail?.run.name || t("notification.workflowFallbackTitle"),
    body: body(),
    tone: kind === "run_succeeded" ? "success" : "error",
    viewing: "silence_while_viewing",
    // Either view of the run shows that it ended, so no node has to be on the stage.
    isViewing: () =>
      workspaceInView() &&
      useWorkspaceSelectionStore.getState().selection.workflowRunId === runId,
    open: (isLatestClick) =>
      openRun(deps, runId, isLatestClick, (run) => requestRunEnd(run, failed)),
  };
}

/**
 * Turns one attention fact into a reminder, or `null` when the user's switches silence it.
 * Names are resolved here, never carried by the event, so the fact stays identity only.
 */
export async function attentionReminder(
  deps: AttentionDeps,
  fact: AttentionFact,
): Promise<Reminder | null> {
  if (!allowed(fact.kind, await preferences(deps))) return null;
  const { target, kind } = fact;
  switch (kind) {
    case "managed_permission":
      return target.kind === "session"
        ? managedReminder(
            deps,
            fact,
            target.sessionId,
            appI18n.t("chat.permissionRequired"),
          )
        : null;
    case "turn_completed":
    case "turn_truncated":
    case "turn_refused":
    case "turn_failed":
      return target.kind === "session"
        ? sessionReminder(deps, fact, target.sessionId, kind)
        : null;
    case "node_awaiting_input":
    case "node_task_blocked":
    case "node_parked_abnormally":
      return target.kind === "workflow_node"
        ? nodeReminder(
            deps,
            fact,
            target.runId,
            target.nodeId,
            kind,
            target.nodeRunId,
          )
        : null;
    case "run_succeeded":
    case "run_failed":
      return target.kind === "workflow_run"
        ? runEndReminder(deps, fact, target.runId, target.failed, kind)
        : null;
  }
}

function managedReminder(
  deps: AttentionDeps,
  fact: AttentionFact,
  sessionId: string,
  body: string,
): Reminder {
  const read = async () => {
    const data = await deps.client.session.listManaged({}).catch(() => null);
    if (!data) return null;
    if (fact.kind === "managed_permission")
      return data.permissions.some(
        (p) =>
          p.sessionId === sessionId &&
          "managed-permission:" + p.request.permissionRequestId === fact.key,
      )
        ? sessionId
        : null;
    const list = await deps.client.session.list({}).catch(() => null);
    return list?.sessions.some(
      (s) =>
        s.id === sessionId &&
        data.chats.some((c) => c.workspaceId === s.workspaceId),
    )
      ? sessionId
      : null;
  };
  return {
    key: fact.key,
    target:
      fact.kind === "managed_permission" ? fact.key : "session:" + sessionId,
    title: "Ora · 聊天",
    body,
    group: "chat",
    tone: fact.kind === "turn_failed" ? "error" : "success",
    viewing: "silence_while_viewing",
    isViewing: () =>
      workspaceInView() &&
      useWorkspaceSelectionStore.getState().selection.sessionId === sessionId,
    open: async (latest) => {
      if (!(await leaveForTarget(read, latest)) || !(await read()) || !latest())
        return false;
      const ui = useUiStore.getState();
      ui.setScheduledTasksOpen(false);
      ui.setNativeSessionsOpen(false);
      useWorkspaceSelectionStore
        .getState()
        .selectSessionBeforeTask(sessionId, null);
      return true;
    },
  };
}
