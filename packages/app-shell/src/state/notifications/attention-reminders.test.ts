import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  AttentionFact,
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

const ALL_ON: NotificationPreferences = {
  chatAndWorkflow: true,
  chatTurns: true,
  workflowAwaiting: true,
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
  const row = (
    id: string,
    scopeId: string,
    nodeId: string,
    nodeType: string,
  ): WorkflowNodeRun => ({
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
    iteration: null,
    startedAt: 1n,
    finishedAt: null,
    createdAt: 1n,
    updatedAt: 1n,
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
      ]);
    expect(
      await Promise.all([
        outcome(() => ({ ...ALL_ON, chatAndWorkflow: false })),
        outcome(() => ({ ...ALL_ON, chatTurns: false })),
        outcome(() => ({ ...ALL_ON, workflowAwaiting: false })),
        outcome(() => {
          throw new Error("unreadable");
        }),
      ]),
    ).toEqual([
      [false, false],
      [false, true],
      [true, false],
      [true, true],
    ]);
  });

  it("does not remind about a run end yet, whatever its outcome", async () => {
    const runFact = (
      kind: AttentionFact["kind"],
      failed: { nodeId: string; nodeRunId: string } | null,
    ): AttentionFact => ({
      key: `run:run-1:${kind}`,
      target: { kind: "workflow_run", runId: "run-1", failed },
      kind,
    });
    expect(
      await Promise.all([
        remind(runFact("run_succeeded", null)),
        remind(runFact("run_failed", null)),
        remind(runFact("run_failed", { nodeId: "review", nodeRunId: "nr-1" })),
      ]),
    ).toEqual([null, null, null]);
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
      { runId: "run-1", nodeId: "review", roundId: null },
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
      { runId: "run-1", nodeId: "fixer", roundId: "round-2" },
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
});
