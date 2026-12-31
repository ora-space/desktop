import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  AttentionFact,
  FailedNodeRun,
  NotificationPreferences,
  Session,
  WorkflowExecutionScope,
  WorkflowNodeRun,
  Workspace,
} from "@ora/contracts";
import "../../i18n/i18n-instance";
import { appI18n } from "../../i18n/i18n-instance";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import { createTestQueryClient } from "../../test/hook-harness";
import { useRunNodeFocusStore } from "../stores/run-node-focus-store";
import { useUiStore } from "../stores/ui-store";
import { registerSettingsLeave } from "../stores/settings-leave";
import { registerWorkflowEditorLeave } from "../stores/workflow-editor-leave";
import { useWorkspaceSelectionStore } from "../stores/workspace-selection-store";
import { attentionReminder } from "./attention-reminders";
import { ReminderPresenter } from "./reminder-presenter";

const ALL_ON: NotificationPreferences = {
  chatAndWorkflow: true,
  chatTurns: true,
  workflowAwaiting: true,
  workflowRunEnded: true,
};

const SESSION: Session = {
  id: "session-1",
  workspaceId: "workspace-1",
  title: "Agent-written title with conversation content",
  agentRef: "ora-space/codex",
  status: "stopped",
  historyState: { type: "writable" },
  mcpSelection: { mode: "automatic" },
};

const WORKSPACE: Workspace = {
  id: "workspace-1",
  projectId: "project-1",
  kind: "isolated",
  lifecycle: "active",
  directory: { kind: "remote" },
};

const GRAPH = JSON.stringify({
  nodes: [
    {
      id: "start",
      type: "workflow",
      position: { x: 0, y: 0 },
      data: { kind: "start", title: "Start", description: "" },
    },
    {
      id: "review",
      type: "workflow",
      position: { x: 200, y: 0 },
      data: { kind: "agent", title: "Code review", description: "" },
    },
  ],
  edges: [{ id: "e1", source: "start", target: "review" }],
  viewport: { x: 0, y: 0, zoom: 1 },
  description: "",
});

/** Handlers for one project with one chat session and one workflow run. */
function handlers(
  preferences: () => NotificationPreferences = () => ALL_ON,
): TestHandlers {
  return {
    getNotificationPreferences: async () => ({ preferences: preferences() }),
    listSessions: async () => ({ sessions: [SESSION] }),
    listTasks: async () => ({
      tasks: [
        {
          id: "task-1",
          projectId: "project-1",
          workspaceId: "workspace-1",
          title: "Task",
        },
      ],
    }),
    listWorkspaces: async () => ({ workspaces: [WORKSPACE] }),
    listProjects: async () => ({
      projects: [{ id: "project-1", name: "Payments" }],
    }),
    getWorkflowRun: async ({ runId }) => ({
      workflowDeleted: false,
      run: {
        id: runId,
        workspaceId: "workspace-1",
        workflowId: "workflow-1",
        snapshotId: "snapshot-1",
        name: "Nightly release",
        status: "running",
        state: null,
        input: null,
        output: null,
        error: null,
        startedAt: 1n,
        finishedAt: null,
        createdAt: 1n,
        updatedAt: 1n,
      },
      name: "Nightly release",
      workspaceId: "workspace-1",
      projectId: "project-1",
      nodes: [],
      variables: [],
      conditionDecisions: {},
    }),
    getWorkflowSnapshot: async () => ({
      snapshot: {
        id: "snapshot-1",
        workflowId: "workflow-1",
        version: "1",
        graph: GRAPH,
        createdAt: 1n,
        updatedAt: null,
      },
    }),
  };
}

/** One running node-run row of the test run. */
function row(
  id: string,
  scopeId: string,
  nodeId: string,
  nodeType: string,
  iteration: number | null = null,
): WorkflowNodeRun {
  return {
    id,
    runId: "run-1",
    scopeId,
    nodeId,
    nodeType,
    sessionId: null,
    status: "running",
    input: null,
    output: null,
    error: null,
    payload: null,
    iteration,
    startedAt: 1n,
    finishedAt: null,
    createdAt: 1n,
    updatedAt: 1n,
  };
}

/** A loop whose member `fixer` reaches one more round with each read of the run, up to three. */
function loopHandlers(): TestHandlers {
  const base = handlers();
  const graph = JSON.stringify({
    nodes: [
      ...JSON.parse(GRAPH).nodes,
      {
        id: "loop",
        type: "workflow",
        position: { x: 400, y: 0 },
        data: { kind: "loop", title: "Fix loop", description: "" },
      },
      {
        id: "fixer",
        type: "workflow",
        parentId: "loop",
        position: { x: 80, y: 100 },
        data: {
          kind: "agent",
          title: "Fixer",
          description: "",
          containerId: "loop",
        },
      },
    ],
    edges: [],
    viewport: { x: 0, y: 0, zoom: 1 },
  });
  const round = (index: number): WorkflowExecutionScope => ({
    id: `round-${index}`,
    runId: "run-1",
    parentLoopNodeRunId: "node-run-loop",
    roundIndex: index,
    status: "running",
    createdAt: 1n,
    updatedAt: 1n,
  });
  let reads = 0;
  return {
    ...base,
    getWorkflowRun: async (request) => {
      reads += 1;
      const rounds = [1, 2, 3].slice(0, reads);
      const detail = await base.getWorkflowRun!(request);
      return {
        ...detail,
        scopes: rounds.map(round),
        nodes: [
          row("node-run-loop", "root:run-1", "loop", "loop"),
          ...rounds.map((index) =>
            row(`node-run-fixer-${index}`, `round-${index}`, "fixer", "agent"),
          ),
        ],
      };
    },
    getWorkflowSnapshot: async () => ({
      snapshot: {
        id: "snapshot-1",
        workflowId: "workflow-1",
        version: "1",
        graph,
        createdAt: 1n,
        updatedAt: null,
      },
    }),
  };
}

/** An iteration whose member `fix` ran for two items. */
function iterationHandlers(): TestHandlers {
  const base = handlers();
  const graph = JSON.stringify({
    nodes: [
      {
        id: "iter",
        type: "workflow",
        position: { x: 0, y: 0 },
        data: { kind: "iteration", title: "Each file", description: "" },
      },
      {
        id: "fix",
        type: "workflow",
        parentId: "iter",
        position: { x: 40, y: 80 },
        data: { kind: "agent", title: "Fix file", description: "" },
      },
    ],
    edges: [],
    viewport: { x: 0, y: 0, zoom: 1 },
  });
  return {
    ...base,
    getWorkflowRun: async (request) => ({
      ...(await base.getWorkflowRun!(request)),
      nodes: [
        row("node-run-iter", "root:run-1", "iter", "iteration"),
        row("node-run-fix-0", "root:run-1", "fix", "agent", 0),
        row("node-run-fix-1", "root:run-1", "fix", "agent", 1),
      ],
    }),
    getWorkflowSnapshot: async () => ({
      snapshot: {
        id: "snapshot-1",
        workflowId: "workflow-1",
        version: "1",
        graph,
        createdAt: 1n,
        updatedAt: null,
      },
    }),
  };
}

function chatFact(kind: AttentionFact["kind"]): AttentionFact {
  return {
    key: `session:session-1:${kind}`,
    target: { kind: "session", sessionId: "session-1" },
    kind,
  };
}

function nodeFact(
  kind: AttentionFact["kind"],
  nodeId = "review",
): AttentionFact {
  return {
    key: `node:${nodeId}:${kind}`,
    target: { kind: "workflow_node", runId: "run-1", nodeId },
    kind,
  };
}

function runFact(
  kind: "run_succeeded" | "run_failed",
  failed: FailedNodeRun | null = null,
  finishedAt = 40,
): AttentionFact {
  return {
    key: `run:run-1:${finishedAt}`,
    target: { kind: "workflow_run", runId: "run-1", failed },
    kind,
  };
}

/** A click no later one competes with. */
const onlyClick = () => true;

async function remind(fact: AttentionFact, testHandlers = handlers()) {
  return attentionReminder(
    {
      client: createTestClient(testHandlers),
      queryClient: createTestQueryClient(),
    },
    fact,
  );
}

/** The visible part of a reminder, compared as one object. */
async function shown(fact: AttentionFact, testHandlers = handlers()) {
  const reminder = await remind(fact, testHandlers);
  return reminder === null
    ? null
    : {
        target: reminder.target,
        title: reminder.title,
        body: reminder.body,
        tone: reminder.tone,
        viewing: reminder.viewing,
      };
}

describe("attention reminders", () => {
  let previousLanguage = appI18n.language;

  beforeEach(async () => {
    previousLanguage = appI18n.language;
    await appI18n.changeLanguage("en-US");
    registerWorkflowEditorLeave(null);
    registerSettingsLeave(null);
    useUiStore.setState({
      settingsOpen: false,
      scheduledTasksOpen: false,
      nativeSessionsOpen: false,
      workflowEditorOpen: false,
    });
    useWorkspaceSelectionStore.getState().clearSelection();
    useRunNodeFocusStore.setState({ request: null, staged: null });
  });

  afterEach(async () => {
    await appI18n.changeLanguage(previousLanguage);
  });

  it("keeps managed approvals private and never opens a replacement request", async () => {
    let current = "first";
    const reminder = await remind(
      { ...chatFact("managed_permission"), key: "managed-permission:first" },
      {
        ...handlers(),
        listManaged: async () => ({
          autoAllowSessionIds: [],
          chats: [],
          permissions: [
            {
              sessionId: "session-1",
              request: {
                permissionRequestId: current,
                toolCall: {
                  toolCallId: "secret",
                  title: "private command /file",
                },
                options: [],
              },
            },
          ],
        }),
      },
    );
    expect(reminder?.title).toBe("Ora · 聊天");
    expect(reminder?.body).not.toContain("private");
    expect(await reminder?.open(() => true)).toBe(true);
    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      projectId: null,
      sessionId: "session-1",
    });
    useWorkspaceSelectionStore
      .getState()
      .selectSessionBeforeTask("other", null);
    current = "next";
    expect(await reminder?.open(() => true)).toBe(false);
    expect(useWorkspaceSelectionStore.getState().selection.sessionId).toBe(
      "other",
    );
  });

  it("titles a chat reminder by its project, never by the session title", async () => {
    expect(
      await Promise.all([
        shown(chatFact("turn_completed")),
        shown(chatFact("turn_failed")),
      ]),
    ).toEqual([
      {
        target: "session:session-1",
        title: "Payments",
        body: "Replied, waiting for you",
        tone: "success",
        viewing: "silence_while_viewing",
      },
      {
        target: "session:session-1",
        title: "Payments",
        body: "The session ran into an error",
        tone: "error",
        viewing: "silence_while_viewing",
      },
    ]);
  });

  it("names the run and the node, falling back when the node has no title", async () => {
    expect(
      await Promise.all([
        shown(nodeFact("node_awaiting_input")),
        shown(nodeFact("node_parked_abnormally", "missing")),
      ]),
    ).toEqual([
      {
        target: "node:run-1:review",
        title: "Nightly release",
        body: "Node “Code review” is waiting for you",
        tone: "success",
        viewing: "silence_while_viewing",
      },
      {
        target: "node:run-1:missing",
        title: "Nightly release",
        body: "A node needs attention",
        tone: "error",
        viewing: "silence_while_viewing",
      },
    ]);
  });

  it("uses a blocked node's configured name and falls back for blank or missing names", async () => {
    const base = handlers();
    const graph = JSON.parse(GRAPH);
    graph.nodes.push(
      {
        ...graph.nodes[1],
        id: "unnamed",
        data: { ...graph.nodes[1].data, title: "   " },
      },
      {
        ...graph.nodes[1],
        id: "no-title",
        data: { kind: "agent", description: "" },
      },
    );
    const blocked: TestHandlers = {
      ...base,
      getWorkflowSnapshot: async (request) => {
        const response = await base.getWorkflowSnapshot!(request);
        return {
          snapshot: {
            ...response.snapshot,
            graph: JSON.stringify({ schemaVersion: 3, graph }),
          },
        };
      },
    };
    const body = async (nodeId: string) =>
      (await remind(nodeFact("node_task_blocked", nodeId), blocked))?.body;
    expect(
      await Promise.all([
        body("review"),
        body("unnamed"),
        body("no-title"),
        body("missing"),
      ]),
    ).toEqual([
      "Node “Code review” did not pass its task verdict, blocking the workflow",
      "A task verdict blocked the workflow",
      "A task verdict blocked the workflow",
      "A task verdict blocked the workflow",
    ]);
    await appI18n.changeLanguage("zh-CN");
    expect(await Promise.all([body("review"), body("unnamed")])).toEqual([
      "节点「Code review」的任务未通过判定，工作流已阻塞",
      "有节点的任务未通过判定，工作流已阻塞",
    ]);
  });

  it("falls back when a blocked node's frozen run detail cannot be read and still navigates", async () => {
    const base = handlers();
    let unavailable = true;
    const reminder = await remind(nodeFact("node_task_blocked", "review"), {
      ...base,
      getWorkflowRun: async (request) => {
        if (unavailable) throw new Error("injected frozen run read failure");
        return base.getWorkflowRun!(request);
      },
    });
    expect(reminder).toMatchObject({
      target: "node:run-1:review",
      title: "Workflow run",
      body: "A task verdict blocked the workflow",
      tone: "error",
    });
    unavailable = false;
    expect(await reminder!.open(onlyClick)).toBe(true);
    expect(useWorkspaceSelectionStore.getState().selection.workflowRunId).toBe(
      "run-1",
    );
    expect(useRunNodeFocusStore.getState().request).toMatchObject({
      runId: "run-1",
      nodeId: "review",
    });
  });
  it.each([
    {
      nodeId: "fixer",
      nodeRunId: "node-run-fixer-1",
      round: { kind: "loop", roundId: "round-1" },
      makeHandlers: loopHandlers,
    },
    {
      nodeId: "fix",
      nodeRunId: "node-run-fix-0",
      round: { kind: "iteration", iteration: 0 },
      makeHandlers: iterationHandlers,
    },
  ] as const)(
    "opens the original blocked container position for $nodeRunId",
    async ({ nodeId, nodeRunId, round, makeHandlers }) => {
      const fact = nodeFact("node_task_blocked", nodeId);
      const reminder = await remind(
        {
          ...fact,
          target: { kind: "workflow_node", runId: "run-1", nodeId, nodeRunId },
        },
        makeHandlers(),
      );
      expect(await reminder!.open(onlyClick)).toBe(true);
      expect(useRunNodeFocusStore.getState().request).toEqual({
        runId: "run-1",
        view: "node",
        nodeId,
        nodeRunId,
        round,
      });
    },
  );

  it("opens a retired task verdict notification on the live run overview instead of a newer attempt", async () => {
    const fact = nodeFact("node_task_blocked", "review");
    const reminder = await remind({
      ...fact,
      target: {
        kind: "workflow_node",
        runId: "run-1",
        nodeId: "review",
        nodeRunId: "old-attempt",
      },
    });
    expect(reminder?.target).toBe("node:run-1:review:old-attempt");
    expect(await reminder!.open(onlyClick)).toBe(true);
    expect(useRunNodeFocusStore.getState().request).toEqual({
      runId: "run-1",
      view: "overview",
    });
  });

  it.each([
    {
      scope: "while",
      nodeId: "fixer",
      makeHandlers: loopHandlers,
    },
    {
      scope: "foreach",
      nodeId: "fix",
      makeHandlers: iterationHandlers,
    },
  ] as const)(
    "opens a legacy $scope task verdict notification without nodeRunId on the run overview without guessing round or item",
    async ({ nodeId, makeHandlers }) => {
      const fact = nodeFact("node_task_blocked", nodeId);
      const reminder = await remind(
        {
          ...fact,
          target: { kind: "workflow_node", runId: "run-1", nodeId },
        },
        makeHandlers(),
      );
      expect(reminder?.target).toBe(`node:run-1:${nodeId}`);
      expect(await reminder!.open(onlyClick)).toBe(true);
      expect(useRunNodeFocusStore.getState().request).toEqual({
        runId: "run-1",
        view: "overview",
      });
    },
  );

  it("deduplicates repeated task-blocked reminders per nodeRunId while notifying a newer retry attempt", async () => {
    const system: Array<{ target?: string }> = [];
    const presenter = new ReminderPresenter(
      {
        system: async (notification) => {
          system.push(notification as { target?: string });
        },
        inApp: () => undefined,
        dismiss: () => undefined,
        onSystemActivated: () => () => undefined,
      },
      { isFocused: async () => false, onFocusChanged: () => () => undefined },
      false,
    );
    try {
      const attempt1 = (await remind(
        {
          ...nodeFact("node_task_blocked", "fix"),
          key: "node_task_blocked:run-1:fix:attempt-1",
          target: {
            kind: "workflow_node",
            runId: "run-1",
            nodeId: "fix",
            nodeRunId: "node-run-fix-0",
          },
        },
        iterationHandlers(),
      ))!;
      const attempt2 = (await remind(
        {
          ...nodeFact("node_task_blocked", "fix"),
          key: "node_task_blocked:run-1:fix:attempt-2",
          target: {
            kind: "workflow_node",
            runId: "run-1",
            nodeId: "fix",
            nodeRunId: "node-run-fix-1",
          },
        },
        iterationHandlers(),
      ))!;

      await presenter.present(attempt1);
      await presenter.present(attempt1);
      expect(system).toHaveLength(1);

      await presenter.present(attempt2);
      expect(system).toHaveLength(2);
      expect(attempt1.target).toBe("node:run-1:fix:node-run-fix-0");
      expect(attempt2.target).toBe("node:run-1:fix:node-run-fix-1");
    } finally {
      presenter.dispose();
    }
  });

  it("presents distinct blocked nodes without leaking verdict content and opens the correct node", async () => {
    const base = handlers();
    const graph = JSON.parse(GRAPH);
    graph.nodes.push({
      ...graph.nodes[1],
      id: "lint",
      data: { ...graph.nodes[1].data, title: "Lint checks" },
    });
    const blocked: TestHandlers = {
      ...base,
      getWorkflowSnapshot: async (request) => {
        const response = await base.getWorkflowSnapshot!(request);
        return {
          snapshot: { ...response.snapshot, graph: JSON.stringify(graph) },
        };
      },
      getWorkflowRun: async (request) => ({
        ...(await base.getWorkflowRun!(request)),
        nodes: ["review", "lint"].map((id) => ({
          ...row(`node-run-${id}`, "root:run-1", id, "agent"),
          status: "pending",
          output: "secret model output",
          error: "secret failure",
          payload: JSON.stringify({
            taskVerdict: {
              status: "failed",
              criteriaSnapshot: "The changes pass checks",
              reason: "secret reason",
              unmetCriteria: ["secret criterion"],
            },
          }),
        })),
      }),
    };
    const system: unknown[] = [];
    let click: (target: string) => void = () => undefined;
    const presenter = new ReminderPresenter(
      {
        system: async (notification) => {
          system.push(notification);
        },
        inApp: () => undefined,
        dismiss: () => undefined,
        onSystemActivated: (listener) => {
          click = listener;
          return () => undefined;
        },
      },
      { isFocused: async () => false, onFocusChanged: () => () => undefined },
      false,
    );
    try {
      const review = (await remind(
        nodeFact("node_task_blocked", "review"),
        blocked,
      ))!;
      const lint = (await remind(
        nodeFact("node_task_blocked", "lint"),
        blocked,
      ))!;
      presenter.present(review);
      presenter.present(review);
      presenter.present(lint);
      expect(system).toEqual([
        {
          key: review.key,
          target: "node:run-1:review",
          group: "workflow",
          title: "Nightly release",
          body: "Node “Code review” did not pass its task verdict, blocking the workflow",
        },
        {
          key: lint.key,
          target: "node:run-1:lint",
          group: "workflow",
          title: "Nightly release",
          body: "Node “Lint checks” did not pass its task verdict, blocking the workflow",
        },
      ]);
      click("node:run-1:lint");
      await vi.waitFor(() =>
        expect(useRunNodeFocusStore.getState().request).toEqual({
          runId: "run-1",
          view: "node",
          nodeId: "lint",
          round: null,
        }),
      );
    } finally {
      presenter.dispose();
    }
  });

  it("silences blocked notifications with the master or workflow-awaiting preference", async () => {
    const fact = nodeFact("node_task_blocked");
    expect(
      await Promise.all([
        remind(
          fact,
          handlers(() => ({ ...ALL_ON, chatAndWorkflow: false })),
        ),
        remind(
          fact,
          handlers(() => ({ ...ALL_ON, workflowAwaiting: false })),
        ),
      ]),
    ).toEqual([null, null]);
    expect(
      await remind(
        fact,
        handlers(() => ({
          ...ALL_ON,
          chatTurns: false,
          workflowRunEnded: false,
        })),
      ),
    ).not.toBeNull();
  });

  it("still reminds with generic text when names cannot be read", async () => {
    const failing: TestHandlers = {
      ...handlers(),
      listSessions: async () => {
        throw new Error("offline");
      },
      getWorkflowRun: async () => {
        throw new Error("offline");
      },
    };
    expect(
      await Promise.all([
        shown(chatFact("turn_refused"), failing),
        shown(nodeFact("node_awaiting_input"), failing),
      ]),
    ).toEqual([
      {
        target: "session:session-1",
        title: "Ora session",
        body: "The model refused the request",
        tone: "success",
        viewing: "silence_while_viewing",
      },
      {
        target: "node:run-1:review",
        title: "Workflow run",
        body: "A node is waiting for you",
        tone: "success",
        viewing: "silence_while_viewing",
      },
    ]);
  });

  it("follows the master switch and each category, and reminds when they cannot be read", async () => {
    const outcome = async (preferences: () => NotificationPreferences) =>
      Promise.all([
        remind(chatFact("turn_completed"), handlers(preferences)).then(
          (reminder) => reminder !== null,
        ),
        remind(nodeFact("node_awaiting_input"), handlers(preferences)).then(
          (reminder) => reminder !== null,
        ),
        remind(runFact("run_succeeded"), handlers(preferences)).then(
          (reminder) => reminder !== null,
        ),
        remind(runFact("run_failed"), handlers(preferences)).then(
          (reminder) => reminder !== null,
        ),
      ]);
    expect(
      await Promise.all([
        outcome(() => ({ ...ALL_ON, chatAndWorkflow: false })),
        outcome(() => ({ ...ALL_ON, chatTurns: false })),
        outcome(() => ({ ...ALL_ON, workflowAwaiting: false })),
        outcome(() => ({ ...ALL_ON, workflowRunEnded: false })),
        outcome(() => {
          throw new Error("unreadable");
        }),
      ]),
    ).toEqual([
      [false, false, false, false],
      [false, true, true, true],
      [true, false, true, true],
      [true, true, false, false],
      [true, true, true, true],
    ]);
  });

  it("says how a run ended by names only, never with its error or output", async () => {
    const ended = handlers();
    ended.getWorkflowRun = async (request) => {
      const detail = await handlers().getWorkflowRun!(request);
      return {
        ...detail,
        run: {
          ...detail.run,
          status: "failed",
          error: "secret failure",
          output: "secret output",
        },
      };
    };
    const offline: TestHandlers = {
      ...handlers(),
      getWorkflowRun: async () => {
        throw new Error("offline");
      },
    };
    const atReview = { nodeId: "review", nodeRunId: "node-run-review" };
    const visible = (title: string, body: string, tone: string) => ({
      target: "run:run-1",
      title,
      body,
      tone,
      viewing: "silence_while_viewing",
    });

    expect(
      await Promise.all([
        shown(runFact("run_succeeded"), ended),
        shown(runFact("run_failed", atReview), ended),
        shown(runFact("run_failed"), ended),
        shown(runFact("run_succeeded"), offline),
        shown(runFact("run_failed", atReview), offline),
      ]),
    ).toEqual([
      visible("Nightly release", "The run finished", "success"),
      visible(
        "Nightly release",
        "Node “Code review” failed and the run stopped",
        "error",
      ),
      visible("Nightly release", "The run failed", "error"),
      visible("Workflow run", "The run finished", "success"),
      visible("Workflow run", "A node failed and the run stopped", "error"),
    ]);
  });

  it("stays silent about a run's end in any view of that run, unless a pane covers it", async () => {
    const end = (await remind(
      runFact("run_failed", { nodeId: "review", nodeRunId: "gone" }),
    ))!;
    const selection = useWorkspaceSelectionStore.getState();
    selection.selectWorkflowRun("run-2", "project-1");
    const otherRun = end.isViewing();
    selection.selectWorkflowRun("run-1", "project-1");
    const overview = end.isViewing();
    useRunNodeFocusStore
      .getState()
      .stage({ runId: "run-1", nodeId: "start", roundId: null });
    const otherNodeStaged = end.isViewing();
    useUiStore.setState({ scheduledTasksOpen: true });
    const covered = end.isViewing();

    expect([otherRun, overview, otherNodeStaged, covered]).toEqual([
      false,
      true,
      true,
      false,
    ]);
  });

  it("opens the result, or the execution that ended the run in the round it ran in", async () => {
    const result = { runId: "run-1", view: "result" };
    const node = (nodeId: string, round: unknown) => ({
      runId: "run-1",
      view: "node",
      nodeId,
      round,
    });
    /** Opens the reminder and reports what the run view is asked to show. */
    const opened = async (fact: AttentionFact, testHandlers: TestHandlers) => {
      useWorkspaceSelectionStore.getState().clearSelection();
      useRunNodeFocusStore.setState({ request: null });
      const reminder = (await remind(fact, testHandlers))!;
      return [
        await reminder.open(onlyClick),
        useWorkspaceSelectionStore.getState().selection.workflowRunId,
        useRunNodeFocusStore.getState().request,
      ];
    };
    const failedAt = (nodeId: string, nodeRunId: string) =>
      runFact("run_failed", { nodeId, nodeRunId });

    expect([
      await opened(runFact("run_succeeded"), handlers()),
      await opened(runFact("run_failed"), handlers()),
      // The exact execution wins over the member's latest round.
      await opened(failedAt("fixer", "node-run-fixer-1"), loopHandlers()),
      await opened(failedAt("loop", "node-run-loop"), loopHandlers()),
      await opened(failedAt("fix", "node-run-fix-0"), iterationHandlers()),
      // A resume or restart replaced the execution: the node's current state.
      await opened(failedAt("fixer", "replaced"), loopHandlers()),
      await opened(failedAt("fix", "replaced"), iterationHandlers()),
      await opened(failedAt("review", "replaced"), handlers()),
      // The node itself is gone: the run's result.
      await opened(failedAt("removed", "replaced"), handlers()),
    ]).toEqual(
      [
        result,
        result,
        node("fixer", { kind: "loop", roundId: "round-1" }),
        node("loop", null),
        node("fix", { kind: "iteration", iteration: 0 }),
        node("fixer", { kind: "loop", roundId: "round-2" }),
        node("fix", null),
        node("review", null),
        result,
      ].map((request) => [true, "run-1", request]),
    );
  });

  it("keeps a run-end reminder when the editor refuses to be left or the run is deleted", async () => {
    const testHandlers = handlers();
    const end = (await remind(runFact("run_succeeded"), testHandlers))!;
    useUiStore.setState({ workflowEditorOpen: true });
    registerWorkflowEditorLeave(async () => {
      throw new Error("draft could not be saved");
    });
    const refused = await end.open(onlyClick);
    registerWorkflowEditorLeave(null);
    useUiStore.setState({ workflowEditorOpen: false });
    testHandlers.getWorkflowRun = async () => {
      throw new Error("workflow run not found");
    };
    const deleted = await end.open(onlyClick);

    expect([
      refused,
      deleted,
      useWorkspaceSelectionStore.getState().selection.workflowRunId,
      useRunNodeFocusStore.getState().request,
    ]).toEqual([false, false, null, null]);
  });

  // ADR "workflow run end attention" D3: a run keeps one run-end reminder whatever ended it,
  // beside the reminders for its nodes.
  it("replaces an earlier end of the same run and leaves its node reminder in place", async () => {
    const system: string[] = [];
    const inApp: Array<[string, string]> = [];
    let focusChanged: (focused: boolean) => void = () => undefined;
    let click: (target: string) => void = () => undefined;
    const presenter = new ReminderPresenter(
      {
        system: async ({ target }) => {
          system.push(target);
        },
        inApp: ({ id, body }) => {
          inApp.push([id, body]);
        },
        dismiss: () => undefined,
        onSystemActivated: (listener) => {
          click = listener;
          return () => undefined;
        },
      },
      {
        isFocused: async () => false,
        onFocusChanged: (listener) => {
          focusChanged = listener;
          return () => undefined;
        },
      },
      false,
    );
    const failed = { nodeId: "review", nodeRunId: "node-run-review" };
    presenter.present((await remind(runFact("run_failed", failed, 40)))!);
    presenter.present((await remind(nodeFact("node_awaiting_input")))!);
    presenter.present((await remind(runFact("run_succeeded", null, 90)))!);
    focusChanged(true);
    click("run:run-1");

    await vi.waitFor(() =>
      expect(useRunNodeFocusStore.getState().request).toEqual({
        runId: "run-1",
        view: "result",
      }),
    );
    presenter.dispose();
    expect([system, inApp]).toEqual([
      ["run:run-1", "node:run-1:review", "run:run-1"],
      [
        ["node:run-1:review", "Node “Code review” is waiting for you"],
        ["run:run-1", "The run finished"],
      ],
    ]);
  });

  // A node counts as viewed only on the run view's Theater stage (owner decision in the review
  // of ora-space/desktop#935): Overview shows the run, not the node's waiting conversation.
  it("reports viewing only while the target is selected and no pane covers it", async () => {
    const chat = (await remind(chatFact("turn_completed")))!;
    const node = (await remind(nodeFact("node_awaiting_input")))!;
    const selection = useWorkspaceSelectionStore.getState();

    selection.selectSession("session-1", "task-1", "project-1");
    const chatSelected = [chat.isViewing(), node.isViewing()];
    useUiStore.setState({ scheduledTasksOpen: true });
    const chatCovered = chat.isViewing();
    useUiStore.setState({ scheduledTasksOpen: false });
    selection.selectWorkflowRun("run-1", "project-1");
    const runOverview = [chat.isViewing(), node.isViewing()];
    const focus = useRunNodeFocusStore.getState();
    focus.stage({ runId: "run-1", nodeId: "start", roundId: null });
    const otherNodeStaged = node.isViewing();
    focus.stage({ runId: "run-1", nodeId: "review", roundId: null });
    const nodeStaged = node.isViewing();
    useUiStore.setState({ settingsOpen: true });
    const nodeCovered = node.isViewing();

    expect([
      chatSelected,
      chatCovered,
      runOverview,
      otherNodeStaged,
      nodeStaged,
      nodeCovered,
    ]).toEqual([[true, false], false, [false, false], false, true, false]);
  });

  it("opens the session in its task and the run in its project, closing covering panes", async () => {
    const chat = (await remind(chatFact("turn_completed")))!;
    const node = (await remind(nodeFact("node_awaiting_input")))!;
    useUiStore.setState({ nativeSessionsOpen: true });

    const openedChat = await chat.open(onlyClick);
    const afterChat = {
      selection: useWorkspaceSelectionStore.getState().selection,
      nativeSessionsOpen: useUiStore.getState().nativeSessionsOpen,
    };
    const openedNode = await node.open(onlyClick);

    expect([
      openedChat,
      afterChat,
      openedNode,
      useWorkspaceSelectionStore.getState().selection,
      useRunNodeFocusStore.getState().request,
    ]).toEqual([
      true,
      {
        selection: {
          projectId: "project-1",
          taskId: "task-1",
          sessionId: "session-1",
          workflowRunId: null,
          draftId: null,
        },
        nativeSessionsOpen: false,
      },
      true,
      {
        projectId: "project-1",
        taskId: "task-1",
        sessionId: null,
        workflowRunId: "run-1",
        draftId: null,
      },
      { runId: "run-1", view: "node", nodeId: "review", round: null },
    ]);
  });

  // The stage shows one loop round at a time (ora-space/desktop#938 review): a member waiting in
  // a later round is not the one on screen while an earlier round is, and a click opens its round
  // even when the loop has moved on by then.
  it("ties a loop member's reminder to the round it waits in, read fresh", async () => {
    const node = (await remind(
      nodeFact("node_awaiting_input", "fixer"),
      loopHandlers(),
    ))!;
    useWorkspaceSelectionStore
      .getState()
      .selectWorkflowRun("run-1", "project-1");
    const focus = useRunNodeFocusStore.getState();
    focus.stage({ runId: "run-1", nodeId: "fixer", roundId: "round-1" });
    const earlierRoundStaged = node.isViewing();
    focus.stage({ runId: "run-1", nodeId: "fixer", roundId: "round-2" });
    const waitingRoundStaged = node.isViewing();
    useWorkspaceSelectionStore.getState().clearSelection();

    const opened = await node.open(onlyClick);

    expect([
      earlierRoundStaged,
      waitingRoundStaged,
      opened,
      useRunNodeFocusStore.getState().request,
    ]).toEqual([
      false,
      true,
      true,
      {
        runId: "run-1",
        view: "node",
        nodeId: "fixer",
        round: { kind: "loop", roundId: "round-2" },
      },
    ]);
  });

  it("does not navigate when the editor refuses to be left or the target is gone", async () => {
    const chat = (await remind(chatFact("turn_completed")))!;
    useUiStore.setState({ workflowEditorOpen: true });
    registerWorkflowEditorLeave(async () => {
      throw new Error("draft could not be saved");
    });
    const refused = await chat.open(onlyClick);
    const afterRefusal = useWorkspaceSelectionStore.getState().selection;
    const editorOpenAfterRefusal = useUiStore.getState().workflowEditorOpen;

    registerWorkflowEditorLeave(null);
    useUiStore.setState({ workflowEditorOpen: false });
    const deleted: TestHandlers = {
      ...handlers(),
      listSessions: async () => ({ sessions: [] }),
      getWorkflowRun: async () => {
        throw new Error("workflow run not found");
      },
    };
    const goneChat = (await remind(chatFact("turn_completed"), deleted))!;
    const goneNode = (await remind(nodeFact("node_awaiting_input"), deleted))!;

    expect([
      refused,
      afterRefusal.sessionId,
      editorOpenAfterRefusal,
      await goneChat.open(onlyClick),
      await goneNode.open(onlyClick),
      useWorkspaceSelectionStore.getState().selection.workflowRunId,
      useRunNodeFocusStore.getState().request,
    ]).toEqual([false, null, true, false, false, null, null]);
  });

  it("does not navigate once a later click took over", async () => {
    const chat = (await remind(chatFact("turn_completed")))!;
    const node = (await remind(nodeFact("node_awaiting_input")))!;
    const before = useWorkspaceSelectionStore.getState().selection;
    // The editor the user opened meanwhile must stay open as well.
    useUiStore.setState({ workflowEditorOpen: true });
    const leave = vi.fn(async () => undefined);
    registerWorkflowEditorLeave(leave);

    expect([
      await chat.open(() => false),
      await node.open(() => false),
      useWorkspaceSelectionStore.getState().selection,
      useRunNodeFocusStore.getState().request,
      leave.mock.calls.length,
    ]).toEqual([false, false, before, null, 0]);
  });

  it("does not navigate when a later click came while the editor was saving", async () => {
    const chat = (await remind(chatFact("turn_completed")))!;
    const node = (await remind(nodeFact("node_awaiting_input")))!;
    const before = useWorkspaceSelectionStore.getState().selection;
    const openWhileSaving = async (reminder: typeof chat) => {
      let latest = true;
      useUiStore.setState({ workflowEditorOpen: true });
      registerWorkflowEditorLeave(async () => {
        latest = false;
        useUiStore.setState({ workflowEditorOpen: false });
      });
      return reminder.open(() => latest);
    };

    expect([
      await openWhileSaving(chat),
      await openWhileSaving(node),
      useWorkspaceSelectionStore.getState().selection,
      useRunNodeFocusStore.getState().request,
    ]).toEqual([false, false, before, null]);
  });

  // Settings covers whatever a click opens; closing it must go through its unsaved-change prompt,
  // and keeping it open must keep the reminder as the way to retry (ora-space/desktop#938 review).
  it("closes Settings through its own prompt first, and does not navigate when the user keeps it", async () => {
    const chat = (await remind(chatFact("turn_completed")))!;
    const node = (await remind(nodeFact("node_awaiting_input")))!;
    useUiStore.setState({ settingsOpen: true });
    let asked = 0;
    registerSettingsLeave(async () => {
      asked += 1;
      return false;
    });
    const keptForChat = await chat.open(onlyClick);
    const keptForNode = await node.open(onlyClick);
    const afterKeeping = {
      selection: useWorkspaceSelectionStore.getState().selection,
      focus: useRunNodeFocusStore.getState().request,
    };

    registerSettingsLeave(async () => {
      asked += 1;
      useUiStore.setState({ settingsOpen: false });
      return true;
    });
    const opened = await chat.open(onlyClick);

    expect([
      keptForChat,
      keptForNode,
      afterKeeping.selection.sessionId,
      afterKeeping.selection.workflowRunId,
      afterKeeping.focus,
      opened,
      useWorkspaceSelectionStore.getState().selection.sessionId,
      useUiStore.getState().settingsOpen,
      asked,
    ]).toEqual([false, false, null, null, null, true, "session-1", false, 3]);
  });

  it("opens a node only through the editor's leave flow, reading the run fresh", async () => {
    const testHandlers = handlers();
    // The reminder's text reads the run once, which caches it.
    const node = (await remind(nodeFact("node_awaiting_input"), testHandlers))!;
    useUiStore.setState({ workflowEditorOpen: true });
    const leave = vi.fn(async () => {
      throw new Error("draft could not be saved");
    });
    registerWorkflowEditorLeave(leave);
    const refused = await node.open(onlyClick);
    const afterRefusal = {
      editorOpen: useUiStore.getState().workflowEditorOpen,
      workflowRunId:
        useWorkspaceSelectionStore.getState().selection.workflowRunId,
      request: useRunNodeFocusStore.getState().request,
    };

    registerWorkflowEditorLeave(null);
    useUiStore.setState({ workflowEditorOpen: false });
    // The run is deleted after the reminder was built: the cached detail must not open it.
    testHandlers.getWorkflowRun = async () => {
      throw new Error("workflow run not found");
    };
    const openedDeleted = await node.open(onlyClick);

    expect([
      refused,
      leave.mock.calls.length,
      afterRefusal,
      openedDeleted,
      useWorkspaceSelectionStore.getState().selection.workflowRunId,
    ]).toEqual([
      false,
      1,
      { editorOpen: true, workflowRunId: null, request: null },
      false,
      null,
    ]);
  });

  it("binds node_awaiting_input reminders to nodeRunId and falls back to overview when the attempt is retired", async () => {
    const fact: AttentionFact = {
      key: "node:nr-stale:turn1",
      kind: "node_awaiting_input",
      target: {
        kind: "workflow_node",
        runId: "run-1",
        nodeId: "review",
        nodeRunId: "nr-stale",
      },
    };
    const reminder = (await remind(fact, handlers()))!;
    expect(reminder.target).toBe("node:run-1:review:nr-stale");
    await reminder.open(onlyClick);
    expect(useRunNodeFocusStore.getState().request).toMatchObject({
      runId: "run-1",
      view: "overview",
    });
  });

  it("binds node_parked_abnormally reminders to nodeRunId for active attempts and falls back to overview when the attempt is stale", async () => {
    const staleFact: AttentionFact = {
      key: "node_parked_abnormally:nr-abnormal-stale:turn1",
      kind: "node_parked_abnormally",
      target: {
        kind: "workflow_node",
        runId: "run-1",
        nodeId: "review",
        nodeRunId: "nr-abnormal-stale",
      },
    };
    const staleReminder = (await remind(staleFact, handlers()))!;
    expect(staleReminder.target).toBe("node:run-1:review:nr-abnormal-stale");
    await staleReminder.open(onlyClick);
    expect(useRunNodeFocusStore.getState().request).toEqual({
      runId: "run-1",
      view: "overview",
    });

    // A valid parked attempt focuses the exact nodeRunId in its foreach item rather than overview.
    const validFact: AttentionFact = {
      key: "node_parked_abnormally:node-run-fix-0:turn1",
      kind: "node_parked_abnormally",
      target: {
        kind: "workflow_node",
        runId: "run-1",
        nodeId: "fix",
        nodeRunId: "node-run-fix-0",
      },
    };
    const validReminder = (await remind(validFact, iterationHandlers()))!;
    expect(validReminder.target).toBe("node:run-1:fix:node-run-fix-0");
    await validReminder.open(onlyClick);
    expect(useRunNodeFocusStore.getState().request).toEqual({
      runId: "run-1",
      view: "node",
      nodeId: "fix",
      nodeRunId: "node-run-fix-0",
      round: { kind: "iteration", iteration: 0 },
    });
  });

  it("deduplicates foreach cross-item reminders by nodeRunId and opens each item at its own iteration without jumping to item 1", async () => {
    const base = iterationHandlers();
    const crossItemHandlers: TestHandlers = {
      ...base,
      getWorkflowRun: async (request) => ({
        ...(await base.getWorkflowRun!(request)),
        nodes: [
          {
            ...row("nr-iter-item0", "root:run-1", "fix", "agent", 0),
            status: "succeeded",
          },
          {
            ...row("nr-iter-item1", "root:run-1", "fix", "agent", 1),
            status: "pending",
          },
        ],
      }),
    };

    const system: Array<{ target?: string }> = [];
    const presenter = new ReminderPresenter(
      {
        system: async (notification) => {
          system.push(notification as { target?: string });
        },
        inApp: () => undefined,
        dismiss: () => undefined,
        onSystemActivated: () => () => undefined,
      },
      { isFocused: async () => false, onFocusChanged: () => () => undefined },
      false,
    );
    try {
      const item0Reminder = (await remind(
        {
          ...nodeFact("node_awaiting_input", "fix"),
          key: "node_awaiting_input:run-1:fix:nr-iter-item0",
          target: {
            kind: "workflow_node",
            runId: "run-1",
            nodeId: "fix",
            nodeRunId: "nr-iter-item0",
          },
        },
        crossItemHandlers,
      ))!;
      const item1Reminder = (await remind(
        {
          ...nodeFact("node_awaiting_input", "fix"),
          key: "node_awaiting_input:run-1:fix:nr-iter-item1",
          target: {
            kind: "workflow_node",
            runId: "run-1",
            nodeId: "fix",
            nodeRunId: "nr-iter-item1",
          },
        },
        crossItemHandlers,
      ))!;

      await presenter.present(item0Reminder);
      await presenter.present(item0Reminder);
      await presenter.present(item1Reminder);
      expect(system).toHaveLength(2);
      expect(item0Reminder.target).toBe("node:run-1:fix:nr-iter-item0");
      expect(item1Reminder.target).toBe("node:run-1:fix:nr-iter-item1");

      // Opening item 0 reminder opens its own historical iteration 0, never item 1.
      await item0Reminder.open(onlyClick);
      expect(useRunNodeFocusStore.getState().request).toEqual({
        runId: "run-1",
        view: "node",
        nodeId: "fix",
        nodeRunId: "nr-iter-item0",
        round: { kind: "iteration", iteration: 0 },
      });

      // Opening item 1 reminder focuses item 1 with its exact nodeRunId.
      await item1Reminder.open(onlyClick);
      expect(useRunNodeFocusStore.getState().request).toEqual({
        runId: "run-1",
        view: "node",
        nodeId: "fix",
        nodeRunId: "nr-iter-item1",
        round: { kind: "iteration", iteration: 1 },
      });
    } finally {
      presenter.dispose();
    }
  });

  it("deduplicates while cross-round reminders by nodeRunId and opens each round without jumping to newer rounds", async () => {
    const base = handlers();
    const graph = JSON.stringify({
      nodes: [
        ...JSON.parse(GRAPH).nodes,
        {
          id: "loop",
          type: "workflow",
          position: { x: 400, y: 0 },
          data: { kind: "loop", title: "Fix loop", description: "" },
        },
        {
          id: "fixer",
          type: "workflow",
          parentId: "loop",
          position: { x: 80, y: 100 },
          data: {
            kind: "agent",
            title: "Fixer",
            description: "",
            containerId: "loop",
          },
        },
      ],
      edges: [],
      viewport: { x: 0, y: 0, zoom: 1 },
    });
    const round = (index: number): WorkflowExecutionScope => ({
      id: `round-${index}`,
      runId: "run-1",
      parentLoopNodeRunId: "node-run-loop",
      roundIndex: index,
      status: "running",
      createdAt: 1n,
      updatedAt: 1n,
    });
    const crossRoundHandlers: TestHandlers = {
      ...base,
      getWorkflowRun: async (request) => ({
        ...(await base.getWorkflowRun!(request)),
        scopes: [round(0), round(1)],
        nodes: [
          row("node-run-loop", "root:run-1", "loop", "loop"),
          {
            ...row("nr-fixer-r0", "round-0", "fixer", "agent"),
            status: "succeeded",
          },
          {
            ...row("nr-fixer-r1", "round-1", "fixer", "agent"),
            status: "pending",
          },
        ],
      }),
      getWorkflowSnapshot: async () => ({
        snapshot: {
          id: "snapshot-1",
          workflowId: "workflow-1",
          version: "1",
          graph,
          createdAt: 1n,
          updatedAt: null,
        },
      }),
    };

    const system: Array<{ target?: string }> = [];
    const presenter = new ReminderPresenter(
      {
        system: async (notification) => {
          system.push(notification as { target?: string });
        },
        inApp: () => undefined,
        dismiss: () => undefined,
        onSystemActivated: () => () => undefined,
      },
      { isFocused: async () => false, onFocusChanged: () => () => undefined },
      false,
    );
    try {
      const r0Reminder = (await remind(
        {
          ...nodeFact("node_awaiting_input", "fixer"),
          key: "node_awaiting_input:run-1:fixer:nr-fixer-r0",
          target: {
            kind: "workflow_node",
            runId: "run-1",
            nodeId: "fixer",
            nodeRunId: "nr-fixer-r0",
          },
        },
        crossRoundHandlers,
      ))!;
      const r1Reminder = (await remind(
        {
          ...nodeFact("node_awaiting_input", "fixer"),
          key: "node_awaiting_input:run-1:fixer:nr-fixer-r1",
          target: {
            kind: "workflow_node",
            runId: "run-1",
            nodeId: "fixer",
            nodeRunId: "nr-fixer-r1",
          },
        },
        crossRoundHandlers,
      ))!;

      await presenter.present(r0Reminder);
      await presenter.present(r0Reminder);
      await presenter.present(r1Reminder);
      expect(system).toHaveLength(2);
      expect(r0Reminder.target).toBe("node:run-1:fixer:nr-fixer-r0");
      expect(r1Reminder.target).toBe("node:run-1:fixer:nr-fixer-r1");

      await r0Reminder.open(onlyClick);
      expect(useRunNodeFocusStore.getState().request).toEqual({
        runId: "run-1",
        view: "node",
        nodeId: "fixer",
        nodeRunId: "nr-fixer-r0",
        round: { kind: "loop", roundId: "round-0" },
      });

      await r1Reminder.open(onlyClick);
      expect(useRunNodeFocusStore.getState().request).toEqual({
        runId: "run-1",
        view: "node",
        nodeId: "fixer",
        nodeRunId: "nr-fixer-r1",
        round: { kind: "loop", roundId: "round-1" },
      });
    } finally {
      presenter.dispose();
    }
  });

  it("keeps candidate, output and verdict text out of workflow attention notifications", async () => {
    const base = handlers();
    const secret = "SECRET_CANDIDATE_VERDICT_TEXT";
    const secretPayload = JSON.stringify({
      completion: {
        blockers: [{ kind: "task_verdict_failed" }],
        taskVerdict: {
          status: "failed",
          reason: secret,
          unmetCriteria: [`${secret}_CRITERION`],
        },
      },
      blockedOutcome: { output: `${secret}_OUTPUT` },
    });
    const leakyHandlers: TestHandlers = {
      ...base,
      getWorkflowRun: async (request) => ({
        ...(await base.getWorkflowRun!(request)),
        nodes: [
          {
            ...row("nr-blocked", "root:run-1", "review", "agent", null),
            status: "pending",
            payload: secretPayload,
            output: `${secret}_OUTPUT`,
            error: `${secret}_ERROR`,
          },
        ],
      }),
    };
    const fact: AttentionFact = {
      key: "node_task_blocked:run-1:review:nr-blocked:turn2",
      kind: "node_task_blocked",
      target: {
        kind: "workflow_node",
        runId: "run-1",
        nodeId: "review",
        nodeRunId: "nr-blocked",
      },
    };
    const reminder = (await remind(fact, leakyHandlers))!;
    expect(reminder.title).toBe("Nightly release");
    expect(reminder.body).toContain("Code review");
    expect(reminder.body).not.toContain(secret);
    expect(reminder.title).not.toContain(secret);

    const system: unknown[] = [];
    const inApp: unknown[] = [];
    const presenter = new ReminderPresenter(
      {
        system: async (notification) => {
          system.push(notification);
        },
        inApp: (notification) => {
          inApp.push(notification);
          return undefined;
        },
        dismiss: () => undefined,
        onSystemActivated: () => () => undefined,
      },
      { isFocused: async () => false, onFocusChanged: () => () => undefined },
      false,
    );
    try {
      await presenter.present(reminder);
      expect(JSON.stringify([...system, ...inApp])).not.toContain(secret);
    } finally {
      presenter.dispose();
    }
  });

  it("opens a superseded while attempt reminder at the run overview instead of jumping to the newer round or attempt", async () => {
    const base = handlers();
    const graph = JSON.stringify({
      nodes: [
        ...JSON.parse(GRAPH).nodes,
        {
          id: "loop",
          type: "workflow",
          position: { x: 400, y: 0 },
          data: { kind: "loop", title: "Fix loop", description: "" },
        },
        {
          id: "fixer",
          type: "workflow",
          parentId: "loop",
          position: { x: 80, y: 100 },
          data: {
            kind: "agent",
            title: "Fixer",
            description: "",
            containerId: "loop",
          },
        },
      ],
      edges: [],
      viewport: { x: 0, y: 0, zoom: 1 },
    });
    const round = (index: number): WorkflowExecutionScope => ({
      id: `round-${index}`,
      runId: "run-1",
      parentLoopNodeRunId: "node-run-loop",
      roundIndex: index,
      status: "running",
      createdAt: 1n,
      updatedAt: 1n,
    });
    const supersededHandlers: TestHandlers = {
      ...base,
      getWorkflowRun: async (request) => ({
        ...(await base.getWorkflowRun!(request)),
        scopes: [round(0), round(1)],
        nodes: [
          row("node-run-loop", "root:run-1", "loop", "loop"),
          {
            ...row("nr-fixer-r0", "round-0", "fixer", "agent"),
            status: "succeeded",
          },
          {
            ...row("nr-fixer-r1-new", "round-1", "fixer", "agent"),
            status: "pending",
          },
        ],
      }),
      getWorkflowSnapshot: async () => ({
        snapshot: {
          id: "snapshot-1",
          workflowId: "workflow-1",
          version: "1",
          graph,
          createdAt: 1n,
          updatedAt: null,
        },
      }),
    };
    const superseded: AttentionFact = {
      key: "node_awaiting_input:run-1:fixer:nr-fixer-r1-old",
      kind: "node_awaiting_input",
      target: {
        kind: "workflow_node",
        runId: "run-1",
        nodeId: "fixer",
        nodeRunId: "nr-fixer-r1-old",
      },
    };
    const reminder = (await remind(superseded, supersededHandlers))!;
    expect(reminder.target).toBe("node:run-1:fixer:nr-fixer-r1-old");
    await reminder.open(onlyClick);
    expect(useRunNodeFocusStore.getState().request).toEqual({
      runId: "run-1",
      view: "overview",
    });
  });
});
