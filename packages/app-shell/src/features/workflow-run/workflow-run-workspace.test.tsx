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
import { createWorkspaceMemory } from "../../test/memory/workspaces";
import {
  createWorkflowMemory,
  workflowHandlers,
} from "../../test/memory/workflows";
import {
  createWorkflowRunMemory,
  workflowRunHandlers,
} from "../../test/memory/workflow-runs";
import "../../i18n/i18n-instance";
import { createStubPlatform } from "../../test/stub-platform";
import { useLocationActionsStore } from "../../state/stores/location-actions-store";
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
    ...workflowHandlers(state),
    ...workflowRunHandlers(state),
  };
}

vi.mock("../diff/task-diff-view", () => ({
  TaskDiffView: ({
    workspaceId,
    fileRequest,
    toolbar,
  }: {
    workspaceId: string;
    fileRequest?: { path: string };
    toolbar?: ReactNode;
  }) => (
    <section
      aria-label="Task diff"
      data-workspace-id={workspaceId}
      data-requested-path={fileRequest?.path ?? ""}
    >
      <header data-diff-toolbar>{toolbar}</header>
    </section>
  ),
}));

vi.mock("../files/workspace-review-files-panel", () => ({
  WorkspaceReviewFilesPanel: ({ toolbar }: { toolbar?: ReactNode }) => (
    <section aria-label="Files panel">{toolbar}</section>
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
    const view = render(
      <PlatformProvider adapter={createStubPlatform()}>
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
    const view = render(
      <PlatformProvider adapter={createStubPlatform()}>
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

  it("exposes both Changes (Diff) and Files panels for the Workspace-owned review surface", async () => {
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
    expect(diffPanel).toBeInTheDocument();
    expect(diffPanel).toHaveAttribute("data-workspace-id", "workspace-run-1");

    await user.click(
      within(diffPanel).getByRole("button", { name: /^文件$|^Files$/ }),
    );
    expect(
      screen.getByRole("region", { name: "Files panel" }),
    ).toBeInTheDocument();

    runtime.dispose();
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

  it("opens TaskDiffView with the edited path when clicking a file in node conversation TurnDiffSummary", async () => {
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
      ],
      edges: [{ id: "e1", source: "start", target: "agent-1" }],
      viewport: { x: 32, y: 32, zoom: 1 },
      description: "",
    });
    const state = seedRun(graphWithAgent);
    state.workflowRuns[0].status = "running";
    const baseHandlers = createFixtureHandlers(state);
    const clientHandlers: TestHandlers = {
      ...baseHandlers,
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
              status: "running",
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
    const openConversationButton = await screen.findByRole("button", {
      name: /查看节点会话|View node conversation/,
    });
    await user.click(openConversationButton);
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
      ],
      edges: [{ id: "e1", source: "start", target: "agent-1" }],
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
                        path: "/data/worktrees/run-1/src/a.ts",
                        additions: 3,
                        deletions: 1,
                      },
                      {
                        path: "src/a.ts",
                        additions: 1,
                        deletions: 0,
                      },
                      {
                        path: "src/b.ts",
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
    expect(fileChangesLabel.parentElement).toHaveTextContent("2");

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

  it.each(["pending", "cancelled"] as const)(
    "confirms scripts before retrying a %s run",
    async (status) => {
      const state = seedRun();
      state.workflowRuns[0].status = status;
      const handlers = createFixtureHandlers(state);
      const operation =
        status === "pending" ? "startWorkflowRun" : "restartWorkflowRun";
      const attempt = vi
        .fn(handlers[operation]!)
        .mockRejectedValueOnce(scriptConfirmationRequired());
      const confirmScripts = vi.fn(async () => ({ confirmedCount: 2 }));
      const client = createTestClient({
        ...handlers,
        [operation]: attempt,
        previewWorkflowRunScriptConfirmation: async ({ runId }) => ({
          ...PREVIEW_WITH_SCRIPTS,
          runId,
        }),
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
        await screen.findByRole("button", {
          name:
            status === "pending"
              ? /启动|Start/
              : /从头重新运行|Run again from start/,
        }),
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
      expect(confirmScripts).toHaveBeenCalledExactlyOnceWith(
        {
          runId: "run-1",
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
