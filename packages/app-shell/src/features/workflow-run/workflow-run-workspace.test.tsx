import { RemoteContractError } from "@ora/contracts";
import { toast } from "@ora/ui";
import {
  PREVIEW_WITH_SCRIPTS,
  scriptConfirmationRequired,
} from "./fixtures/script-confirmation";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactNode } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createChatStore } from "@ora/chat";
import { diffKeys } from "../../state/data/diff";
import { useComposerInputStore } from "../../state/stores/composer-input-store";
import { useReviewStore } from "../../state/stores/review-store";
import { workspaceStatusKeys } from "../../state/data/workspace-status";
import { workflowRunKeys } from "../../state/data/workflow-runs";
import { PlatformProvider } from "../../platform";
import { createMemoryWorkflowRuntime } from "@ora/workflow-runtime/memory";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import {
  createWorkspaceMemory,
  workspaceHandlers,
} from "../../test/memory/workspaces";
import {
  createWorkflowMemory,
  workflowHandlers,
} from "../../test/memory/workflows";
import {
  createWorkflowRunMemory,
  workflowRunHandlers,
} from "../../test/memory/workflow-runs";
import { appI18n } from "../../i18n/i18n-instance";
import { createStubPlatform } from "../../test/stub-platform";
import { useRollbackRecoveryStore } from "../../state/stores/rollback-recovery-store";
import { useLocationActionsStore } from "../../state/stores/location-actions-store";
import { useRunNodeFocusStore } from "../../state/stores/run-node-focus-store";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import { WorkflowRunWorkspace } from "./workflow-run-workspace";

/** State for this test surface; no unrelated domain fixtures are initialized. */
function createFixtureState() {
  return {
    ...createWorkspaceMemory(),
    ...createWorkflowMemory(),
    ...createWorkflowRunMemory(),
  };
}

type FixtureState = ReturnType<typeof createFixtureState>;

/** Explicit domain composition for the behaviors exercised by this test file. */
function createFixtureHandlers(state: FixtureState): TestHandlers {
  return {
    ...workspaceHandlers(state),
    ...workflowHandlers(state),
    ...workflowRunHandlers(state),
  };
}

vi.mock("../diff/task-diff-view", () => ({
  TaskDiffView: ({
    workspaceId,
    fileRequest,
    hasBaseline,
    toolbar,
  }: {
    workspaceId: string;
    fileRequest?: { path: string };
    hasBaseline?: boolean;
    toolbar?: ReactNode;
  }) => (
    <section
      aria-label="Task diff"
      data-workspace-id={workspaceId}
      data-requested-path={fileRequest?.path ?? ""}
      data-has-baseline={String(hasBaseline ?? false)}
    >
      <header data-diff-toolbar>{toolbar}</header>
    </section>
  ),
}));

vi.mock("../files/workspace-review-files-panel", () => ({
  WorkspaceReviewFilesPanel: ({
    fileRequest,
    projectId,
    taskId,
    toolbar,
  }: {
    projectId: string;
    taskId?: string;
    fileRequest?: { path: string; line?: number; endLine?: number };
    toolbar?: ReactNode;
  }) => (
    <section
      aria-label="Files panel"
      data-requested-path={fileRequest?.path}
      data-range={fileRequest && `${fileRequest.line}-${fileRequest.endLine}`}
      data-project-id={projectId}
      data-task-id={taskId ?? ""}
    >
      {toolbar}
    </section>
  ),
}));

const GRAPH = JSON.stringify({
  nodes: [
    {
      id: "start",
      type: "workflow",
      position: { x: 0, y: 0 },
      data: { kind: "start", title: "开始", description: "" },
    },
  ],
  edges: [],
  viewport: { x: 32, y: 32, zoom: 1 },
  description: "",
});

const GRAPH_WITH_START_INPUT = JSON.stringify({
  nodes: [
    {
      id: "start",
      type: "workflow",
      position: { x: 0, y: 0 },
      data: {
        kind: "start",
        title: "开始",
        description: "",
        inputVariables: [
          {
            name: "topic",
            displayName: "输入主题",
            valueType: "string",
            maxLength: 40,
          },
        ],
      },
    },
  ],
  edges: [],
  viewport: { x: 32, y: 32, zoom: 1 },
  description: "",
});

/** Seeds project + workflow + Workspace-owned run so the workspace can load its actions. */
function seedRun(graph = GRAPH) {
  const state = createFixtureState();
  state.projects = [{ id: "p1", name: "Demo" }];
  state.workflows = [
    {
      workflow: {
        id: "workflow-a",
        namespace: "local",
        name: "审查流程",
        publishedSnapshotId: "snap-1",
        createdAt: 1n,
        updatedAt: 1n,
      },
      draft: {
        id: "draft-1",
        workflowId: "workflow-a",
        version: "draft",
        graph,
        createdAt: 1n,
        updatedAt: 1n,
      },
      published: [
        {
          id: "snap-1",
          workflowId: "workflow-a",
          version: "v1",
          graph,
          createdAt: 1n,
          updatedAt: null,
        },
      ],
    },
  ];
  state.workflowRuns = [
    {
      id: "run-1",
      projectId: "p1",
      workflowId: "workflow-a",
      snapshotId: "snap-1",
      version: "v1",
      name: "审查流程 1",
      status: "pending",
      workspaceId: "workspace-run-1",
      createdAt: 1n,
      updatedAt: 1n,
    },
  ];
  return state;
}

describe("WorkflowRunWorkspace", () => {
  beforeEach(() => {
    useComposerInputStore.getState().reset();
    useReviewStore.setState({ byContext: {} });
    useRollbackRecoveryStore.setState({ recoveries: {} });
    useWorkspaceSelectionStore.setState({
      selection: {
        projectId: "p1",
        taskId: null,
        sessionId: null,
        workflowRunId: "run-1",
        draftId: null,
      },
    });
    useLocationActionsStore.setState({ defaultTarget: "explorer" });
  });

  it("loads a malformed frozen snapshot, opens its stage, and analyzes the original source", async () => {
    const graph = JSON.stringify({
      nodes: [
        {
          id: "start",
          data: { kind: "start", title: "Imported start", description: "" },
        },
        {
          id: "agent",
          data: {
            kind: "agent",
            title: "Imported agent",
            description: "",
            agentConfig: {
              schemaVersion: 3,
              prompt: "Imported prompt",
              skills: [null],
              mcps: {},
            },
          },
        },
      ],
      edges: [null, { source: "start", target: "agent" }],
    });
    const state = seedRun(graph);
    const analyzedGraphs: string[] = [];
    const handlers: TestHandlers = {
      ...createFixtureHandlers(state),
      analyzeWorkflow: ({ graph }) => {
        analyzedGraphs.push(graph);
        return { unusedNodeIds: [], unrecognizedNodes: [] };
      },
    };
    const client = createTestClient(handlers);
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const user = userEvent.setup();
    const platform = createStubPlatform();
    const view = render(
      <PlatformProvider adapter={platform}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );
    await user.click(await screen.findByLabelText(/Imported agent:/));
    expect(
      (await screen.findAllByText("Imported prompt")).length,
    ).toBeGreaterThan(0);
    await waitFor(() => expect(analyzedGraphs).toContain(graph));
    expect(state.workflows[0].published[0].graph).toBe(graph);
    expect(state.workflows[0].draft.graph).toBe(graph);
    view.unmount();
    runtime.dispose();
  });

  it("opens the node a reminder asked for on the stage, once, and stages it only in Theater", async () => {
    const graph = JSON.stringify({
      nodes: [
        {
          id: "start",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: { kind: "start", title: "Start here", description: "" },
        },
        {
          id: "review",
          type: "workflow",
          position: { x: 200, y: 0 },
          data: {
            kind: "agent",
            title: "Code review",
            description: "",
            agentConfig: {
              schemaVersion: 3,
              prompt: "Review prompt",
              skills: [],
              mcps: {},
            },
          },
        },
      ],
      edges: [{ id: "edge", source: "start", target: "review" }],
      viewport: { x: 0, y: 0, zoom: 1 },
      description: "",
    });
    const state = seedRun(graph);
    // A finished run primes the overview; the request must still open the stage.
    state.workflowRuns[0].status = "succeeded";
    const client = createTestClient(createFixtureHandlers(state));
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    useRunNodeFocusStore.getState().requestFocus("run-1", "review", null);

    const view = render(
      <PlatformProvider adapter={createStubPlatform()}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    expect(
      await screen.findByRole("heading", { name: "Code review" }),
    ).toBeVisible();
    await waitFor(() =>
      expect(useRunNodeFocusStore.getState().request).toBeNull(),
    );
    // The staged node is what a reminder for that node treats as "already looking".
    const stagedInTheater = useRunNodeFocusStore.getState().staged;
    await userEvent.setup().keyboard("{Escape}");
    await waitFor(() =>
      expect(useRunNodeFocusStore.getState().staged).toBeNull(),
    );
    view.unmount();
    runtime.dispose();

    expect(stagedInTheater).toEqual({
      runId: "run-1",
      nodeId: "review",
      roundId: null,
    });
  });

  async function checkIterationReminderFocus(runStatus: "failed" | "running") {
    const graph = JSON.stringify({
      nodes: [
        {
          id: "iter",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: {
            kind: "iteration",
            title: "Each file",
            description: "",
            iterationConfig: {
              iteratorSelector: ["start", "items"],
              collectSelector: ["fix", "output"],
              errorStrategy: "fail",
              maxIterations: 10,
            },
          },
        },
        {
          id: "fix",
          type: "workflow",
          parentId: "iter",
          position: { x: 40, y: 160 },
          data: { kind: "agent", title: "Fix file", description: "" },
        },
      ],
      edges: [],
      viewport: { x: 0, y: 0, zoom: 1 },
      description: "",
    });
    const state = seedRun(graph);
    state.workflowRuns[0].status = runStatus;
    const baseHandlers = createFixtureHandlers(state);
    const row = (
      id: string,
      nodeId: string,
      nodeType: string,
      iteration: number | null,
    ) => ({
      id,
      runId: "run-1",
      scopeId: "root",
      nodeId,
      nodeType,
      status:
        runStatus === "running" && (nodeType === "iteration" || iteration === 2)
          ? ("running" as const)
          : ("failed" as const),
      iteration,
      sessionId: null,
      input: null,
      output: null,
      error: null,
      payload: null,
      startedAt: 1n,
      finishedAt: 2n,
      createdAt: 1n,
      updatedAt: 2n,
    });
    const client = createTestClient({
      ...baseHandlers,
      getWorkflowRun: async (request) => ({
        ...(await baseHandlers.getWorkflowRun!(request)),
        nodes: [
          row("iter-run", "iter", "iteration", null),
          ...[0, 1, 2].map((round) =>
            row(`fix-run-${round}`, "fix", "agent", round),
          ),
        ],
      }),
    });
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const focus = useRunNodeFocusStore.getState();
    focus.requestFocus(
      "run-1",
      "fix",
      { kind: "iteration", iteration: 1 },
      "fix-run-1",
    );
    const view = render(
      <PlatformProvider adapter={createStubPlatform()}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    // Without the request the stage would follow the latest of the three rounds.
    expect(
      await screen.findByRole("button", {
        name: appI18n.t("workflowRun.theater.selectRound"),
      }),
    ).toHaveTextContent(
      appI18n.t("workflowRun.theater.roundPosition", { round: 2, total: 3 }),
    );
    expect(useRunNodeFocusStore.getState().staged).toEqual({
      runId: "run-1",
      nodeId: "fix",
      roundId: null,
    });

    // The same view is asked again while open: another round, then the run's result.
    act(() =>
      focus.requestFocus("run-1", "fix", { kind: "iteration", iteration: 0 }),
    );
    await waitFor(() =>
      expect(
        screen.getByRole("button", {
          name: appI18n.t("workflowRun.theater.selectRound"),
        }),
      ).toHaveTextContent(
        appI18n.t("workflowRun.theater.roundPosition", {
          round: 1,
          total: 3,
        }),
      ),
    );
    // The request is done once its round is shown, so a round picked afterwards stays.
    await userEvent.setup().click(
      screen.getByRole("button", {
        name: appI18n.t("workflowRun.theater.nextRound"),
      }),
    );
    expect(
      screen.getByRole("button", {
        name: appI18n.t("workflowRun.theater.selectRound"),
      }),
    ).toHaveTextContent(
      appI18n.t("workflowRun.theater.roundPosition", { round: 2, total: 3 }),
    );
    // A reminder whose execution was replaced names no round: the member's latest one, not the
    // round still picked on the open stage.
    act(() => focus.requestFocus("run-1", "fix", null));
    await waitFor(() =>
      expect(
        screen.getByRole("button", {
          name: appI18n.t("workflowRun.theater.selectRound"),
        }),
      ).toHaveTextContent(
        appI18n.t("workflowRun.theater.roundPosition", {
          round: 3,
          total: 3,
        }),
      ),
    );
    // The notification click resolved an older attempt at this same item, but the run
    // page only received its replacement. Do not expose the replacement's actions.
    act(() =>
      focus.requestFocus(
        "run-1",
        "fix",
        { kind: "iteration", iteration: 1 },
        "retired-fix-run-1",
      ),
    );
    if (runStatus === "failed") {
      expect(
        await screen.findByRole("heading", {
          name: appI18n.t("workflowRun.result.title.failed"),
        }),
      ).toBeVisible();
    } else {
      await waitFor(() =>
        expect(
          screen.getByRole("button", {
            name: appI18n.t("workflowRun.viewMode.overview"),
          }),
        ).toHaveAttribute("aria-pressed", "true"),
      );
    }
    await waitFor(() =>
      expect([
        useRunNodeFocusStore.getState().staged,
        useRunNodeFocusStore.getState().request,
      ]).toEqual([null, null]),
    );
    view.unmount();
    runtime.dispose();
  }

  it("opens an iteration reminder and falls back to a terminal result if its attempt is retired", async () => {
    await checkIterationReminderFocus("failed");
  });

  it("opens an iteration reminder and falls back to the live overview if its attempt is retired", async () => {
    await checkIterationReminderFocus("running");
  });

  it("opens the loop round a reminder asked for", async () => {
    const graph = JSON.stringify({
      nodes: [
        {
          id: "start",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: { kind: "start", title: "Start here", description: "" },
        },
        {
          id: "loop",
          type: "workflow",
          position: { x: 240, y: 0 },
          data: { kind: "loop", title: "Review loop", description: "" },
        },
        {
          id: "writer",
          type: "workflow",
          parentId: "loop",
          position: { x: 40, y: 80 },
          data: {
            kind: "agent",
            title: "Writer",
            description: "",
            containerId: "loop",
          },
        },
      ],
      edges: [{ id: "edge", source: "start", target: "loop" }],
      viewport: { x: 0, y: 0, zoom: 1 },
      description: "",
    });
    const state = seedRun(graph);
    state.workflowRuns[0].status = "running";
    const handlers = createFixtureHandlers(state);
    const nodeRun = (
      id: string,
      scopeId: string,
      nodeId: string,
      nodeType: string,
      status: "running" | "succeeded",
    ) => ({
      id,
      runId: "run-1",
      scopeId,
      nodeId,
      nodeType,
      status,
      iteration: null,
      sessionId: null,
      input: null,
      output: null,
      error: null,
      payload: null,
      startedAt: 1n,
      finishedAt: status === "succeeded" ? 2n : null,
      createdAt: 1n,
      updatedAt: 2n,
    });
    const round = (
      id: string,
      roundIndex: number,
      status: "running" | "succeeded",
    ) => ({
      id,
      runId: "run-1",
      parentLoopNodeRunId: "loop-run",
      roundIndex,
      status,
      createdAt: 1n,
      updatedAt: 2n,
    });
    const client = createTestClient({
      ...handlers,
      getWorkflowRun: async (request) => ({
        ...(await handlers.getWorkflowRun!(request)),
        scopes: [
          round("scope-1", 1, "succeeded"),
          round("scope-2", 2, "running"),
        ],
        nodes: [
          nodeRun("start-run", "root:run-1", "start", "start", "succeeded"),
          nodeRun("loop-run", "root:run-1", "loop", "loop", "running"),
          nodeRun("writer-1", "scope-1", "writer", "agent", "succeeded"),
          nodeRun("writer-2", "scope-2", "writer", "agent", "running"),
        ],
      }),
    });
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    // Without the requested round the stage would open the loop's first one.
    useRunNodeFocusStore
      .getState()
      .requestFocus("run-1", "writer", { kind: "loop", roundId: "scope-2" });

    const view = render(
      <PlatformProvider adapter={createStubPlatform()}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    await waitFor(() =>
      expect(useRunNodeFocusStore.getState().staged).toEqual({
        runId: "run-1",
        nodeId: "writer",
        roundId: "scope-2",
      }),
    );
    expect(
      screen.getByRole("button", { name: /^(?:第 2 轮|Round 2) ·/ }),
    ).toHaveAttribute("aria-pressed", "true");
    view.unmount();
    runtime.dispose();
  });

  it("opens persisted debug history from the run page after execution has started", async () => {
    const state = seedRun();
    state.workflowRuns[0].status = "succeeded";
    const history = vi.fn(async () => ({ entries: [] }));
    const client = createTestClient({
      ...createFixtureHandlers(state),
      getWorkflowDebugHistory: history,
    });
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const platform = createStubPlatform();
    const view = render(
      <PlatformProvider adapter={platform}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );
    const disclosure = await screen.findByText(
      /本次运行的调试历史|Debug history for this run/,
    );
    expect(history).not.toHaveBeenCalled();
    await userEvent.setup().click(disclosure);
    expect(
      await screen.findByText(
        /没有已受理的调试操作|No debug operations have been accepted/,
      ),
    ).toBeVisible();
    expect(history).toHaveBeenCalledTimes(1);
    view.unmount();
    runtime.dispose();
  });

  it("derives a project review context without baseline for non-task runs", async () => {
    const state = seedRun();
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const user = userEvent.setup();

    render(
      <PlatformProvider adapter={createStubPlatform()}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText("审查流程 1")).toBeInTheDocument();
    });
    const reviewControls = screen.getByRole("group", {
      name: /工作区审查面板|Workspace review panel/,
    });
    const changesButton = within(reviewControls).getByRole("button", {
      name: /^变更$|^Changes$/,
    });
    const filesButton = within(reviewControls).getByRole("button", {
      name: /^文件$|^Files$/,
    });
    expect(changesButton).toBeInTheDocument();
    expect(filesButton).toBeInTheDocument();
    expect(
      screen.queryByText(/本次运行的调试历史|Debug history for this run/),
    ).toBeNull();

    await user.click(changesButton);
    const diffPanel = screen.getByRole("region", { name: "Task diff" });
    expect(diffPanel).toHaveAttribute("data-workspace-id", "workspace-run-1");
    expect(diffPanel).toHaveAttribute("data-has-baseline", "false");

    await user.click(
      within(diffPanel).getByRole("button", { name: /^文件$|^Files$/ }),
    );
    const filesPanel = screen.getByRole("region", { name: "Files panel" });
    expect(filesPanel).toHaveAttribute("data-project-id", "p1");
    expect(filesPanel).toHaveAttribute("data-task-id", "");

    runtime.dispose();
  });

  it("derives a task review context with branch diff baseline when the run belongs to a Task workspace", async () => {
    const state = seedRun();
    state.workspaces.push({
      id: "workspace-task-1",
      projectId: "p1",
      kind: "isolated",
      lifecycle: "active",
      directory: { kind: "present", git: "repository" },
    });
    state.tasks.push({
      id: "task-1",
      projectId: "p1",
      workspaceId: "workspace-task-1",
      title: "Fix branch diff",
    });
    state.workflowRuns[0].workspaceId = "workspace-task-1";
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const user = userEvent.setup();

    render(
      <PlatformProvider adapter={createStubPlatform()}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText("审查流程 1")).toBeInTheDocument();
    });
    const reviewControls = await screen.findByRole("group", {
      name: /工作区审查面板|Workspace review panel/,
    });
    const changesButton = await within(reviewControls).findByRole("button", {
      name: /^变更$|^Changes$/,
    });
    await user.click(changesButton);

    await waitFor(() => {
      const diffPanel = screen.getByRole("region", { name: "Task diff" });
      expect(diffPanel).toHaveAttribute(
        "data-workspace-id",
        "workspace-task-1",
      );
      expect(diffPanel).toHaveAttribute("data-has-baseline", "true");
    });

    const diffPanel = screen.getByRole("region", { name: "Task diff" });
    await user.click(
      within(diffPanel).getByRole("button", { name: /^文件$|^Files$/ }),
    );
    const filesPanel = screen.getByRole("region", { name: "Files panel" });
    expect(filesPanel).toHaveAttribute("data-project-id", "p1");
    expect(filesPanel).toHaveAttribute("data-task-id", "task-1");

    runtime.dispose();
  });

  it("holds the loading gate until tasks settle so WorkspaceReviewLayout mounts once with the task context", async () => {
    const state = seedRun();
    state.workspaces.push({
      id: "workspace-task-1",
      projectId: "p1",
      kind: "isolated",
      lifecycle: "active",
      directory: { kind: "present", git: "repository" },
    });
    state.tasks.push({
      id: "task-1",
      projectId: "p1",
      workspaceId: "workspace-task-1",
      title: "Fix branch diff",
    });
    state.workflowRuns[0].workspaceId = "workspace-task-1";

    let resolveTasks!: (value: { tasks: typeof state.tasks }) => void;
    const tasksPromise = new Promise<{ tasks: typeof state.tasks }>(
      (resolve) => {
        resolveTasks = resolve;
      },
    );
    const baseHandlers = createFixtureHandlers(state);
    const client = createTestClient({
      ...baseHandlers,
      listTasks: async () => tasksPromise,
    });
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const user = userEvent.setup();

    const view = render(
      <PlatformProvider adapter={createStubPlatform()}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText("审查流程 1")).toBeInTheDocument();
    });
    // While tasks are still pending, stay on the loading spinner gate rather than
    // mounting WorkspaceReviewLayout with `none` (which would later remount the stage).
    expect(
      screen.queryByRole("group", {
        name: /工作区审查面板|Workspace review panel/,
      }),
    ).not.toBeInTheDocument();
    expect(screen.queryByLabelText(/开始/)).not.toBeInTheDocument();

    await act(async () => {
      resolveTasks({ tasks: [...state.tasks] });
      await Promise.resolve();
    });

    const changesButton = await screen.findByRole("button", {
      name: /^变更$|^Changes$/,
    });
    expect(screen.getByLabelText(/开始/)).toBeInTheDocument();
    await user.click(changesButton);
    await waitFor(() => {
      const diffPanel = screen.getByRole("region", { name: "Task diff" });
      expect(diffPanel).toHaveAttribute(
        "data-workspace-id",
        "workspace-task-1",
      );
      expect(diffPanel).toHaveAttribute("data-has-baseline", "true");
    });

    view.unmount();
    runtime.dispose();
  });

  it("falls back to a project review context when loading tasks fails", async () => {
    const state = seedRun();
    state.workspaces.push({
      id: "workspace-task-1",
      projectId: "p1",
      kind: "isolated",
      lifecycle: "active",
      directory: { kind: "present", git: "repository" },
    });
    state.workflowRuns[0].workspaceId = "workspace-task-1";

    const baseHandlers = createFixtureHandlers(state);
    const errorClient = createTestClient({
      ...baseHandlers,
      listTasks: async () => {
        throw new Error("tasks unavailable");
      },
    });
    const errorRuntime = createMemoryWorkflowRuntime();
    const ErrorWrapper = createHookWrapper(
      errorClient,
      createTestQueryClient(),
      createChatStore(errorClient.session),
      errorRuntime,
    );
    const user = userEvent.setup();

    const errorView = render(
      <PlatformProvider adapter={createStubPlatform()}>
        <ErrorWrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </ErrorWrapper>
      </PlatformProvider>,
    );

    const fallbackChangesButton = await screen.findByRole("button", {
      name: /^变更$|^Changes$/,
    });
    await user.click(fallbackChangesButton);
    await waitFor(() => {
      const diffPanel = screen.getByRole("region", { name: "Task diff" });
      expect(diffPanel).toHaveAttribute(
        "data-workspace-id",
        "workspace-task-1",
      );
      expect(diffPanel).toHaveAttribute("data-has-baseline", "false");
    });

    errorView.unmount();
    errorRuntime.dispose();
  });

  it("refreshes the run workspace diff when a workflow node session finishes a turn", async () => {
    const state = seedRun();
    state.workflowRuns[0].status = "running";
    const baseHandlers = createFixtureHandlers(state);
    const clientHandlers: TestHandlers = {
      ...baseHandlers,
      getWorkflowRun: async (req) => {
        const base = await baseHandlers.getWorkflowRun!(req);
        return {
          ...base,
          nodes: [
            {
              id: "node-run-1",
              runId: "run-1",
              scopeId: "root",
              nodeId: "agent-1",
              nodeType: "agent",
              status: "running",
              iteration: null,
              sessionId: "node-session-1",
              input: null,
              output: null,
              error: null,
              payload: null,
              startedAt: 1n,
              finishedAt: null,
              createdAt: 1n,
              updatedAt: 1n,
            },
          ],
        };
      },
    };
    const client = createTestClient(clientHandlers);
    const queryClient = createTestQueryClient();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    const makeNodeConversation = (isResponding: boolean) => ({
      configOptions: [],
      providerLost: false,
      modelChanges: [],
      historyNotices: [],
      turns: [],
      availableCommands: [],
      isLoaded: true,
      isLoading: false,
      isResponding,
      sessionTitle: null,
      sessionUpdatedAt: null,
      pendingPermissions: [],
      usage: {
        context: { status: "hidden" as const },
        lastTurnTokens: { status: "none" as const },
      },
      error: null,
    });
    const chatStore = createChatStore(client.session);
    chatStore.setState({
      conversations: {
        "node-session-1": makeNodeConversation(true),
      },
    });
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(client, queryClient, chatStore, runtime);

    const platform = createStubPlatform();
    const view = render(
      <PlatformProvider adapter={platform}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText("审查流程 1")).toBeInTheDocument();
    });

    act(() => {
      chatStore.setState({
        conversations: {
          "node-session-1": makeNodeConversation(false),
        },
      });
    });

    await waitFor(
      () => {
        expect(invalidate).toHaveBeenCalledWith({
          queryKey: diffKeys.workspaceDiffs("workspace-run-1"),
        });
        expect(invalidate).toHaveBeenCalledWith({
          queryKey: workspaceStatusKeys.workspaceStatus("workspace-run-1"),
        });
      },
      { timeout: 1500 },
    );

    view.unmount();
    runtime.dispose();
  });

  async function openNodeConversation(
    interactive: boolean,
    options: {
      checkout?: "isolated" | "task" | "failed";
      cwd?: Promise<string>;
    } = {},
  ) {
    const graphWithAgent = JSON.stringify({
      nodes: [
        {
          id: "start",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: { kind: "start", title: "开始", description: "" },
        },
        {
          id: "agent-1",
          type: "workflow",
          position: { x: 240, y: 0 },
          data: {
            kind: "agent",
            title: "编码节点",
            description: "",
            agentId: "claude-code",
            prompt: "edit file",
            agentConfig: { interactive },
          },
        },
      ],
      edges: [{ id: "e1", source: "start", target: "agent-1" }],
      viewport: { x: 32, y: 32, zoom: 1 },
      description: "",
    });
    const state = seedRun(graphWithAgent);
    state.workflowRuns[0].status = "running";
    state.workspaces.push({
      id: "workspace-run-1",
      projectId: "p1",
      kind: options.checkout ? "isolated" : "main",
      lifecycle: "active",
      directory: { kind: "present", git: "repository" },
    });
    if (options.checkout === "task")
      state.tasks.push({
        id: "task-1",
        projectId: "p1",
        workspaceId: "workspace-run-1",
        title: "Task",
      });
    const baseHandlers = createFixtureHandlers(state);
    const clientHandlers: TestHandlers = {
      ...baseHandlers,
      ...(options.checkout === "failed"
        ? {
            listTasks: async () => {
              throw new Error("tasks unavailable");
            },
          }
        : {}),
      listAgents: async () => ({ agents: [] }),
      getWorkflowRun: async (req) => {
        const base = await baseHandlers.getWorkflowRun!(req);
        return {
          ...base,
          nodes: [
            {
              id: "node-run-1",
              runId: "run-1",
              scopeId: "root",
              nodeId: "agent-1",
              nodeType: "agent",
              status: interactive ? "pending" : "running",
              iteration: null,
              sessionId: "node-session-diff",
              input: null,
              output: null,
              error: null,
              payload: null,
              startedAt: 1n,
              finishedAt: null,
              createdAt: 1n,
              updatedAt: 1n,
            },
          ],
        };
      },
    };
    const client = createTestClient(clientHandlers);
    const chatStore = createChatStore(client.session);
    chatStore.setState({
      conversations: {
        "node-session-diff": {
          configOptions: [],
          providerLost: false,
          modelChanges: [],
          historyNotices: [],
          turns: [
            {
              id: "turn-1",
              userMessage: {
                kind: "message",
                id: "m-1",
                role: "user",
                content: "update the file",
                createdAt: 1,
              },
              items: [
                {
                  kind: "toolCall",
                  id: "tc-1",
                  title: "Edit",
                  toolKind: "edit",
                  status: "completed",
                  content: [
                    {
                      type: "diff",
                      path: "src/edited.ts",
                      oldText: "old\n",
                      newText: "new\n",
                    },
                  ],
                  locations: [],
                  createdAt: 2,
                  updatedAt: 3,
                },
              ],
              status: "completed",
              stopReason: "end_turn",
              error: null,
              createdAt: 1,
            },
          ],
          availableCommands: [],
          isLoaded: true,
          isLoading: false,
          isResponding: false,
          sessionTitle: null,
          sessionUpdatedAt: null,
          pendingPermissions: [],
          usage: {
            context: { status: "hidden" as const },
            lastTurnTokens: { status: "none" as const },
          },
          error: null,
        },
      },
    });
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
      runtime,
    );
    const user = userEvent.setup();

    const platform = createStubPlatform();
    const reveal = vi.fn(async () => undefined);
    platform.locationActions.openDocument = reveal;
    platform.locationActions.resolveWorkspaceCwd = async (id) =>
      id === "workspace-run-1" ? (options.cwd ?? "/repo") : "/other";
    const view = render(
      <PlatformProvider adapter={platform}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText("审查流程 1")).toBeInTheDocument();
    });
    const openConversationButton = await screen.findByRole("button", {
      name: /查看节点会话|View node conversation/,
    });
    await user.click(openConversationButton);
    return { user, view, runtime, reveal };
  }

  async function clickNodeReference(user: ReturnType<typeof userEvent.setup>) {
    const editor = await screen.findByRole("textbox");
    act(() => editor.focus());
    await user.paste("```4:7:/repo/repo/src/main.rs\ntext\n```");
    await user.click(await screen.findByText("main.rs"));
  }

  it.each(["isolated", "failed"] as const)(
    "never opens a project copy when the run checkout is %s",
    async (checkout) => {
      const { user, view, runtime, reveal } = await openNodeConversation(true, {
        checkout,
      });
      await clickNodeReference(user);
      expect(reveal).toHaveBeenCalledWith("/repo/repo/src/main.rs", "explorer");
      expect(screen.queryByRole("region", { name: "Files panel" })).toBeNull();
      view.unmount();
      runtime.dispose();
    },
  );

  it("waits for the task checkout before routing the first click with its line range", async () => {
    let resolve!: (path: string) => void;
    const cwd = new Promise<string>((done) => {
      resolve = done;
    });
    const { user, view, runtime, reveal } = await openNodeConversation(true, {
      checkout: "task",
      cwd,
    });
    await clickNodeReference(user);
    expect(reveal).not.toHaveBeenCalled();
    expect(screen.queryByRole("region", { name: "Files panel" })).toBeNull();
    await act(async () => resolve("/repo"));
    const panel = await screen.findByRole("region", { name: "Files panel" });
    expect(panel).toHaveAttribute("data-task-id", "task-1");
    expect(panel).toHaveAttribute("data-requested-path", "repo/src/main.rs");
    expect(panel).toHaveAttribute("data-range", "4-7");
    expect(reveal).not.toHaveBeenCalled();
    view.unmount();
    runtime.dispose();
  });

  it("discards a pending click when the conversation changes", async () => {
    let resolve!: (path: string) => void;
    const cwd = new Promise<string>((done) => {
      resolve = done;
    });
    const { user, view, runtime, reveal } = await openNodeConversation(true, {
      cwd,
    });
    await clickNodeReference(user);
    const chip = screen.getByText("main.rs").closest("[data-composer-file]");
    expect(chip).toHaveAttribute("aria-busy", "true");
    expect(reveal).not.toHaveBeenCalled();
    act(() =>
      useWorkspaceSelectionStore
        .getState()
        .selectSession("other", "task-2", "p1"),
    );
    await waitFor(() => expect(chip).not.toBeInTheDocument());
    await act(async () => resolve("/other"));
    expect(screen.queryByRole("region", { name: "Files panel" })).toBeNull();
    expect(reveal).not.toHaveBeenCalled();
    view.unmount();
    runtime.dispose();
  });

  it("uses guarded reveal once if the checkout query fails after repeated clicks", async () => {
    let reject!: (error: Error) => void;
    const cwd = new Promise<string>((_, fail) => {
      reject = fail;
    });
    const { user, view, runtime, reveal } = await openNodeConversation(true, {
      cwd,
    });
    await clickNodeReference(user);
    await user.click(screen.getByText("main.rs"));
    expect(reveal).not.toHaveBeenCalled();
    await act(async () => reject(new Error("checkout unavailable")));
    await waitFor(() =>
      expect(reveal).toHaveBeenCalledWith("/repo/repo/src/main.rs", "explorer"),
    );
    expect(reveal).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("region", { name: "Files panel" })).toBeNull();
    view.unmount();
    runtime.dispose();
  });

  it("opens an absolute node composer reference in the run checkout at its cited lines", async () => {
    const { user, view, runtime, reveal } = await openNodeConversation(true);
    await clickNodeReference(user);
    expect(reveal).not.toHaveBeenCalled();
    const files = await screen.findByRole("region", { name: "Files panel" });
    expect(files).toHaveAttribute("data-requested-path", "repo/src/main.rs");
    expect(files).toHaveAttribute("data-range", "4-7");
    view.unmount();
    runtime.dispose();
  });

  it("keeps a sibling checkout outside the workflow Files panel", async () => {
    const { user, view, runtime, reveal } = await openNodeConversation(true);
    const editor = await screen.findByRole("textbox");
    act(() => editor.focus());
    await user.paste("```4:7:/repo-other/src/main.rs\ntext\n```");
    await user.click(await screen.findByText("main.rs"));
    expect(reveal).toHaveBeenCalledWith("/repo-other/src/main.rs", "explorer");
    expect(screen.queryByRole("region", { name: "Files panel" })).toBeNull();
    view.unmount();
    runtime.dispose();
  });

  it("opens TaskDiffView with the edited path when clicking a file in node conversation TurnDiffSummary", async () => {
    const { user, view, runtime } = await openNodeConversation(false);
    const editedFileButton = await screen.findByRole("button", {
      name: /src\/edited\.ts/,
    });
    await user.click(editedFileButton);

    const diffPanel = await screen.findByRole("region", { name: "Task diff" });
    expect(diffPanel).toHaveAttribute("data-workspace-id", "workspace-run-1");
    expect(diffPanel).toHaveAttribute("data-requested-path", "src/edited.ts");

    view.unmount();
    runtime.dispose();
  });

  it("refreshes workspace diff when a background node completes and reports deduplicated file count on the result act", async () => {
    const graphWithAgent = JSON.stringify({
      nodes: [
        {
          id: "start",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: { kind: "start", title: "开始", description: "" },
        },
        {
          id: "agent-1",
          type: "workflow",
          position: { x: 240, y: 0 },
          data: {
            kind: "agent",
            title: "编码节点",
            description: "",
            agentId: "claude-code",
            prompt: "edit file",
          },
        },
        {
          id: "agent-2",
          type: "workflow",
          position: { x: 480, y: 0 },
          data: {
            kind: "agent",
            title: "复核节点",
            description: "",
            agentId: "claude-code",
            prompt: "review file",
          },
        },
      ],
      edges: [
        { id: "e1", source: "start", target: "agent-1" },
        { id: "e2", source: "agent-1", target: "agent-2" },
      ],
      viewport: { x: 32, y: 32, zoom: 1 },
      description: "",
    });
    const state = seedRun(graphWithAgent);
    state.workflowRuns[0].status = "running";
    let nodeFinished = false;
    const baseHandlers = createFixtureHandlers(state);
    const clientHandlers: TestHandlers = {
      ...baseHandlers,
      getWorkflowRun: async (req) => {
        const base = await baseHandlers.getWorkflowRun!(req);
        return {
          ...base,
          run: {
            ...base.run,
            status: nodeFinished ? "succeeded" : "running",
          },
          nodes: [
            {
              id: "node-run-1",
              runId: "run-1",
              scopeId: "root",
              nodeId: "agent-1",
              nodeType: "agent",
              status: nodeFinished ? "succeeded" : "running",
              iteration: null,
              sessionId: null,
              input: null,
              output: null,
              error: null,
              payload: nodeFinished
                ? JSON.stringify({
                    file_changes: [
                      {
                        path: "src/a.ts",
                        additions: 3,
                        deletions: 1,
                      },
                      {
                        path: "worktrees/a/src/x.ts",
                        additions: 2,
                        deletions: 0,
                      },
                    ],
                  })
                : null,
              startedAt: 1n,
              finishedAt: nodeFinished ? 2n : null,
              createdAt: 1n,
              updatedAt: 1n,
            },
            {
              id: "node-run-2",
              runId: "run-1",
              scopeId: "root",
              nodeId: "agent-2",
              nodeType: "agent",
              status: nodeFinished ? "succeeded" : "pending",
              iteration: null,
              sessionId: null,
              input: null,
              output: null,
              error: null,
              payload: nodeFinished
                ? JSON.stringify({
                    file_changes: [
                      {
                        path: "src/a.ts",
                        additions: 1,
                        deletions: 0,
                      },
                      {
                        path: "worktrees/b/src/x.ts",
                        additions: 1,
                        deletions: 0,
                      },
                    ],
                  })
                : null,
              startedAt: nodeFinished ? 2n : null,
              finishedAt: nodeFinished ? 3n : null,
              createdAt: 1n,
              updatedAt: 1n,
            },
          ],
        };
      },
    };
    const client = createTestClient(clientHandlers);
    const queryClient = createTestQueryClient();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      queryClient,
      createChatStore(client.session),
      runtime,
    );

    const platform = createStubPlatform();
    const view = render(
      <PlatformProvider adapter={platform}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText("审查流程 1")).toBeInTheDocument();
      expect(queryClient.isFetching()).toBe(0);
    });
    await act(async () => {
      await Promise.resolve();
    });
    expect(invalidate).not.toHaveBeenCalledWith({
      queryKey: diffKeys.workspaceDiffs("workspace-run-1"),
    });

    nodeFinished = true;
    await act(async () => {
      await queryClient.invalidateQueries({
        queryKey: workflowRunKeys.detail("run-1"),
      });
    });

    await waitFor(() => {
      expect(invalidate).toHaveBeenCalledWith({
        queryKey: diffKeys.workspaceDiffs("workspace-run-1"),
      });
      expect(invalidate).toHaveBeenCalledWith({
        queryKey: workspaceStatusKeys.workspaceStatus("workspace-run-1"),
      });
    });

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: /^舞台$|^Theater$/ }));
    const fileChangesLabel = await screen.findByText(/文件改动|File changes/);
    expect(fileChangesLabel.parentElement).toHaveTextContent(
      /^(?:文件改动|File changes)\s*3$/,
    );

    view.unmount();
    runtime.dispose();
  });

  it("refreshes workspace diff on loop-body progress while the loop container stays running and counts deduplicated loop-round file changes", async () => {
    const loopGraph = JSON.stringify({
      nodes: [
        {
          id: "start",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: { kind: "start", title: "开始", description: "" },
        },
        {
          id: "loop-1",
          type: "workflow",
          position: { x: 240, y: 0 },
          data: { kind: "loop", title: "循环", description: "" },
        },
        {
          id: "child-agent",
          type: "workflow",
          parentId: "loop-1",
          position: { x: 40, y: 80 },
          data: {
            kind: "agent",
            title: "循环内节点",
            description: "",
            containerId: "loop-1",
          },
        },
      ],
      edges: [{ id: "e1", source: "start", target: "loop-1" }],
      viewport: { x: 32, y: 32, zoom: 1 },
      description: "",
    });
    const state = seedRun(loopGraph);
    state.workflowRuns[0].status = "running";
    let phase: "round0-running" | "round0-done" | "all-done" = "round0-running";
    const baseHandlers = createFixtureHandlers(state);
    const clientHandlers: TestHandlers = {
      ...baseHandlers,
      getWorkflowRun: async (req) => {
        const base = await baseHandlers.getWorkflowRun!(req);
        const scopes = [
          {
            id: "scope-1",
            runId: "run-1",
            parentLoopNodeRunId: "node-run-loop",
            roundIndex: 0,
            status:
              phase === "round0-running"
                ? ("running" as const)
                : ("succeeded" as const),
            createdAt: 10n,
            updatedAt: 20n,
          },
          ...(phase === "all-done"
            ? [
                {
                  id: "scope-2",
                  runId: "run-1",
                  parentLoopNodeRunId: "node-run-loop",
                  roundIndex: 1,
                  status: "succeeded" as const,
                  createdAt: 30n,
                  updatedAt: 40n,
                },
              ]
            : []),
        ];
        return {
          ...base,
          run: {
            ...base.run,
            status: phase === "all-done" ? "succeeded" : "running",
          },
          scopes,
          nodes: [
            {
              id: "node-run-start",
              runId: "run-1",
              scopeId: "root:run-1",
              nodeId: "start",
              nodeType: "start",
              status: "succeeded",
              iteration: null,
              sessionId: null,
              input: null,
              output: null,
              error: null,
              payload: null,
              startedAt: 1n,
              finishedAt: 2n,
              createdAt: 1n,
              updatedAt: 2n,
            },
            {
              id: "node-run-loop",
              runId: "run-1",
              scopeId: "root:run-1",
              nodeId: "loop-1",
              nodeType: "loop",
              status: phase === "all-done" ? "succeeded" : "running",
              iteration: null,
              sessionId: null,
              input: null,
              output: null,
              error: null,
              payload: null,
              startedAt: 2n,
              finishedAt: phase === "all-done" ? 40n : null,
              createdAt: 2n,
              updatedAt: 20n,
            },
            {
              id: "node-run-child-0",
              runId: "run-1",
              scopeId: "scope-1",
              nodeId: "child-agent",
              nodeType: "agent",
              status: phase === "round0-running" ? "running" : "succeeded",
              iteration: null,
              sessionId: null,
              input: null,
              output: null,
              error: null,
              payload:
                phase === "round0-running"
                  ? null
                  : JSON.stringify({
                      file_changes: [
                        { path: "src/shared.ts", additions: 2, deletions: 0 },
                        {
                          path: "worktrees/r0/src/only.ts",
                          additions: 1,
                          deletions: 0,
                        },
                      ],
                    }),
              startedAt: 10n,
              finishedAt: phase === "round0-running" ? null : 18n,
              createdAt: 10n,
              updatedAt: 18n,
            },
            ...(phase === "all-done"
              ? [
                  {
                    id: "node-run-child-1",
                    runId: "run-1",
                    scopeId: "scope-2",
                    nodeId: "child-agent",
                    nodeType: "agent",
                    status: "succeeded" as const,
                    iteration: null,
                    sessionId: null,
                    input: null,
                    output: null,
                    error: null,
                    payload: JSON.stringify({
                      file_changes: [
                        { path: "src/shared.ts", additions: 4, deletions: 1 },
                        {
                          path: "worktrees/r1/src/only.ts",
                          additions: 3,
                          deletions: 0,
                        },
                      ],
                    }),
                    startedAt: 30n,
                    finishedAt: 38n,
                    createdAt: 30n,
                    updatedAt: 38n,
                  },
                ]
              : []),
          ],
        };
      },
    };
    const client = createTestClient(clientHandlers);
    const queryClient = createTestQueryClient();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      queryClient,
      createChatStore(client.session),
      runtime,
    );

    const platform = createStubPlatform();
    const view = render(
      <PlatformProvider adapter={platform}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText("审查流程 1")).toBeInTheDocument();
      expect(queryClient.isFetching()).toBe(0);
    });
    await act(async () => {
      await Promise.resolve();
    });
    expect(invalidate).not.toHaveBeenCalledWith({
      queryKey: diffKeys.workspaceDiffs("workspace-run-1"),
    });

    // Loop body node finishes while loop container and run stay `running`.
    phase = "round0-done";
    await act(async () => {
      await queryClient.invalidateQueries({
        queryKey: workflowRunKeys.detail("run-1"),
      });
    });

    await waitFor(() => {
      expect(invalidate).toHaveBeenCalledWith({
        queryKey: diffKeys.workspaceDiffs("workspace-run-1"),
      });
    });

    // Second round completes and run succeeds.
    phase = "all-done";
    await act(async () => {
      await queryClient.invalidateQueries({
        queryKey: workflowRunKeys.detail("run-1"),
      });
    });

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: /^舞台$|^Theater$/ }));
    const fileChangesLabel = await screen.findByText(/文件改动|File changes/);
    expect(fileChangesLabel.parentElement).toHaveTextContent(
      /^(?:文件改动|File changes)\s*3$/,
    );

    view.unmount();
    runtime.dispose();
  });

  it("refreshes workspace diff and counts files from iteration roundStates across rounds", async () => {
    const iterationGraph = JSON.stringify({
      nodes: [
        {
          id: "start",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: {
            kind: "start",
            title: "开始",
            description: "",
            inputVariables: [{ name: "items", valueType: "array[object]" }],
          },
        },
        {
          id: "iter",
          type: "workflow",
          position: { x: 200, y: 0 },
          data: {
            kind: "iteration",
            title: "迭代",
            description: "",
            iterationConfig: {
              iteratorSelector: ["start", "items"],
              collectSelector: ["fix", "output"],
              errorStrategy: "continue",
              maxIterations: 10,
            },
          },
        },
        {
          id: "fix",
          type: "workflow",
          parentId: "iter",
          position: { x: 40, y: 160 },
          data: { kind: "agent", title: "修复", description: "" },
        },
      ],
      edges: [
        { id: "e1", source: "start", target: "iter" },
        { id: "e2", source: "iter", target: "fix" },
      ],
      viewport: { x: 0, y: 0, zoom: 1 },
      description: "",
    });
    const state = seedRun(iterationGraph);
    state.workflowRuns[0].status = "running";
    let round1Finished = false;
    const baseHandlers = createFixtureHandlers(state);
    const clientHandlers: TestHandlers = {
      ...baseHandlers,
      getWorkflowRun: async (req) => {
        const base = await baseHandlers.getWorkflowRun!(req);
        return {
          ...base,
          run: {
            ...base.run,
            status: round1Finished ? "succeeded" : "running",
          },
          nodes: [
            {
              id: "node-run-start",
              runId: "run-1",
              scopeId: "root",
              nodeId: "start",
              nodeType: "start",
              status: "succeeded",
              iteration: null,
              sessionId: null,
              input: null,
              output: null,
              error: null,
              payload: null,
              startedAt: 1n,
              finishedAt: 2n,
              createdAt: 1n,
              updatedAt: 2n,
            },
            {
              id: "node-run-iter",
              runId: "run-1",
              scopeId: "root",
              nodeId: "iter",
              nodeType: "iteration",
              status: round1Finished ? "succeeded" : "running",
              iteration: null,
              sessionId: null,
              input: null,
              output: null,
              error: null,
              payload: null,
              startedAt: 2n,
              finishedAt: round1Finished ? 10n : null,
              createdAt: 2n,
              updatedAt: 10n,
            },
            {
              id: "fix-round-0",
              runId: "run-1",
              scopeId: "root",
              nodeId: "fix",
              nodeType: "agent",
              status: "succeeded",
              iteration: 0,
              sessionId: null,
              input: null,
              output: null,
              error: null,
              payload: JSON.stringify({
                file_changes: [
                  { path: "src/r0.ts", additions: 2, deletions: 0 },
                  { path: "src/shared.ts", additions: 1, deletions: 0 },
                ],
              }),
              startedAt: 3n,
              finishedAt: 4n,
              createdAt: 3n,
              updatedAt: 4n,
            },
            {
              id: "fix-round-1",
              runId: "run-1",
              scopeId: "root",
              nodeId: "fix",
              nodeType: "agent",
              status: round1Finished ? "succeeded" : "running",
              iteration: 1,
              sessionId: null,
              input: null,
              output: null,
              error: null,
              payload: round1Finished
                ? JSON.stringify({
                    file_changes: [
                      { path: "src/shared.ts", additions: 3, deletions: 1 },
                      { path: "src/r1.ts", additions: 5, deletions: 0 },
                    ],
                  })
                : null,
              startedAt: 5n,
              finishedAt: round1Finished ? 9n : null,
              createdAt: 5n,
              updatedAt: 9n,
            },
          ],
        };
      },
    };
    const client = createTestClient(clientHandlers);
    const queryClient = createTestQueryClient();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      queryClient,
      createChatStore(client.session),
      runtime,
    );

    const platform = createStubPlatform();
    const view = render(
      <PlatformProvider adapter={platform}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText("审查流程 1")).toBeInTheDocument();
      expect(queryClient.isFetching()).toBe(0);
    });
    await act(async () => {
      await Promise.resolve();
    });
    expect(invalidate).not.toHaveBeenCalledWith({
      queryKey: diffKeys.workspaceDiffs("workspace-run-1"),
    });

    round1Finished = true;
    await act(async () => {
      await queryClient.invalidateQueries({
        queryKey: workflowRunKeys.detail("run-1"),
      });
    });

    await waitFor(() => {
      expect(invalidate).toHaveBeenCalledWith({
        queryKey: diffKeys.workspaceDiffs("workspace-run-1"),
      });
    });

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: /^舞台$|^Theater$/ }));
    const fileChangesLabel = await screen.findByText(/文件改动|File changes/);
    expect(fileChangesLabel.parentElement).toHaveTextContent(
      /^(?:文件改动|File changes)\s*3$/,
    );

    view.unmount();
    runtime.dispose();
  });

  it("skips diff refresh on delayed analysis, unchanged polls, and run switches, while refreshing on status-only and line-count-only changes", async () => {
    const graphWithUnused = JSON.stringify({
      nodes: [
        {
          id: "start",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: { kind: "start", title: "开始", description: "" },
        },
        {
          id: "agent-1",
          type: "workflow",
          position: { x: 240, y: 0 },
          data: { kind: "agent", title: "编码节点", description: "" },
        },
        {
          id: "unused-1",
          type: "workflow",
          position: { x: 480, y: 0 },
          data: { kind: "agent", title: "孤立节点", description: "" },
        },
      ],
      edges: [{ id: "e1", source: "start", target: "agent-1" }],
      viewport: { x: 32, y: 32, zoom: 1 },
      description: "",
    });
    const state = seedRun(graphWithUnused);
    state.workflowRuns[0].status = "running";
    state.workflowRuns.push({
      id: "run-2",
      projectId: "p1",
      workflowId: "workflow-a",
      snapshotId: "snap-1",
      version: "v1",
      name: "审查流程 2",
      status: "running",
      workspaceId: "workspace-run-2",
      createdAt: 2n,
      updatedAt: 2n,
    });
    let resolveAnalysis!: (value: {
      unusedNodeIds: string[];
      unrecognizedNodes: [];
    }) => void;
    const analysisPromise = new Promise<{
      unusedNodeIds: string[];
      unrecognizedNodes: [];
    }>((resolve) => {
      resolveAnalysis = resolve;
    });
    let nodeStatus: "running" | "failed" = "running";
    let additions = 1;
    let pollCount = 0;
    const baseHandlers = createFixtureHandlers(state);
    const clientHandlers: TestHandlers = {
      ...baseHandlers,
      analyzeWorkflow: async () => analysisPromise,
      getWorkflowRun: async (req) => {
        const base = await baseHandlers.getWorkflowRun!(req);
        if (req.runId === "run-1") {
          pollCount += 1;
        }
        return {
          ...base,
          nodes: [
            {
              id: `node-run-${req.runId}`,
              runId: req.runId,
              scopeId: "root",
              nodeId: "agent-1",
              nodeType: "agent",
              status: req.runId === "run-1" ? nodeStatus : "running",
              iteration: null,
              sessionId: null,
              input: null,
              output: null,
              error: null,
              payload:
                req.runId === "run-1"
                  ? JSON.stringify({
                      file_changes: [
                        { path: "src/a.ts", additions, deletions: 0 },
                      ],
                    })
                  : null,
              startedAt: 1n,
              finishedAt: null,
              createdAt: 1n,
              updatedAt: 1n,
            },
          ],
        };
      },
    };
    const client = createTestClient(clientHandlers);
    const queryClient = createTestQueryClient();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      queryClient,
      createChatStore(client.session),
      runtime,
    );

    const diffInvalidationCount = (wsId: string) =>
      invalidate.mock.calls.filter(([arg]) => {
        const key = (arg as { queryKey?: unknown } | undefined)?.queryKey;
        return (
          JSON.stringify(key) === JSON.stringify(diffKeys.workspaceDiffs(wsId))
        );
      }).length;

    const platform = createStubPlatform();
    const view = render(
      <PlatformProvider adapter={platform}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText("审查流程 1")).toBeInTheDocument();
      expect(pollCount).toBe(1);
    });

    // Delayed workflow analysis removes an unused node from executableRun;
    // signature uses fullRun so this must not trigger an extra diff refresh.
    await act(async () => {
      resolveAnalysis({ unusedNodeIds: ["unused-1"], unrecognizedNodes: [] });
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(queryClient.isFetching()).toBe(0);
    });
    expect(diffInvalidationCount("workspace-run-1")).toBe(0);

    // Repeated unchanged poll must not trigger a diff refresh.
    await act(async () => {
      await queryClient.invalidateQueries({
        queryKey: workflowRunKeys.detail("run-1"),
      });
    });
    await waitFor(() => {
      expect(pollCount).toBe(2);
      expect(queryClient.isFetching()).toBe(0);
    });
    expect(diffInvalidationCount("workspace-run-1")).toBe(0);

    // Status-only change (file_changes identical) triggers one refresh.
    nodeStatus = "failed";
    await act(async () => {
      await queryClient.invalidateQueries({
        queryKey: workflowRunKeys.detail("run-1"),
      });
    });
    await waitFor(() => {
      expect(diffInvalidationCount("workspace-run-1")).toBe(1);
    });

    // Line-count-only change (status and paths identical, additions 1 -> 4) triggers another refresh.
    additions = 4;
    await act(async () => {
      await queryClient.invalidateQueries({
        queryKey: workflowRunKeys.detail("run-1"),
      });
    });
    await waitFor(() => {
      expect(diffInvalidationCount("workspace-run-1")).toBe(2);
    });

    // Switching to another run must not fire a refresh on the new run's first load.
    view.rerender(
      <PlatformProvider adapter={platform}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-2" />
        </Wrapper>
      </PlatformProvider>,
    );
    await waitFor(() => {
      expect(screen.getByText("审查流程 2")).toBeInTheDocument();
      expect(queryClient.isFetching()).toBe(0);
    });
    await act(async () => {
      await Promise.resolve();
    });
    expect(diffInvalidationCount("workspace-run-2")).toBe(0);

    view.unmount();
    runtime.dispose();
  });

  it("opens the deployed Start input form before execution", async () => {
    const state = seedRun(GRAPH_WITH_START_INPUT);
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const user = userEvent.setup();

    render(
      <PlatformProvider adapter={createStubPlatform()}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    await user.click(await screen.findByRole("button", { name: /启动|Start/ }));
    expect(
      screen.getByRole("heading", { name: "审查流程 1" }),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("输入主题")).toHaveAttribute(
      "maxlength",
      "40",
    );

    runtime.dispose();
  });

  it("reopens the Start input form when running a terminal run again", async () => {
    const state = seedRun(GRAPH_WITH_START_INPUT);
    state.workflowRuns[0].status = "cancelled";
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const user = userEvent.setup();

    render(
      <PlatformProvider adapter={createStubPlatform()}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText("审查流程 1")).toBeInTheDocument();
    });

    await user.click(
      screen.getByRole("button", {
        name: /从头重新运行|Run again from start/,
      }),
    );
    expect(
      await screen.findByRole("heading", { name: "审查流程 1" }),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("输入主题")).toHaveAttribute(
      "maxlength",
      "40",
    );

    await user.click(screen.getByRole("button", { name: /取消|Cancel/ }));
    runtime.dispose();
  });

  it("exposes Desktop open-location actions against the run-task worktree", async () => {
    const state = seedRun();
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const user = userEvent.setup();
    const resolveWorkspaceCwd = vi.fn(async () => "/demo");
    const open = vi.fn(async () => undefined);
    const platform = {
      ...createStubPlatform(),
      locationActions: {
        resolveTaskCwd: async () => "",
        resolveWorkspaceCwd,
        open,
      },
    };

    render(
      <PlatformProvider adapter={platform}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText("审查流程 1")).toBeInTheDocument();
    });

    expect(
      screen.getByRole("group", { name: /打开位置|Open location/ }),
    ).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", {
        name: /用 文件管理器 打开|Open in File Manager/,
      }),
    );

    await waitFor(() => {
      expect(resolveWorkspaceCwd).toHaveBeenCalledWith("workspace-run-1");
    });
    expect(open).toHaveBeenCalledWith("explorer", "/demo");

    runtime.dispose();
  });

  it.each([
    ["pending", "startWorkflowRun", "start", /启动|Start/],
    [
      "cancelled",
      "restartWorkflowRun",
      "restart",
      /从头重新运行|Run again from start/,
    ],
  ] as const)(
    "confirms scripts before retrying a %s run",
    async (status, operation, intent, actionLabel) => {
      const state = seedRun();
      state.workflowRuns[0].status = status;
      const handlers = createFixtureHandlers(state);
      const attempt = vi
        .fn(handlers[operation]!)
        .mockRejectedValueOnce(scriptConfirmationRequired());
      const previewScripts = vi.fn<
        NonNullable<TestHandlers["previewWorkflowRunScriptConfirmation"]>
      >(async ({ runId }) => ({ ...PREVIEW_WITH_SCRIPTS, runId }));
      const confirmScripts = vi.fn(async () => ({ confirmedCount: 2 }));
      const client = createTestClient({
        ...handlers,
        [operation]: attempt,
        previewWorkflowRunScriptConfirmation: previewScripts,
        confirmWorkflowRunScripts: confirmScripts,
      });
      const runtime = createMemoryWorkflowRuntime();
      const Wrapper = createHookWrapper(
        client,
        createTestQueryClient(),
        createChatStore(client.session),
        runtime,
      );
      const user = userEvent.setup();
      render(
        <PlatformProvider adapter={createStubPlatform()}>
          <Wrapper>
            <WorkflowRunWorkspace runId="run-1" />
          </Wrapper>
        </PlatformProvider>,
      );

      await user.click(
        await screen.findByRole("button", { name: actionLabel }),
      );
      const start = await screen.findByRole("dialog");
      await user.click(
        within(start).getByRole("button", { name: /启动|Start/ }),
      );
      await user.click(
        await screen.findByRole("button", {
          name: /确认并继续运行|Confirm & Continue/,
        }),
      );
      await waitFor(() => expect(attempt).toHaveBeenCalledTimes(2));
      expect(previewScripts).toHaveBeenCalledExactlyOnceWith(
        { runId: "run-1", intent },
        undefined,
      );
      expect(confirmScripts).toHaveBeenCalledExactlyOnceWith(
        {
          runId: "run-1",
          intent,
          confirmations: [
            { nodeId: "s1", fingerprint: "fp-s1-abc" },
            { nodeId: "s2", fingerprint: "fp-s2-def" },
          ],
        },
        undefined,
      );
      expect(attempt.mock.calls[1]?.[0]).toEqual({ runId: "run-1" });
      runtime.dispose();
    },
  );

  it("keeps the workspace project selected when restarting a run", async () => {
    const state = seedRun();
    // "Run again" is only offered on terminal runs.
    state.workflowRuns[0].status = "cancelled";
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const user = userEvent.setup();

    render(
      <PlatformProvider adapter={createStubPlatform()}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText("审查流程 1")).toBeInTheDocument();
    });

    await user.click(
      screen.getByRole("button", {
        name: /从头重新运行|Run again from start/,
      }),
    );

    // "Run again" reuses the Start dialog so start parameters can be edited first.
    expect(
      await screen.findByRole("heading", { name: "审查流程 1" }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /启动|Start/ }));

    // Regression: the display run stubs projectId as "", and re-selecting with it
    // would poison the workspace selection, making the next chat surface target an empty
    // project root. Restart must keep the real project id.
    await waitFor(() => {
      expect(useWorkspaceSelectionStore.getState().selection.projectId).toBe(
        "p1",
      );
    });

    runtime.dispose();
  });

  it.each([
    {
      scenario: "backend-read-failed",
      skills: [],
    },
    {
      scenario: "catalog-unknown",
      skills: [
        {
          id: "old-local-uuid",
          namespace: "local",
          name: "review",
          description: "",
          source: { kind: "local" as const },
          availability: "unknown" as const,
        },
      ],
    },
    {
      scenario: "missing",
      skills: [],
    },
    {
      scenario: "different-local-id",
      skills: [
        {
          id: "new-local-uuid",
          namespace: "local",
          name: "review",
          description: "",
          source: { kind: "local" as const },
          availability: "available" as const,
        },
      ],
    },
    ...(["unavailable", "unknown"] as const).map((availability) => ({
      scenario: `portable-${availability}`,
      skills: [
        {
          id: "current-local-uuid",
          namespace: "local",
          name: "review",
          description: "",
          source: { kind: "local" as const },
          availability,
        },
      ],
    })),
    {
      scenario: "same-id-unavailable",
      skills: [
        {
          id: "old-local-uuid",
          namespace: "local",
          name: "review",
          description: "",
          source: { kind: "local" as const },
          availability: "unavailable" as const,
        },
      ],
    },
  ])(
    "explains a stale local Skill binding on restart when recovery is $scenario",
    async ({ scenario, skills }) => {
      const state = seedRun();
      state.workflowRuns[0].status = "cancelled";
      const handlers = createFixtureHandlers(state);
      const errorToast = vi.spyOn(toast, "error");
      let runtime: ReturnType<typeof createMemoryWorkflowRuntime> | undefined;
      try {
        const restart = vi.fn(async () => {
          throw new RemoteContractError(
            {
              requestId: "req-restart-skill",
              ...(scenario === "backend-read-failed"
                ? {
                    code: "workflow_local_skill_read_failed" as const,
                    params: {
                      nodeId: "agent-1",
                      nodeTitle: "评审节点",
                      localSkillName: "review",
                    },
                  }
                : {
                    code: "workflow_skill_not_found" as const,
                    params: {
                      nodeId: "agent-1",
                      nodeTitle: "评审节点",
                      skillId: scenario.startsWith("portable-")
                        ? "local:review"
                        : "old-local-uuid",
                      localSkillName: "review",
                    },
                  }),
            },
            "restartWorkflowRun",
          );
        });
        const client = createTestClient({
          ...handlers,
          restartWorkflowRun: restart,
          listSkills: async () => ({ skills, storageRootReachable: true }),
        });
        runtime = createMemoryWorkflowRuntime();
        const Wrapper = createHookWrapper(
          client,
          createTestQueryClient(),
          createChatStore(client.session),
          runtime,
        );
        const user = userEvent.setup();

        render(
          <PlatformProvider adapter={createStubPlatform()}>
            <Wrapper>
              <WorkflowRunWorkspace runId="run-1" />
            </Wrapper>
          </PlatformProvider>,
        );

        await waitFor(() => {
          expect(screen.getByText("审查流程 1")).toBeInTheDocument();
        });

        await user.click(
          screen.getByRole("button", {
            name: /从头重新运行|Run again from start/,
          }),
        );
        await screen.findByRole("heading", { name: "审查流程 1" });
        await user.click(screen.getByRole("button", { name: /启动|Start/ }));
        await waitFor(() =>
          expect(
            errorToast.mock.calls.some(([title]) => title === "重新运行失败。"),
          ).toBe(true),
        );

        const call = errorToast.mock.calls.find(
          ([title]) => title === "重新运行失败。",
        )!;
        const options = call[1] as
          { description?: string; action?: unknown } | undefined;
        const description = options?.description ?? "";
        expect(description).not.toMatch(/(?:old|current|new)-local-uuid/);
        if (
          scenario === "backend-read-failed" ||
          scenario === "catalog-unknown" ||
          scenario === "portable-unknown"
        ) {
          expect(description).toBe(
            "节点「评审节点」需要的本地 Skill「review」读取失败。请检查磁盘或权限，恢复读取后再重试。",
          );
          expect(description).not.toMatch(/重新导入|不可用|安装/);
        } else if (scenario === "different-local-id") {
          expect(description).toContain("review（本地）");
          expect(description).toContain(
            "当前运行冻结了旧的本地 Skill 绑定；即使已重新导入同名本地 Skill 也不会自动切换。请在编辑器中更新该节点后启动新运行。",
          );
        } else {
          expect(description).toContain("review（本地）");
          expect(description).toContain(
            "重新导入同名本地 Skill「review」后即可继续本次运行。",
          );
        }
        if (scenario === "different-local-id") {
          expect(options?.action).toEqual({
            label: "前往编辑器",
            onClick: expect.any(Function),
          });
        } else {
          expect(options?.action).toBeUndefined();
        }
      } finally {
        errorToast.mockRestore();
        runtime?.dispose();
      }
    },
  );

  it.each([
    { status: "failed" as const, offered: true },
    { status: "cancelled" as const, offered: true },
    { status: "succeeded" as const, offered: false },
    { status: "running" as const, offered: false },
    { status: "awaitingInput" as const, offered: false },
  ])(
    "offers resume from failure only for failed and cancelled runs ($status)",
    async ({ status, offered }) => {
      const state = seedRun();
      state.workflowRuns[0].status = status;
      const clientHandlers: TestHandlers = createFixtureHandlers(state);
      const client = createTestClient(clientHandlers);
      const runtime = createMemoryWorkflowRuntime();
      const Wrapper = createHookWrapper(
        client,
        createTestQueryClient(),
        createChatStore(client.session),
        runtime,
      );

      render(
        <PlatformProvider adapter={createStubPlatform()}>
          <Wrapper>
            <WorkflowRunWorkspace runId="run-1" />
          </Wrapper>
        </PlatformProvider>,
      );

      await waitFor(() => {
        expect(screen.getByText("审查流程 1")).toBeInTheDocument();
      });

      const resumeButton = screen.queryByRole("button", {
        name: /从失败处继续|Resume from failure/,
      });
      if (offered) {
        expect(resumeButton).toBeInTheDocument();
      } else {
        expect(resumeButton).not.toBeInTheDocument();
      }

      runtime.dispose();
    },
  );

  it("refreshes a terminal cancel fence and re-enables explicit actions", async ({
    onTestFinished,
  }) => {
    const { environmentManager, focusManager } =
      await import("@tanstack/react-query");
    const server = vi
      .spyOn(environmentManager, "isServer")
      .mockReturnValue(false);
    const focus = vi.spyOn(focusManager, "isFocused").mockReturnValue(true);
    onTestFinished(() => {
      server.mockRestore();
      focus.mockRestore();
    });
    const state = seedRun();
    state.workflowRuns[0].status = "cancelled";
    state.workflowRuns[0].cancelTeardown = "stopUnconfirmed";
    const handlers = createFixtureHandlers(state);
    const client = createTestClient(handlers);
    const runtime = createMemoryWorkflowRuntime();
    const queryClient = createTestQueryClient();
    const Wrapper = createHookWrapper(
      client,
      queryClient,
      createChatStore(client.session),
      runtime,
    );
    const view = render(
      <PlatformProvider adapter={createStubPlatform()}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );
    const message = appI18n.t(
      "errors.workflow_run_cancel_teardown_unconfirmed",
    );
    expect(await screen.findByText(message)).toBeInTheDocument();
    const resume = screen.getByRole("button", {
      name: /从失败处继续|Resume from failure/,
    });
    const restart = screen.getByRole("button", {
      name: /从头重新运行|Run again from start/,
    });
    expect(resume).toBeDisabled();
    expect(restart).toBeDisabled();

    // Simulate the authoritative run-detail projection after confirmed process exit.
    delete state.workflowRuns[0].cancelTeardown;
    await waitFor(
      () => {
        expect(screen.queryByText(message)).not.toBeInTheDocument();
        expect(resume).toBeEnabled();
        expect(restart).toBeEnabled();
      },
      { timeout: 5000 },
    );
    view.unmount();
    runtime.dispose();
  });

  it("invokes resumeFromFailure once for a failed run and keeps the run selected", async () => {
    const state = seedRun();
    state.workflowRuns[0].status = "failed";
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const resumeFromFailure = vi.fn(
      clientHandlers.resumeWorkflowRunFromFailure!,
    );
    clientHandlers.resumeWorkflowRunFromFailure = resumeFromFailure;
    const client = createTestClient(clientHandlers);
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const user = userEvent.setup();

    render(
      <PlatformProvider adapter={createStubPlatform()}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText("审查流程 1")).toBeInTheDocument();
    });

    await user.click(
      screen.getByRole("button", {
        name: /从失败处继续|Resume from failure/,
      }),
    );

    const dialog = await screen.findByRole("alertdialog");
    await waitFor(() => {
      expect(
        within(dialog).getByRole("button", {
          name: /从失败处继续|Resume from failure/,
        }),
      ).toBeEnabled();
    });
    await user.click(
      within(dialog).getByRole("button", {
        name: /从失败处继续|Resume from failure/,
      }),
    );

    await waitFor(() => {
      expect(resumeFromFailure).toHaveBeenCalledTimes(1);
    });
    expect(resumeFromFailure.mock.calls[0]?.[0]).toEqual({
      runId: "run-1",
      rollback: "keep",
    });
    expect(useWorkspaceSelectionStore.getState().selection.workflowRunId).toBe(
      "run-1",
    );

    runtime.dispose();
  });

  it("retains a recovery response arriving after the resume prompt is closed", async () => {
    const state = seedRun();
    state.workflowRuns[0].status = "failed";
    const handlers = createFixtureHandlers(state);
    let rejectResume: (cause: unknown) => void = () => {
      throw new Error("resume not started");
    };
    handlers.resumeWorkflowRunFromFailure = vi.fn(
      () =>
        new Promise<never>((_, reject) => {
          rejectResume = reject;
        }),
    );
    const client = createTestClient(handlers);
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const user = userEvent.setup();
    const view = render(
      <PlatformProvider adapter={createStubPlatform()}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );
    const button = await screen.findByRole("button", {
      name: /从失败处继续|Resume from failure/,
    });
    await waitFor(() => expect(button).toBeEnabled());
    await user.click(button);
    const resume = screen.getByRole("alertdialog");
    const confirm = within(resume).getByRole("button", {
      name: /从失败处继续|Resume from failure/,
    });
    await waitFor(() => expect(confirm).toBeEnabled());
    await user.click(confirm);
    await waitFor(() =>
      expect(handlers.resumeWorkflowRunFromFailure).toHaveBeenCalledTimes(1),
    );
    await user.click(
      within(resume).getByRole("button", { name: /取消|Cancel/ }),
    );
    await act(async () => {
      rejectResume(
        new RemoteContractError(
          {
            code: "internal_error",
            params: { preRollbackCheckpoint: "late-recovery-oid" },
            requestId: "550e8400-e29b-41d4-a716-446655440001",
          },
          null,
        ),
      );
    });
    expect(
      await screen.findByRole("button", {
        name: /恢复回滚前文件|Recover files/,
      }),
    ).toBeVisible();
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(
      useRollbackRecoveryStore.getState().recoveries["run-1"].checkpoint,
    ).toBe("late-recovery-oid");
    view.unmount();
    runtime.dispose();
  });

  it("clears a recovery notice when a resume succeeds after its prompt closes", async () => {
    const state = seedRun();
    state.workflowRuns[0].status = "failed";
    const handlers = createFixtureHandlers(state);
    const resumeWorkflow = handlers.resumeWorkflowRunFromFailure!;
    let finishResume: () => void = () => {
      throw new Error("resume not started");
    };
    handlers.resumeWorkflowRunFromFailure = vi.fn(async (request) => {
      await new Promise<void>((resolve) => {
        finishResume = resolve;
      });
      return resumeWorkflow(request);
    });
    act(() => {
      useRollbackRecoveryStore.getState().record("run-1", {
        checkpoint: "obsolete-recovery",
        error: "previous rollback failure",
      });
    });
    const client = createTestClient(handlers);
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const user = userEvent.setup();
    const view = render(
      <PlatformProvider adapter={createStubPlatform()}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );
    const button = await screen.findByRole("button", {
      name: /从失败处继续|Resume from failure/,
    });
    await waitFor(() => expect(button).toBeEnabled());
    await user.click(button);
    const resume = screen.getByRole("alertdialog");
    const confirm = within(resume).getByRole("button", {
      name: /从失败处继续|Resume from failure/,
    });
    await waitFor(() => expect(confirm).toBeEnabled());
    await user.click(confirm);
    await waitFor(() =>
      expect(handlers.resumeWorkflowRunFromFailure).toHaveBeenCalledTimes(1),
    );
    await user.click(
      within(resume).getByRole("button", { name: /取消|Cancel/ }),
    );
    // The closed dialog stays mounted during its exit transition. Resolve
    // the pending operation only once the prompt has actually gone away.
    await waitFor(() => expect(resume).not.toBeInTheDocument());
    await act(async () => {
      finishResume();
    });
    await waitFor(() =>
      expect(
        useRollbackRecoveryStore.getState().recoveries["run-1"],
      ).toBeUndefined(),
    );
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    view.unmount();
    runtime.dispose();
  });

  it("retains a rejected rollback recovery entry after closing and switching runs", async () => {
    const state = seedRun();
    state.workflowRuns[0].status = "failed";
    state.workflowRuns.push({
      ...state.workflowRuns[0],
      id: "run-2",
      name: "Other run",
      status: "succeeded",
    });
    useRollbackRecoveryStore.setState({ recoveries: {} });
    const handlers = createFixtureHandlers(state);
    handlers.resumeWorkflowRunFromFailure = vi.fn(async () => {
      throw new RemoteContractError(
        {
          code: "workflow_snapshot_incompatible_with_resume",
          params: {
            reason: "snapshot_resume_changed",
            preRollbackCheckpoint: "recovery-oid",
          },
          requestId: "550e8400-e29b-41d4-a716-446655440001",
        },
        null,
      );
    });
    const preview = vi.fn(async () => ({
      confirmation: "confirmation",
      changes: [{ path: "example.txt", operation: "restore" as const }],
    }));
    handlers.previewRollbackRecovery = preview;
    const restore = vi.fn(async () => ({
      preRestoreCheckpoint: "pre-restore-oid",
    }));
    handlers.restoreRollbackRecovery = restore;
    const client = createTestClient(handlers);
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const user = userEvent.setup();
    const platform = createStubPlatform();
    const surface = (runId: string) => (
      <PlatformProvider adapter={platform}>
        <Wrapper>
          <WorkflowRunWorkspace key={runId} runId={runId} />
        </Wrapper>
      </PlatformProvider>
    );
    const view = render(surface("run-1"));
    const button = await screen.findByRole("button", {
      name: /从失败处继续|Resume from failure/,
    });
    await waitFor(() => expect(button).toBeEnabled());
    await user.click(button);
    const resume = screen.getByRole("alertdialog");
    const confirm = within(resume).getByRole("button", {
      name: /从失败处继续|Resume from failure/,
    });
    await waitFor(() => expect(confirm).toBeEnabled());
    await user.click(confirm);
    expect(
      await screen.findByRole("heading", {
        name: /恢复回滚前的工作区|Recover the pre-rollback worktree/,
      }),
    ).toBeVisible();
    expect(preview).not.toHaveBeenCalled();
    await user.click(
      within(screen.getByRole("alertdialog")).getByRole("button", {
        name: /取消|Cancel/,
      }),
    );
    view.rerender(surface("run-2"));
    expect(await screen.findByText("Other run")).toBeVisible();
    expect(
      screen.queryByRole("button", { name: /恢复回滚前文件|Recover files/ }),
    ).not.toBeInTheDocument();
    view.rerender(surface("run-1"));
    await user.click(
      await screen.findByRole("button", {
        name: /恢复回滚前文件|Recover files/,
      }),
    );
    await user.click(
      within(screen.getByRole("alertdialog")).getByRole("button", {
        name: /预览文件变更|Preview file changes/,
      }),
    );
    expect(await screen.findByText(/example.txt/)).toBeVisible();
    expect(preview).toHaveBeenCalledWith(
      { runId: "run-1", checkpoint: "recovery-oid" },
      undefined,
    );
    expect(restore).not.toHaveBeenCalled();
    view.unmount();
    useRollbackRecoveryStore.setState({ recoveries: {} });
    runtime.dispose();
  });

  it.each(["failed", "cancelled"] as const)(
    "keeps archived %s runs readable without previewing recovery or offering execution",
    async (status) => {
      const state = seedRun();
      state.workflowRuns[0].status = status;
      state.workflowRuns[0].workflowDeleted = true;
      const handlers = createFixtureHandlers(state);
      const preview = vi.fn();
      handlers.previewWorkflowRunResume = preview;
      const client = createTestClient(handlers);
      const runtime = createMemoryWorkflowRuntime();
      const Wrapper = createHookWrapper(
        client,
        createTestQueryClient(),
        createChatStore(client.session),
        runtime,
      );
      const view = render(
        <PlatformProvider adapter={createStubPlatform()}>
          <Wrapper>
            <WorkflowRunWorkspace runId="run-1" />
          </Wrapper>
        </PlatformProvider>,
      );

      expect(await screen.findByText("审查流程 1")).toBeInTheDocument();
      expect(
        screen.queryByRole("button", {
          name: /从失败处继续|Resume from failure/,
        }),
      ).not.toBeInTheDocument();
      expect(
        screen.queryByRole("button", {
          name: /从头重新运行|Run again from start/,
        }),
      ).not.toBeInTheDocument();
      expect(preview).not.toHaveBeenCalled();

      view.unmount();
      runtime.dispose();
    },
  );

  it("disables resume with an explanatory tooltip while preview.resumable is false", async () => {
    const state = seedRun();
    state.workflowRuns[0].status = "failed";
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    clientHandlers.previewWorkflowRunResume = vi.fn(async () => ({
      resumable: false,
      failedNodes: [],
      nodeFilesAvailable: false,
      nodeFilesUnavailableReason: "not_resumable",
      checkpointAvailable: false,
      checkpointUnavailableReason: "not_resumable",
      currentSnapshotId: "snap-1",
      currentSnapshotVersion: "v1",
      publishedSnapshotId: null,
      publishedSnapshotVersion: null,
      publishedSnapshotSwitchable: false,
      publishedSnapshotIncompatibleReason: null,
    }));
    const client = createTestClient(clientHandlers);
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const user = userEvent.setup();

    render(
      <PlatformProvider adapter={createStubPlatform()}>
        <Wrapper>
          <WorkflowRunWorkspace runId="run-1" />
        </Wrapper>
      </PlatformProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText("审查流程 1")).toBeInTheDocument();
    });
    const resumeButton = await screen.findByRole("button", {
      name: /从失败处继续|Resume from failure/,
    });
    await waitFor(() => {
      expect(resumeButton).toBeDisabled();
    });
    await user.hover(resumeButton);
    expect(await screen.findByText("当前运行不能续跑")).toBeInTheDocument();

    runtime.dispose();
  });
});
