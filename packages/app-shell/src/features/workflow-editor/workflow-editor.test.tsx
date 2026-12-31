import { select } from "d3-selection";
import type { Skill } from "@ora/contracts";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
  type RenderResult,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ReactElement } from "react";
import { createChatStore } from "@ora/chat";
import { PlatformProvider } from "../../platform";
import {
  createMockWorkflow,
  createMockWorkflowVersions,
  createMockWorkflows,
  WORKFLOW_ITERATION_NODE_HEIGHT,
  WORKFLOW_ITERATION_NODE_WIDTH,
  WORKFLOW_NODE_INITIAL_HEIGHT,
  WORKFLOW_NODE_WIDTH,
  type DemoWorkflow,
  type WorkflowNodeData,
} from "@ora/workflow-mock";
import {
  parseWorkflowGraph,
  serializeWorkflowGraph,
  type WorkflowDefinitionEdge,
  type WorkflowDefinitionNode,
} from "@ora/workflow-runtime";
import { TooltipProvider, toast } from "@ora/ui";
import { appI18n } from "../../i18n/i18n-instance";
import { AppI18nProvider } from "../../i18n/i18n";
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
  createAgentRuntimeMemory,
  agentRuntimeHandlers,
} from "../../test/memory/agent-runtime";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import { createAgentMemory, agentHandlers } from "../../test/memory/agents";
import { createSkillMemory, skillHandlers } from "../../test/memory/skills";
import {
  createWorkflowMemory,
  workflowHandlers,
} from "../../test/memory/workflows";
import { renderHookWithClient } from "../../test/hook-harness";
import { createStubPlatform } from "../../test/stub-platform";
import { useUiStore } from "../../state/stores/ui-store";
import { leaveWorkflowEditor } from "../../state/stores/workflow-editor-leave";
import {
  useCreateWorkflow,
  useDeleteWorkflow,
} from "../../state/data/workflows";
import { workflowRunKeys } from "../../state/data/workflow-runs";
import { WorkflowEditor } from "./workflow-editor";
import { useSettingsStore } from "../../state/stores/settings-store";
import { WorkflowEditorList } from "./workflow-editor-list";
import { useWorkflowEditorStore } from "./workflow-editor-store";
import { workflowKeys } from "../../state/data/workflows";
import { AGENT_REF } from "../../test/agent-identity";
import { pluginKeys } from "../../state/data/plugins";
import { usePluginMutations } from "../../state/hooks/use-plugin-mutations";

/** State for this test surface; no unrelated domain fixtures are initialized. */
function createFixtureState() {
  return {
    ...createWorkspaceMemory(),
    ...createAgentRuntimeMemory(),
    ...createPluginMemory(),
    ...createAgentMemory(),
    ...createSkillMemory(),
    ...createWorkflowMemory(),
  };
}

type FixtureState = ReturnType<typeof createFixtureState>;

/** Explicit domain composition for the behaviors exercised by this test file. */
function createFixtureHandlers(state: FixtureState): TestHandlers {
  return {
    ...workspaceHandlers(state),
    ...agentRuntimeHandlers(state),
    ...pluginHandlers(state),
    ...agentHandlers(state),
    ...skillHandlers(state),
    ...workflowHandlers(state),
  };
}

/** Seeds the mock client with the demo workflows and their published versions. */
function seedDemoWorkflows(state: FixtureState): void {
  const locale =
    appI18n.resolvedLanguage === "en-US"
      ? ("en-US" as const)
      : ("zh-CN" as const);
  const demo = createMockWorkflows(locale);
  const versionsByWorkflow = createMockWorkflowVersions(demo);
  // Match the mock editor's default selection: open the code-review showcase first.
  demo.sort((a, b) =>
    a.id === "code-review" ? -1 : b.id === "code-review" ? 1 : 0,
  );
  state.workflows = demo.map((workflow) => {
    const now = BigInt(Date.parse(workflow.updatedAt));
    const record = {
      workflow: {
        id: workflow.id,
        namespace: "local",
        name: workflow.name,
        publishedSnapshotId: null as string | null,
        createdAt: now,
        updatedAt: now,
      },
      draft: {
        id: `snap-${workflow.id}`,
        workflowId: workflow.id,
        version: "draft",
        graph: serializeWorkflowGraph({
          nodes: workflow.nodes as unknown as WorkflowDefinitionNode[],
          edges: workflow.edges as unknown as WorkflowDefinitionEdge[],
          viewport: workflow.viewport,
          annotations: workflow.annotations ?? [],
          globalVariables: workflow.globalVariables ?? [],
          description: workflow.description,
        }),
        createdAt: now,
        updatedAt: now,
      },
      published: [] as {
        id: string;
        workflowId: string;
        version: string;
        graph: string;
        createdAt: bigint;
        updatedAt: bigint | null;
      }[],
    };
    (versionsByWorkflow[workflow.id] ?? []).forEach((version, index) => {
      record.published.push({
        id: `pub-${workflow.id}-${index}`,
        workflowId: workflow.id,
        version: version.version,
        graph: serializeWorkflowGraph({
          nodes: version.graph.nodes as unknown as WorkflowDefinitionNode[],
          edges: version.graph.edges as unknown as WorkflowDefinitionEdge[],
          viewport: version.graph.viewport ?? workflow.viewport,
          annotations: version.graph.annotations ?? [],
          globalVariables: version.graph.globalVariables ?? [],
          description: workflow.description,
        }),
        createdAt: BigInt(Date.parse(version.createdAt)),
        updatedAt: null,
      });
    });
    // Seed the newest published snapshot as the active run target (matches publish semantics).
    if (record.published.length > 0) {
      record.workflow.publishedSnapshotId = record.published[0].id;
    }
    return record;
  });
}

/** Titles of the toasts still on screen, ignoring the ones a test already dismissed. */
function activeToastTitles(): string[] {
  return toast
    .getToasts()
    .map((item) =>
      "title" in item && typeof item.title === "string" ? item.title : null,
    )
    .filter((title): title is string => title !== null);
}

/**
 * Fails when an ancestor before `boundary` would cut the element's own text off, which is how a
 * long name used to hide a status that rode along with it.
 */
function expectUnclipped(element: HTMLElement, boundary: HTMLElement): void {
  for (
    let ancestor = element.parentElement;
    ancestor !== null && ancestor !== boundary;
    ancestor = ancestor.parentElement
  ) {
    expect(ancestor.getAttribute("class") ?? "").not.toMatch(
      /truncate|line-clamp/,
    );
  }
}

/** Shell providers required by the workspace workflow editor (runtime + react-query). */
function renderEditor(
  ui?: ReactElement,
  state: FixtureState = createFixtureState(),
  configureHandlers?: (handlers: TestHandlers) => void,
  seedLibrary = true,
  queryClient = createTestQueryClient(),
): RenderResult {
  if (seedLibrary) {
    seedDemoWorkflows(state);
  }
  // Model discovery resolves a Workspace, so the inspector needs one to ask against.
  state.projects = [{ id: "p1", name: "Demo" }];
  // Live Agent/Skill catalogs consumed by the workflow inspector's selectors.
  state.agents = [
    {
      id: "ag-architect",
      namespace: "local",
      name: "Architect",
      description: "role",
    },
    {
      id: "ag-planner",
      namespace: "local",
      name: "Planner",
      description: "role",
    },
    {
      id: "ag-researcher",
      namespace: "local",
      name: "Researcher",
      description: "role",
    },
    {
      id: "ag-implementer",
      namespace: "local",
      name: "Implementer",
      description: "role",
    },
    {
      id: "ag-reviewer",
      namespace: "local",
      name: "Reviewer",
      description: "role",
    },
    {
      id: "ag-tester",
      namespace: "local",
      name: "Tester",
      description: "role",
    },
    {
      id: "ag-debugger",
      namespace: "local",
      name: "Debugger",
      description: "role",
    },
    {
      id: "ag-documentation",
      namespace: "local",
      name: "Documentation Agent",
      description: "role",
    },
  ];
  state.skills = [
    {
      id: "openspec-verify-change",
      namespace: "local",
      name: "openspec-verify-change",
      description: "skill",
      source: { kind: "local" } as const,
      availability: "available",
    },
    {
      id: "uuid-archive-change",
      namespace: "local",
      name: "openspec-archive-change",
      description: "skill",
      source: { kind: "local" } as const,
      availability: "available",
    },
    {
      id: "openspec-explore",
      namespace: "local",
      name: "openspec-explore",
      description: "skill",
      source: { kind: "local" } as const,
      availability: "available",
    },
    {
      id: "cdase:sfmea_review",
      namespace: "local",
      name: "cdase:sfmea_review",
      description: "skill",
      source: { kind: "local" } as const,
      availability: "available",
    },
    {
      id: "missing-skill",
      namespace: "local",
      name: "missing-skill",
      description: "skill",
      source: { kind: "local" } as const,
      availability: "unavailable",
    },
  ];
  // Plugin-owned model catalog consumed by the workflow inspector's model selector.
  state.configOptions = [
    {
      id: "model",
      name: "Model",
      category: "model",
      type: "select",
      currentValue: "opencode/big-pickle",
      options: [
        { value: "opencode/big-pickle", name: "Big Pickle" },
        { value: "opencode/small-pickle", name: "Small Pickle" },
        { value: "deepseek/deepseek-v4-pro", name: "deepseek/deepseek-v4-pro" },
      ],
    },
  ];
  const clientHandlers: TestHandlers = createFixtureHandlers(state);
  const client = createTestClient(clientHandlers);
  configureHandlers?.(clientHandlers);
  const Wrapper = createHookWrapper(
    client,
    queryClient,
    createChatStore(client.session),
  );
  return render(
    <Wrapper>
      <PlatformProvider adapter={createStubPlatform()}>
        <AppI18nProvider>
          <TooltipProvider>
            {ui ?? (
              <>
                <WorkflowEditorList />
                <WorkflowEditor />
              </>
            )}
          </TooltipProvider>
        </AppI18nProvider>
      </PlatformProvider>
    </Wrapper>,
  );
}

/** Mirrors WorkspaceView: the editor is mounted only while its pane flag is open. */
function EditorHost() {
  const open = useUiStore((state) => state.workflowEditorOpen);
  return open ? <WorkflowEditor /> : null;
}

/** Reads graph-space coordinates exposed by the React Flow node card. */
function nodeGraphPosition(label: string): { x: string; y: string } {
  const node = screen.getByLabelText(label);
  return {
    x: `${node.dataset.x}px`,
    y: `${node.dataset.y}px`,
  };
}

/** jsdom never runs layout, and d3 drag needs a window-scoped event view. */
function windowedMouseEvent(
  type: "mousedown" | "mousemove" | "mouseup",
  init: { button?: number; clientX: number; clientY: number },
): MouseEvent {
  const event = new MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    ...init,
  });
  Object.defineProperty(event, "view", { value: window });
  return event;
}

/**
 * Stubs React Flow node-wrapper offset sizes so `measured` reflects each card's
 * authored geometry: the iteration frame reports its rendered style size and
 * members report the standard card box. Other elements keep jsdom's zero layout.
 */
function stubNodeWrapperOffsetSize(): () => void {
  const sizeOf = (element: HTMLElement): { width: number; height: number } => {
    if (!element.hasAttribute("data-id")) {
      return { width: 0, height: 0 };
    }
    const frame = element.querySelector<HTMLElement>(
      "[data-workflow-iteration-frame]",
    );
    if (frame !== null) {
      return {
        width:
          Number.parseFloat(frame.style.width) || WORKFLOW_ITERATION_NODE_WIDTH,
        height:
          Number.parseFloat(frame.style.height) ||
          WORKFLOW_ITERATION_NODE_HEIGHT,
      };
    }
    return { width: WORKFLOW_NODE_WIDTH, height: WORKFLOW_NODE_INITIAL_HEIGHT };
  };
  // Capture jsdom's native descriptors up front: deleting the stub afterwards
  // would drop them entirely and leak `undefined` offset reads into later
  // tests sharing this worker (e.g. cmdk's deferred list measurement).
  const originalWidth = Object.getOwnPropertyDescriptor(
    HTMLElement.prototype,
    "offsetWidth",
  );
  const originalHeight = Object.getOwnPropertyDescriptor(
    HTMLElement.prototype,
    "offsetHeight",
  );
  Object.defineProperty(HTMLElement.prototype, "offsetWidth", {
    configurable: true,
    get() {
      return sizeOf(this as HTMLElement).width;
    },
  });
  Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
    configurable: true,
    get() {
      return sizeOf(this as HTMLElement).height;
    },
  });
  return () => {
    if (originalWidth !== undefined) {
      Object.defineProperty(
        HTMLElement.prototype,
        "offsetWidth",
        originalWidth,
      );
    }
    if (originalHeight !== undefined) {
      Object.defineProperty(
        HTMLElement.prototype,
        "offsetHeight",
        originalHeight,
      );
    }
  };
}

/** Seeds a dedicated iteration showcase workflow the editor can open directly. */
function seedIterationShowcase(
  state: FixtureState,
  id = "iteration-showcase",
  name = "迭代示例",
): void {
  const showcase: DemoWorkflow = {
    id,
    name,
    description: "验证迭代区域的编辑交互。",
    updatedAt: "2026-09-16T10:00:00+08:00",
    viewport: { x: 32, y: 32, zoom: 1 },
    nodes: [
      {
        id: "start",
        type: "workflow",
        deletable: false,
        position: { x: 72, y: 286 },
        data: {
          kind: "start",
          title: "开始",
          description: "接收任务",
          input: "提取输入。",
          inputVariables: [{ name: "条目", valueType: "array" }],
        },
      },
      {
        id: "iter",
        type: "workflow",
        position: { x: 240, y: 120 },
        initialWidth: WORKFLOW_ITERATION_NODE_WIDTH,
        initialHeight: WORKFLOW_ITERATION_NODE_HEIGHT,
        data: {
          kind: "iteration",
          title: "评审迭代",
          description: "",
          iterationConfig: {
            iteratorSelector: ["start", "条目"],
            collectSelector: ["member", "输出"],
            errorStrategy: "fail",
            maxIterations: 10,
          },
        },
      },
      {
        id: "member",
        type: "workflow",
        parentId: "iter",
        position: { x: 120, y: 100 },
        data: {
          kind: "agent",
          title: "评审成员",
          description: "",
        },
      },
    ],
    edges: [
      { id: "e-start-iter", source: "start", target: "iter", type: "workflow" },
      {
        id: "e-iter-entry",
        source: "iter",
        sourceHandle: "iteration-entry",
        target: "member",
        type: "workflow",
      },
    ],
  };
  const now = BigInt(Date.parse(showcase.updatedAt));
  state.workflows.push({
    workflow: {
      id: showcase.id,
      namespace: "local",
      name: showcase.name,
      publishedSnapshotId: null,
      createdAt: now,
      updatedAt: now,
    },
    draft: {
      id: `snap-${showcase.id}`,
      workflowId: showcase.id,
      version: "draft",
      graph: serializeWorkflowGraph({
        nodes: showcase.nodes as unknown as WorkflowDefinitionNode[],
        edges: showcase.edges as unknown as WorkflowDefinitionEdge[],
        viewport: showcase.viewport,
        annotations: [],
        globalVariables: [],
        description: showcase.description,
      }),
      createdAt: now,
      updatedAt: now,
    },
    published: [],
  });
}

/** Seeds a small workflow whose condition branch edge carries a sourceHandle. */
function seedConditionDragWorkflow(state: FixtureState): void {
  const showcase: DemoWorkflow = {
    id: "condition-drag",
    name: "条件拖拽",
    description: "验证条件节点拖拽中的分支边锚点。",
    updatedAt: "2026-10-08T10:00:00+08:00",
    viewport: { x: 32, y: 32, zoom: 1 },
    nodes: [
      {
        id: "start",
        type: "workflow",
        deletable: false,
        position: { x: 72, y: 286 },
        data: {
          kind: "start",
          title: "开始",
          description: "",
          input: "",
          inputVariables: [],
        },
      },
      {
        id: "gate",
        type: "workflow",
        position: { x: 356, y: 188 },
        initialWidth: 320,
        initialHeight: WORKFLOW_NODE_INITIAL_HEIGHT,
        data: {
          kind: "condition",
          title: "门禁",
          description: "",
          conditionBranches: [
            {
              conditions: [
                { variable: "改动类型", operator: "contains", value: "源代码" },
              ],
            },
          ],
        },
      },
      {
        id: "worker",
        type: "workflow",
        position: { x: 760, y: 188 },
        initialWidth: WORKFLOW_NODE_WIDTH,
        initialHeight: WORKFLOW_NODE_INITIAL_HEIGHT,
        data: {
          kind: "agent",
          title: "执行",
          description: "",
        },
      },
    ],
    edges: [
      { id: "e-start-gate", source: "start", target: "gate", type: "workflow" },
      {
        id: "e-gate-worker",
        source: "gate",
        sourceHandle: "case-1",
        target: "worker",
        type: "workflow",
      },
    ],
  };
  const now = BigInt(Date.parse(showcase.updatedAt));
  state.workflows.push({
    workflow: {
      id: showcase.id,
      namespace: "local",
      name: showcase.name,
      publishedSnapshotId: null,
      createdAt: now,
      updatedAt: now,
    },
    draft: {
      id: `snap-${showcase.id}`,
      workflowId: showcase.id,
      version: "draft",
      graph: serializeWorkflowGraph({
        nodes: showcase.nodes as unknown as WorkflowDefinitionNode[],
        edges: showcase.edges as unknown as WorkflowDefinitionEdge[],
        viewport: showcase.viewport,
        annotations: [],
        globalVariables: [],
        description: showcase.description,
      }),
      createdAt: now,
      updatedAt: now,
    },
    published: [],
  });
}

/** Locates the React Flow viewport transform used for pan/zoom assertions. */
function flowViewport(): HTMLElement | null {
  return document.querySelector(".react-flow__viewport");
}

/** Opens one workflow action menu. */
function openWorkflowActions(name: string): void {
  fireEvent.click(
    screen.getByRole("button", { name: `打开${name}的操作菜单` }),
  );
}

beforeEach(() => {
  useSettingsStore.getState().updateSettings({ agentCli: AGENT_REF.opencode });
});

afterEach(async () => {
  await act(async () => useSettingsStore.getState().resetSettings());
});

describe("WorkflowEditor", () => {
  it("reveals collapsed stage members only while their stage is selected", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedIterationShowcase(state);
    const draft = state.workflows[0]!.draft;
    const graph = parseWorkflowGraph(draft.graph);
    graph.nodes.find((node) => node.id === "iter")!.data.collapsed = true;
    draft.graph = serializeWorkflowGraph({
      ...graph,
      stageLayout: {
        stages: [{ id: "s", name: "Inner", color: "teal" }],
        byNode: { member: "s" },
      },
    });
    act(() => {
      useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
      useWorkflowEditorStore
        .getState()
        .setSelectedWorkflowId("iteration-showcase");
    });
    renderEditor(undefined, state, undefined, false);
    const button = await screen.findByTitle("Inner");
    const member = () =>
      document.querySelector('.react-flow__node[data-id="member"]');
    expect(member()).toBeNull();
    await user.click(button);
    await waitFor(() => expect(member()).toBeInTheDocument());
    await user.click(screen.getByTitle("折叠迭代区域"));
    await waitFor(() => expect(member()).toBeNull());
    expect(button).toHaveAttribute("aria-pressed", "true");
    await user.click(screen.getByTitle("展开迭代区域"));
    await waitFor(() => expect(member()).toBeInTheDocument());
    await user.click(screen.getByTitle("折叠迭代区域"));
    await waitFor(() => expect(member()).toBeNull());
    await user.click(button);
    expect(member()).toBeNull();
    await user.click(button);
    await waitFor(() => expect(member()).toBeInTheDocument());
    await user.click(button);
    await waitFor(() => expect(member()).toBeNull());
    await user.click(button);
    await user.click(screen.getByRole("button", { name: /返回|Back/ }));
    await waitFor(() =>
      expect(useUiStore.getState().workflowEditorOpen).toBe(false),
    );
    expect(
      parseWorkflowGraph(state.workflows[0]!.draft.graph).nodes.find(
        (node) => node.id === "iter",
      )?.data.collapsed,
    ).toBe(true);
  });

  it("preserves the authored collapsed flag through a forced save when leaving a temporarily revealed member", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedIterationShowcase(state);
    const draft = state.workflows[0]!.draft;
    const graph = parseWorkflowGraph(draft.graph);
    graph.nodes.find((node) => node.id === "iter")!.data.collapsed = true;
    draft.graph = serializeWorkflowGraph(graph);
    const persistedWrites = vi.fn();
    act(() => {
      useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
      useWorkflowEditorStore
        .getState()
        .setSelectedWorkflowId("iteration-showcase");
      useWorkflowEditorStore
        .getState()
        .requestNodeFocus("iteration-showcase", ["member"]);
    });
    renderEditor(
      undefined,
      state,
      (handlers) => {
        const persist = handlers.updateDraft!;
        handlers.updateDraft = async (request) => {
          persistedWrites(request);
          return persist(request);
        };
      },
      false,
    );
    const member = await screen.findByLabelText("Agent节点: 评审成员");
    await waitFor(() =>
      expect(member.closest(".react-flow__node")).toHaveClass("selected"),
    );
    expect(persistedWrites).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: /返回|Back/ }));
    await waitFor(() =>
      expect(useUiStore.getState().workflowEditorOpen).toBe(false),
    );
    expect(persistedWrites).toHaveBeenCalledTimes(1);
    const savedDraft = state.workflows.find(
      (record) => record.workflow.id === "iteration-showcase",
    )!.draft.graph;
    expect(
      parseWorkflowGraph(savedDraft).nodes.find((node) => node.id === "iter")
        ?.data.collapsed,
    ).toBe(true);
  });

  it("selects surviving ambiguity node IDs after loading the requested draft", async () => {
    const editor = useWorkflowEditorStore.getState();
    act(() => {
      editor.setSelectedWorkflowId("code-review");
      editor.requestNodeFocus("code-review", [
        "understand",
        "review",
        "deleted-node",
      ]);
    });
    renderEditor();
    const canvas = await screen.findByLabelText("工作流画布");
    await waitFor(() => {
      const selected = [
        ...canvas.querySelectorAll(".react-flow__node.selected"),
      ].map((node) => node.getAttribute("data-id"));
      expect(selected.sort()).toEqual(["review", "understand"]);
    });
  });
  beforeEach(() => {
    useWorkflowEditorStore.setState({
      selectedWorkflowId: null,
      nodeFocusRequest: null,
      managerError: null,
      actions: null,
      importedWorkflowIds: [],
    });
    useUiStore.setState({
      sidebarCollapsed: false,
      workflowEditorOpen: false,
    });
    Object.defineProperty(HTMLElement.prototype, "clientWidth", {
      configurable: true,
      get() {
        return 800;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      configurable: true,
      get() {
        return 600;
      },
    });
  });

  afterEach(async () => {
    Reflect.deleteProperty(document, "elementFromPoint");
    // The workflow tree is still mounted until Testing Library's cleanup hook runs,
    // so resetting the shared i18n instance must flush its subscriber updates first.
    await act(() => appI18n.changeLanguage("zh-CN"));
  });

  it("loads the mock graph without workflow execution controls in the editor", async () => {
    renderEditor();

    expect(screen.queryByText("还没有工作流")).not.toBeInTheDocument();
    expect(await screen.findByText("代码审查工作流")).toBeInTheDocument();
    expect(await screen.findByLabelText("工作流画布")).toBeInTheDocument();
    expect(screen.queryByText("还没有工作流")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("separator", {
        name: "调整工作流列表宽度；双击恢复默认宽度",
      }),
    ).not.toBeInTheDocument();
    expect(
      screen.getByRole("separator", {
        name: "调整节点配置宽度；双击恢复默认宽度",
      }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "部署到项目" }),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "导出" })).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "打开代码审查工作流的操作菜单" }),
    ).toHaveClass("opacity-100");
    expect(
      screen.queryByRole("button", { name: "测试运行" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: appI18n.t("chat.bindingRunIndex") }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", {
        name: appI18n.t("chat.sessionInformation"),
      }),
    ).not.toBeInTheDocument();
  });

  it("opens and edits an imported Agent with no executor and malformed bindings", async () => {
    const state = createFixtureState();
    const graph = JSON.stringify({
      nodes: [
        {
          id: "start",
          data: { kind: "start", title: "Start", description: "" },
        },
        {
          id: "agent",
          data: {
            kind: "agent",
            title: "Imported Agent",
            description: "",
            containerId: "absent",
            agentConfig: {
              schemaVersion: 3,
              prompt: "Imported prompt",
              skills: [null],
              mcps: {},
              roleId: null,
            },
          },
        },
      ],
      edges: [null, { source: "start", target: "agent" }],
    });
    state.workflows = [
      {
        workflow: {
          id: "imported",
          namespace: "local",
          name: "Imported workflow",
          publishedSnapshotId: null,
          createdAt: 1n,
          updatedAt: 1n,
        },
        draft: {
          id: "draft-imported",
          workflowId: "imported",
          version: "draft",
          graph,
          createdAt: 1n,
          updatedAt: 1n,
        },
        published: [],
      },
    ];
    const user = userEvent.setup();
    renderEditor(<WorkflowEditor />, state, undefined, false);
    const agent = await screen.findByLabelText("Agent节点: Imported Agent");
    await user.click(agent.closest(".react-flow__node") ?? agent);
    const prompt = await screen.findByLabelText("自定义 Prompt");
    expect(prompt).toHaveTextContent("Imported prompt");
    expect(screen.getByRole("button", { name: "角色" })).toHaveTextContent(
      "无角色",
    );
    await user.click(screen.getByRole("button", { name: "Agent" }));
    expect(
      await screen.findByLabelText("Agent节点: Agent 1"),
    ).toBeInTheDocument();
  });

  it("loads a draft with an unrenderable node kind by skipping that node", async () => {
    const state = createFixtureState();
    seedDemoWorkflows(state);
    // A workflow package ships its graph JSON verbatim, so a stored draft can carry a node
    // kind this Ora version has no renderer for. Loading it must keep the editor usable.
    const record = state.workflows.find(
      (candidate) => candidate.workflow.id === "code-review",
    );
    if (record === undefined) {
      throw new Error("the code-review fixture workflow is missing");
    }
    const graph = JSON.parse(record.draft.graph) as {
      nodes: Record<string, unknown>[];
      edges: unknown[];
    };
    const startNodeId = graph.nodes[0]?.id;
    if (typeof startNodeId !== "string") {
      throw new Error("the code-review fixture draft has no nodes");
    }
    graph.nodes.push({
      id: "route",
      type: "workflow",
      position: { x: 0, y: 0 },
      data: { kind: "router", title: "路由节点", description: "" },
    });
    graph.edges.push({
      id: "e-route",
      source: startNodeId,
      target: "route",
      type: "workflow",
    });
    record.draft.graph = JSON.stringify(graph);

    renderEditor(undefined, state, undefined, false);

    expect(await screen.findByLabelText("工作流画布")).toBeInTheDocument();
    expect(screen.queryByText("路由节点")).not.toBeInTheDocument();
    await waitFor(() => {
      expect(activeToastTitles()).toContain(
        "已跳过 1 个本版本无法渲染的节点（router）",
      );
    });
  });

  it("opens a null agentConfig for repair without filling in a local default", async () => {
    const state = createFixtureState();
    seedDemoWorkflows(state);
    // A workflow package ships its graph JSON verbatim, so a stored draft can carry
    // an explicit `null` agent config. Loading it must treat the node as unbound
    // instead of crashing while normalizing the graph.
    const record = state.workflows.find(
      (candidate) => candidate.workflow.id === "code-review",
    );
    if (record === undefined) {
      throw new Error("the code-review fixture workflow is missing");
    }
    const graph = JSON.parse(record.draft.graph) as {
      nodes: { id: string; data: { kind: string; agentConfig?: unknown } }[];
      edges: unknown[];
    };
    const agentNode = graph.nodes.find(
      (node) => node.id === "understand" && node.data.kind === "agent",
    );
    if (agentNode === undefined) {
      throw new Error("the code-review fixture draft has no agent node");
    }
    agentNode.data.agentConfig = null;
    record.draft.graph = JSON.stringify(graph);

    const user = userEvent.setup();
    renderEditor(undefined, state, undefined, false);

    const node = await screen.findByLabelText("Agent节点: 理解改动");
    expect(within(node).getByLabelText("配置参数")).toHaveTextContent(
      "请重新选择 Agent 和模型",
    );

    await user.click(node.closest(".react-flow__node") ?? node);
    expect(screen.getByLabelText("Agent 模型")).toHaveTextContent("请重新选择");
    expect(
      parseWorkflowGraph(record.draft.graph).nodes.find(
        (n) => n.id === agentNode.id,
      )?.data.agentConfig,
    ).toBeNull();
    expect(screen.getByRole("button", { name: "角色" })).toHaveTextContent(
      "无角色",
    );
  });

  it("presents backend-derived unused nodes while preserving them in saved documents", async () => {
    const user = userEvent.setup();
    const saved: string[] = [];
    let spareId = "";
    renderEditor(undefined, createFixtureState(), (handlers) => {
      handlers.analyzeWorkflow = ({ graph }) => {
        const document = JSON.parse(graph) as {
          nodes: Array<{ id: string; data: { kind: string } }>;
        };
        spareId =
          document.nodes.find((node) => node.data.kind === "agent")?.id ?? "";
        return {
          unusedNodeIds: spareId === "" ? [] : [spareId],
          unrecognizedNodes:
            spareId === "" ? [] : [{ nodeId: "weird", kind: "hologram" }],
        };
      };
      const update = handlers.updateDraft!;
      handlers.updateDraft = (request, options) => {
        saved.push(request.graph);
        return update(request, options);
      };
    });
    await screen.findByText("有 1 个节点未参与运行");
    expect(
      screen.getByText(/有 1 个节点的类型无法识别（hologram）/),
    ).toBeInTheDocument();
    expect(screen.getByText("未参与运行")).toHaveAttribute(
      "title",
      "此节点或所属容器未从作用域入口连通，不会参与运行。",
    );
    const name = screen.getByLabelText("工作流名称");
    await user.clear(name);
    await user.type(name, "保留备用节点");
    await waitFor(() => expect(saved.length).toBeGreaterThan(0));
    const document = JSON.parse(saved.at(-1)!) as {
      nodes: Array<{ id: string; data: Record<string, unknown> }>;
    };
    const spare = document.nodes.find((node) => node.id === spareId);
    expect(spare).toBeDefined();
    expect(spare!.data).not.toHaveProperty("unused");
    expect(spare!.data).not.toHaveProperty("unusedNodeIds");
  });

  it("previews and activates a mock published workflow version", async () => {
    const user = userEvent.setup();
    renderEditor();

    await screen.findByLabelText("工作流画布");
    expect(screen.getByText(/生效中 · /)).toBeInTheDocument();
    await user.click(screen.getByLabelText("版本历史"));
    expect(screen.getByText("当前草稿")).toBeInTheDocument();

    const versionButtons = screen.getAllByRole("button", {
      name: /已发布版本|生效中/,
    });
    // Seed marks the first published snapshot as active; pick a non-active one.
    const inactiveButton = versionButtons.find(
      (button) => !/生效中/.test(button.getAttribute("aria-label") ?? ""),
    );
    expect(inactiveButton).toBeDefined();
    await user.click(inactiveButton!);
    expect(
      await screen.findByRole("button", { name: "设为生效版本" }),
    ).toBeInTheDocument();
    expect(
      screen.getByText("预览 2026-08-01T09:30:00.000 · 只读"),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("工作流名称")).toBeDisabled();
    expect(
      screen.queryByLabelText("输出节点: 输出报告"),
    ).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "设为生效版本" }));
    await waitFor(() => {
      expect(
        screen.queryByLabelText("输出节点: 输出报告"),
      ).not.toBeInTheDocument();
      expect(screen.getByLabelText("工作流名称")).toBeEnabled();
    });
    expect(screen.queryByText(/预览 .* · 只读/)).not.toBeInTheDocument();
    expect(
      screen.getByText("生效中 · 2026-08-01T09:30:00.000"),
    ).toBeInTheDocument();

    await user.click(screen.getByLabelText("版本历史"));
    await waitFor(() => {
      expect(screen.getByText("生效中")).toBeInTheDocument();
    });
    // Active version preview offers a status hint, not a redundant activate action.
    const activePreview = screen.getByRole("button", {
      name: /2026-08-01T09:30:00\.000.*生效中/,
    });
    await user.click(activePreview);
    expect(
      screen.queryByRole("button", { name: "设为生效版本" }),
    ).not.toBeInTheDocument();
    expect(
      screen.getByText("这是当前生效的版本，运行工作流时会使用它。"),
    ).toBeInTheDocument();
    expect(
      screen.getByText("预览 2026-08-01T09:30:00.000 · 只读"),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "返回草稿" }));
    expect(screen.getByLabelText("工作流名称")).toBeEnabled();
    expect(screen.queryByText(/预览 .* · 只读/)).not.toBeInTheDocument();
  }, 15_000);

  it("opens the publish dialog from the draft row in version history", async () => {
    const user = userEvent.setup();
    renderEditor();

    await screen.findByLabelText("工作流画布");
    await user.click(screen.getByLabelText("版本历史"));
    await user.click(screen.getByRole("button", { name: "发布当前草稿" }));

    expect(
      await screen.findByRole("alertdialog", { name: "发布工作流" }),
    ).toBeInTheDocument();
  });

  it("zooms around the pointer with the mouse wheel", async () => {
    renderEditor();
    await screen.findByLabelText("工作流画布");
    const pane = document.querySelector(".react-flow__pane");
    expect(pane).not.toBeNull();

    expect(screen.getByText("100%")).toBeInTheDocument();
    fireEvent.wheel(pane!, { deltaY: -200, clientX: 240, clientY: 180 });

    await waitFor(() => {
      expect(screen.queryByText("100%")).not.toBeInTheDocument();
    });
  });

  it("releases D3 zoom listeners when the canvas is removed", async () => {
    const { unmount, container } = renderEditor();
    await screen.findByLabelText("工作流画布");
    const pane = container.querySelector(".react-flow__renderer")!;
    const overview = container.querySelector(".react-flow__minimap-svg")!;
    await waitFor(() => {
      expect(select(pane).on("wheel.zoom")).toBeTypeOf("function");
      expect(select(overview).on("wheel.zoom")).toBeTypeOf("function");
    });
    unmount();
    expect(select(pane).on("wheel.zoom")).toBeUndefined();
    expect(select(overview).on("wheel.zoom")).toBeUndefined();
  });

  it("releases minimap zoom listeners when deletion leaves only the start node", async () => {
    const state = createFixtureState();
    seedDemoWorkflows(state);
    const draft = state.workflows[0]!.draft;
    const graph = parseWorkflowGraph(draft.graph);
    draft.graph = serializeWorkflowGraph({
      ...graph,
      nodes: graph.nodes.filter((node) =>
        ["start", "understand"].includes(node.id),
      ),
      edges: graph.edges.filter((edge) => edge.target === "understand"),
    });
    const user = userEvent.setup();
    const { container } = renderEditor(undefined, state, undefined, false);
    const agent = await screen.findByLabelText("Agent节点: 理解改动");
    const overview = container.querySelector(".react-flow__minimap-svg")!;
    await waitFor(() =>
      expect(select(overview).on("wheel.zoom")).toBeTypeOf("function"),
    );
    await user.click(agent.closest(".react-flow__node") ?? agent);
    await user.click(screen.getByRole("button", { name: "删除理解改动" }));
    await waitFor(() => expect(overview).not.toBeInTheDocument());
    expect(select(overview).on("wheel.zoom")).toBeUndefined();
    expect(screen.getByLabelText("工作流画布")).toBeInTheDocument();
  });

  it("zooms the active canvas from the minimap after switching workflows", async () => {
    const { container } = renderEditor();
    await screen.findByLabelText("工作流画布");

    for (const name of ["发布准备检查", "代码审查工作流", "发布准备检查"]) {
      const previous = container.querySelector(".react-flow__minimap-svg");
      const label = (await screen.findAllByText(name)).find((element) =>
        element.closest("button"),
      );
      await userEvent.click(label!.closest("button")!);
      expect(await screen.findByDisplayValue(name)).toBeInTheDocument();
      await waitFor(() => {
        const overview = container.querySelector(".react-flow__minimap-svg");
        expect(overview).not.toBeNull();
        expect(overview).not.toBe(previous);
        expect(select(overview!).on("wheel.zoom")).toBeTypeOf("function");
      });

      const transform = flowViewport()?.style.transform;
      fireEvent.wheel(container.querySelector(".react-flow__minimap-svg")!, {
        deltaY: -120,
        clientX: 20,
        clientY: 20,
        cancelable: true,
      });
      expect(flowViewport()?.style.transform).not.toBe(transform);
    }
  });

  it("exposes canvas zoom controls and resets the React Flow viewport", async () => {
    const user = userEvent.setup();
    renderEditor();
    await screen.findByLabelText("工作流画布");
    // React Flow applies the initial viewport transform asynchronously after mount.
    await waitFor(() => {
      expect(flowViewport()?.style.transform).toContain("translate(32px,32px)");
    });

    expect(screen.getByText("100%")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "放大画布" }));
    await waitFor(() => {
      expect(screen.queryByText("100%")).not.toBeInTheDocument();
    });

    expect(
      screen.getByRole("button", { name: "显示完整工作流" }),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("工作流小地图")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "重置画布视图" }));
    await waitFor(() => {
      expect(screen.getByText("100%")).toBeInTheDocument();
      expect(flowViewport()?.style.transform).toContain("translate(32px,32px)");
    });
  });

  it("adds and edits annotations and switches between pointer and hand modes", async () => {
    const user = userEvent.setup();
    renderEditor();
    const canvas = await screen.findByLabelText("工作流画布");
    vi.spyOn(canvas, "getBoundingClientRect").mockReturnValue({
      ...canvas.getBoundingClientRect(),
      left: 0,
      top: 0,
      width: 800,
      height: 600,
      right: 800,
      bottom: 600,
    });

    const pointer = screen.getByRole("button", { name: "指针模式" });
    const hand = screen.getByRole("button", { name: "手型模式" });
    expect(pointer).toHaveAttribute("aria-pressed", "true");
    await user.click(hand);
    expect(hand).toHaveAttribute("aria-pressed", "true");
    expect(canvas.querySelector(".workflow-flow")).toHaveAttribute(
      "data-interaction-mode",
      "hand",
    );
    expect(
      screen.getByLabelText("Agent节点: 理解改动").closest(".react-flow__node"),
    ).toHaveClass("draggable");
    await user.click(pointer);

    const addAnnotation = screen.getByRole("button", { name: "添加注释" });
    const annotationIcon = addAnnotation.querySelector("svg");
    expect(annotationIcon).toHaveClass("size-5");
    await user.click(addAnnotation);
    const annotation = await screen.findByLabelText("注释内容");
    expect(annotation.closest(".nodrag")).toBeNull();
    expect(annotation.closest("[data-workflow-annotation-id]")).toHaveClass(
      "cursor-grab",
      "active:cursor-grabbing",
    );
    expect(annotation.closest(".react-flow__node")).toHaveStyle({ zIndex: 0 });
    expect(
      screen.getByLabelText("Agent节点: 理解改动").closest(".react-flow__node"),
    ).toHaveStyle({ zIndex: 1 });
    await user.click(annotation);
    const note = await screen.findByRole("textbox", { name: "注释内容" });
    fireEvent.change(note, { target: { value: "检查并行分支" } });
    await waitFor(() => {
      expect(screen.getByRole("textbox", { name: "注释内容" })).toHaveValue(
        "检查并行分支",
      );
    });
    await user.click(screen.getByRole("button", { name: "删除注释" }));
    await waitFor(() => {
      expect(
        screen.queryByRole("textbox", { name: "注释内容" }),
      ).not.toBeInTheDocument();
    });
  });

  it("does not pan from the panel-resize guard zones at canvas edges", async () => {
    renderEditor();
    const canvas = await screen.findByLabelText("工作流画布");
    vi.spyOn(canvas, "getBoundingClientRect").mockReturnValue({
      ...canvas.getBoundingClientRect(),
      left: 0,
      top: 0,
      width: 800,
      height: 600,
      right: 800,
      bottom: 600,
    });
    const viewport = flowViewport();
    const before = viewport?.style.transform;

    fireEvent.pointerDown(canvas, {
      button: 0,
      clientX: 6,
      clientY: 200,
      pointerId: 1,
      bubbles: true,
    });

    expect(viewport?.style.transform).toBe(before);
  });

  it("keeps workflow node positions under parent graph state", async () => {
    renderEditor();
    await screen.findByLabelText("开始节点: 开始");

    expect(nodeGraphPosition("开始节点: 开始")).toEqual({
      x: "72px",
      y: "286px",
    });
    expect(nodeGraphPosition("Agent节点: 理解改动")).toEqual({
      x: "356px",
      y: "188px",
    });
  });

  it("tracks the pointer live while dragging a node and commits once on drop", async () => {
    const user = userEvent.setup();
    renderEditor();
    const card = await screen.findByLabelText("Agent节点: 理解改动");
    const flowNode = card.closest<HTMLElement>(".react-flow__node");
    expect(flowNode).not.toBeNull();
    expect(nodeGraphPosition("Agent节点: 理解改动")).toEqual({
      x: "356px",
      y: "188px",
    });

    await act(async () => {
      flowNode!.dispatchEvent(
        windowedMouseEvent("mousedown", {
          button: 0,
          clientX: 400,
          clientY: 250,
        }),
      );
    });
    // The first move starts the gesture and re-snaps the card to the grid.
    // Mid-gesture the card must already track the pointer, before any drop
    // commit reaches editor state.
    await act(async () => {
      window.dispatchEvent(
        windowedMouseEvent("mousemove", {
          button: 0,
          clientX: 410,
          clientY: 255,
        }),
      );
    });
    expect(nodeGraphPosition("Agent节点: 理解改动")).toEqual({
      x: "360px",
      y: "180px",
    });
    // Zoom 1 keeps screen deltas 1:1 in graph space; positions snap to 20px.
    await act(async () => {
      window.dispatchEvent(
        windowedMouseEvent("mousemove", {
          button: 0,
          clientX: 510,
          clientY: 315,
        }),
      );
    });
    expect(nodeGraphPosition("Agent节点: 理解改动")).toEqual({
      x: "460px",
      y: "240px",
    });

    await act(async () => {
      window.dispatchEvent(
        windowedMouseEvent("mouseup", {
          button: 0,
          clientX: 510,
          clientY: 315,
        }),
      );
    });
    // The drop commits the same geometry the pointer previewed.
    expect(nodeGraphPosition("Agent节点: 理解改动")).toEqual({
      x: "460px",
      y: "240px",
    });

    // The whole gesture is exactly one undoable history step.
    await user.click(screen.getByRole("button", { name: "撤销" }));
    await waitFor(() => {
      expect(nodeGraphPosition("Agent节点: 理解改动")).toEqual({
        x: "356px",
        y: "188px",
      });
    });
  });

  it("keeps condition branch edges attached while dragging the condition node", async () => {
    const state = createFixtureState();
    seedDemoWorkflows(state);
    seedConditionDragWorkflow(state);
    useWorkflowEditorStore.setState({ selectedWorkflowId: "condition-drag" });
    const restoreOffsetSize = stubNodeWrapperOffsetSize();
    renderEditor(undefined, state, undefined, false);

    try {
      const card = await screen.findByLabelText("条件分支节点: 门禁");
      const flowNode = card.closest<HTMLElement>(".react-flow__node");
      expect(flowNode).not.toBeNull();
      // The branch edge anchors on a measured handle id (case-1) that the
      // initial static handle declaration does not contain.
      expect(
        await screen.findByTestId("rf__edge-e-gate-worker"),
      ).toBeInTheDocument();

      await act(async () => {
        flowNode!.dispatchEvent(
          windowedMouseEvent("mousedown", {
            button: 0,
            clientX: 400,
            clientY: 250,
          }),
        );
      });
      await act(async () => {
        window.dispatchEvent(
          windowedMouseEvent("mousemove", {
            button: 0,
            clientX: 410,
            clientY: 255,
          }),
        );
      });
      await act(async () => {
        window.dispatchEvent(
          windowedMouseEvent("mousemove", {
            button: 0,
            clientX: 520,
            clientY: 330,
          }),
        );
      });

      // Mid-drag the branch edge must stay attached to its measured handle.
      expect(screen.getByTestId("rf__edge-e-gate-worker")).toBeInTheDocument();
      expect(nodeGraphPosition("条件分支节点: 门禁")).not.toEqual({
        x: "356px",
        y: "188px",
      });

      await act(async () => {
        window.dispatchEvent(
          windowedMouseEvent("mouseup", {
            button: 0,
            clientX: 520,
            clientY: 330,
          }),
        );
      });
      expect(screen.getByTestId("rf__edge-e-gate-worker")).toBeInTheDocument();
    } finally {
      restoreOffsetSize();
    }
  });

  it("keeps each workflow port independently visible without node-wide hover styles", async () => {
    renderEditor();
    const input = await screen.findByLabelText("连接到理解改动");
    const output = screen.getByLabelText("从理解改动开始连接");

    expect(input).toHaveClass("workflow-port", "workflow-port-input");
    expect(output).toHaveClass("workflow-port", "workflow-port-output");
    expect(input).not.toHaveClass("opacity-0");
    expect(output).not.toHaveClass("opacity-0");
    expect(input.className).not.toContain("group-hover");
    expect(output.className).not.toContain("group-hover");
  });

  it("collapses node configuration after a stationary blank-canvas click", async () => {
    const user = userEvent.setup();
    renderEditor();
    const startNode = await screen.findByLabelText("开始节点: 开始");
    const flowNode = startNode.closest(".react-flow__node") ?? startNode;

    await user.click(flowNode);
    expect(
      screen.getByRole("button", { name: "收起节点配置" }),
    ).toBeInTheDocument();

    const pane = document.querySelector(".react-flow__pane");
    expect(pane).not.toBeNull();
    await user.click(pane!);

    await waitFor(() => {
      expect(
        screen.queryByRole("button", { name: "收起节点配置" }),
      ).not.toBeInTheDocument();
    });
  });

  it("keeps node configuration open when clicking inside the inspector left-edge buffer", async () => {
    const user = userEvent.setup();
    renderEditor();
    const canvas = await screen.findByLabelText("工作流画布");
    vi.spyOn(canvas, "getBoundingClientRect").mockReturnValue({
      ...canvas.getBoundingClientRect(),
      left: 0,
      top: 0,
      width: 800,
      height: 600,
      right: 800,
      bottom: 600,
    });
    const startNode = await screen.findByLabelText("开始节点: 开始");
    const flowNode = startNode.closest(".react-flow__node") ?? startNode;

    await user.click(flowNode);
    expect(
      screen.getByRole("button", { name: "收起节点配置" }),
    ).toBeInTheDocument();

    const pane = document.querySelector<HTMLElement>(".react-flow__pane");
    expect(pane).not.toBeNull();

    // Click inside the 12px resize guard and inside the 32px inspector edge buffer.
    for (const clientX of [794, 774]) {
      await user.pointer({
        target: pane!,
        keys: "[MouseLeft]",
        coords: { clientX, clientY: 200 },
      });
      expect(
        screen.getByRole("button", { name: "收起节点配置" }),
      ).toBeInTheDocument();
      expect(flowNode).toHaveClass("selected");
    }

    // Clicking outside the right-edge buffer still collapses the inspector and clears selection.
    await user.pointer({
      target: pane!,
      keys: "[MouseLeft]",
      coords: { clientX: 700, clientY: 200 },
    });

    await waitFor(() => {
      expect(
        screen.queryByRole("button", { name: "收起节点配置" }),
      ).not.toBeInTheDocument();
    });
    expect(flowNode).not.toHaveClass("selected");
  });

  it("accumulates Ctrl/Meta+click node selection near the right edge and preserves selection on buffer blank clicks", async () => {
    const user = userEvent.setup();
    renderEditor();
    const canvas = await screen.findByLabelText("工作流画布");
    vi.spyOn(canvas, "getBoundingClientRect").mockReturnValue({
      ...canvas.getBoundingClientRect(),
      left: 0,
      top: 0,
      width: 800,
      height: 600,
      right: 800,
      bottom: 600,
    });
    const agent = (await screen.findByLabelText("Agent节点: 理解改动")).closest(
      ".react-flow__node",
    )!;
    const condition = screen
      .getByLabelText("条件分支节点: 质量门禁")
      .closest(".react-flow__node")!;
    const start = document.querySelector<HTMLElement>(
      '.react-flow__node[data-id="start"]',
    )!;
    const pane = document.querySelector<HTMLElement>(".react-flow__pane")!;

    await user.click(agent);
    expect(agent).toHaveClass("selected");
    expect(
      screen.getByRole("button", { name: "收起节点配置" }),
    ).toBeInTheDocument();

    // Ctrl+click a node sitting inside the right-edge buffer (including after Ctrl+C keyup)
    // still accumulates selection.
    await user.keyboard("{Control>}c");
    fireEvent.pointerDown(condition, {
      button: 0,
      clientX: 794,
      clientY: 200,
      ctrlKey: true,
      pointerId: 1,
      bubbles: true,
    });
    fireEvent.pointerUp(condition, {
      button: 0,
      clientX: 794,
      clientY: 200,
      ctrlKey: true,
      pointerId: 1,
      bubbles: true,
    });
    fireEvent.click(condition, {
      button: 0,
      clientX: 794,
      clientY: 200,
      ctrlKey: true,
      bubbles: true,
    });
    await user.keyboard("{/Control}");

    expect(agent).toHaveClass("selected");
    expect(condition).toHaveClass("selected");

    // Meta+click a node inside the 32px buffer also accumulates selection.
    fireEvent.pointerDown(start, {
      button: 0,
      clientX: 774,
      clientY: 200,
      metaKey: true,
      pointerId: 1,
      bubbles: true,
    });
    fireEvent.pointerUp(start, {
      button: 0,
      clientX: 774,
      clientY: 200,
      metaKey: true,
      pointerId: 1,
      bubbles: true,
    });
    fireEvent.click(start, {
      button: 0,
      clientX: 774,
      clientY: 200,
      metaKey: true,
      bubbles: true,
    });

    expect(agent).toHaveClass("selected");
    expect(condition).toHaveClass("selected");
    expect(start).toHaveClass("selected");

    // Plain blank-canvas clicks inside the buffer keep both the inspector open and the selection intact.
    for (const clientX of [794, 774]) {
      await user.pointer({
        target: pane,
        keys: "[MouseLeft]",
        coords: { clientX, clientY: 200 },
      });
      expect(
        screen.getByRole("button", { name: "收起节点配置" }),
      ).toBeInTheDocument();
      expect(agent).toHaveClass("selected");
      expect(condition).toHaveClass("selected");
      expect(start).toHaveClass("selected");
    }

    // A plain blank-canvas click outside the buffer collapses the inspector and clears selection.
    await user.pointer({
      target: pane,
      keys: "[MouseLeft]",
      coords: { clientX: 700, clientY: 200 },
    });

    await waitFor(() => {
      expect(
        screen.queryByRole("button", { name: "收起节点配置" }),
      ).not.toBeInTheDocument();
    });
    expect(agent).not.toHaveClass("selected");
    expect(condition).not.toHaveClass("selected");
    expect(start).not.toHaveClass("selected");
  });

  it("guards right-edge buffer clicks in hand mode without swallowing left-edge blank clicks", async () => {
    const user = userEvent.setup();
    renderEditor();
    const canvas = await screen.findByLabelText("工作流画布");
    vi.spyOn(canvas, "getBoundingClientRect").mockReturnValue({
      ...canvas.getBoundingClientRect(),
      left: 0,
      top: 0,
      width: 800,
      height: 600,
      right: 800,
      bottom: 600,
    });
    const startNode = await screen.findByLabelText("开始节点: 开始");
    const flowNode = startNode.closest(".react-flow__node") ?? startNode;

    await user.click(flowNode);
    expect(
      screen.getByRole("button", { name: "收起节点配置" }),
    ).toBeInTheDocument();
    expect(flowNode).toHaveClass("selected");

    // Switch to hand mode where React Flow clears selection via pane `onClick`.
    await user.click(screen.getByRole("button", { name: "手型模式" }));
    const pane = document.querySelector<HTMLElement>(".react-flow__pane")!;

    // Right-edge buffer blank clicks keep both inspector and selection in hand mode.
    for (const clientX of [794, 774]) {
      fireEvent.pointerDown(pane, {
        button: 0,
        clientX,
        clientY: 200,
        pointerId: 1,
        bubbles: true,
      });
      fireEvent.pointerUp(pane, {
        button: 0,
        clientX,
        clientY: 200,
        pointerId: 1,
        bubbles: true,
      });
      fireEvent.click(pane, {
        button: 0,
        clientX,
        clientY: 200,
        bubbles: true,
      });
      expect(
        screen.getByRole("button", { name: "收起节点配置" }),
      ).toBeInTheDocument();
      expect(flowNode).toHaveClass("selected");
    }

    // Release an inspector drag outside the edge buffer without synthesizing a pane click.
    const collapseButton = screen.getByRole("button", { name: "收起节点配置" });
    await user.pointer([
      {
        keys: "[MouseLeft>]",
        target: collapseButton,
        coords: { clientX: 840, clientY: 120 },
      },
      { target: pane, coords: { clientX: 400, clientY: 120 } },
      { keys: "[/MouseLeft]", target: pane },
    ]);
    expect(collapseButton).toBeInTheDocument();
    expect(flowNode).toHaveClass("selected");

    // Left-edge blank click (inside the 12px left resize guard) still collapses inspector in hand mode.
    fireEvent.pointerDown(pane, {
      button: 0,
      clientX: 6,
      clientY: 200,
      pointerId: 1,
      bubbles: true,
    });
    fireEvent.pointerUp(pane, {
      button: 0,
      clientX: 6,
      clientY: 200,
      pointerId: 1,
      bubbles: true,
    });
    fireEvent.click(pane, {
      button: 0,
      clientX: 6,
      clientY: 200,
      bubbles: true,
    });

    await waitFor(() => {
      expect(
        screen.queryByRole("button", { name: "收起节点配置" }),
      ).not.toBeInTheDocument();
    });
    expect(flowNode).not.toHaveClass("selected");
  });

  it("clamps and restores inspector width on viewport resize, remembers keyboard resizes, resets on double-click, and cleans up listeners", async () => {
    const OriginalResizeObserver = globalThis.ResizeObserver;
    const originalMatchMedia = window.matchMedia;
    const observed = new Map<Element, Set<ResizeObserverCallback>>();
    const disconnectedTargets = new Set<Element>();
    let containerWidth = 960;

    const makeRect = (width: number, left = 0): DOMRect =>
      ({
        x: left,
        y: 0,
        top: 0,
        left,
        right: left + width,
        bottom: 600,
        width,
        height: 600,
        toJSON: () => ({}),
      }) as DOMRect;

    const notifyResize = (target: Element, width: number): void => {
      const callbacks = observed.get(target);
      if (callbacks === undefined) {
        return;
      }
      const rect = makeRect(width);
      for (const callback of callbacks) {
        callback(
          [
            {
              target,
              contentRect: rect,
              borderBoxSize: [{ inlineSize: width, blockSize: 600 }],
              contentBoxSize: [],
              devicePixelContentBoxSize: [],
            } as unknown as ResizeObserverEntry,
          ],
          {} as ResizeObserver,
        );
      }
    };

    window.matchMedia = (query: string): MediaQueryList =>
      ({
        matches: query === "(prefers-reduced-motion: reduce)",
        media: query,
        onchange: null,
        addEventListener: () => {},
        removeEventListener: () => {},
        addListener: () => {},
        removeListener: () => {},
        dispatchEvent: () => false,
      }) as MediaQueryList;

    globalThis.ResizeObserver = class {
      private readonly targets = new Set<Element>();
      constructor(private readonly callback: ResizeObserverCallback) {}
      observe(target: Element) {
        this.targets.add(target);
        let callbacks = observed.get(target);
        if (callbacks === undefined) {
          callbacks = new Set();
          observed.set(target, callbacks);
        }
        callbacks.add(this.callback);
        const bounds = target.getBoundingClientRect();
        const width =
          bounds.width ||
          (target instanceof HTMLElement ? target.clientWidth : 0);
        if (width > 0) {
          this.callback(
            [
              {
                target,
                contentRect: makeRect(width),
                borderBoxSize: [{ inlineSize: width, blockSize: 600 }],
                contentBoxSize: [],
                devicePixelContentBoxSize: [],
              } as unknown as ResizeObserverEntry,
            ],
            this,
          );
        }
      }
      unobserve(target: Element) {
        this.targets.delete(target);
        observed.get(target)?.delete(this.callback);
      }
      disconnect() {
        for (const target of this.targets) {
          disconnectedTargets.add(target);
          observed.get(target)?.delete(this.callback);
        }
        this.targets.clear();
      }
    } as unknown as typeof ResizeObserver;

    const addListenerSpy = vi.spyOn(window, "addEventListener");
    const removeListenerSpy = vi.spyOn(window, "removeEventListener");

    try {
      const rendered = renderEditor();
      const startNode = await screen.findByLabelText("开始节点: 开始");
      const flowNode = startNode.closest(".react-flow__node") ?? startNode;
      const canvasPanel = document.getElementById("workflow-canvas")!;
      const inspectorPanel = document.getElementById("workflow-inspector")!;
      const group = inspectorPanel.parentElement!;
      const layoutContainer = group.parentElement!;
      const separator = screen.getByRole("separator", {
        name: "调整节点配置宽度；双击恢复默认宽度",
      });

      const panelPx = (panel: HTMLElement): number => {
        const canvasGrow = Number.parseFloat(
          canvasPanel.style.flexGrow || "100",
        );
        const inspectorGrow = Number.parseFloat(
          inspectorPanel.style.flexGrow || "0",
        );
        const total = canvasGrow + inspectorGrow;
        if (total <= 0) {
          return panel === canvasPanel ? containerWidth : 0;
        }
        const grow = panel === canvasPanel ? canvasGrow : inspectorGrow;
        return Math.round((grow / total) * containerWidth);
      };

      for (const el of [layoutContainer, group]) {
        vi.spyOn(el, "getBoundingClientRect").mockImplementation(() =>
          makeRect(containerWidth),
        );
        Object.defineProperty(el, "offsetWidth", {
          configurable: true,
          get: () => containerWidth,
        });
        Object.defineProperty(el, "clientWidth", {
          configurable: true,
          get: () => containerWidth,
        });
      }
      vi.spyOn(separator, "getBoundingClientRect").mockImplementation(() =>
        makeRect(1, panelPx(canvasPanel)),
      );
      Object.defineProperty(separator, "offsetLeft", {
        configurable: true,
        get: () => panelPx(canvasPanel),
      });
      Object.defineProperty(separator, "offsetWidth", {
        configurable: true,
        get: () => 0,
      });
      Object.defineProperty(separator, "clientWidth", {
        configurable: true,
        get: () => 0,
      });
      vi.spyOn(canvasPanel, "getBoundingClientRect").mockImplementation(() =>
        makeRect(panelPx(canvasPanel), 0),
      );
      vi.spyOn(inspectorPanel, "getBoundingClientRect").mockImplementation(() =>
        makeRect(panelPx(inspectorPanel), panelPx(canvasPanel) + 1),
      );
      for (const panel of [canvasPanel, inspectorPanel]) {
        Object.defineProperty(panel, "offsetWidth", {
          configurable: true,
          get: () => panelPx(panel),
        });
        Object.defineProperty(panel, "clientWidth", {
          configurable: true,
          get: () => panelPx(panel),
        });
      }
      Object.defineProperty(canvasPanel, "offsetLeft", {
        configurable: true,
        get: () => 0,
      });
      Object.defineProperty(inspectorPanel, "offsetLeft", {
        configurable: true,
        get: () => panelPx(canvasPanel) + 1,
      });

      const syncPanelObservers = (nextWidth: number): void => {
        containerWidth = nextWidth;
        act(() => {
          notifyResize(layoutContainer, nextWidth);
          notifyResize(group, nextWidth);
        });
        act(() => {
          notifyResize(canvasPanel, panelPx(canvasPanel));
          notifyResize(inspectorPanel, panelPx(inspectorPanel));
        });
      };

      const currentInspectorPx = (): number => panelPx(inspectorPanel);

      // Measure initial 960px layout and open the inspector -> expands to 440px default.
      syncPanelObservers(960);
      fireEvent.click(flowNode);
      await waitFor(() => {
        expect(currentInspectorPx()).toBeGreaterThanOrEqual(438);
        expect(currentInspectorPx()).toBeLessThanOrEqual(442);
      });
      act(() => {
        notifyResize(canvasPanel, panelPx(canvasPanel));
        notifyResize(inspectorPanel, panelPx(inspectorPanel));
      });

      // Shrink to 700px: inspector clamps to 385px (>= 240px) without overwriting the 440px preference.
      syncPanelObservers(700);
      await waitFor(() => {
        expect(currentInspectorPx()).toBeGreaterThanOrEqual(383);
        expect(currentInspectorPx()).toBeLessThanOrEqual(387);
      });
      act(() => {
        notifyResize(canvasPanel, panelPx(canvasPanel));
        notifyResize(inspectorPanel, panelPx(inspectorPanel));
      });
      // Expand back to 960px: preferred width (440px) must restore instead of sticking at 385px.
      syncPanelObservers(960);
      await waitFor(() => {
        expect(currentInspectorPx()).toBeGreaterThanOrEqual(438);
        expect(currentInspectorPx()).toBeLessThanOrEqual(442);
      });

      // Shrink to 580px: canvas minSize drops to 261 before inspector clamps to 319px.
      syncPanelObservers(580);
      await waitFor(() => {
        expect(currentInspectorPx()).toBeGreaterThanOrEqual(317);
        expect(currentInspectorPx()).toBeLessThanOrEqual(321);
      });

      // Shrink further to 400px: inspector clamps to 200px (< 240px) but stays fully opaque.
      syncPanelObservers(400);
      await waitFor(() => {
        expect(currentInspectorPx()).toBeGreaterThanOrEqual(198);
        expect(currentInspectorPx()).toBeLessThanOrEqual(202);
      });
      const inspectorContent =
        inspectorPanel.querySelector<HTMLElement>("[aria-hidden]")!;
      expect(inspectorContent.style.opacity).toBe("1");

      // Expand back to 960px: preferred width (440px) was preserved and restores.
      syncPanelObservers(960);
      await waitFor(() => {
        expect(currentInspectorPx()).toBeGreaterThanOrEqual(438);
        expect(currentInspectorPx()).toBeLessThanOrEqual(442);
      });

      // Opposite arrow keys before any measurement must not leave stale settle state
      // that would later treat a viewport clamp (960 -> 700 -> 960) as a user preference.
      act(() => {
        separator.focus();
      });
      fireEvent.keyDown(separator, { key: "ArrowLeft" });
      fireEvent.keyDown(separator, { key: "ArrowRight" });
      syncPanelObservers(700);
      await waitFor(() => {
        expect(currentInspectorPx()).toBeGreaterThanOrEqual(383);
        expect(currentInspectorPx()).toBeLessThanOrEqual(387);
      });
      act(() => {
        notifyResize(canvasPanel, panelPx(canvasPanel));
        notifyResize(inspectorPanel, panelPx(inspectorPanel));
      });
      syncPanelObservers(960);
      await waitFor(() => {
        expect(currentInspectorPx()).toBeGreaterThanOrEqual(438);
        expect(currentInspectorPx()).toBeLessThanOrEqual(442);
      });

      // Keyboard resize widens the inspector and must be remembered across viewport resizes.
      act(() => {
        separator.focus();
      });
      fireEvent.keyDown(separator, { key: "ArrowLeft" });
      act(() => {
        notifyResize(inspectorPanel, currentInspectorPx());
      });
      const keyboardResizedPx = currentInspectorPx();
      expect(keyboardResizedPx).toBeGreaterThan(442);

      // Clamp on narrow, then widen again -> restores keyboard-resized width, not 440px.
      syncPanelObservers(580);
      await waitFor(() => {
        expect(currentInspectorPx()).toBeLessThanOrEqual(321);
      });
      syncPanelObservers(960);
      await waitFor(() => {
        expect(
          Math.abs(currentInspectorPx() - keyboardResizedPx),
        ).toBeLessThanOrEqual(2);
      });

      // Double-click separator resets inspector back to default 440px (not 640px).
      fireEvent.doubleClick(separator);
      act(() => {
        notifyResize(inspectorPanel, currentInspectorPx());
      });
      await waitFor(() => {
        expect(currentInspectorPx()).toBeGreaterThanOrEqual(438);
        expect(currentInspectorPx()).toBeLessThanOrEqual(442);
      });

      // Pointer drag cleans up BOTH pointerup and pointercancel listeners on release.
      addListenerSpy.mockClear();
      removeListenerSpy.mockClear();
      fireEvent.pointerDown(separator, { button: 0, pointerId: 1 });
      fireEvent.pointerUp(window, { button: 0, pointerId: 1 });
      const removedEvents = removeListenerSpy.mock.calls.map(([type]) => type);
      expect(removedEvents).toContain("pointerup");
      expect(removedEvents).toContain("pointercancel");

      // Unmounting disconnects the editor layout container's ResizeObserver.
      rendered.unmount();
      expect(disconnectedTargets.has(layoutContainer)).toBe(true);
    } finally {
      globalThis.ResizeObserver = OriginalResizeObserver;
      window.matchMedia = originalMatchMedia;
      addListenerSpy.mockRestore();
      removeListenerSpy.mockRestore();
    }
  });

  it("reserves a visible trailing action column while the workflow library narrows", async () => {
    renderEditor();
    const actionButton = await screen.findByRole("button", {
      name: "打开代码审查工作流的操作菜单",
    });
    const workflowItem = actionButton.parentElement;
    const workflowManager = actionButton.closest("div.flex-col");
    const selectionButton = screen
      .getByText("代码审查工作流")
      .closest("button");

    expect(workflowManager).toHaveClass("min-w-0", "overflow-hidden");
    expect(workflowItem).toHaveClass("flex");
    expect(selectionButton).toHaveClass("min-w-0", "flex-1");
    expect(actionButton).toHaveClass("shrink-0");
    expect(actionButton).not.toHaveClass("absolute");
  });

  it("closes an open workflow action menu when its trigger is clicked again", async () => {
    renderEditor();
    const actionButton = await screen.findByRole("button", {
      name: "打开代码审查工作流的操作菜单",
    });

    fireEvent.click(actionButton);
    expect(screen.getByRole("menuitem", { name: "复制" })).toBeInTheDocument();

    fireEvent.click(actionButton);
    await waitFor(() => {
      expect(
        screen.queryByRole("menuitem", { name: "复制" }),
      ).not.toBeInTheDocument();
    });
  });

  it("closes node configuration with its button or Escape", async () => {
    const user = userEvent.setup();
    renderEditor();
    const startNode = await screen.findByLabelText("开始节点: 开始");
    const flowNode = startNode.closest(".react-flow__node") ?? startNode;

    await user.click(flowNode);
    await user.click(screen.getByRole("button", { name: "收起节点配置" }));
    expect(
      screen.queryByRole("button", { name: "收起节点配置" }),
    ).not.toBeInTheDocument();

    await user.click(flowNode);
    fireEvent.keyDown(startNode, { key: "Escape" });

    await waitFor(() => {
      expect(
        screen.queryByRole("button", { name: "收起节点配置" }),
      ).not.toBeInTheDocument();
    });
  });

  it("switches workflows from the manager and adds nodes from the bottom dock", async () => {
    const user = userEvent.setup();
    renderEditor();

    const releaseWorkflow = await screen.findByText("发布准备检查");
    await user.click(releaseWorkflow.closest("button")!);

    expect(screen.getByDisplayValue("发布准备检查")).toBeInTheDocument();
    expect(screen.getByLabelText("添加工作流节点")).toBeInTheDocument();
    // The start entry stays visible in the dock but is disabled while the
    // required start node already exists on the canvas.
    expect(screen.getByRole("button", { name: "开始" })).toBeDisabled();
    const canvas = screen.getByLabelText("工作流画布");
    vi.spyOn(canvas, "getBoundingClientRect").mockReturnValue({
      ...canvas.getBoundingClientRect(),
      left: 0,
      top: 0,
      width: 800,
      height: 600,
      right: 800,
      bottom: 600,
    });

    await user.click(screen.getByRole("button", { name: "Agent" }));

    // The card and inspector header share the generated title; editing stays
    // hidden until the user double-clicks that title.
    expect(screen.getByLabelText("Agent节点: Agent 1")).toHaveTextContent(
      "Agent 1",
    );
    expect(
      screen.getByRole("heading", { name: "Agent 1" }),
    ).toBeInTheDocument();
    expect(screen.queryByLabelText("名称")).not.toBeInTheDocument();
    expect(nodeGraphPosition("Agent节点: Agent 1")).toEqual({
      x: "240px",
      y: "200px",
    });
  });

  it("adds, configures, and deletes an executable Loop container as one group", async () => {
    const user = userEvent.setup();
    renderEditor();

    await user.click(await screen.findByRole("button", { name: "循环" }));

    const loop = screen.getByLabelText("循环节点: 循环 1");
    expect(loop).toBeInTheDocument();
    expect(screen.getByLabelText("开始节点: 轮次开始")).toBeInTheDocument();
    expect(screen.getByLabelText("Agent节点: 循环 Agent")).toBeInTheDocument();
    expect(screen.getByLabelText("工作流画布")).toHaveAttribute(
      "data-workflow-edge-count",
      "7",
    );

    const maximumRounds = screen.getByLabelText("最大轮次");
    expect(maximumRounds).toHaveValue(3);
    fireEvent.change(maximumRounds, { target: { value: "5" } });
    expect(screen.getByLabelText("最大轮次")).toHaveValue(5);
    fireEvent.change(screen.getByLabelText("初始值"), {
      target: { value: "draft" },
    });
    expect(screen.getByLabelText("初始值")).toHaveValue("draft");

    await user.click(loop.closest(".react-flow__node") ?? loop);
    await user.click(screen.getByRole("button", { name: "删除循环 1" }));

    await waitFor(() => {
      expect(
        screen.queryByLabelText("循环节点: 循环 1"),
      ).not.toBeInTheDocument();
      expect(
        screen.queryByLabelText("开始节点: 轮次开始"),
      ).not.toBeInTheDocument();
      expect(
        screen.queryByLabelText("Agent节点: 循环 Agent"),
      ).not.toBeInTheDocument();
    });
  });

  it("drags a node type from the dock to the chosen canvas position", async () => {
    renderEditor();
    const canvas = await screen.findByLabelText("工作流画布");
    vi.spyOn(canvas, "getBoundingClientRect").mockReturnValue({
      ...canvas.getBoundingClientRect(),
      left: 0,
      top: 0,
      width: 800,
      height: 600,
      right: 800,
      bottom: 600,
    });
    const agentButton = screen.getByRole("button", { name: "Agent" });
    agentButton.setPointerCapture = () => {};

    expect(canvas).not.toContainElement(agentButton);
    fireEvent.pointerDown(agentButton, {
      button: 0,
      isPrimary: true,
      pointerId: 1,
      clientX: 400,
      clientY: 650,
    });
    fireEvent.pointerMove(agentButton, {
      isPrimary: true,
      pointerId: 1,
      clientX: 500,
      clientY: 350,
    });

    expect(document.querySelector("[data-workflow-node-preview]")).toHaveStyle({
      left: "500px",
      top: "350px",
      transform: "translate(-50%, -50%)",
    });

    fireEvent.pointerUp(agentButton, {
      isPrimary: true,
      pointerId: 1,
      clientX: 500,
      clientY: 350,
    });
    fireEvent.click(agentButton);

    expect(
      document.querySelector("[data-workflow-node-preview]"),
    ).not.toBeInTheDocument();
    expect(nodeGraphPosition("Agent节点: Agent 1")).toEqual({
      x: "340px",
      y: "260px",
    });
    expect(screen.queryByText("释放以添加节点")).not.toBeInTheDocument();
  });

  it("deletes workflow connections by double-click or keyboard", async () => {
    const user = userEvent.setup();
    renderEditor();

    const connection = await screen.findByRole("button", {
      name: "Edge from start to understand",
    });
    await user.dblClick(connection);

    await waitFor(() => {
      expect(
        screen.queryByRole("button", {
          name: "Edge from start to understand",
        }),
      ).not.toBeInTheDocument();
    });

    const keyboardConnection = screen.getByRole("button", {
      name: "Edge from understand to quality",
    });
    await user.click(keyboardConnection);
    await user.keyboard("{Delete}");

    await waitFor(() => {
      expect(
        screen.queryByRole("button", {
          name: "Edge from understand to quality",
        }),
      ).not.toBeInTheDocument();
    });
  });

  it("deletes the right-clicked node from the canvas menu", async () => {
    const user = userEvent.setup();
    renderEditor();
    await user.click(
      (await screen.findByText("代码审查工作流")).closest("button")!,
    );
    const agent = await screen.findByLabelText("Agent节点: 理解改动");
    fireEvent.contextMenu(agent.closest(".react-flow__node") ?? agent);
    await user.click(await screen.findByRole("menuitem", { name: /^删除/ }));

    await waitFor(() => {
      expect(
        screen.queryByLabelText("Agent节点: 理解改动"),
      ).not.toBeInTheDocument();
    });
  });

  it("aligns selected nodes from the canvas menu and undoes that move", async () => {
    const user = userEvent.setup();
    renderEditor();
    await user.click(
      (await screen.findByText("代码审查工作流")).closest("button")!,
    );
    const understand = await screen.findByLabelText("Agent节点: 理解改动");
    const quality = await screen.findByLabelText("条件分支节点: 质量门禁");
    await user.click(understand.closest(".react-flow__node") ?? understand);
    await user.keyboard("{Shift>}");
    await user.click(quality.closest(".react-flow__node") ?? quality);
    await user.keyboard("{/Shift}");
    fireEvent.contextMenu(quality.closest(".react-flow__node") ?? quality);

    const before = nodeGraphPosition("条件分支节点: 质量门禁");
    await user.click(await screen.findByRole("menuitem", { name: "左对齐" }));
    await waitFor(() => {
      expect(nodeGraphPosition("条件分支节点: 质量门禁").x).not.toBe(before.x);
    });
    await user.keyboard("{Control>}z{/Control}");
    await waitFor(() => {
      expect(nodeGraphPosition("条件分支节点: 质量门禁")).toEqual(before);
    });
  });

  it("duplicates the right-clicked node from the canvas menu", async () => {
    const user = userEvent.setup();
    renderEditor();
    await user.click(
      (await screen.findByText("代码审查工作流")).closest("button")!,
    );
    const agent = await screen.findByLabelText("Agent节点: 理解改动");
    fireEvent.contextMenu(agent.closest(".react-flow__node") ?? agent);

    expect(
      await screen.findByRole("menuitem", { name: /原位复制/ }),
    ).toBeEnabled();
    expect(screen.getByRole("menuitem", { name: /粘贴/ })).toBeDisabled();
    await user.click(screen.getByRole("menuitem", { name: /原位复制/ }));

    await waitFor(() => {
      expect(screen.getAllByLabelText("Agent节点: 理解改动")).toHaveLength(2);
    });
  });

  it("keeps folded cards out of draft autosave and ignores Delete after folding", async () => {
    const state = createFixtureState();
    seedDemoWorkflows(state);
    const draft = state.workflows.find(
      (w) => w.workflow.id === "code-review",
    )!.draft;
    const graph = parseWorkflowGraph(draft.graph);
    const member = graph.nodes.find((n) => n.data.kind === "agent")!;
    const stageLayout = {
      stages: [{ id: "s", name: "Design", color: "blue" }],
      byNode: { [member.id]: "s" },
    };
    draft.graph = serializeWorkflowGraph({ ...graph, stageLayout });
    const saved: string[] = [];
    renderEditor(
      undefined,
      state,
      (handlers) => {
        const persist = handlers.updateDraft!;
        handlers.updateDraft = (req, opts) => {
          saved.push(req.graph);
          return persist(req, opts);
        };
      },
      false,
    );
    const agent = await screen.findByLabelText("Agent节点: 理解改动");
    fireEvent.click(agent.closest(".react-flow__node") ?? agent);
    fireEvent.click(await screen.findByRole("button", { name: "全部折叠" }));
    const visible = within(
      document.querySelector<HTMLElement>("[data-stage-overview]")!,
    );
    const card = await visible.findByTitle("1 · Design");
    fireEvent.keyDown(card, { key: "Delete" });
    fireEvent.change(screen.getByLabelText("工作流名称"), {
      target: { value: "折叠保存" },
    });
    await waitFor(() => expect(saved.length).toBeGreaterThan(0), {
      timeout: 4000,
    });
    const actual = parseWorkflowGraph(saved.at(-1)!);
    expect(actual.stageLayout).toEqual(stageLayout);
    expect(actual.nodes.map((n) => [n.id, n.position])).toEqual(
      graph.nodes.map((n) => [n.id, n.position]),
    );
    expect(actual.edges.map((e) => e.id)).toEqual(graph.edges.map((e) => e.id));
    expect(actual.viewport).toEqual(graph.viewport);
    fireEvent.click(card);
    expect(await visible.findByTitle(member.data.title)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "全部展开" }));
    expect(screen.getByLabelText("Agent节点: 理解改动")).toBeInTheDocument();
  });
  it("preserves dangling assignments and foreign fields during ordinary autosave", async () => {
    const state = createFixtureState();
    seedDemoWorkflows(state);
    const draft = state.workflows.find(
      (w) => w.workflow.id === "code-review",
    )!.draft;
    const graph = JSON.parse(draft.graph);
    const stageLayout = {
      stages: [{ id: "s", name: "Test", color: "future-color" }],
      byNode: { missingNode: "s", [graph.nodes[0].id]: "missingStage" },
      extra: "KEEP-2449",
    };
    draft.graph = JSON.stringify({ ...graph, stageLayout });
    const saved: string[] = [];
    renderEditor(
      undefined,
      state,
      (handlers) => {
        const persist = handlers.updateDraft!;
        handlers.updateDraft = (req, opts) => {
          saved.push(req.graph);
          return persist(req, opts);
        };
      },
      false,
    );
    await screen.findByRole("navigation", { name: "阶段导航" });
    fireEvent.change(screen.getByLabelText("工作流名称"), {
      target: { value: "保留外来归属" },
    });
    await waitFor(() => expect(saved.length).toBeGreaterThan(0), {
      timeout: 3000,
    });
    expect(JSON.parse(saved.at(-1)!).stageLayout).toEqual(stageLayout);
  });

  it("keeps stages optional and restores the assignment after undoing the last deletion", async () => {
    const user = userEvent.setup();
    renderEditor();
    await user.click(
      (await screen.findByText("代码审查工作流")).closest("button")!,
    );
    const agent = await screen.findByLabelText("Agent节点: 理解改动");
    expect(screen.queryByRole("navigation", { name: "阶段导航" })).toBeNull();
    expect(agent).not.toHaveAttribute("data-workflow-stage-surface");
    await user.click(agent.closest(".react-flow__node") ?? agent);
    await user.selectOptions(await screen.findByLabelText("所属阶段"), "new");
    await user.keyboard("设计");
    await user.click(screen.getByRole("button", { name: "teal" }));
    expect(screen.getByLabelText("阶段名称")).toHaveValue("设计");
    await user.click(screen.getByRole("button", { name: "新建阶段" }));
    const nav = await screen.findByRole("navigation", { name: "阶段导航" });
    expect(within(nav).getByTitle("设计")).toBeInTheDocument();
    expect(agent).toHaveAttribute("data-workflow-stage-surface", "editor");
    expect(agent.style.getPropertyValue("--workflow-stage-color")).toBe(
      "#0d9488",
    );
    await user.click(screen.getByRole("button", { name: "管理阶段" }));
    await user.click(screen.getByRole("button", { name: "orange" }));
    expect(screen.getByRole("button", { name: "orange" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    await user.click(screen.getByRole("button", { name: "删除阶段 设计" }));
    expect(screen.queryByRole("navigation", { name: "阶段导航" })).toBeNull();
    expect(agent).not.toHaveAttribute("data-workflow-stage-surface");
    await user.keyboard("{Control>}z{/Control}");
    expect(
      await screen.findByRole("navigation", { name: "阶段导航" }),
    ).toBeInTheDocument();
    await user.click(agent.closest(".react-flow__node") ?? agent);
    expect(screen.getByLabelText("所属阶段")).toHaveDisplayValue("1 · 设计");
  });

  it("duplicates the selected node beside it and undoes that copy in one step", async () => {
    const user = userEvent.setup();
    renderEditor();
    await user.click(
      (await screen.findByText("代码审查工作流")).closest("button")!,
    );
    const agent = await screen.findByLabelText("Agent节点: 理解改动");
    await user.click(agent.closest(".react-flow__node") ?? agent);
    await user.keyboard("{Control>}d{/Control}");

    await waitFor(() => {
      expect(screen.getAllByLabelText("Agent节点: 理解改动")).toHaveLength(2);
    });

    await user.keyboard("{Control>}z{/Control}");
    await waitFor(() => {
      expect(screen.getAllByLabelText("Agent节点: 理解改动")).toHaveLength(1);
    });
  });

  it("pastes a node copied with a keyboard shortcut", async () => {
    const user = userEvent.setup();
    renderEditor();
    await user.click(
      (await screen.findByText("代码审查工作流")).closest("button")!,
    );
    const agent = await screen.findByLabelText("Agent节点: 理解改动");
    await user.click(agent.closest(".react-flow__node") ?? agent);
    await user.keyboard("{Control>}c{/Control}");
    await user.keyboard("{Control>}v{/Control}");

    await waitFor(() => {
      expect(screen.getAllByLabelText("Agent节点: 理解改动")).toHaveLength(2);
    });
  });

  it.each(["c", "x", "v", "z", "y"])(
    "leaves Ctrl+%s to the focused text control",
    async (key) => {
      const user = userEvent.setup();
      renderEditor();
      const agent = await screen.findByLabelText("Agent节点: 理解改动");
      await user.click(agent.closest(".react-flow__node") ?? agent);
      await user.keyboard("{Control>}c{/Control}");

      const prompt = await screen.findByLabelText("自定义 Prompt");
      const name = screen.getByLabelText("工作流名称");
      expect(name.tagName).toBe("INPUT");
      for (const field of [prompt, name]) {
        expect(fireEvent.keyDown(field, { key, ctrlKey: true })).toBe(true);
        expect(screen.getAllByLabelText("Agent节点: 理解改动")).toHaveLength(1);
      }
    },
  );

  it("leaves canvas clipboard shortcuts inactive inside a dialog", async () => {
    const user = userEvent.setup();
    renderEditor();
    const agent = (await screen.findByLabelText("Agent节点: 理解改动")).closest(
      ".react-flow__node",
    )!;
    await user.click(agent);
    await user.keyboard("{Control>}c{/Control}");
    await user.click(screen.getByRole("button", { name: "全局变量" }));
    const dialog = await screen.findByRole("dialog");

    for (const key of ["c", "x", "v", "d", "z", "y"]) {
      expect(fireEvent.keyDown(dialog, { key, ctrlKey: true })).toBe(true);
    }
    expect(screen.getAllByLabelText("Agent节点: 理解改动")).toHaveLength(1);
  });

  it("cuts from a focused node and leaves a toolbar shortcut alone", async () => {
    const user = userEvent.setup();
    renderEditor();
    const agent = (
      await screen.findByLabelText("Agent节点: 理解改动")
    ).closest<HTMLElement>(".react-flow__node")!;
    await user.click(agent);
    act(() => screen.getByRole("button", { name: "放大画布" }).focus());
    await user.keyboard("{Control>}x{/Control}");
    expect(agent).toBeInTheDocument();
    act(() => agent.focus());
    await user.keyboard("{Control>}x{/Control}");
    await waitFor(() => expect(agent).not.toBeInTheDocument());
  });

  it("leaves Ctrl+X alone when focus is outside the canvas", async () => {
    const user = userEvent.setup();
    renderEditor();
    const agent = (
      await screen.findByLabelText("Agent节点: 理解改动")
    ).closest<HTMLElement>(".react-flow__node")!;
    await user.click(agent);
    expect(agent).toHaveClass("selected");
    const graph = agent.closest<HTMLElement>("[data-workflow-graph]")!;
    act(() => graph.blur());
    expect(document.body).toHaveFocus();

    expect(fireEvent.keyDown(document.body, { key: "x", ctrlKey: true })).toBe(
      true,
    );
    expect(agent).toBeInTheDocument();
  });

  it("focuses the canvas graph when pressing the empty pane", async () => {
    renderEditor();
    const canvas = await screen.findByLabelText("工作流画布");
    const agent = (
      await screen.findByLabelText("Agent节点: 理解改动")
    ).closest<HTMLElement>(".react-flow__node")!;
    act(() => agent.focus());
    expect(agent).toHaveFocus();

    const pane = canvas.querySelector(".react-flow__pane")!;
    fireEvent.pointerDown(pane, { button: 0 });
    try {
      expect(canvas.querySelector("[data-workflow-graph]")).toHaveFocus();
    } finally {
      fireEvent.pointerUp(pane, { button: 0 });
    }
  });

  it("leaves Ctrl+X alone when text on the canvas is selected", async () => {
    const user = userEvent.setup();
    renderEditor();
    const label = await screen.findByLabelText("Agent节点: 理解改动");
    const agent = label.closest(".react-flow__node")!;
    await user.click(agent);
    expect(agent).toHaveClass("selected");
    const range = document.createRange();
    range.selectNodeContents(within(label).getByText("理解改动"));
    const selection = window.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    try {
      expect(selection.toString()).toBe("理解改动");
      expect(fireEvent.keyDown(agent, { key: "x", ctrlKey: true })).toBe(true);
      expect(agent).toBeInTheDocument();
    } finally {
      selection.removeAllRanges();
    }
  });

  it.each([
    ["MacIntel", "⌘"],
    ["Win32", "Ctrl+"],
  ])(
    "places the menu inside the viewport and shows %s shortcuts",
    async (platform, modifier) => {
      const platformGetter = vi
        .spyOn(window.navigator, "platform", "get")
        .mockReturnValue(platform);
      try {
        renderEditor();
        const agent = await screen.findByLabelText("Agent节点: 理解改动");
        fireEvent.contextMenu(agent.closest(".react-flow__node")!, {
          clientX: window.innerWidth - 1,
          clientY: window.innerHeight - 1,
        });
        const menu = await screen.findByRole("menu");
        for (const key of ["X", "C", "V", "D"]) {
          expect(within(menu).getByText(modifier + key)).toBeInTheDocument();
        }
        vi.spyOn(menu, "getBoundingClientRect").mockReturnValue(
          new DOMRect(0, 0, 180, 260),
        );
        fireEvent(window, new Event("resize"));
        expect(menu).toHaveStyle({
          left: `${window.innerWidth - 180}px`,
          top: `${window.innerHeight - 260}px`,
        });
      } finally {
        platformGetter.mockRestore();
      }
    },
  );

  it("keeps the published preview read-only when the canvas clipboard is populated", async () => {
    const user = userEvent.setup();
    renderEditor();
    const agent = (await screen.findByLabelText("Agent节点: 理解改动")).closest(
      ".react-flow__node",
    )!;
    await user.click(agent);
    await user.keyboard("{Control>}c{/Control}");
    await user.click(screen.getByLabelText("版本历史"));
    await user.click(screen.getByRole("button", { name: /已发布版本/ }));
    await screen.findByText(/预览 .* · 只读/);

    const canvas = screen.getByLabelText("工作流画布");
    expect(fireEvent.keyDown(canvas, { key: "v", ctrlKey: true })).toBe(true);
    expect(screen.getAllByLabelText("Agent节点: 理解改动")).toHaveLength(1);

    await user.click(screen.getByRole("button", { name: "返回草稿" }));
    await user.keyboard("{Control>}v{/Control}");
    expect(await screen.findAllByLabelText("Agent节点: 理解改动")).toHaveLength(
      2,
    );
  });

  it("copies a multi-selection from the menu and pastes independent connected groups", async () => {
    const user = userEvent.setup();
    renderEditor();
    const agent = (await screen.findByLabelText("Agent节点: 理解改动")).closest(
      ".react-flow__node",
    )!;
    const condition = screen
      .getByLabelText("条件分支节点: 质量门禁")
      .closest(".react-flow__node")!;
    await user.click(agent);
    await user.keyboard("{Shift>}");
    await user.click(condition);
    await user.keyboard("{/Shift}");
    fireEvent.contextMenu(condition);
    await user.click(await screen.findByRole("menuitem", { name: /^复制/ }));

    await user.keyboard("{Control>}vv{/Control}");

    const agents = await screen.findAllByLabelText("Agent节点: 理解改动");
    const conditions = screen.getAllByLabelText("条件分支节点: 质量门禁");
    expect(agents).toHaveLength(3);
    expect(conditions).toHaveLength(3);
    for (let index = 0; index < agents.length; index += 1) {
      const source =
        agents[index]!.closest(".react-flow__node")!.getAttribute("data-id");
      const target =
        conditions[index]!.closest(".react-flow__node")!.getAttribute(
          "data-id",
        );
      expect(
        screen.getByRole("button", {
          name: `Edge from ${source} to ${target}`,
        }),
      ).toBeInTheDocument();
    }
  });

  it("supports Ctrl/Meta+click multi-selection even after Ctrl+C while holding Ctrl, and docks bottom controls in a responsive bar", async () => {
    const user = userEvent.setup();
    renderEditor();
    const agent = (await screen.findByLabelText("Agent节点: 理解改动")).closest(
      ".react-flow__node",
    )!;
    const condition = screen
      .getByLabelText("条件分支节点: 质量门禁")
      .closest(".react-flow__node")!;
    const start = document.querySelector<HTMLElement>(
      '.react-flow__node[data-id="start"]',
    )!;

    // Select agent, press Ctrl+C while keeping Ctrl held (which triggers a `keyup`
    // on `c` that clears React Flow's `useKeyPress` state), then Ctrl+click condition.
    await user.click(agent);
    await user.keyboard("{Control>}c");
    await user.click(condition);
    await user.keyboard("{/Control}");

    expect(agent).toHaveClass("selected");
    expect(condition).toHaveClass("selected");

    // A plain click on an unselected node replaces the selection (multiSelectionActive is not stuck).
    await user.click(start);
    expect(start).toHaveClass("selected");
    expect(agent).not.toHaveClass("selected");
    expect(condition).not.toHaveClass("selected");

    // Meta+click also accumulates selection.
    await user.keyboard("{Meta>}");
    await user.click(agent);
    await user.keyboard("{/Meta}");

    expect(start).toHaveClass("selected");
    expect(agent).toHaveClass("selected");
    expect(condition).not.toHaveClass("selected");

    // A plain click after Meta+click replaces the selection too.
    await user.click(condition);
    expect(condition).toHaveClass("selected");
    expect(start).not.toHaveClass("selected");
    expect(agent).not.toHaveClass("selected");

    const bottomBar = document.querySelector<HTMLElement>(
      "[data-workflow-bottom-bar]",
    );
    expect(bottomBar).not.toBeNull();
    expect(bottomBar).toHaveClass("flex-wrap");
    expect(
      bottomBar!.querySelector("[data-workflow-bottom-bar-catalog]"),
    ).not.toBeNull();
    const catalogTitle = bottomBar!.querySelector(
      "[data-workflow-node-catalog-title]",
    );
    expect(catalogTitle).not.toBeNull();
    expect(catalogTitle).not.toHaveClass("xl:flex");
    const viewportControls = within(bottomBar!).getByRole("toolbar", {
      name: "画布视图控制",
    });
    expect(viewportControls).not.toHaveClass("absolute");
    expect(
      within(bottomBar!).getByRole("toolbar", { name: "添加工作流节点" }),
    ).toBeInTheDocument();
  });

  it("cuts a multi-selection while keeping Start, then pastes and undoes each edit", async () => {
    const user = userEvent.setup();
    const toastSpy = vi.spyOn(toast, "message");
    renderEditor();
    const agent = (await screen.findByLabelText("Agent节点: 理解改动")).closest(
      ".react-flow__node",
    )!;
    const condition = screen
      .getByLabelText("条件分支节点: 质量门禁")
      .closest(".react-flow__node")!;
    const start = document.querySelector<HTMLElement>(
      '.react-flow__node[data-id="start"]',
    )!;
    await user.click(agent);
    await user.keyboard("{Shift>}");
    await user.click(condition);
    await user.click(start);
    await user.keyboard("{/Shift}");
    await user.keyboard("{Control>}x{/Control}");

    await waitFor(() => expect(agent).not.toBeInTheDocument());
    expect(condition).not.toBeInTheDocument();
    expect(start).toBeInTheDocument();
    expect(toastSpy).toHaveBeenCalledWith("开始节点不可剪切，已保留");
    toastSpy.mockRestore();

    const pane = document.querySelector<HTMLElement>(".react-flow__pane")!;
    fireEvent.contextMenu(pane);
    await user.click(await screen.findByRole("menuitem", { name: /^粘贴/ }));
    const pastedAgent = await screen.findByLabelText("Agent节点: 理解改动");
    const pastedCondition = screen.getByLabelText("条件分支节点: 质量门禁");
    expect(pastedAgent.closest(".react-flow__node")).not.toHaveAttribute(
      "data-id",
      "understand",
    );
    expect(pastedCondition.closest(".react-flow__node")).not.toHaveAttribute(
      "data-id",
      "quality",
    );
    expect(
      screen.queryByRole("button", { name: "Edge from start to understand" }),
    ).not.toBeInTheDocument();

    await user.keyboard("{Control>}z{/Control}");
    await waitFor(() => expect(pastedAgent).not.toBeInTheDocument());
    await user.keyboard("{Control>}z{/Control}");
    expect(
      await screen.findByRole("button", {
        name: "Edge from start to understand",
      }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Edge from understand to quality" }),
    ).toBeInTheDocument();
  });

  it("keeps the clipboard on cancellation and cuts the whole iteration after confirmation", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedIterationShowcase(state);
    renderEditor(undefined, state, undefined, false);

    const frame = (await screen.findByLabelText("评审迭代: 迭代")).closest(
      ".react-flow__node",
    )!;
    const member = screen
      .getByLabelText("Agent节点: 评审成员")
      .closest(".react-flow__node")!;
    fireEvent.contextMenu(member);
    await user.click(await screen.findByRole("menuitem", { name: /^复制/ }));
    await user.click(frame);
    fireEvent.contextMenu(frame);
    await user.click(await screen.findByRole("menuitem", { name: /^剪切/ }));
    const confirmation = await screen.findByRole("alertdialog");
    await user.keyboard("{Delete}");
    await user.click(
      within(confirmation).getByRole("button", { name: "取消" }),
    );
    await user.keyboard("{Control>}v{/Control}");

    await waitFor(() => {
      expect(screen.getAllByLabelText("Agent节点: 评审成员")).toHaveLength(2);
    });
    expect(screen.getAllByLabelText("评审迭代: 迭代")).toHaveLength(1);
    expect(frame).toBeInTheDocument();

    fireEvent.contextMenu(frame);
    await user.click(await screen.findByRole("menuitem", { name: /^剪切/ }));
    await user.click(
      within(await screen.findByRole("alertdialog")).getByRole("button", {
        name: "删除节点",
      }),
    );
    await waitFor(() => expect(frame).not.toBeInTheDocument());
    expect(
      screen.queryByLabelText("Agent节点: 评审成员"),
    ).not.toBeInTheDocument();

    await user.keyboard("{Control>}v{/Control}");
    const pastedFrame = await screen.findByLabelText("评审迭代: 迭代");
    expect(pastedFrame.closest(".react-flow__node")).not.toHaveAttribute(
      "data-id",
      "iter",
    );
    expect(screen.getAllByLabelText("Agent节点: 评审成员")).toHaveLength(2);
  });

  it("does not paste a copied member into a replacement Loop with the same ID", async () => {
    const user = userEvent.setup();
    renderEditor();
    const addLoop = await screen.findByRole("button", { name: "循环" });
    await user.click(addLoop);
    const loopLabel = "循环节点: 循环 1";
    const memberLabel = "Agent节点: 循环 Agent";
    const loop = (await screen.findByLabelText(loopLabel)).closest(
      ".react-flow__node",
    )!;
    const originalId = loop.getAttribute("data-id");
    const member = screen.getByLabelText(memberLabel);
    fireEvent.contextMenu(member.closest(".react-flow__node")!);
    await user.click(await screen.findByRole("menuitem", { name: /^复制/ }));

    await user.click(loop);
    await user.click(screen.getByRole("button", { name: "删除循环 1" }));
    await waitFor(() => expect(loop).not.toBeInTheDocument());
    await user.click(addLoop);
    const replacement = await screen.findByLabelText(loopLabel);
    expect(replacement.closest(".react-flow__node")).toHaveAttribute(
      "data-id",
      originalId,
    );
    const canvas = screen.getByLabelText("工作流画布");
    expect(fireEvent.keyDown(canvas, { key: "v", ctrlKey: true })).toBe(true);
    expect(screen.getAllByLabelText(memberLabel)).toHaveLength(1);

    const replacementMember = screen.getByLabelText(memberLabel);
    fireEvent.contextMenu(replacementMember.closest(".react-flow__node")!);
    await user.click(await screen.findByRole("menuitem", { name: /^复制/ }));
    await user.click(screen.getByRole("button", { name: "变更历史" }));
    await user.click(screen.getByRole("button", { name: /2 步后退/ }));
    expect(screen.getByLabelText(loopLabel)).toBeInTheDocument();
    expect(fireEvent.keyDown(canvas, { key: "v", ctrlKey: true })).toBe(true);
    expect(screen.getAllByLabelText(memberLabel)).toHaveLength(1);
  });

  it("keeps a copied region and its members after deleting the original", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedIterationShowcase(state);
    renderEditor(undefined, state, undefined, false);

    const frameLabel = "评审迭代: 迭代";
    const memberLabel = "Agent节点: 评审成员";
    const frame = (await screen.findByLabelText(frameLabel)).closest(
      ".react-flow__node",
    )!;
    fireEvent.contextMenu(frame);
    await user.click(await screen.findByRole("menuitem", { name: /^复制/ }));
    fireEvent.contextMenu(frame);
    await user.click(await screen.findByRole("menuitem", { name: /^删除/ }));
    await user.click(
      within(await screen.findByRole("alertdialog")).getByRole("button", {
        name: "删除节点",
      }),
    );
    await waitFor(() => expect(frame).not.toBeInTheDocument());
    expect(screen.queryByLabelText(memberLabel)).not.toBeInTheDocument();

    await user.keyboard("{Control>}v{/Control}");
    expect(await screen.findByLabelText(frameLabel)).toBeInTheDocument();
    expect(screen.getByLabelText(memberLabel)).toBeInTheDocument();
  });

  /** Seeds a published iteration with the draft's region ID and a distinct title. */
  function seedIterationShowcaseWithHistory(state: FixtureState): void {
    seedIterationShowcase(state);
    const record = state.workflows[0]!;
    const historicalGraph = parseWorkflowGraph(record.draft.graph);
    const historicalFrame = historicalGraph.nodes.find(
      ({ id }) => id === "iter",
    )!;
    historicalFrame.data.title = "历史迭代";
    record.published.push({
      ...record.draft,
      id: "historical-iteration",
      version: "2026-09-16T09:00:00.000",
      graph: serializeWorkflowGraph(historicalGraph),
      updatedAt: null,
    });
  }

  function deferred(): { promise: Promise<void>; resolve: () => void } {
    let resolve!: () => void;
    const promise = new Promise<void>((done) => {
      resolve = done;
    });
    return { promise, resolve };
  }

  it.each([
    ["Agent节点: 评审成员", false],
    ["评审迭代: 迭代", true],
  ])(
    "checks clipboard ownership after activating history with %s copied",
    async (copiedLabel, canPaste) => {
      const user = userEvent.setup();
      const state = createFixtureState();
      seedIterationShowcaseWithHistory(state);
      renderEditor(undefined, state, undefined, false);

      const copied = await screen.findByLabelText(copiedLabel);
      fireEvent.contextMenu(copied.closest(".react-flow__node")!);
      await user.click(await screen.findByRole("menuitem", { name: /^复制/ }));
      const canvas = screen.getByLabelText("工作流画布");
      const pane = canvas.querySelector(".react-flow__pane")!;
      fireEvent.contextMenu(pane);
      expect(
        await screen.findByRole("menuitem", { name: /^粘贴/ }),
      ).toBeEnabled();
      await user.keyboard("{Escape}");

      await user.click(screen.getByLabelText("版本历史"));
      await user.click(screen.getByRole("button", { name: /已发布版本/ }));
      await user.click(
        await screen.findByRole("button", { name: "设为生效版本" }),
      );
      await waitFor(() =>
        expect(screen.getByLabelText("工作流名称")).toBeEnabled(),
      );
      expect(
        screen.getByLabelText("历史迭代: 迭代").closest(".react-flow__node"),
      ).toHaveAttribute("data-id", "iter");

      expect(fireEvent.keyDown(canvas, { key: "v", ctrlKey: true })).toBe(
        !canPaste,
      );
      expect(screen.getAllByLabelText("Agent节点: 评审成员")).toHaveLength(
        canPaste ? 2 : 1,
      );
    },
  );

  it("invalidates a member copied after undoing its region deletion during activation", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedIterationShowcaseWithHistory(state);
    const activationStarted = deferred();
    const activationResponse = deferred();
    renderEditor(
      undefined,
      state,
      (handlers) => {
        const activateWorkflow = handlers.activateWorkflow!;
        handlers.activateWorkflow = async (request) => {
          activationStarted.resolve();
          await activationResponse.promise;
          return activateWorkflow(request);
        };
      },
      false,
    );

    const frameLabel = "评审迭代: 迭代";
    const memberLabel = "Agent节点: 评审成员";
    const frame = (await screen.findByLabelText(frameLabel)).closest(
      ".react-flow__node",
    )!;
    fireEvent.contextMenu(frame);
    await user.click(await screen.findByRole("menuitem", { name: /^删除/ }));
    await user.click(
      within(await screen.findByRole("alertdialog")).getByRole("button", {
        name: "删除节点",
      }),
    );
    await waitFor(() => expect(frame).not.toBeInTheDocument());

    await user.click(screen.getByLabelText("版本历史"));
    await user.click(screen.getByRole("button", { name: /已发布版本/ }));
    await user.click(
      await screen.findByRole("button", { name: "设为生效版本" }),
    );
    await activationStarted.promise;
    await user.click(screen.getByRole("button", { name: "返回草稿" }));

    const canvas = screen.getByLabelText("工作流画布");
    fireEvent.keyDown(canvas, { key: "z", ctrlKey: true });
    const member = await screen.findByLabelText(memberLabel);
    fireEvent.contextMenu(member.closest(".react-flow__node")!);
    await user.click(await screen.findByRole("menuitem", { name: /^复制/ }));
    fireEvent.contextMenu(canvas.querySelector(".react-flow__pane")!);
    expect(
      await screen.findByRole("menuitem", { name: /^粘贴/ }),
    ).toBeEnabled();
    await user.keyboard("{Escape}");

    await act(async () => activationResponse.resolve());
    const historicalFrame = await screen.findByLabelText("历史迭代: 迭代");
    expect(historicalFrame.closest(".react-flow__node")).toHaveAttribute(
      "data-id",
      "iter",
    );
    expect(fireEvent.keyDown(canvas, { key: "v", ctrlKey: true })).toBe(true);
    expect(screen.getAllByLabelText(memberLabel)).toHaveLength(1);
  });

  it("pastes a copied region with its members into another workflow but rejects a member alone", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedIterationShowcase(state);
    seedIterationShowcase(state, "iteration-target", "粘贴目标");
    for (const { draft } of state.workflows) {
      const graph = parseWorkflowGraph(draft.graph);
      const member = graph.nodes.find(({ id }) => id === "member")!;
      const frame = graph.nodes.find(({ id }) => id === "iter")!;
      frame.data.iterationConfig!.iteratorSelector = [
        "upstream",
        "structured_output",
        "items",
      ];
      member.data.agentConfig = {
        schemaVersion: 3,
        executor: { agentCli: "codex", modelId: "m" },
        roleId: "",
        skills: [],
        mcps: [],
        prompt: "用 {{#upstream.output#}} 和 {{#start.条目#}}",
      };
      graph.nodes.push({
        ...member,
        id: "upstream",
        parentId: undefined,
        position: { x: 140, y: 40 },
        data: { ...member.data, title: "外部节点" },
      });
      draft.graph = serializeWorkflowGraph(graph);
    }
    renderEditor(undefined, state, undefined, false);

    const memberLabel = "Agent节点: 评审成员";
    const frameLabel = "评审迭代: 迭代";
    const member = await screen.findByLabelText(memberLabel);
    fireEvent.contextMenu(member.closest(".react-flow__node")!);
    await user.click(await screen.findByRole("menuitem", { name: /^复制/ }));
    await user.click(screen.getByText("粘贴目标").closest("button")!);
    const targetName = screen.getByLabelText("工作流名称");
    await waitFor(() => expect(targetName).toHaveValue("粘贴目标"));
    fireEvent.contextMenu(
      screen.getByLabelText("工作流画布").querySelector(".react-flow__pane")!,
    );
    expect(
      await screen.findByRole("menuitem", { name: /^粘贴/ }),
    ).toBeDisabled();
    await user.keyboard("{Escape}");
    expect(
      fireEvent.keyDown(screen.getByLabelText("工作流画布"), {
        key: "v",
        ctrlKey: true,
      }),
    ).toBe(true);
    expect(screen.getAllByLabelText(memberLabel)).toHaveLength(1);

    await user.click(screen.getByText("迭代示例").closest("button")!);
    await waitFor(() =>
      expect(screen.getByLabelText("工作流名称")).toHaveValue("迭代示例"),
    );
    const frame = screen.getByLabelText(frameLabel);
    fireEvent.contextMenu(frame.closest(".react-flow__node")!);
    await user.click(await screen.findByRole("menuitem", { name: /^复制/ }));
    await user.click(screen.getByText("粘贴目标").closest("button")!);
    await waitFor(() =>
      expect(screen.getByLabelText("工作流名称")).toHaveValue("粘贴目标"),
    );
    await user.keyboard("{Control>}v{/Control}");
    expect(await screen.findAllByLabelText(frameLabel)).toHaveLength(2);
    expect(screen.getAllByLabelText(memberLabel)).toHaveLength(2);
    await waitFor(() => {
      const draft = state.workflows.find(
        ({ workflow }) => workflow.id === "iteration-target",
      )!.draft;
      const graph = JSON.parse(draft.graph) as {
        nodes: WorkflowDefinitionNode[];
        edges: WorkflowDefinitionEdge[];
      };
      const pastedFrame = graph.nodes.find(
        (node) => node.data.kind === "iteration" && node.id !== "iter",
      );
      const pastedMember = graph.nodes.find(
        (node) => node.data.title === "评审成员" && node.id !== "member",
      );
      expect(pastedFrame).toBeDefined();
      expect(pastedMember?.parentId).toBe(pastedFrame?.id);
      expect(pastedFrame?.data.iterationConfig).toMatchObject({
        iteratorSelector: [],
        collectSelector: [pastedMember?.id, "输出"],
      });
      expect(pastedMember?.data.agentConfig?.prompt).toBe(
        "用 {{#.output#}} 和 {{#start.条目#}}",
      );
      expect(graph.edges).toContainEqual(
        expect.objectContaining({
          source: pastedFrame?.id,
          target: pastedMember?.id,
        }),
      );
    });
  });

  it("remaps Start variable references to the target workflow Start when cutting and pasting across workflows", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedIterationShowcase(state, "cut-source", "剪切来源");
    seedIterationShowcase(state, "cut-target", "剪切目标");

    for (const [workflowId, startId] of [
      ["cut-source", "start-source"],
      ["cut-target", "start-target"],
    ] as const) {
      const entry = state.workflows.find(
        ({ workflow }) => workflow.id === workflowId,
      )!;
      const graph = parseWorkflowGraph(entry.draft.graph);
      for (const node of graph.nodes) {
        if (node.id === "start") {
          node.id = startId;
        }
      }
      for (const edge of graph.edges) {
        if (edge.source === "start") {
          edge.source = startId;
        }
      }
      if (workflowId === "cut-source") {
        graph.globalVariables = [
          ...(graph.globalVariables ?? []),
          {
            name: "start-source.topic",
            valueType: "string",
            value: "source-only",
          },
        ];
        const member = graph.nodes.find(({ id }) => id === "member")!;
        graph.nodes.push({
          ...member,
          id: "cut-agent",
          parentId: undefined,
          position: { x: 140, y: 40 },
          data: {
            ...member.data,
            title: "待剪切节点",
            agentConfig: {
              schemaVersion: 3,
              executor: { agentCli: "codex", modelId: "m" },
              roleId: "",
              skills: [],
              mcps: [],
              prompt:
                "读取 {{#start-source.条目#}} 与 {{#start-source.topic#}}",
            },
          },
        });
      }
      entry.draft.graph = serializeWorkflowGraph(graph);
    }

    renderEditor(undefined, state, undefined, false);

    const cutAgentLabel = "Agent节点: 待剪切节点";
    const cutAgent = await screen.findByLabelText(cutAgentLabel);
    fireEvent.contextMenu(cutAgent.closest(".react-flow__node")!);
    await user.click(await screen.findByRole("menuitem", { name: /^剪切/ }));
    await waitFor(() =>
      expect(screen.queryByLabelText(cutAgentLabel)).not.toBeInTheDocument(),
    );

    await user.click(screen.getByText("剪切目标").closest("button")!);
    await waitFor(() =>
      expect(screen.getByLabelText("工作流名称")).toHaveValue("剪切目标"),
    );

    await user.keyboard("{Control>}v{/Control}");
    expect(await screen.findByLabelText(cutAgentLabel)).toBeInTheDocument();

    await waitFor(() => {
      const draft = state.workflows.find(
        ({ workflow }) => workflow.id === "cut-target",
      )!.draft;
      const graph = JSON.parse(draft.graph) as {
        nodes: WorkflowDefinitionNode[];
      };
      const pastedAgent = graph.nodes.find(
        (node) => node.data.title === "待剪切节点",
      );
      expect(pastedAgent).toBeDefined();
      expect(pastedAgent?.data.agentConfig?.prompt).toBe(
        "读取 {{#start-target.条目#}} 与 {{#.topic#}}",
      );
    });
  });

  it("saves cleared output bindings as empty variableSelector in the target draft on cross-workflow paste", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedIterationShowcase(state, "out-source", "输出草稿来源");
    seedIterationShowcase(state, "out-target", "输出草稿目标");

    const sourceEntry = state.workflows.find(
      ({ workflow }) => workflow.id === "out-source",
    )!;
    const sourceGraph = parseWorkflowGraph(sourceEntry.draft.graph);
    sourceGraph.nodes.push({
      id: "cross-output",
      type: "workflow",
      position: { x: 160, y: 40 },
      data: {
        kind: "output",
        title: "跨流输出节点",
        description: "",
        outputs: [{ name: "summary", variableSelector: ["member", "output"] }],
      },
    });
    sourceEntry.draft.graph = serializeWorkflowGraph(sourceGraph);

    renderEditor(undefined, state, undefined, false);

    const outputLabel = "输出节点: 跨流输出节点";
    const outputNode = await screen.findByLabelText(outputLabel);
    fireEvent.contextMenu(outputNode.closest(".react-flow__node")!);
    await user.click(await screen.findByRole("menuitem", { name: /^复制/ }));

    await user.click(screen.getByText("输出草稿目标").closest("button")!);
    await waitFor(() =>
      expect(screen.getByLabelText("工作流名称")).toHaveValue("输出草稿目标"),
    );

    await user.keyboard("{Control>}v{/Control}");
    expect(await screen.findByLabelText(outputLabel)).toBeInTheDocument();

    await waitFor(() => {
      const draft = state.workflows.find(
        ({ workflow }) => workflow.id === "out-target",
      )!.draft;
      const graph = JSON.parse(draft.graph) as {
        nodes: WorkflowDefinitionNode[];
      };
      const pastedOutput = graph.nodes.find(
        (node) => node.data.title === "跨流输出节点",
      );
      expect(pastedOutput).toBeDefined();
      expect(pastedOutput?.data.outputs).toEqual([
        { name: "summary", variableSelector: [] },
      ]);
    });
  });

  it("clears custom global references sharing the source Start ID on cross-workflow paste", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedIterationShowcase(state, "global-source", "全局来源");
    seedIterationShowcase(state, "global-target", "全局目标");

    const sourceEntry = state.workflows.find(
      ({ workflow }) => workflow.id === "global-source",
    )!;
    const sourceGraph = parseWorkflowGraph(sourceEntry.draft.graph);
    const sourceMember = sourceGraph.nodes.find(({ id }) => id === "member")!;
    sourceGraph.globalVariables = [
      ...(sourceGraph.globalVariables ?? []),
      { name: "start.topic", valueType: "string", value: "source-only" },
    ];
    sourceGraph.nodes.push({
      ...sourceMember,
      id: "global-agent",
      parentId: undefined,
      position: { x: 140, y: 40 },
      data: {
        ...sourceMember.data,
        title: "引用自定义全局",
        agentConfig: {
          schemaVersion: 3,
          executor: { agentCli: "codex", modelId: "m" },
          roleId: "",
          skills: [],
          mcps: [],
          prompt: "全局 {{#start.topic#}} 与入口 {{#start.条目#}}",
        },
      },
    });
    sourceEntry.draft.graph = serializeWorkflowGraph(sourceGraph);

    renderEditor(undefined, state, undefined, false);

    const agentLabel = "Agent节点: 引用自定义全局";
    const agent = await screen.findByLabelText(agentLabel);
    fireEvent.contextMenu(agent.closest(".react-flow__node")!);
    await user.click(await screen.findByRole("menuitem", { name: /^复制/ }));

    await user.click(screen.getByText("全局目标").closest("button")!);
    await waitFor(() =>
      expect(screen.getByLabelText("工作流名称")).toHaveValue("全局目标"),
    );

    await user.keyboard("{Control>}v{/Control}");
    expect(await screen.findByLabelText(agentLabel)).toBeInTheDocument();

    await waitFor(() => {
      const draft = state.workflows.find(
        ({ workflow }) => workflow.id === "global-target",
      )!.draft;
      const graph = JSON.parse(draft.graph) as {
        nodes: WorkflowDefinitionNode[];
      };
      const pastedAgent = graph.nodes.find(
        (node) => node.data.title === "引用自定义全局",
      );
      expect(pastedAgent).toBeDefined();
      expect(pastedAgent?.data.agentConfig?.prompt).toBe(
        "全局 {{#.topic#}} 与入口 {{#start.条目#}}",
      );
    });
  });

  it("restores each workflow from its React Flow viewport snapshot", async () => {
    const user = userEvent.setup();
    renderEditor();
    await screen.findByLabelText("工作流画布");

    await user.click(screen.getByRole("button", { name: "放大画布" }));
    await waitFor(() => {
      expect(screen.queryByText("100%")).not.toBeInTheDocument();
    });
    const editedViewport = flowViewport()?.style.transform;

    // Switching workflows force-flushes the draft, including the live viewport.
    await user.click(screen.getByText("发布准备检查").closest("button")!);
    await waitFor(() => {
      expect(flowViewport()?.style.transform).toContain("translate(32px,32px)");
    });

    await user.click(screen.getByText("代码审查工作流").closest("button")!);
    await waitFor(() => {
      expect(flowViewport()?.style.transform).toBe(editedViewport);
    });
  });

  it("uses React Flow deletion to remove a node and its incident edges", async () => {
    const user = userEvent.setup();
    renderEditor();

    const node = await screen.findByLabelText("Agent节点: 理解改动");
    expect(
      screen.getByRole("button", {
        name: "Edge from start to understand",
      }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", {
        name: "Edge from understand to quality",
      }),
    ).toBeInTheDocument();

    await user.click(node.closest(".react-flow__node") ?? node);
    await user.click(screen.getByRole("button", { name: "删除理解改动" }));

    await waitFor(() => {
      expect(
        screen.queryByLabelText("Agent节点: 理解改动"),
      ).not.toBeInTheDocument();
      expect(
        screen.queryByRole("button", {
          name: "Edge from start to understand",
        }),
      ).not.toBeInTheDocument();
      expect(
        screen.queryByRole("button", {
          name: "Edge from understand to quality",
        }),
      ).not.toBeInTheDocument();
    });
  });

  it.each(["{Delete}", "{Control>}x{/Control}"])(
    "box-selects nodes and removes them with %s",
    async (shortcut) => {
      const user = userEvent.setup();
      renderEditor();
      const canvas = await screen.findByLabelText("工作流画布");
      vi.spyOn(canvas, "getBoundingClientRect").mockReturnValue({
        ...canvas.getBoundingClientRect(),
        left: 0,
        top: 0,
        width: 800,
        height: 600,
        right: 800,
        bottom: 600,
      });
      const pane = canvas.querySelector<HTMLElement>(".react-flow__pane");
      expect(pane).not.toBeNull();
      pane!.setPointerCapture = () => {};

      fireEvent.pointerDown(pane!, {
        button: 0,
        isPrimary: true,
        pointerId: 1,
        clientX: 50,
        clientY: 50,
        bubbles: true,
      });
      fireEvent.pointerMove(pane!, {
        button: 0,
        isPrimary: true,
        pointerId: 1,
        clientX: 950,
        clientY: 550,
        bubbles: true,
      });
      fireEvent.pointerUp(pane!, {
        button: 0,
        isPrimary: true,
        pointerId: 1,
        clientX: 950,
        clientY: 550,
        bubbles: true,
      });

      expect(
        canvas.querySelectorAll(".react-flow__node.selected").length,
      ).toBeGreaterThan(1);
      await user.keyboard(shortcut);
      await waitFor(() => {
        expect(
          screen.queryByLabelText("Agent节点: 理解改动"),
        ).not.toBeInTheDocument();
        expect(
          screen.queryByLabelText("条件分支节点: 质量门禁"),
        ).not.toBeInTheDocument();
        // The required start node is not deletable and survives the batch delete.
        expect(screen.getByLabelText("开始节点: 开始")).toBeInTheDocument();
      });
    },
  );

  it("uses React Flow deletable state to protect the required start node", async () => {
    const user = userEvent.setup();
    renderEditor();

    const startNode = await screen.findByLabelText("开始节点: 开始");
    await user.click(startNode.closest(".react-flow__node") ?? startNode);

    expect(
      screen.queryByRole("button", { name: "删除开始" }),
    ).not.toBeInTheDocument();
    await user.keyboard("{Delete}");
    expect(screen.getByLabelText("开始节点: 开始")).toBeInTheDocument();
  });

  it.each([null, "official/ora.example"])(
    "previews retired models without changing the executor (source %s)",
    async (source) => {
      useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
      const user = userEvent.setup();
      const state = createFixtureState();
      seedDemoWorkflows(state);
      const record = state.workflows[0]!;
      record.sourcePluginId = source;
      const original = record.draft.graph.replaceAll("gpt-5", "retired-model");
      record.draft.graph = original;
      const writes = vi.fn();
      renderEditor(
        <WorkflowEditor />,
        state,
        (handlers) => {
          const update = handlers.updateDraft!;
          handlers.updateDraft = async (request) => {
            writes(request);
            return update(request);
          };
        },
        false,
      );
      const review = await screen.findByLabelText("Agent节点: 审查 Agent");
      await user.click(review.closest(".react-flow__node") ?? review);
      expect(
        await screen.findByText(/本机自动匹配.*retired-model/),
      ).toBeVisible();
      const button = screen.getByLabelText("Agent 模型");
      expect(button).not.toHaveTextContent("retired-model");
      expect(within(review).getByLabelText("配置参数")).toHaveTextContent(
        button.textContent!,
      );
      expect(record.draft.graph).toEqual(original);
      const pane = canvasPaneForPan(screen.getByLabelText("工作流画布"));
      const point = { button: 1, clientX: 300, clientY: 300 };
      await act(async () => {
        pane.dispatchEvent(windowedMouseEvent("mousedown", point));
        window.dispatchEvent(windowedMouseEvent("mouseup", point));
      });
      await act(async () => {
        await expect(leaveWorkflowEditor()).resolves.toBe(true);
      });
      if (source) expect(writes).not.toHaveBeenCalled();
      const executors = (graph: string) =>
        parseWorkflowGraph(graph).nodes.map(
          (node) => node.data.agentConfig?.executor,
        );
      expect(executors(state.workflows[0]!.draft.graph)).toEqual(
        executors(original),
      );
    },
  );

  it("saves an edited plugin draft when leaving before autosave", async () => {
    useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
    const state = createFixtureState();
    seedDemoWorkflows(state);
    const record = state.workflows[0]!;
    record.sourcePluginId = "official/ora.example";
    const writes = vi.fn();
    renderEditor(
      <WorkflowEditor />,
      state,
      (handlers) => {
        const update = handlers.updateDraft!;
        handlers.updateDraft = async (request) => {
          writes(request);
          return update(request);
        };
      },
      false,
    );
    const nameInput = await screen.findByLabelText("工作流名称");
    fireEvent.change(nameInput, { target: { value: "编辑后的插件工作流" } });
    expect(writes).not.toHaveBeenCalled();

    await act(async () => {
      await expect(leaveWorkflowEditor()).resolves.toBe(true);
    });

    expect(writes).toHaveBeenCalledTimes(1);
    expect(state.workflows[0]?.workflow.name).toBe("编辑后的插件工作流");
  });

  it("names the restricted original Agent and restores the local preview on undo", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedDemoWorkflows(state);
    const record = state.workflows[0]!;
    record.sourcePluginId = "official/ora.example";
    record.draft.graph = record.draft.graph
      .replaceAll(AGENT_REF.codeagentcli, "foreign/author")
      .replaceAll("gpt-5", "retired-model");
    renderEditor(<WorkflowEditor />, state, undefined, false);
    const review = await screen.findByLabelText("Agent节点: 审查 Agent");
    await user.click(review.closest(".react-flow__node") ?? review);
    expect(
      await screen.findByText(/本机自动匹配.*foreign\/author/),
    ).toBeVisible();
    const pin = screen.getByRole("switch", {
      name: "仅限原 Agent（foreign/author）",
    });
    await user.click(pin);
    expect(pin).toBeChecked();
    expect(screen.queryByText(/本机自动匹配/)).toBeNull();
    expect(screen.getByLabelText("Agent 模型")).toHaveTextContent(
      "retired-model",
    );
    await user.click(screen.getByRole("button", { name: "撤销" }));
    const restored = await screen.findByLabelText("Agent节点: 审查 Agent");
    await user.click(restored.closest(".react-flow__node") ?? restored);
    expect(
      await screen.findByText(/本机自动匹配.*foreign\/author/),
    ).toBeVisible();
  });

  it("edits the existing Agent node through its structured execution contract", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.agentModelsByCli = {
      [AGENT_REF.codeagentcli]: [
        {
          id: "model",
          name: "Model",
          category: "model",
          type: "select",
          currentValue: "gpt-5",
          options: [{ value: "gpt-5", name: "gpt-5" }],
        },
      ],
    };
    renderEditor(undefined, state);

    const reviewNode = await screen.findByLabelText("Agent节点: 审查 Agent");
    expect(reviewNode).toHaveAttribute("data-workflow-node-id", "review");
    expect(within(reviewNode).getByText("Agent")).toBeInTheDocument();
    expect(within(reviewNode).queryByText("review")).not.toBeInTheDocument();
    await user.click(reviewNode.closest(".react-flow__node") ?? reviewNode);

    expect(screen.getByLabelText("Agent 模型")).toBeInTheDocument();
    expect(screen.getByLabelText("角色")).toHaveTextContent("Reviewer");
    expect(screen.getAllByText("必需 Skill")).toHaveLength(2);
    expect(screen.getByLabelText("自定义 Prompt")).toHaveTextContent(
      "按严重程度整理问题，并给出定位与修复建议。",
    );
    expect(screen.queryByText("输入上下文")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("项目权限")).not.toBeInTheDocument();
    expect(
      screen.getByRole("switch", { name: "结构化输出" }),
    ).not.toBeChecked();
    expect(screen.queryByText("使用输出策略")).not.toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByLabelText("Agent 模型")).toHaveTextContent("gpt-5");
    });
    const configuredParameters = within(reviewNode).getByLabelText("配置参数");
    expect(configuredParameters).toHaveTextContent("角色Reviewer");
    expect(configuredParameters).toHaveTextContent("CodeAgentCLI · gpt-5");
    expect(configuredParameters).toHaveTextContent(
      "必需 Skillcode-defect-scan",
    );
    expect(configuredParameters).not.toHaveTextContent(
      "按严重程度整理问题，并给出定位与修复建议。",
    );
  });

  it("opens system variables from the left toolbar as read-only cards", async () => {
    const user = userEvent.setup();
    renderEditor();

    const toolbar = await screen.findByRole("toolbar", {
      name: "画布工具",
    });
    const variablesButton = within(toolbar).getByRole("button", {
      name: "全局变量",
    });
    const annotationButton = within(toolbar).getByRole("button", {
      name: "添加注释",
    });
    expect(
      variablesButton.compareDocumentPosition(annotationButton) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).not.toBe(0);

    await user.click(variablesButton);
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText("系统变量")).toBeInTheDocument();
    expect(within(dialog).getByText("sys.workflow_id")).toBeInTheDocument();
    expect(within(dialog).getByText("当前工作流 ID")).toBeInTheDocument();
    expect(within(dialog).getByText("sys.timestamp")).toBeInTheDocument();
    expect(
      within(dialog).getByText("应用开始运行时的时间戳"),
    ).toBeInTheDocument();
    expect(within(dialog).queryByText("sys.user_id")).not.toBeInTheDocument();

    await user.click(
      within(dialog).getByRole("button", { name: "添加全局变量" }),
    );
    const customName = within(dialog).getByPlaceholderText(
      "global.variable_name",
    );
    const customValue = within(dialog).getByPlaceholderText("例如：text");
    expect(customName).toHaveValue("");
    expect(customValue).toHaveValue("");
    expect(within(dialog).getByRole("button", { name: "保存" })).toBeDisabled();

    await user.type(customName, "global.region");
    await user.type(customValue, "上海");
    expect(within(dialog).getByRole("button", { name: "保存" })).toBeEnabled();

    await user.click(within(dialog).getByLabelText("全局变量 3 类型"));
    await user.click(await screen.findByRole("option", { name: "integer" }));
    expect(customValue).toHaveValue("");
    expect(customValue).toHaveAttribute("placeholder", "例如：1");
    await user.type(customValue, "1.5");
    expect(customValue).toHaveAttribute("aria-invalid", "true");
    expect(
      within(dialog).getByText("值与 integer 类型不匹配。"),
    ).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "保存" })).toBeDisabled();
    await user.clear(customValue);
    await user.type(customValue, "2");
    expect(within(dialog).getByRole("button", { name: "保存" })).toBeEnabled();
  });

  it("limits node descriptions to 30 characters and shows their count", async () => {
    const user = userEvent.setup();
    renderEditor();

    const reviewNode = await screen.findByLabelText("Agent节点: 审查 Agent");
    await user.click(reviewNode.closest(".react-flow__node") ?? reviewNode);
    const description = screen.getByLabelText("说明");

    expect(description).toHaveAttribute("maxlength", "30");
    expect(screen.getByText("9/30")).toBeInTheDocument();
    fireEvent.change(description, {
      target: { value: "1234567890123456789012345678901" },
    });

    expect(screen.getByLabelText("说明")).toHaveValue(
      "123456789012345678901234567890",
    );
    expect(screen.getByText("30/30")).toBeInTheDocument();
  });

  it("searches Agent models and roles before updating their selections", async () => {
    const user = userEvent.setup();
    renderEditor();

    const reviewNode = await screen.findByLabelText("Agent节点: 审查 Agent");
    await user.click(reviewNode.closest(".react-flow__node") ?? reviewNode);

    await user.click(screen.getByLabelText("Agent 模型"));
    const modelSearch = screen.getByLabelText("搜索可用 Agent 模型");
    await user.type(modelSearch, "pickle");
    await user.click(
      await screen.findByRole("option", {
        name: "Big Pickle",
      }),
    );
    expect(screen.getByLabelText("Agent 模型")).toHaveTextContent(
      "CodeAgentCLI · Big Pickle",
    );

    await user.click(screen.getByLabelText("角色"));
    const roleSearch = screen.getByLabelText("搜索可用角色");
    await user.type(roleSearch, "tester");
    await user.click(screen.getByRole("option", { name: "Tester" }));
    expect(screen.getByLabelText("角色")).toHaveTextContent("Tester");
  });

  it("checks the configured Agent model in the editor's model picker", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.agentModelsByCli = {
      [AGENT_REF.codeagentcli]: [
        {
          id: "model",
          name: "Model",
          category: "model",
          type: "select",
          currentValue: "gpt-5",
          options: [
            { value: "gpt-5", name: "GPT 5" },
            { value: "gpt-5.2", name: "GPT 5.2" },
          ],
        },
      ],
    };
    renderEditor(undefined, state);

    const reviewNode = await screen.findByLabelText("Agent节点: 审查 Agent");
    await user.click(reviewNode.closest(".react-flow__node") ?? reviewNode);
    const modelSelect = screen.getByLabelText("Agent 模型");
    await waitFor(() => expect(modelSelect).toBeEnabled());
    await user.click(modelSelect);
    expect(
      await screen.findByRole("option", { name: "GPT 5" }),
    ).toHaveAttribute("data-checked", "true");
    expect(screen.getByRole("option", { name: "GPT 5.2" })).not.toHaveAttribute(
      "data-checked",
    );

    await user.click(screen.getByRole("option", { name: "GPT 5.2" }));
    expect(modelSelect).toHaveTextContent("GPT 5.2");
    await user.click(modelSelect);
    expect(
      await screen.findByRole("option", { name: "GPT 5.2" }),
    ).toHaveAttribute("data-checked", "true");
    expect(screen.getByRole("option", { name: "GPT 5" })).not.toHaveAttribute(
      "data-checked",
    );
  });

  it("checks the locally previewed Agent model when its CLI is the one being browsed", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.agentModelsByCli = Object.fromEntries(
      Object.values(AGENT_REF).map((agentRef) => [
        agentRef,
        agentRef === AGENT_REF.codeagentcli
          ? [
              {
                id: "model",
                name: "Model",
                category: "model" as const,
                type: "select" as const,
                currentValue: "gpt-5.2",
                options: [
                  { value: "gpt-5.2", name: "GPT 5.2" },
                  { value: "gpt-5.3", name: "GPT 5.3" },
                ],
              },
            ]
          : null,
      ]),
    );
    renderEditor(undefined, state);

    const reviewNode = await screen.findByLabelText("Agent节点: 审查 Agent");
    await user.click(reviewNode.closest(".react-flow__node") ?? reviewNode);
    expect(await screen.findByText(/本机自动匹配.*gpt-5/)).toBeVisible();
    const modelSelect = screen.getByLabelText("Agent 模型");
    await waitFor(() => expect(modelSelect).toBeEnabled());
    await user.click(modelSelect);
    expect(
      await screen.findByRole("option", { name: "GPT 5.2" }),
    ).toHaveAttribute("data-checked", "true");
    expect(screen.getByRole("option", { name: "GPT 5.3" })).not.toHaveAttribute(
      "data-checked",
    );
  });

  it("keeps a manually switched Agent CLI when that CLI reports no models", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.agents = [
      {
        id: "Architect",
        namespace: "local",
        name: "架构师",
        description: "role",
      },
      {
        id: "Planner",
        namespace: "local",
        name: "规划师",
        description: "role",
      },
      {
        id: "Researcher",
        namespace: "local",
        name: "研究员",
        description: "role",
      },
      {
        id: "Implementer",
        namespace: "local",
        name: "实施者",
        description: "role",
      },
      {
        id: "Reviewer",
        namespace: "local",
        name: "审查员",
        description: "role",
      },
      { id: "Tester", namespace: "local", name: "测试员", description: "role" },
      {
        id: "Debugger",
        namespace: "local",
        name: "调试员",
        description: "role",
      },
      {
        id: "Documentation Agent",
        namespace: "local",
        name: "文档专员",
        description: "role",
      },
    ];
    state.skills = [
      {
        id: "openspec-verify-change",
        namespace: "local",
        name: "openspec-verify-change",
        description: "skill",
        source: { kind: "local" } as const,
        availability: "available",
      },
    ];
    // NGA exists as a CLI but reports no model catalog, so
    // picking it must keep the node on NGA instead of snapping back to the
    // first CLI with discovered models.
    state.agentModelsByCli = { [AGENT_REF.nga]: null };
    renderEditor(<WorkflowEditor />, state);

    const reviewNode = await screen.findByLabelText("Agent节点: 审查 Agent");
    await user.click(reviewNode.closest(".react-flow__node") ?? reviewNode);

    const modelSelect = screen.getByLabelText("Agent 模型");
    await waitFor(() => expect(modelSelect).toBeEnabled());
    await user.click(modelSelect);
    await user.click(screen.getByRole("option", { name: /NGA/ }));

    expect(screen.getByText("没有可用 Agent 模型")).toBeInTheDocument();

    await user.keyboard("{Escape}");
    const preview = within(reviewNode).getByLabelText("配置参数");
    const estimate = screen.getByLabelText("Agent 模型").textContent!;
    expect(preview).toHaveTextContent(estimate);
    expect(screen.getByText(/本机自动匹配.*NGA/)).toBeVisible();
    const other = screen.getByLabelText("Agent节点: 理解改动");
    await user.click(other.closest(".react-flow__node") ?? other);
    await user.click(reviewNode.closest(".react-flow__node") ?? reviewNode);
    expect(screen.getByLabelText("Agent 模型")).toHaveTextContent(estimate);
    await user.click(screen.getByLabelText("Agent 模型"));
    expect(await screen.findByText("没有可用 Agent 模型")).toBeVisible();
  });

  it("creates new Agent nodes with the personal default and offers no automatic selection", async () => {
    const user = userEvent.setup();
    renderEditor();

    const reviewNode = await screen.findByLabelText("Agent节点: 审查 Agent");
    await user.click(reviewNode.closest(".react-flow__node") ?? reviewNode);
    const modelSelect = screen.getByLabelText("Agent 模型");
    await waitFor(() => expect(modelSelect).toBeEnabled());
    await user.click(screen.getByRole("button", { name: "Agent" }));

    expect(
      await screen.findByLabelText("Agent节点: Agent 1"),
    ).toBeInTheDocument();
    expect(
      within(screen.getByLabelText("Agent节点: Agent 1")).getByLabelText(
        "配置参数",
      ),
    ).toHaveTextContent("OpenCode · Big Pickle");
    await user.click(screen.getByLabelText("Agent 模型"));
    expect(
      await screen.findByRole("option", { name: "Big Pickle" }),
    ).toBeVisible();
    expect(screen.queryByRole("option", { name: /自动/ })).toBeNull();
  });

  it("shows an unreadable Skill as read failed in the editor instead of unavailable", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    renderEditor(undefined, state, () => {
      state.skills.push({
        id: "code-defect-scan",
        namespace: "local",
        name: "code-defect-scan",
        description: "skill",
        source: { kind: "local" } as const,
        availability: "unknown",
      });
    });

    const reviewNode = await screen.findByLabelText("Agent节点: 审查 Agent");
    await waitFor(() =>
      expect(within(reviewNode).getByLabelText("配置参数")).toHaveTextContent(
        "code-defect-scan · 本地",
      ),
    );
    expect(within(reviewNode).getByLabelText("配置参数")).toHaveTextContent(
      "读取失败",
    );
    await user.click(reviewNode.closest(".react-flow__node") ?? reviewNode);
    const skillSwitch = await screen.findByRole("switch", {
      name: "启用或禁用 code-defect-scan · 本地 · 读取失败",
    });
    expect(skillSwitch).toBeChecked();
    expect(
      screen.queryByRole("switch", {
        name: "启用或禁用 code-defect-scan · 本地 · 不可用",
      }),
    ).not.toBeInTheDocument();
  });

  it("keeps a read-failed Skill badge visible when the name is long", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    const longName =
      "code-defect-scan-with-an-extremely-long-skill-name-that-a-narrow-node-card-cannot-show-in-full";
    renderEditor(undefined, state, () => {
      state.skills.push({
        id: "code-defect-scan",
        namespace: "local",
        name: longName,
        description: "skill",
        source: { kind: "local" } as const,
        availability: "unknown",
      });
    });

    const reviewNode = await screen.findByLabelText("Agent节点: 审查 Agent");
    // The node summary truncates the name and source, so the status has to stand on its own.
    const summaryBadge = await within(reviewNode).findByText("读取失败");
    expect(summaryBadge).toHaveClass("shrink-0", "whitespace-nowrap");
    const summary = summaryBadge.closest("dl");
    if (summary === null) {
      throw new Error("the badge is not rendered inside the parameter summary");
    }
    expectUnclipped(summaryBadge, summary);
    expect(summary).toHaveTextContent(`${longName} · 本地`);

    await user.click(reviewNode.closest(".react-flow__node") ?? reviewNode);
    await screen.findByRole("switch", {
      name: `启用或禁用 ${longName} · 本地 · 读取失败`,
    });
    const inspector = document.querySelector("[data-workflow-inspector]");
    if (!(inspector instanceof HTMLElement)) {
      throw new Error("the inspector did not open");
    }
    const inspectorBadge = within(inspector).getByText("读取失败");
    expect(inspectorBadge).toHaveClass("shrink-0", "whitespace-nowrap");
    expectUnclipped(inspectorBadge, inspector);
  });

  it("adds, disables, and removes configured Agent Skills", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    renderEditor(undefined, state);

    const reviewNode = await screen.findByLabelText("Agent节点: 审查 Agent");
    await user.click(reviewNode.closest(".react-flow__node") ?? reviewNode);
    const existingSkillSwitch = await screen.findByRole("switch", {
      name: "启用或禁用 code-defect-scan · 未安装",
    });
    expect(existingSkillSwitch).toBeChecked();
    expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "添加 Skill" }));
    expect(screen.queryByText("missing-skill")).not.toBeInTheDocument();
    const skillSearch = screen.getByLabelText("搜索可添加的 Skill");
    await user.type(skillSearch, "archive");
    await user.click(
      screen.getByRole("option", { name: "openspec-archive-change · 本地" }),
    );

    const archiveSwitch = screen.getByRole("switch", {
      name: "启用或禁用 openspec-archive-change · 本地",
    });
    expect(archiveSwitch).toBeChecked();
    await waitFor(() => {
      const saved = JSON.parse(state.workflows[0]!.draft.graph);
      const skills = saved.nodes.flatMap(
        (node: { data: WorkflowNodeData }) =>
          node.data.agentConfig?.skills ?? [],
      );
      expect(skills).toContainEqual({
        skillId: "uuid-archive-change",
        enabled: true,
      });
      expect(skills).toContainEqual({
        skillId: "code-defect-scan",
        enabled: true,
      });
    });
    await user.click(archiveSwitch);
    expect(archiveSwitch).not.toBeChecked();

    await user.click(
      screen.getByRole("button", {
        name: "移除 openspec-archive-change · 本地",
      }),
    );
    expect(
      screen.queryByText("openspec-archive-change"),
    ).not.toBeInTheDocument();
  });

  it("routes inspector deletion through the shared React Flow store", async () => {
    const user = userEvent.setup();
    renderEditor();

    const reviewNode = await screen.findByLabelText("Agent节点: 审查 Agent");
    await user.click(reviewNode.closest(".react-flow__node") ?? reviewNode);
    await user.click(screen.getByRole("button", { name: "删除节点" }));

    await waitFor(() => {
      expect(
        screen.queryByLabelText("Agent节点: 审查 Agent"),
      ).not.toBeInTheDocument();
      expect(
        screen.queryByRole("button", {
          name: "Edge from quality to review",
        }),
      ).not.toBeInTheDocument();
      expect(
        screen.queryByRole("button", {
          name: "Edge from review to output",
        }),
      ).not.toBeInTheDocument();
    });
  });

  it("shows React Flow reconnect controls after selecting an edge", async () => {
    const user = userEvent.setup();
    renderEditor();

    const connection = await screen.findByRole("button", {
      name: "Edge from start to understand",
    });
    await user.click(connection);

    await waitFor(() => {
      expect(
        document.querySelector(".react-flow__edgeupdater-source"),
      ).not.toBeNull();
      expect(
        document.querySelector(".react-flow__edgeupdater-target"),
      ).not.toBeNull();
    });
  });

  it("does not resubmit a reconnect released back on the original port", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    renderEditor(undefined, state);

    const connection = await screen.findByRole("button", {
      name: "Edge from start to understand",
    });
    await user.click(connection);
    expect(screen.getByRole("button", { name: "撤销" })).toBeDisabled();

    const edgeTarget = document.querySelector<SVGElement>(
      ".react-flow__edgeupdater-target",
    );
    const understandInput = document.querySelector<HTMLElement>(
      '[data-workflow-input="understand"]',
    );
    expect(edgeTarget).not.toBeNull();
    expect(understandInput).not.toBeNull();
    // React Flow validates the drop against the port under the pointer; dropping on
    // the edge's own target port is valid, so it reports an unchanged connection.
    document.elementFromPoint = () => understandInput as HTMLElement;

    fireEvent.mouseDown(edgeTarget as SVGElement, {
      button: 0,
      clientX: 0,
      clientY: 0,
    });
    await act(async () => {
      document.dispatchEvent(
        new MouseEvent("mousemove", { bubbles: true, clientX: 1, clientY: 1 }),
      );
    });
    await act(async () => {
      document.dispatchEvent(
        new MouseEvent("mouseup", { bubbles: true, clientX: 1, clientY: 1 }),
      );
    });

    // The edge keeps its id and the editor records no history or autosave for it.
    expect(
      await screen.findByRole("button", {
        name: "Edge from start to understand",
      }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "撤销" })).toBeDisabled();
    const record = state.workflows.find(
      (candidate) => candidate.workflow.id === "code-review",
    )!;
    expect(record.draft.graph).not.toContain("xy-edge__");
  });

  it("creates a workflow from the left manager and allows renaming it", async () => {
    const user = userEvent.setup();
    renderEditor();

    await screen.findByText("代码审查工作流");
    await screen.findByLabelText("工作流画布");
    // Match the row-menu helper: open the Base UI menu with a single click event.
    fireEvent.click(screen.getByRole("button", { name: "新建或导入工作流" }));
    await user.click(
      await screen.findByRole("menuitem", { name: /新建工作流/ }),
    );
    const createDialog = await screen.findByRole("alertdialog", {
      name: "新建工作流",
    });
    const createNameInput = within(createDialog).getByLabelText("工作流名称");
    await user.type(createNameInput, "发布复盘");
    await user.click(
      within(createDialog).getByRole("button", { name: "新建工作流" }),
    );

    await waitFor(() => {
      expect(screen.getByDisplayValue("发布复盘")).toBeInTheDocument();
      expect(
        screen.getByRole("button", { name: "发布复盘" }),
      ).toBeInTheDocument();
    });
    const created = screen.getByRole("button", { name: "发布复盘" });
    const previous = screen.getByRole("button", { name: "代码审查工作流" });
    expect(
      created.compareDocumentPosition(previous) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
    expect(
      screen.queryByDisplayValue("代码审查工作流"),
    ).not.toBeInTheDocument();
    expect(screen.getByText("暂未发布")).toBeInTheDocument();

    openWorkflowActions("发布复盘");
    await user.click(screen.getByRole("menuitem", { name: "重命名" }));
    const renameDialog = await screen.findByRole("alertdialog", {
      name: "重命名“发布复盘”",
    });
    const renameNameInput = within(renameDialog).getByDisplayValue("发布复盘");
    await user.clear(renameNameInput);
    await user.type(renameNameInput, "发布复盘 v2");
    await user.click(
      within(renameDialog).getByRole("button", { name: "重命名" }),
    );

    await waitFor(() => {
      expect(screen.getByDisplayValue("发布复盘 v2")).toBeInTheDocument();
    });
  });

  it("clears the library search so a created workflow stays visible and selected", async () => {
    const user = userEvent.setup();
    renderEditor();

    await screen.findByText("代码审查工作流");
    fireEvent.change(screen.getByPlaceholderText("搜索工作流"), {
      target: { value: "代码审查工作流" },
    });
    expect(
      screen.queryByRole("button", { name: "错开并行演示" }),
    ).not.toBeInTheDocument();

    // Match the row-menu helper: open the Base UI menu with a single click event.
    fireEvent.click(screen.getByRole("button", { name: "新建或导入工作流" }));
    await user.click(
      await screen.findByRole("menuitem", { name: /新建工作流/ }),
    );
    const createDialog = await screen.findByRole("alertdialog", {
      name: "新建工作流",
    });
    await user.type(
      within(createDialog).getByLabelText("工作流名称"),
      "发布复盘",
    );
    await user.click(
      within(createDialog).getByRole("button", { name: "新建工作流" }),
    );

    await waitFor(() => {
      expect(screen.getByDisplayValue("发布复盘")).toBeInTheDocument();
      expect(
        screen.getByRole("button", { name: "发布复盘" }),
      ).toBeInTheDocument();
    });
    expect(screen.getByPlaceholderText("搜索工作流")).toHaveValue("");
    expect(screen.getByText("错开并行演示")).toBeInTheDocument();
  });

  it("keeps the create dialog open when creating a workflow fails", async () => {
    const user = userEvent.setup();
    renderEditor(undefined, createFixtureState(), (handlers) => {
      handlers.createWorkflow = async () => {
        throw new Error("disk full");
      };
    });

    await screen.findByText("代码审查工作流");
    // Match the row-menu helper: open the Base UI menu with a single click event.
    fireEvent.click(screen.getByRole("button", { name: "新建或导入工作流" }));
    await user.click(
      await screen.findByRole("menuitem", { name: /新建工作流/ }),
    );
    const createDialog = await screen.findByRole("alertdialog", {
      name: "新建工作流",
    });
    await user.type(
      within(createDialog).getByLabelText("工作流名称"),
      "发布复盘",
    );
    await user.click(
      within(createDialog).getByRole("button", { name: "新建工作流" }),
    );

    expect(
      await screen.findByRole("alertdialog", { name: "新建工作流" }),
    ).toBeInTheDocument();
    expect(await within(createDialog).findByRole("alert")).toBeInTheDocument();
    expect(within(createDialog).getByLabelText("工作流名称")).toHaveValue(
      "发布复盘",
    );
  });

  it("opens the new-workflow dialog from Ctrl+N instead of starting a chat", async () => {
    renderEditor();
    await screen.findByLabelText("工作流画布");

    await waitFor(() => {
      expect(useWorkflowEditorStore.getState().actions).not.toBeNull();
    });
    fireEvent.keyDown(window, { key: "n", ctrlKey: true });

    expect(
      await screen.findByRole("alertdialog", { name: "新建工作流" }),
    ).toBeInTheDocument();
  });

  it("describes delete as a permanent workflow deletion", async () => {
    const user = userEvent.setup();
    renderEditor();
    await screen.findByText("代码审查工作流");
    openWorkflowActions("代码审查工作流");
    await user.click(screen.getByRole("menuitem", { name: "删除" }));
    const deleteDialog = await screen.findByRole("alertdialog", {
      name: "删除“代码审查工作流”？",
    });
    expect(deleteDialog).toHaveTextContent("已停稳的历史运行仍可查看和删除");
    expect(deleteDialog).toHaveTextContent("此操作无法撤销");
    expect(deleteDialog).toHaveTextContent(
      "存在待启动、运行中或尚未停稳的执行时，无法删除该工作流。",
    );
    expect(deleteDialog).not.toHaveTextContent("mock");
  });

  it("explains the archived history and active-run deletion gate in English", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    renderEditor();
    await screen.findByText("Code review workflow");
    fireEvent.click(
      screen.getByRole("button", {
        name: "Open actions for Code review workflow",
      }),
    );
    await user.click(screen.getByRole("menuitem", { name: "Delete" }));
    const deleteDialog = await screen.findByRole("alertdialog", {
      name: "Delete “Code review workflow”?",
    });
    expect(deleteDialog).toHaveTextContent(
      "Stopped historical runs remain available to view or delete.",
    );
    expect(deleteDialog).toHaveTextContent(
      "Runs that are waiting to start, running, or still stopping block workflow deletion.",
    );
    expect(deleteDialog).toHaveTextContent("This action cannot be undone.");
  });

  it("copies the current draft, opens the copy, and chains the localized suffix", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    renderEditor(undefined, state);

    await screen.findByDisplayValue("代码审查工作流");
    const source = state.workflows.find(
      (record) => record.workflow.id === "code-review",
    );
    expect(source).toBeDefined();

    openWorkflowActions("代码审查工作流");
    await user.click(screen.getByRole("menuitem", { name: "复制" }));

    await waitFor(() => {
      expect(
        screen.getByDisplayValue("代码审查工作流 - 副本"),
      ).toBeInTheDocument();
    });
    const firstCopy = state.workflows.find(
      (record) => record.workflow.name === "代码审查工作流 - 副本",
    );
    expect(firstCopy).toBeDefined();
    expect(firstCopy?.workflow.id).not.toBe(source?.workflow.id);
    expect(firstCopy?.draft.graph).toBe(source?.draft.graph);
    expect(firstCopy?.published).toEqual([]);

    openWorkflowActions("代码审查工作流 - 副本");
    await user.click(screen.getByRole("menuitem", { name: "复制" }));

    await waitFor(() => {
      expect(
        screen.getByDisplayValue("代码审查工作流 - 副本 - 副本"),
      ).toBeInTheDocument();
    });
  });

  it.each([
    ["Agent", "agent"],
    ["条件分支", "condition"],
    ["输出", "output"],
    ["退出循环", "loopExit"],
  ])(
    "adds and persists a loop %s through its member output menu",
    async (label, kind) => {
      const state = createFixtureState();
      const user = userEvent.setup();
      const view = renderEditor(<WorkflowEditor />, state);
      await screen.findByLabelText("工作流画布");
      await user.click(screen.getByRole("button", { name: "循环" }));
      expect(screen.queryByRole("button", { name: "退出循环" })).toBeNull();
      const port = await screen.findByLabelText("从循环 Agent开始连接");
      await user.hover(port);
      expect(screen.getByLabelText("在 循环 Agent 后添加节点")).toHaveClass(
        "opacity-100",
      );
      await user.click(port);
      expect(
        (await screen.findAllByRole("menuitem")).map(
          (item) => item.textContent,
        ),
      ).toEqual(["Agent", "脚本运行", "条件分支", "输出", "退出循环"]);
      await user.click(screen.getByRole("menuitem", { name: label }));
      await waitFor(
        () => {
          const graph = JSON.parse(state.workflows[0]!.draft.graph) as {
            nodes: WorkflowDefinitionNode[];
            edges: WorkflowDefinitionEdge[];
          };
          const added = graph.nodes.find((node) => node.id === `${kind}-1`)!;
          expect(added).toMatchObject({
            data: { kind, containerId: "loop-1" },
          });
          expect(graph.edges).toEqual(
            expect.arrayContaining([
              expect.objectContaining({
                source: "loop-1-agent",
                target: added.id,
              }),
            ]),
          );
          const loop = graph.nodes.find((node) => node.id === "loop-1")!;
          expect(loop.initialWidth).toBeGreaterThan(
            added.position.x +
              (kind === "condition" ? 320 : WORKFLOW_NODE_WIDTH),
          );
        },
        { timeout: 3_000 },
      );
      if (kind === "loopExit") {
        expect(screen.queryByLabelText("从退出循环 1开始连接")).toBeNull();
      }
      if (kind === "condition") {
        await user.click(screen.getByLabelText("从条件分支 1开始连接 · else"));
        await user.click(
          await screen.findByRole("menuitem", { name: "Agent" }),
        );
        await waitFor(
          () => {
            const graph = JSON.parse(state.workflows[0]!.draft.graph);
            expect(graph.edges).toEqual(
              expect.arrayContaining([
                expect.objectContaining({
                  source: "condition-1",
                  sourceHandle: "else",
                  target: "agent-1",
                }),
              ]),
            );
          },
          { timeout: 3_000 },
        );
        await user.click(screen.getByRole("button", { name: "撤销" }));
        await waitFor(() =>
          expect(
            document.querySelector('[data-workflow-node-id="agent-1"]'),
          ).toBeNull(),
        );
        await user.click(screen.getByRole("button", { name: "重做" }));
        await waitFor(() =>
          expect(
            document.querySelector('[data-workflow-node-id="agent-1"]'),
          ).not.toBeNull(),
        );
      }
      view.unmount();
      renderEditor(<WorkflowEditor />, state, undefined, false);
      await waitFor(() =>
        expect(
          document.querySelector(`[data-workflow-node-id="${kind}-1"]`),
        ).not.toBeNull(),
      );
    },
  );

  it("persists loop end conditions through draft saving and reopening", async () => {
    const state = createFixtureState();
    const user = userEvent.setup();
    const view = renderEditor(<WorkflowEditor />, state);
    await screen.findByLabelText("工作流画布");
    await user.click(screen.getByRole("button", { name: "循环" }));
    await screen.findByLabelText("循环节点: 循环 1");
    await waitFor(
      () => {
        expect(
          JSON.parse(state.workflows[0]!.draft.graph).nodes.some(
            (node: { id: string }) => node.id === "loop-1",
          ),
        ).toBe(true);
      },
      { timeout: 3_000 },
    );
    act(() => screen.getByLabelText("条件 1").focus());
    await user.keyboard("{ArrowDown}");
    await user.click(await screen.findByRole("option", { name: "包含" }));
    await waitFor(() =>
      expect(screen.queryByRole("listbox")).not.toBeInTheDocument(),
    );
    act(() => screen.getByLabelText("值 1").focus());
    await user.keyboard("APPROVED");
    await waitFor(() =>
      expect(screen.getByLabelText("值 1").dataset.composerText).toBe(
        "APPROVED",
      ),
    );
    const expected = {
      logic: "and",
      conditions: [
        {
          variableSelector: ["loop-1-agent", "output"],
          operator: "contains",
          value: "APPROVED",
        },
      ],
    };
    await waitFor(
      () => {
        const graph = JSON.parse(state.workflows[0]!.draft.graph);
        expect(
          graph.nodes.find((node: { id: string }) => node.id === "loop-1").data
            .loopConfig.until,
        ).toEqual(expected);
      },
      { timeout: 3_000 },
    );
    view.unmount();
    renderEditor(<WorkflowEditor />, state, undefined, false);
    const loop = await screen.findByLabelText("循环节点: 循环 1");
    await user.click(loop.closest(".react-flow__node") ?? loop);
    expect((await screen.findByLabelText("值 1")).dataset.composerText).toBe(
      "APPROVED",
    );
    expect(screen.getByLabelText("条件 1")).toHaveTextContent("包含");
  });

  it("auto-saves draft edits after the debounce window", async () => {
    const state = createFixtureState();
    renderEditor(<WorkflowEditor />, state);
    const nameInput = await screen.findByLabelText("工作流名称");
    const openId = state.workflows[0]?.workflow.id;
    expect(openId).toBeDefined();

    await waitFor(() => {
      expect(screen.getByText(/已实时保存 最近修改时间：/)).toBeInTheDocument();
    });

    fireEvent.change(nameInput, { target: { value: "自动保存草稿" } });

    await waitFor(
      () => {
        const record = state.workflows.find(
          (item) => item.workflow.id === openId,
        );
        expect(record?.workflow.name).toBe("自动保存草稿");
        expect(
          screen.getByText(/已实时保存 最近修改时间：/),
        ).toBeInTheDocument();
      },
      { timeout: 3_000 },
    );
  });

  it("keeps edits only for the mounted demo session", async () => {
    const view = renderEditor();
    const nameInput = await screen.findByLabelText("工作流名称");

    fireEvent.change(nameInput, { target: { value: "当前会话草稿" } });
    expect(screen.getByDisplayValue("当前会话草稿")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "保存" }),
    ).not.toBeInTheDocument();

    view.unmount();
    renderEditor();
    expect(
      await screen.findByDisplayValue("代码审查工作流"),
    ).toBeInTheDocument();
  });

  it("preserves the current draft when the display language changes", async () => {
    renderEditor();
    const nameInput = await screen.findByLabelText("工作流名称");

    fireEvent.change(nameInput, { target: { value: "保留这个草稿" } });
    await act(() => appI18n.changeLanguage("en-US"));

    expect(screen.getByDisplayValue("保留这个草稿")).toBeInTheDocument();
    expect(screen.getByLabelText("Workflow canvas")).toBeInTheDocument();
  });

  it("localizes workflow chrome and mock content in English", async () => {
    await appI18n.changeLanguage("en-US");
    renderEditor();

    expect(await screen.findByText("Code review workflow")).toBeInTheDocument();
    expect(await screen.findByLabelText("Workflow canvas")).toBeInTheDocument();
    expect(
      screen.getByText(
        "Pointer mode: left-drag to box-select · Hand mode: left-drag to pan · Middle-drag to pan · Scroll to zoom · Nodes snap to the grid and to nearby nodes",
      ),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Deploy to project" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Test run" }),
    ).not.toBeInTheDocument();
  });

  it("uses the English copy suffix when copying in English", async () => {
    const user = userEvent.setup();
    await appI18n.changeLanguage("en-US");
    renderEditor();

    await screen.findByDisplayValue("Code review workflow");
    fireEvent.click(
      screen.getByRole("button", {
        name: "Open actions for Code review workflow",
      }),
    );
    await user.click(screen.getByRole("menuitem", { name: "Copy" }));

    await waitFor(() => {
      expect(
        screen.getByDisplayValue("Code review workflow - copy"),
      ).toBeInTheDocument();
    });
  });

  it("deleting the selected workflow auto-selects the next one and loads its canvas", async () => {
    const user = userEvent.setup();
    renderEditor();

    // The mock library is seeded with code-review first and auto-selected.
    await screen.findByText("代码审查工作流");
    await screen.findByLabelText("工作流画布");
    expect(screen.getByDisplayValue("代码审查工作流")).toBeInTheDocument();

    // Delete the currently selected workflow.
    openWorkflowActions("代码审查工作流");
    await user.click(screen.getByRole("menuitem", { name: "删除" }));
    const deleteDialog = await screen.findByRole("alertdialog", {
      name: "删除“代码审查工作流”？",
    });
    await user.click(
      within(deleteDialog).getByRole("button", { name: "删除" }),
    );

    // The deleted workflow leaves the list and the first remaining one becomes selected,
    // without a "workflow not found" error or a stale canvas from the deleted workflow.
    await waitFor(() => {
      expect(
        screen.queryByRole("button", { name: "打开代码审查工作流的操作菜单" }),
      ).not.toBeInTheDocument();
    });
    expect(screen.getByText("错开并行演示")).toBeInTheDocument();
    expect(screen.getByDisplayValue("错开并行演示")).toBeInTheDocument();
    expect(screen.queryByText("未找到该工作流。")).not.toBeInTheDocument();
  });

  it("clears a leftover manager error when Back leaves the editor", async () => {
    const user = userEvent.setup();
    useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
    useWorkflowEditorStore.setState({ managerError: "stale import error" });
    renderEditor();

    await screen.findByLabelText("工作流名称");
    await user.click(screen.getByRole("button", { name: /返回|Back/ }));

    await waitFor(() => {
      expect(useUiStore.getState().workflowEditorOpen).toBe(false);
    });
    expect(useWorkflowEditorStore.getState().managerError).toBeNull();
  });

  it("keeps the editor open and reports when leaving cannot flush the draft", async () => {
    const user = userEvent.setup();
    useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
    renderEditor(undefined, createFixtureState(), (handlers) => {
      handlers.updateDraft = async () => {
        throw new Error("disk full");
      };
    });

    await screen.findByLabelText("工作流名称");
    await user.click(screen.getByRole("button", { name: /返回|Back/ }));

    expect(await screen.findByRole("alert")).toBeInTheDocument();
    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
  });

  it("routes the shared leave guard through the mounted editor's draft flush", async () => {
    useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
    renderEditor();

    await screen.findByLabelText("工作流名称");
    await act(async () => {
      await expect(leaveWorkflowEditor()).resolves.toBe(true);
    });

    expect(useUiStore.getState().workflowEditorOpen).toBe(false);
  });

  it("keeps the editor open through the shared leave guard when the draft cannot flush", async () => {
    useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
    renderEditor(undefined, createFixtureState(), (handlers) => {
      handlers.updateDraft = async () => {
        throw new Error("disk full");
      };
    });

    await screen.findByLabelText("工作流名称");
    await act(async () => {
      await expect(leaveWorkflowEditor()).resolves.toBe(false);
    });

    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
  });

  it("stops owning the shared leave guard once the editor unmounts", async () => {
    const updateDraft = vi.fn();
    const { unmount } = renderEditor(
      undefined,
      createFixtureState(),
      (handlers) => {
        const original = handlers.updateDraft;
        if (original === undefined) {
          throw new Error("fixture handlers must expose updateDraft");
        }
        handlers.updateDraft = async (req) => {
          updateDraft(req);
          return original(req);
        };
      },
    );

    await screen.findByLabelText("工作流名称");
    unmount();
    const callsBeforeLeave = updateDraft.mock.calls.length;

    useUiStore.setState({ workflowEditorOpen: true });
    await act(async () => {
      await expect(leaveWorkflowEditor()).resolves.toBe(true);
    });

    // An unmounted editor owns no draft, so the stale flag closes without a write.
    expect(updateDraft.mock.calls.length).toBe(callsBeforeLeave);
    expect(useUiStore.getState().workflowEditorOpen).toBe(false);
  });

  it("reports a successful leave when the host unmounts the editor as the flag closes", async () => {
    useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
    renderEditor(<EditorHost />);

    await screen.findByLabelText("工作流名称");
    await act(async () => {
      await expect(leaveWorkflowEditor()).resolves.toBe(true);
    });

    // Closing the flag unmounts the editor, and its layout-effect cleanup clears the
    // registration before the guard reports: that must still count as a successful leave.
    expect(useUiStore.getState().workflowEditorOpen).toBe(false);
    expect(screen.queryByLabelText("工作流名称")).not.toBeInTheDocument();
  });

  it("blocks a stale leave while the user has reopened the editor", async () => {
    useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
    const save = deferred();
    renderEditor(<EditorHost />, createFixtureState(), (handlers) => {
      handlers.updateDraft = async () => {
        await save.promise;
        throw new Error("disk full");
      };
    });

    await screen.findByLabelText("工作流名称");
    let pending: Promise<boolean> | undefined;
    await act(async () => {
      pending = leaveWorkflowEditor();
    });

    // Another pane closes the editor and the user reopens it while the first save is writing.
    await act(async () => {
      useUiStore.setState({ workflowEditorOpen: false });
    });
    await act(async () => {
      useUiStore.setState({ workflowEditorOpen: true });
    });
    await screen.findByLabelText("工作流名称");

    await act(async () => {
      save.resolve();
      await expect(pending).resolves.toBe(false);
    });

    // The reopened editor owns a draft, so the stale flush never authorizes navigation.
    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
    expect(screen.getByLabelText("工作流名称")).toBeInTheDocument();
  });

  it("keeps a reopened editor open when a stale leave finishes flushing successfully", async () => {
    useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
    const save = deferred();
    renderEditor(<EditorHost />, createFixtureState(), (handlers) => {
      const original = handlers.updateDraft;
      if (original === undefined) {
        throw new Error("fixture handlers must expose updateDraft");
      }
      let delayed = false;
      handlers.updateDraft = async (request) => {
        if (!delayed) {
          delayed = true;
          await save.promise;
        }
        return original(request);
      };
    });

    await screen.findByLabelText("工作流名称");
    let pending: Promise<boolean> | undefined;
    await act(async () => {
      pending = leaveWorkflowEditor();
    });

    // Another pane closes the editor and the user reopens it while the first save is writing.
    await act(async () => {
      useUiStore.setState({ workflowEditorOpen: false });
    });
    await act(async () => {
      useUiStore.setState({ workflowEditorOpen: true });
    });
    await screen.findByLabelText("工作流名称");

    // The old editor's flush succeeds after the reopen: its leave flow must not close the
    // flag that now belongs to the newly mounted editor.
    await act(async () => {
      save.resolve();
      await expect(pending).resolves.toBe(false);
    });

    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
    expect(screen.getByLabelText("工作流名称")).toBeInTheDocument();
  });

  it("keeps a reopened editor open when the Back button's stale flush finishes", async () => {
    const user = userEvent.setup();
    useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
    const save = deferred();
    renderEditor(<EditorHost />, createFixtureState(), (handlers) => {
      const original = handlers.updateDraft;
      if (original === undefined) {
        throw new Error("fixture handlers must expose updateDraft");
      }
      let delayed = false;
      handlers.updateDraft = async (request) => {
        if (!delayed) {
          delayed = true;
          await save.promise;
        }
        return original(request);
      };
    });

    await screen.findByLabelText("工作流名称");
    await user.click(screen.getByRole("button", { name: /返回|Back/ }));

    // Another pane closes the editor and the user reopens it while the first save is writing.
    await act(async () => {
      useUiStore.setState({ workflowEditorOpen: false });
    });
    await act(async () => {
      useUiStore.setState({ workflowEditorOpen: true });
    });
    await screen.findByLabelText("工作流名称");

    // The old editor's flush succeeds after the reopen: its leave flow must not close the
    // flag that now belongs to the newly mounted editor.
    await act(async () => {
      save.resolve();
      // Drain the old editor's flush and leave continuation before asserting the new editor.
      await new Promise<void>((resolve) => {
        setTimeout(resolve, 0);
      });
    });

    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
    expect(screen.getByLabelText("工作流名称")).toBeInTheDocument();
  });

  it("keeps a reopened editor open when the sidebar's stale leave finishes", async () => {
    useUiStore.setState({ workflowEditorOpen: true });
    const save = deferred();
    renderEditor(<EditorHost />, createFixtureState(), (handlers) => {
      const original = handlers.updateDraft;
      if (original === undefined) {
        throw new Error("fixture handlers must expose updateDraft");
      }
      let delayed = false;
      handlers.updateDraft = async (request) => {
        if (!delayed) {
          delayed = true;
          await save.promise;
        }
        return original(request);
      };
    });

    await screen.findByLabelText("工作流名称");
    const actions = useWorkflowEditorStore.getState().actions;
    expect(actions).not.toBeNull();
    let pending: Promise<void> | undefined;
    await act(async () => {
      pending = actions!.leave();
    });

    // Another pane closes the editor and the user reopens it while the first save is writing.
    await act(async () => {
      useUiStore.setState({ workflowEditorOpen: false });
    });
    await act(async () => {
      useUiStore.setState({ workflowEditorOpen: true });
    });
    await screen.findByLabelText("工作流名称");

    // The old editor's flush succeeds after the reopen: its leave flow must not close the
    // flag that now belongs to the newly mounted editor.
    await act(async () => {
      save.resolve();
      await pending;
    });

    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
    expect(screen.getByLabelText("工作流名称")).toBeInTheDocument();
  });

  it("shows the empty-library action only after the library loads with no workflows", async () => {
    renderEditor(undefined, createFixtureState(), undefined, false);

    expect(screen.queryAllByText("还没有工作流")).toHaveLength(0);
    // Both the main pane and the sidebar list offer first-run actions.
    await waitFor(() =>
      expect(screen.getAllByText("还没有工作流")).toHaveLength(2),
    );
    expect(screen.queryByLabelText("工作流画布")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "导入" })).toBeInTheDocument();
  });

  it("shows a retryable error when the workflow library fails to load", async () => {
    const user = userEvent.setup();
    renderEditor(undefined, createFixtureState(), (handlers) => {
      const list = handlers.listWorkflows!;
      let failed = false;
      handlers.listWorkflows = async (request) => {
        if (!failed) {
          failed = true;
          throw new Error("unavailable");
        }
        return list(request);
      };
    });

    expect(await screen.findByText("无法加载工作流。")).toBeInTheDocument();
    expect(screen.queryByLabelText("工作流画布")).not.toBeInTheDocument();
    expect(screen.queryByText("还没有工作流")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "重试" }));

    expect(await screen.findByLabelText("工作流画布")).toBeInTheDocument();
  });

  it("shows a retryable error when the selected draft fails to load", async () => {
    renderEditor(undefined, createFixtureState(), (handlers) => {
      handlers.getWorkflow = async () => {
        throw new Error("unavailable");
      };
    });

    expect(await screen.findByText("无法加载工作流。")).toBeInTheDocument();
    expect(screen.queryByLabelText("工作流画布")).not.toBeInTheDocument();
  });

  it("surfaces manager errors in the editor chrome when the sidebar is collapsed", async () => {
    useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
    useWorkflowEditorStore.setState({ managerError: "disk full" });
    renderEditor();

    expect(await screen.findByRole("alert")).toHaveTextContent("disk full");
  });

  it("reports the invalid edge when confirming an import instead of a transport error", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    renderEditor(undefined, state);
    await screen.findByLabelText("工作流画布");
    const workflowCount = state.workflows.length;
    const imported = createMockWorkflow("zh-CN");
    const invalidEdge = imported.edges[2]!;
    delete (invalidEdge as Partial<typeof invalidEdge>).id;

    fireEvent.click(screen.getByRole("button", { name: "新建或导入工作流" }));
    await user.click(
      await screen.findByRole("menuitem", { name: "导入工作流…" }),
    );
    const pickDialog = await screen.findByRole("dialog");
    await user.upload(
      within(pickDialog).getByLabelText("拖入文件，或点击选择"),
      new File([JSON.stringify(imported)], "missing-edge-id.json", {
        type: "application/json",
      }),
    );
    const dialog = await screen.findByRole("dialog");
    await within(dialog).findByText("确认导入");
    await user.click(
      within(dialog).getByRole("button", { name: /^(仍然)?导入$/ }),
    );

    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      `工作流定义无效：edge[2] ("${invalidEdge.source}" → "${invalidEdge.target}") is missing id`,
    );
    expect(dialog).not.toHaveTextContent("Ora 返回了无法识别的响应。");
    expect(state.workflows).toHaveLength(workflowCount);
  });

  it("reports a null edge when confirming an import instead of a transport error", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    renderEditor(undefined, state);
    await screen.findByLabelText("工作流画布");
    const workflowCount = state.workflows.length;
    const imported = createMockWorkflow("zh-CN");
    imported.edges[2] = null as unknown as (typeof imported.edges)[number];

    fireEvent.click(screen.getByRole("button", { name: "新建或导入工作流" }));
    await user.click(
      await screen.findByRole("menuitem", { name: "导入工作流…" }),
    );
    const pickDialog = await screen.findByRole("dialog");
    await user.upload(
      within(pickDialog).getByLabelText("拖入文件，或点击选择"),
      new File([JSON.stringify(imported)], "null-edge.json", {
        type: "application/json",
      }),
    );
    const dialog = await screen.findByRole("dialog");
    await within(dialog).findByText("确认导入");
    await user.click(
      within(dialog).getByRole("button", { name: /^(仍然)?导入$/ }),
    );

    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "工作流定义无效：edge[2] must be an object",
    );
    expect(dialog).not.toHaveTextContent("Ora 返回了无法识别的响应。");
    expect(state.workflows).toHaveLength(workflowCount);
  });

  it("wraps an unbroken node id in the import validation error", async () => {
    const user = userEvent.setup();
    // With the sidebar collapsed, the error is mirrored in the header strip.
    act(() => {
      useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
    });
    const state = createFixtureState();
    renderEditor(undefined, state);
    await screen.findByLabelText("工作流画布");
    const workflowCount = state.workflows.length;
    const imported = createMockWorkflow("zh-CN");
    const longId = "node-" + "x".repeat(512);
    imported.nodes[0]!.id = longId;
    imported.nodes[1]!.id = longId;

    fireEvent.click(screen.getByRole("button", { name: "新建或导入工作流" }));
    await user.click(
      await screen.findByRole("menuitem", { name: "导入工作流…" }),
    );
    const pickDialog = await screen.findByRole("dialog");
    await user.upload(
      within(pickDialog).getByLabelText("拖入文件，或点击选择"),
      new File([JSON.stringify(imported)], "long-node-id.json", {
        type: "application/json",
      }),
    );
    const dialog = await screen.findByRole("dialog");
    await within(dialog).findByText("确认导入");
    await user.click(
      within(dialog).getByRole("button", { name: /^(仍然)?导入$/ }),
    );

    const alert = await within(dialog).findByRole("alert");
    expect(alert).toHaveTextContent(`duplicate node id ${longId}`);
    expect(alert).toHaveClass("break-words");
    // The same message is mirrored in the collapsed-sidebar strip.
    const sidebarAlert = screen
      .getAllByRole("alert")
      .find((candidate) => !dialog.contains(candidate));
    expect(sidebarAlert).toHaveTextContent(`duplicate node id ${longId}`);
    expect(sidebarAlert).toHaveClass("break-words");
    act(() => {
      useUiStore.setState({ sidebarCollapsed: false });
    });
    expect(state.workflows).toHaveLength(workflowCount);
  });

  it("previews imported plugin dependencies before creating and publishing", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    renderEditor(undefined, state);
    await screen.findByLabelText("工作流画布");

    const imported = createMockWorkflow("zh-CN");
    imported.name = "导入的审查";
    const agent = imported.nodes.find((node) => node.data.kind === "agent");
    if (agent?.data.agentConfig === undefined) {
      throw new Error("fixture must contain an Agent node");
    }
    agent.data.agentConfig = {
      ...agent.data.agentConfig,
      promptInactivity: "wait",
      mcps: [{ mcpId: "acme/missing-mcp", enabled: true }],
      skills: [{ skillId: "openspec-explore", enabled: true }],
    };

    // Match the row-menu helper: open the Base UI menu with a single click event.
    fireEvent.click(screen.getByRole("button", { name: "新建或导入工作流" }));
    await user.click(
      await screen.findByRole("menuitem", { name: "导入工作流…" }),
    );
    const pickDialog = await screen.findByRole("dialog");
    expect(
      within(pickDialog).getByText("支持 .json / .reactflow.json"),
    ).toBeInTheDocument();
    await user.upload(
      within(pickDialog).getByLabelText("拖入文件，或点击选择"),
      new File([JSON.stringify(imported)], "导入的审查.v9.reactflow.json", {
        type: "application/json",
      }),
    );

    const dialog = await screen.findByRole("dialog");
    expect(await within(dialog).findByText("确认导入")).toBeInTheDocument();
    expect(
      within(dialog).getAllByText("acme/missing-mcp").length,
    ).toBeGreaterThan(0);
    expect(within(dialog).getAllByText("未安装").length).toBeGreaterThan(0);
    expect(within(dialog).getAllByText("已安装").length).toBeGreaterThan(0);
    expect(within(dialog).getAllByText("去安装").length).toBeGreaterThan(0);
    expect(within(dialog).getByDisplayValue("v9")).toBeInTheDocument();

    // A missing dependency deep-links to the marketplace, searching for its identity.
    const missingRow = within(dialog)
      .getAllByText("acme/missing-mcp")[0]
      .closest("li");
    if (missingRow === null) {
      throw new Error("missing dependency row not rendered");
    }
    await user.click(
      within(missingRow).getByRole("button", { name: "去安装" }),
    );
    expect(useUiStore.getState()).toMatchObject({
      settingsOpen: true,
      settingsCategory: "plugins",
      pluginSettingsRequest: {
        kind: "marketplaceSearch",
        query: "acme/missing-mcp",
      },
    });
    act(() =>
      useUiStore.setState({
        settingsOpen: false,
        pluginSettingsRequest: null,
      }),
    );
    // Nothing is persisted while the preview is open.
    expect(
      state.workflows.some((record) => record.workflow.name === "导入的审查"),
    ).toBe(false);

    await user.click(within(dialog).getByRole("button", { name: "仍然导入" }));

    await waitFor(() => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });
    await waitFor(() => {
      const record = state.workflows.find(
        (item) => item.workflow.name === "导入的审查",
      );
      expect(record?.published.map((snapshot) => snapshot.version)).toEqual([
        "v9",
      ]);
      expect(
        parseWorkflowGraph(record!.published[0]!.graph).nodes.find(
          (node) => node.id === agent.id,
        )?.data.agentConfig,
      ).toEqual(agent.data.agentConfig);
    });
    expect(await screen.findByDisplayValue("导入的审查")).toBeInTheDocument();
    expect(screen.getByText("新导入")).toBeInTheDocument();
  });

  it("previews an imported file with a missing provider without replacing its executor", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    renderEditor(undefined, state);
    await screen.findByLabelText("工作流画布");
    const imported = createMockWorkflow("zh-CN");
    imported.name = "跨机器导入";
    const agent = imported.nodes.find((node) => node.data.kind === "agent")!;
    const original = { agentCli: "foreign/author", modelId: "old-model" };
    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      executor: original,
      skills: [],
      mcps: [],
    };
    fireEvent.click(screen.getByRole("button", { name: "新建或导入工作流" }));
    await user.click(
      await screen.findByRole("menuitem", { name: "导入工作流…" }),
    );
    const dialog = await screen.findByRole("dialog");
    await user.upload(
      within(dialog).getByLabelText("拖入文件，或点击选择"),
      new File([JSON.stringify(imported)], "跨机器导入.v1.reactflow.json", {
        type: "application/json",
      }),
    );
    await screen.findByText("确认导入");
    await user.click(screen.getByRole("button", { name: /^(仍然)?导入$/ }));
    await screen.findByDisplayValue("跨机器导入");
    const node = await screen.findByLabelText("Agent节点: " + agent.data.title);
    await user.click(node.closest(".react-flow__node") ?? node);
    expect(await screen.findByText(/本机自动匹配.*old-model/)).toBeVisible();
    expect(screen.getByLabelText("Agent 模型")).toHaveTextContent(
      "OpenCode · Big Pickle",
    );
    expect(within(node).getByLabelText("配置参数")).toHaveTextContent(
      "OpenCode · Big Pickle",
    );
    await act(async () => {
      await leaveWorkflowEditor();
    });
    const record = state.workflows.find(
      (row) => row.workflow.name === imported.name,
    )!;
    for (const snapshot of [record.draft, ...record.published]) {
      expect(
        parseWorkflowGraph(snapshot.graph).nodes.find((n) => n.id === agent.id)
          ?.data.agentConfig?.executor,
      ).toEqual(original);
    }
  });

  it("previews a workflow dropped onto the import picker", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    renderEditor(undefined, state);
    await screen.findByLabelText("工作流画布");

    const imported = createMockWorkflow("zh-CN");
    imported.name = "拖入的工作流";
    fireEvent.click(screen.getByRole("button", { name: "新建或导入工作流" }));
    await user.click(
      await screen.findByRole("menuitem", { name: "导入工作流…" }),
    );
    const pickDialog = await screen.findByRole("dialog");
    const dropZone =
      within(pickDialog).getByLabelText("拖入文件，或点击选择").parentElement;
    if (dropZone === null) {
      throw new Error("import drop zone is missing");
    }
    const file = new File(
      [JSON.stringify(imported)],
      "拖入的工作流.reactflow.json",
      { type: "application/json" },
    );
    fireEvent.drop(dropZone, {
      dataTransfer: {
        files: [file],
        items: [],
        types: ["Files"],
        dropEffect: "copy",
      },
    });

    const dialog = await screen.findByRole("dialog");
    expect(await within(dialog).findByText("确认导入")).toBeInTheDocument();
    expect(
      within(dialog).getByText(/拖入的工作流\.reactflow\.json/),
    ).toBeInTheDocument();
  });

  it("explains an unreadable import file without creating a workflow", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    renderEditor(undefined, state);
    await screen.findByLabelText("工作流画布");
    const workflowCount = state.workflows.length;

    // Match the row-menu helper: open the Base UI menu with a single click event.
    fireEvent.click(screen.getByRole("button", { name: "新建或导入工作流" }));
    await user.click(
      await screen.findByRole("menuitem", { name: "导入工作流…" }),
    );
    const pickDialog = await screen.findByRole("dialog");
    await user.upload(
      within(pickDialog).getByLabelText("拖入文件，或点击选择"),
      new File(["{ nope"], "broken.json", { type: "application/json" }),
    );

    const dialog = await screen.findByRole("dialog");
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "文件不是有效的 JSON。",
    );
    expect(within(dialog).getByText("无法导入")).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "关闭" }));

    await waitFor(() => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });
    expect(state.workflows).toHaveLength(workflowCount);
  });

  it("exports the draft or a chosen published version", async () => {
    const user = userEvent.setup();
    renderEditor();
    await screen.findByLabelText("工作流画布");

    await user.click(screen.getByRole("button", { name: "导出" }));

    const dialog = await screen.findByRole("dialog");
    expect(
      within(dialog).getByRole("radio", { name: /当前草稿/ }),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      within(dialog).getByDisplayValue("代码审查工作流.reactflow.json"),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText("随文件记录的插件引用"),
    ).toBeInTheDocument();
    expect(within(dialog).getByText("预览文件结构")).toBeInTheDocument();

    const [, publishedVersion] = within(dialog).getAllByRole("radio");
    await user.click(publishedVersion);

    expect(publishedVersion).toHaveAttribute("aria-checked", "true");
    expect(
      await within(dialog).findByText("随文件记录的插件引用"),
    ).toBeInTheDocument();
    expect(
      within(dialog).queryByDisplayValue("代码审查工作流.reactflow.json"),
    ).not.toBeInTheDocument();

    await user.click(within(dialog).getByRole("button", { name: "取消" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });
  });

  it("shows the converted local Skill reference in both draft and published export lists", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    renderEditor(undefined, state, () => {
      const record = state.workflows[0]!;
      for (const snapshot of [record.draft, ...record.published]) {
        const graph = JSON.parse(snapshot.graph);
        const node = graph.nodes.find(
          (node: { data: WorkflowNodeData }) => node.data.kind === "agent",
        );
        node.data.title =
          snapshot === record.draft
            ? "Draft export dependency"
            : "Published export dependency";
        node.data.agentConfig.skills = [
          { skillId: "uuid-archive-change", enabled: true },
        ];
        snapshot.graph = JSON.stringify(graph);
      }
    });
    await screen.findByLabelText("工作流画布");
    await user.click(screen.getByRole("button", { name: "导出" }));
    const dialog = await screen.findByRole("dialog");
    const assertConverted = () => {
      const list = within(dialog).getByRole("region", {
        name: "随文件记录的插件引用",
      });
      expect(
        within(list).getAllByText("openspec-archive-change").length,
      ).toBeGreaterThan(0);
      expect(dialog).toHaveTextContent(
        '"skillId": "local:openspec-archive-change"',
      );
      expect(dialog).not.toHaveTextContent("uuid-archive-change");
    };
    await waitFor(assertConverted);
    const [, version] = within(dialog).getAllByRole("radio");
    await user.click(version);
    await waitFor(() => {
      expect(dialog).toHaveTextContent(
        '"title": "Published export dependency"',
      );
      assertConverted();
    });
  });

  it.each(["draft", "published"] as const)(
    "writes portable Skill references to the actual %s export file",
    async (source) => {
      const user = userEvent.setup();
      const state = createFixtureState();
      const platform = createStubPlatform();
      const saveTextFile = vi.fn(platform.saveTextFile).mockResolvedValue(true);
      platform.saveTextFile = saveTextFile;
      renderEditor(
        <PlatformProvider adapter={platform}>
          <WorkflowEditorList />
          <WorkflowEditor />
        </PlatformProvider>,
        state,
        (handlers) => {
          state.localDigests = {
            "openspec-archive-change": `sha256:${"c".repeat(64)}`,
          };
          handlers.listSkills = async () => ({
            skills: [...state.skills],
            storageRootReachable: true,
            localSkillNamesForExport: {
              "uuid-archive-change": "openspec-archive-change",
              "deleted-local-uuid": "deleted-review",
            },
            retiredSkillIds: ["deleted-local-uuid"],
          });
          const record = state.workflows[0]!;
          for (const snapshot of [record.draft, ...record.published]) {
            const graph = JSON.parse(snapshot.graph);
            const node = graph.nodes.find(
              (node: { data: WorkflowNodeData }) => node.data.kind === "agent",
            );
            node.data.title =
              snapshot === record.draft ? "Draft file" : "Published file";
            node.data.agentConfig.skills = [
              // An imported graph may hold a disabled binding that names no Skill.
              { enabled: false },
              ...[
                "uuid-archive-change",
                "deleted-local-uuid",
                "plugin:official/review:review",
              ].map((skillId) => ({ skillId, enabled: true })),
            ];
            snapshot.graph = JSON.stringify(graph);
          }
        },
      );
      await screen.findByLabelText("工作流画布");
      await user.click(screen.getByRole("button", { name: "导出" }));
      const dialog = await screen.findByRole("dialog");
      if (source === "published")
        await user.click(within(dialog).getAllByRole("radio")[1]!);
      await waitFor(() => {
        expect(dialog).toHaveTextContent(
          `"title": "${source === "draft" ? "Draft file" : "Published file"}"`,
        );
        expect(dialog).toHaveTextContent('"skillId": "local:deleted-review"');
        expect(dialog).not.toHaveTextContent("deleted-local-uuid");
      });
      await user.click(within(dialog).getByRole("button", { name: "导出…" }));
      await waitFor(() => expect(saveTextFile).toHaveBeenCalledOnce());
      const saved = JSON.parse(saveTextFile.mock.calls[0]![0].content);
      const node = saved.nodes.find(
        (node: { data: WorkflowNodeData }) =>
          node.data.title ===
          (source === "draft" ? "Draft file" : "Published file"),
      );
      expect(
        node.data.agentConfig.skills.map(
          (binding: { skillId: string }) => binding.skillId,
        ),
      ).toEqual([
        // The editor drops such a binding when it opens a draft; a version is exported as stored.
        ...(source === "published" ? [undefined] : []),
        "local:openspec-archive-change",
        "local:deleted-review",
        "plugin:official/review:review",
      ]);
      expect(saveTextFile.mock.calls[0]![0].content).not.toMatch(
        /uuid-archive-change|deleted-local-uuid/,
      );
      // The deleted Skill has no package left to digest, which does not hold the export back.
      expect(saved.skillDigests).toEqual({
        "local:openspec-archive-change": `sha256:${"c".repeat(64)}`,
      });
      expect(
        state.skills.some((skill) => skill.id === "deleted-local-uuid"),
      ).toBe(false);
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    },
  );

  it.each(["draft", "published"] as const)(
    "writes top-level schemaVersion 2 for a While-Loop graph in the actual %s export file",
    async (source) => {
      const user = userEvent.setup();
      const state = createFixtureState();
      const platform = createStubPlatform();
      const saveTextFile = vi.fn(platform.saveTextFile).mockResolvedValue(true);
      platform.saveTextFile = saveTextFile;
      renderEditor(
        <PlatformProvider adapter={platform}>
          <WorkflowEditorList />
          <WorkflowEditor />
        </PlatformProvider>,
        state,
        () => {
          const loopConfig = {
            maxIterations: 3,
            maxIterationsBehavior: "succeed" as const,
            variables: [
              {
                name: "draft",
                valueType: "string" as const,
                initial: { kind: "constant" as const, value: "seed" },
                feedback: ["refine-agent", "output"],
              },
            ],
            until: {
              logic: "and" as const,
              conditions: [
                {
                  variableSelector: ["refine-agent", "output"],
                  operator: "not_empty",
                },
              ],
            },
            outputs: [
              { name: "result", variableSelector: ["refine-agent", "output"] },
            ],
          };
          const withLoop = (graphText: string, title: string) => {
            const parsed = JSON.parse(graphText);
            const templateAgent = parsed.nodes.find(
              (node: { data: WorkflowNodeData }) => node.data.kind === "agent",
            );
            const loopNode = {
              id: "loop-1",
              type: "workflow",
              position: { x: 200, y: 320 },
              data: {
                kind: "loop",
                title,
                description: "",
                loopConfig,
              },
            };
            const childNode = {
              ...templateAgent,
              id: "refine-agent",
              parentId: "loop-1",
              position: { x: 80, y: 440 },
              data: {
                ...templateAgent.data,
                title: `${title} agent`,
                containerId: "loop-1",
              },
            };
            return serializeWorkflowGraph({
              nodes: [
                ...parsed.nodes,
                loopNode,
                {
                  id: "loop-entry",
                  type: "workflow",
                  parentId: "loop-1",
                  position: { x: 40, y: 145 },
                  data: {
                    kind: "start",
                    title: "Round start",
                    containerId: "loop-1",
                  },
                },
                childNode,
              ],
              edges: [
                ...parsed.edges,
                {
                  id: "e-start-loop",
                  source: "start",
                  target: "loop-1",
                  type: "workflow",
                },
                {
                  id: "e-loop-refine",
                  source: "loop-entry",
                  target: "refine-agent",
                  type: "workflow",
                },
              ],
              viewport: parsed.viewport ?? { x: 0, y: 0, zoom: 1 },
              annotations: parsed.annotations ?? [],
              globalVariables: parsed.globalVariables ?? [],
              description: parsed.description,
            });
          };
          const record = state.workflows[0]!;
          record.draft.graph = withLoop(record.draft.graph, "Draft loop");
          for (const snapshot of record.published) {
            snapshot.graph = withLoop(snapshot.graph, "Published loop");
          }
        },
      );
      await screen.findByLabelText("工作流画布");
      await user.click(screen.getByRole("button", { name: "导出" }));
      const dialog = await screen.findByRole("dialog");
      if (source === "published")
        await user.click(within(dialog).getAllByRole("radio")[1]!);
      const expectedTitle =
        source === "draft" ? "Draft loop" : "Published loop";
      await waitFor(() => {
        expect(dialog).toHaveTextContent('"schemaVersion": 2');
        expect(dialog).toHaveTextContent(`"title": "${expectedTitle}"`);
      });
      await user.click(within(dialog).getByRole("button", { name: "导出…" }));
      await waitFor(() => expect(saveTextFile).toHaveBeenCalledOnce());
      const saved = JSON.parse(saveTextFile.mock.calls[0]![0].content);
      expect(saved.schemaVersion).toBe(2);
      expect(saved).not.toHaveProperty("graph");
      expect(saved.nodes).toEqual(
        expect.arrayContaining([
          expect.objectContaining({
            id: "loop-1",
            data: expect.objectContaining({
              kind: "loop",
              title: expectedTitle,
            }),
          }),
          expect.objectContaining({
            id: "loop-entry",
            parentId: "loop-1",
            data: expect.objectContaining({
              kind: "start",
              containerId: "loop-1",
            }),
          }),
          expect.objectContaining({
            id: "refine-agent",
            parentId: "loop-1",
            data: expect.objectContaining({ containerId: "loop-1" }),
          }),
        ]),
      );
      expect(saved.edges).toEqual(
        expect.arrayContaining([
          expect.objectContaining({
            source: "loop-entry",
            target: "refine-agent",
          }),
        ]),
      );
      const containerById = new Map(
        saved.nodes.map(
          (node: {
            id: string;
            parentId?: string;
            data: { kind?: string; containerId?: string };
          }) => [node.id, node.data.containerId ?? node.parentId ?? null],
        ),
      );
      expect(
        saved.nodes.filter(
          (node: { data: { kind?: string; containerId?: string } }) =>
            node.data.kind === "start" && node.data.containerId === "loop-1",
        ),
      ).toHaveLength(1);
      for (const edge of saved.edges as Array<{
        source: string;
        target: string;
      }>) {
        const source = saved.nodes.find(
          (node: { id: string }) => node.id === edge.source,
        );
        if (source?.data.kind === "iteration") {
          continue;
        }
        expect(containerById.get(edge.source) ?? null).toBe(
          containerById.get(edge.target) ?? null,
        );
      }
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    },
  );

  it.each(["disabled", "unavailable-skill", "unavailable-mcp"] as const)(
    "counts only launch blockers in the import preview (%s)",
    async (scenario) => {
      const user = userEvent.setup();
      const state = createFixtureState();
      state.installedPlugins.push({
        id: "official/unavailable-mcp",
        namespace: "official",
        name: "unavailable-mcp",
        displayName: "Unavailable MCP",
        version: "1.0.0",
        description: "",
        homepage: null,
        license: null,
        origin: { kind: "official" },
        kind: "mcp",
        logo: null,
        installationValidity: {
          validity: "invalid_declaration",
          errorCode: "invalid_manifest",
        },
        configuration: { state: "not_declared" },
        runtime: "stopped",
      });
      renderEditor(undefined, state);
      await screen.findByLabelText("工作流画布");
      const imported = createMockWorkflow("zh-CN");
      for (const node of imported.nodes)
        if (node.data.agentConfig) {
          node.data.agentConfig.skills = [];
          node.data.agentConfig.mcps = [];
        }
      const agent = imported.nodes.find((node) => node.data.kind === "agent")!;
      agent.data.agentConfig!.skills = [
        { skillId: "openspec-explore", enabled: true },
        { skillId: "missing-skill", enabled: scenario === "unavailable-skill" },
        { skillId: "not-installed", enabled: false },
      ];
      agent.data.agentConfig!.mcps = [
        {
          mcpId: "official/unavailable-mcp",
          enabled: scenario === "unavailable-mcp",
        },
      ];
      fireEvent.click(screen.getByRole("button", { name: "新建或导入工作流" }));
      await user.click(
        await screen.findByRole("menuitem", { name: "导入工作流…" }),
      );
      const dialog = await screen.findByRole("dialog");
      await user.upload(
        within(dialog).getByLabelText("拖入文件，或点击选择"),
        new File([JSON.stringify(imported)], "readiness.json", {
          type: "application/json",
        }),
      );
      if (scenario === "disabled") {
        expect(
          await within(dialog).findByText(
            "所有引用的插件都已安装，导入后可以直接运行。",
          ),
        ).toBeVisible();
        expect(within(dialog).getAllByText("未安装").length).toBeGreaterThan(0);
      } else if (scenario === "unavailable-skill") {
        expect(
          await within(dialog).findByText("1 项启用依赖尚未就绪。"),
        ).toBeVisible();
      } else {
        expect(
          await within(dialog).findByText(
            "1 个 MCP 已安装但当前不可用。启动不受影响，但运行到使用它的节点时会失败，请检查其状态或配置。",
          ),
        ).toBeVisible();
      }
      expect(within(dialog).getByRole("status")).toHaveClass(
        scenario === "unavailable-skill"
          ? "bg-amber-500/10"
          : scenario === "unavailable-mcp"
            ? "bg-blue-500/10"
            : "bg-emerald-500/10",
      );
      const readiness = within(dialog).getByRole("region", {
        name: "插件依赖",
      });
      for (const pill of within(readiness).getAllByText("不可用")) {
        expect(pill).toHaveClass(
          pill.closest("li")!.textContent!.includes("official/unavailable-mcp")
            ? "bg-muted"
            : "bg-amber-500/10",
        );
      }
      if (scenario !== "unavailable-skill")
        expect(within(dialog).queryByText(/项启用依赖尚未就绪/)).toBeNull();
    },
  );

  it("shows an unreadable Skill as read failed in the import preview without rebuild guidance", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    renderEditor(undefined, state, () => {
      state.skills.push({
        id: "locked-skill",
        namespace: "local",
        name: "locked-skill",
        description: "skill",
        source: { kind: "local" } as const,
        availability: "unknown",
      });
    });
    await screen.findByLabelText("工作流画布");

    const imported = createMockWorkflow("zh-CN");
    for (const node of imported.nodes)
      if (node.data.agentConfig) {
        node.data.agentConfig.skills = [];
        node.data.agentConfig.mcps = [];
      }
    const agent = imported.nodes.find((node) => node.data.kind === "agent")!;
    agent.data.agentConfig!.skills = [
      { skillId: "locked-skill", enabled: true },
      { skillId: "missing-skill", enabled: true },
    ];
    fireEvent.click(screen.getByRole("button", { name: "新建或导入工作流" }));
    await user.click(
      await screen.findByRole("menuitem", { name: "导入工作流…" }),
    );
    const dialog = await screen.findByRole("dialog");
    await user.upload(
      within(dialog).getByLabelText("拖入文件，或点击选择"),
      new File([JSON.stringify(imported)], "read-failed.json", {
        type: "application/json",
      }),
    );

    expect(
      await within(dialog).findByText("2 项启用依赖尚未就绪。"),
    ).toBeVisible();
    expect(
      within(dialog).getByText(
        "仍可导入并编辑；启动前请补齐缺失依赖、修复不可用 Skill、为歧义 Skill 指定来源，或检查读取失败 Skill 的磁盘与权限后重试读取。",
      ),
    ).toBeVisible();
    expect(within(dialog).queryByText(/重新上传|重建/)).not.toBeInTheDocument();
    const readiness = within(dialog).getByRole("region", {
      name: "插件依赖",
    });
    const lockedRow = within(readiness)
      .getAllByText("locked-skill")[0]!
      .closest("li");
    const unavailableRow = within(readiness)
      .getAllByText("missing-skill")[0]!
      .closest("li");
    if (lockedRow === null || unavailableRow === null) {
      throw new Error("dependency rows are not rendered");
    }
    expect(within(lockedRow).getByText("读取失败")).toHaveClass(
      "bg-amber-500/10",
    );
    expect(
      within(lockedRow).getByRole("button", { name: "去查看" }),
    ).toBeVisible();
    expect(within(unavailableRow).getByText("不可用")).toHaveClass(
      "bg-amber-500/10",
    );
    expect(
      within(dialog).getByRole("button", { name: "仍然导入" }),
    ).toBeVisible();
  });

  describe("missing local Skills", () => {
    const pluginReview: Skill = {
      id: "plugin:official/review:review",
      namespace: "official/review",
      name: "review",
      description: "",
      source: {
        kind: "plugin",
        pluginId: "official/review",
        origin: { kind: "official" },
      },
      availability: "available",
    };

    /** Collects the Skill references of a stored draft in node order. */
    function storedReferences(graph: string): string[] {
      return JSON.parse(graph).nodes.flatMap(
        (node: { data: WorkflowNodeData }) =>
          (node.data.agentConfig?.skills ?? []).map(
            (binding) => binding.skillId,
          ),
      );
    }

    it("imports the workflow with the preselected plugin Skill on every node", async () => {
      const user = userEvent.setup();
      const state = createFixtureState();
      renderEditor(undefined, state, () => {
        state.skills = [pluginReview];
      });
      await screen.findByLabelText("工作流画布");
      const imported = createMockWorkflow("zh-CN");
      const agents = imported.nodes.filter((node) => node.data.agentConfig);
      for (const node of agents) {
        node.data.agentConfig!.skills = [];
        node.data.agentConfig!.mcps = [];
      }
      agents[0]!.data.agentConfig!.skills = [
        { skillId: "local:review", enabled: true },
      ];
      agents[1]!.data.agentConfig!.skills = [
        { skillId: "local:Review", enabled: true },
      ];
      fireEvent.click(screen.getByRole("button", { name: "新建或导入工作流" }));
      await user.click(
        await screen.findByRole("menuitem", { name: "导入工作流…" }),
      );
      const dialog = await screen.findByRole("dialog");
      await user.upload(
        within(dialog).getByLabelText("拖入文件，或点击选择"),
        new File([JSON.stringify(imported)], "local-skill.json", {
          type: "application/json",
        }),
      );
      const choice = await within(dialog).findByRole("combobox", {
        name: "本地没有 Skill「review」，选择替换",
      });
      expect(choice).toHaveValue(pluginReview.id);
      expect(within(dialog).getByRole("status")).toHaveTextContent(
        "1 个本地 Skill 将改用插件版",
      );
      // Declining keeps the Skill missing, so the preview goes back to warning about it.
      await user.selectOptions(choice, "");
      expect(
        within(dialog).getByRole("button", { name: "仍然导入" }),
      ).toBeVisible();
      await user.selectOptions(choice, pluginReview.id);
      const known = new Set(state.workflows.map((item) => item.workflow.id));
      await user.click(within(dialog).getByRole("button", { name: "导入" }));

      await waitFor(() => {
        const created = state.workflows.find(
          (item) => !known.has(item.workflow.id),
        );
        expect(created?.published).toHaveLength(1);
        expect(storedReferences(created!.draft.graph)).toEqual([
          pluginReview.id,
          pluginReview.id,
        ]);
      });
    });

    it.each([
      ["differs", `sha256:${"b".repeat(64)}`, true],
      ["is the same", `sha256:${"a".repeat(64)}`, false],
      ["cannot be read", undefined, false],
    ])(
      "compares the local Skill with the author's when it %s",
      async (_case, digest, reminded) => {
        const user = userEvent.setup();
        const state = createFixtureState();
        const digested = vi.fn();
        renderEditor(undefined, state, (handlers) => {
          const digestLocalSkills = handlers.digestLocalSkills!;
          handlers.digestLocalSkills = async (...args) => {
            const response = await digestLocalSkills(...args);
            digested();
            return response;
          };
          state.skills = [
            {
              id: "local-review",
              namespace: "local",
              name: "review",
              description: "",
              source: { kind: "local" },
              availability: "available",
            },
          ];
          if (digest !== undefined) state.localDigests = { review: digest };
        });
        await screen.findByLabelText("工作流画布");
        const imported = createMockWorkflow("zh-CN");
        const agents = imported.nodes.filter((node) => node.data.agentConfig);
        for (const node of agents) {
          node.data.agentConfig!.skills = [];
          node.data.agentConfig!.mcps = [];
        }
        agents[0]!.data.agentConfig!.skills = [
          { skillId: "local:review", enabled: true },
        ];
        fireEvent.click(
          screen.getByRole("button", { name: "新建或导入工作流" }),
        );
        await user.click(
          await screen.findByRole("menuitem", { name: "导入工作流…" }),
        );
        const dialog = await screen.findByRole("dialog");
        await user.upload(
          within(dialog).getByLabelText("拖入文件，或点击选择"),
          new File(
            [
              JSON.stringify({
                ...imported,
                skillDigests: { "local:review": `sha256:${"a".repeat(64)}` },
              }),
            ],
            "digest.json",
            { type: "application/json" },
          ),
        );
        // A difference is a reminder: the Skill stays ready and nothing blocks the import.
        expect(await within(dialog).findByText("已安装")).toBeVisible();
        expect(within(dialog).getByRole("status")).toHaveTextContent(
          "所有引用的插件都已安装",
        );
        if (reminded) {
          expect(
            await within(dialog).findByText(/本地的内容和作者的不同/),
          ).toBeVisible();
        } else {
          await waitFor(() => expect(digested).toHaveBeenCalled());
          expect(
            within(dialog).queryByText(/本地的内容和作者的不同/),
          ).toBeNull();
        }
        const known = new Set(state.workflows.map((item) => item.workflow.id));
        await user.click(within(dialog).getByRole("button", { name: "导入" }));
        await waitFor(() => {
          const created = state.workflows.find(
            (item) => !known.has(item.workflow.id),
          );
          expect(created?.published).toHaveLength(1);
          // The digests described the import only; the editor does not keep them.
          expect(created!.draft.graph).not.toContain("skillDigests");
        });
      },
    );

    it("takes no edits while another surface rewrites the draft, then loads the result", async () => {
      const user = userEvent.setup();
      const state = createFixtureState();
      const queryClient = createTestQueryClient();
      renderEditor(undefined, state, undefined, true, queryClient);
      const agent = await screen.findByLabelText("Agent节点: 审查 Agent");
      await user.click(agent.closest(".react-flow__node") ?? agent);
      await user.click(screen.getByRole("button", { name: "删除节点" }));
      await waitFor(() =>
        expect(screen.queryByLabelText("Agent节点: 审查 Agent")).toBeNull(),
      );
      const record = state.workflows[0]!;
      const editor = useWorkflowEditorStore.getState();

      await act(async () => {
        expect(await editor.actions!.saveDraft(record.workflow.id)).toBe(true);
      });
      expect(record.draft.graph).not.toContain("审查 Agent");

      act(() => editor.setDraftRewriting(record.workflow.id, true));
      expect(screen.queryByLabelText(/^Agent节点:/)).toBeNull();
      expect(screen.queryByLabelText("工作流名称")).toBeNull();

      const graph = JSON.parse(record.draft.graph);
      graph.nodes.find(
        (node: { data: WorkflowNodeData }) => node.data.kind === "agent",
      ).data.title = "改写后的标题";
      record.draft = { ...record.draft, graph: JSON.stringify(graph) };
      await act(async () => {
        await queryClient.invalidateQueries({
          queryKey: workflowKeys.draft(record.workflow.id),
        });
        // Another import finishing first must not release this draft early.
        editor.setDraftRewriting("another-import", true);
        editor.setDraftRewriting("another-import", false);
        expect(
          useWorkflowEditorStore
            .getState()
            .rewritingWorkflowIds.has(record.workflow.id),
        ).toBe(true);
        editor.setDraftRewriting(record.workflow.id, false);
      });
      expect(
        await screen.findByLabelText("Agent节点: 改写后的标题"),
      ).toBeVisible();
      expect(record.draft.graph).toContain("改写后的标题");
    });

    it("keeps the open workflow editable while a different draft is rewritten", async () => {
      const state = createFixtureState();
      renderEditor(undefined, state);
      const name = await screen.findByLabelText("工作流名称");
      const other = state.workflows[1]!.workflow.id;
      act(() =>
        useWorkflowEditorStore.getState().setDraftRewriting(other, true),
      );
      fireEvent.change(name, { target: { value: "继续编辑" } });
      act(() =>
        useWorkflowEditorStore.getState().setDraftRewriting(other, false),
      );
      expect(screen.getByLabelText("工作流名称")).toHaveValue("继续编辑");
      await waitFor(
        () => expect(state.workflows[0]!.workflow.name).toBe("继续编辑"),
        { timeout: 3_000 },
      );
    });

    it("leads to importing a missing local Skill that no plugin can replace", async () => {
      const user = userEvent.setup();
      const state = createFixtureState();
      renderEditor(undefined, state, () => {
        const draft = state.workflows[0]!.draft;
        const graph = JSON.parse(draft.graph);
        const agent = graph.nodes.find(
          (node: { data: WorkflowNodeData }) =>
            node.data.title === "审查 Agent",
        );
        agent.data.agentConfig.skills = [
          { skillId: "local:only-mine", enabled: true },
        ];
        draft.graph = JSON.stringify(graph);
      });
      const agent = await screen.findByLabelText("Agent节点: 审查 Agent");
      await user.click(agent.closest(".react-flow__node") ?? agent);
      await user.click(
        await screen.findByRole("button", { name: "去导入 Skill" }),
      );
      expect(useUiStore.getState()).toMatchObject({
        settingsOpen: true,
        settingsCategory: "skills",
      });
      act(() => useUiStore.setState({ settingsOpen: false }));
    });

    it("leaves the draft alone when a version preview opens during the recheck", async () => {
      const user = userEvent.setup();
      const state = createFixtureState();
      const recheck = deferred();
      let holdCatalog = false;
      renderEditor(undefined, state, (handlers) => {
        const listSkills = handlers.listSkills!;
        handlers.listSkills = async (...args) => {
          if (holdCatalog) await recheck.promise;
          return listSkills(...args);
        };
        state.skills = [pluginReview];
        const draft = state.workflows[0]!.draft;
        const graph = JSON.parse(draft.graph);
        const agent = graph.nodes.find(
          (node: { data: WorkflowNodeData }) =>
            node.data.title === "审查 Agent",
        );
        agent.data.agentConfig.skills = [
          { skillId: "local:review", enabled: true },
        ];
        draft.graph = JSON.stringify(graph);
      });
      const agent = await screen.findByLabelText("Agent节点: 审查 Agent");
      await user.click(agent.closest(".react-flow__node") ?? agent);
      const replace = await screen.findByRole("button", { name: /^替换 / });
      holdCatalog = true;
      await user.click(replace);
      await user.click(screen.getByLabelText("版本历史"));
      await user.click(
        screen.getAllByRole("button", {
          name: /2026-08-01T09:30:00\.000/,
        })[0]!,
      );
      await screen.findByText(/预览 .* · 只读/);
      await act(async () => recheck.resolve());

      await user.click(screen.getByRole("button", { name: "返回草稿" }));
      const returned = await screen.findByLabelText("Agent节点: 审查 Agent");
      await user.click(returned.closest(".react-flow__node") ?? returned);
      // The draft still binds the local Skill, so the replacement is offered again.
      expect(
        await screen.findByRole("button", { name: /^替换 / }),
      ).toBeEnabled();
    });

    it("previews a version whose disabled binding names no Skill", async () => {
      const user = userEvent.setup();
      const state = createFixtureState();
      renderEditor(undefined, state, () => {
        state.skills = [pluginReview];
        for (const snapshot of state.workflows[0]!.published) {
          const graph = JSON.parse(snapshot.graph);
          const agent = graph.nodes.find(
            (node: { data: WorkflowNodeData }) => node.data.agentConfig,
          );
          agent.data.title = "历史 Agent";
          agent.data.agentConfig.skills = [
            { enabled: false },
            { skillId: "local:review", enabled: true },
          ];
          snapshot.graph = JSON.stringify(graph);
        }
      });
      await screen.findByLabelText("工作流画布");
      await user.click(screen.getByLabelText("版本历史"));
      await user.click(
        screen.getAllByRole("button", {
          name: /2026-08-01T09:30:00\.000/,
        })[0]!,
      );
      await screen.findByText(/预览 .* · 只读/);
      expect(
        await screen.findByLabelText("Agent节点: 历史 Agent"),
      ).toHaveTextContent("review · 本地");
    });

    it("replaces the Skill on every node from one inspector as one undo step", async () => {
      const user = userEvent.setup();
      const state = createFixtureState();
      renderEditor(undefined, state, () => {
        state.skills = [pluginReview];
        const draft = state.workflows[0]!.draft;
        const graph = JSON.parse(draft.graph);
        const agents = graph.nodes.filter(
          (node: { data: WorkflowNodeData }) => node.data.agentConfig,
        );
        for (const node of agents) node.data.agentConfig.skills = [];
        agents[0].data.agentConfig.skills = [
          { skillId: "local:review", enabled: true },
        ];
        agents.at(-1).data.title = "最后一个 Agent";
        agents.at(-1).data.agentConfig.skills = [
          { skillId: "local:review", enabled: false },
        ];
        draft.graph = JSON.stringify(graph);
      });
      const agent = await screen.findByLabelText("Agent节点: 最后一个 Agent");
      await user.click(agent.closest(".react-flow__node") ?? agent);
      await user.click(
        await screen.findByRole("button", { name: "替换 2 个节点" }),
      );
      await waitFor(
        () =>
          expect(storedReferences(state.workflows[0]!.draft.graph)).toEqual([
            pluginReview.id,
            pluginReview.id,
          ]),
        { timeout: 3_000 },
      );
      expect(screen.queryByRole("button", { name: /^替换 / })).toBeNull();

      await user.click(screen.getByRole("button", { name: "撤销" }));
      await waitFor(
        () =>
          expect(storedReferences(state.workflows[0]!.draft.graph)).toEqual([
            "local:review",
            "local:review",
          ]),
        { timeout: 3_000 },
      );
      expect(screen.getByRole("button", { name: "撤销" })).toBeDisabled();
    });
  });

  /** Stubs the blank pane so middle-drag panning works under jsdom's missing layout. */
  function canvasPaneForPan(canvas: HTMLElement): HTMLElement {
    vi.spyOn(canvas, "getBoundingClientRect").mockReturnValue({
      ...canvas.getBoundingClientRect(),
      left: 0,
      top: 0,
      width: 800,
      height: 600,
      right: 800,
      bottom: 600,
    });
    const pane = canvas.querySelector<HTMLElement>(".react-flow__pane")!;
    pane.setPointerCapture = () => {};
    pane.releasePointerCapture = () => {};
    pane.hasPointerCapture = () => false;
    return pane;
  }

  /** Pans the canvas with the middle button, the gesture users pan with in pointer mode. */
  async function middleDragPan(pane: HTMLElement): Promise<void> {
    await act(async () => {
      pane.dispatchEvent(
        windowedMouseEvent("mousedown", {
          button: 1,
          clientX: 300,
          clientY: 300,
        }),
      );
      window.dispatchEvent(
        windowedMouseEvent("mousemove", {
          button: 1,
          clientX: 340,
          clientY: 320,
        }),
      );
      window.dispatchEvent(
        windowedMouseEvent("mouseup", {
          button: 1,
          clientX: 340,
          clientY: 320,
        }),
      );
    });
  }

  /** Reads the draft graph the autosave actually persisted for the open workflow. */
  function persistedDraftGraph(state: FixtureState): string {
    const record = state.workflows.find(
      (candidate) => candidate.workflow.id === "code-review",
    )!;
    return record.draft.graph;
  }

  it("keeps the inspector open when the draft autosaves after a wheel zoom", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    renderEditor(undefined, state);
    const canvas = await screen.findByLabelText("工作流画布");
    const pane = canvasPaneForPan(canvas);
    const agentNode = (
      await screen.findByLabelText("Agent节点: 理解改动")
    ).closest(".react-flow__node")!;
    const initialViewport = parseWorkflowGraph(
      persistedDraftGraph(state),
    ).viewport;

    await user.click(agentNode);
    const transformBeforeZoom = flowViewport()?.style.transform;
    await act(async () => {
      fireEvent.wheel(pane, {
        deltaY: -120,
        clientX: 300,
        clientY: 300,
        bubbles: true,
        cancelable: true,
      });
    });
    expect(flowViewport()?.style.transform).not.toBe(transformBeforeZoom);

    await waitFor(
      () => {
        expect(
          parseWorkflowGraph(persistedDraftGraph(state)).viewport,
        ).not.toEqual(initialViewport);
      },
      { timeout: 3000 },
    );

    // Any viewport change reaches the same autosave publish path, not just panning.
    expect(agentNode).toHaveClass("selected");
    expect(
      screen.getByRole("button", { name: "收起节点配置" }),
    ).toBeInTheDocument();
  }, 20_000);

  it("keeps the inspector open when a middle-drag pan is followed by a node switch and hovering its controls", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    renderEditor(undefined, state);
    const canvas = await screen.findByLabelText("工作流画布");
    const pane = canvasPaneForPan(canvas);
    const startNode = (await screen.findByLabelText("开始节点: 开始")).closest(
      ".react-flow__node",
    )!;
    const agentNode = screen
      .getByLabelText("Agent节点: 理解改动")
      .closest(".react-flow__node")!;
    const initialViewport = parseWorkflowGraph(
      persistedDraftGraph(state),
    ).viewport;

    await user.click(startNode);
    expect(
      screen.getByRole("button", { name: "收起节点配置" }),
    ).toBeInTheDocument();

    const transformBeforePan = flowViewport()?.style.transform;
    await middleDragPan(pane);
    expect(flowViewport()?.style.transform).not.toBe(transformBeforePan);

    // Switching nodes reopens the inspector on the newly selected card.
    await user.click(agentNode);
    expect(agentNode).toHaveClass("selected");
    const closeButton = screen.getByRole("button", { name: "收起节点配置" });
    await user.hover(closeButton);
    await act(async () => {
      fireEvent.pointerMove(closeButton, {
        buttons: 0,
        clientX: 700,
        clientY: 120,
        pointerId: 1,
        isPrimary: true,
        bubbles: true,
      });
    });

    // The panned viewport reaches the backend through the debounced draft autosave.
    await waitFor(
      () => {
        expect(
          parseWorkflowGraph(persistedDraftGraph(state)).viewport,
        ).not.toEqual(initialViewport);
      },
      { timeout: 3000 },
    );

    // Autosave publishes a graph snapshot; it must not clear the live selection.
    expect(agentNode).toHaveClass("selected");
    expect(
      screen.getByRole("button", { name: "收起节点配置" }),
    ).toBeInTheDocument();
    expect(document.getElementById("workflow-inspector")).not.toHaveAttribute(
      "aria-hidden",
      "true",
    );
    // Selection stays editor-only: the persisted draft never carries it.
    expect(persistedDraftGraph(state)).not.toContain('"selected"');

    // Explicit dismissal still works after the autosave.
    await user.click(closeButton);
    await waitFor(() => {
      expect(
        screen.queryByRole("button", { name: "收起节点配置" }),
      ).not.toBeInTheDocument();
    });
    expect(agentNode).not.toHaveClass("selected");
  }, 20_000);

  it("keeps the inspector open when the draft autosaves after a middle-drag pan without a node switch", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    renderEditor(undefined, state);
    const canvas = await screen.findByLabelText("工作流画布");
    const pane = canvasPaneForPan(canvas);
    const agentNode = (
      await screen.findByLabelText("Agent节点: 理解改动")
    ).closest(".react-flow__node")!;
    const initialViewport = parseWorkflowGraph(
      persistedDraftGraph(state),
    ).viewport;

    await user.click(agentNode);
    await middleDragPan(pane);
    expect(agentNode).toHaveClass("selected");

    await waitFor(
      () => {
        expect(
          parseWorkflowGraph(persistedDraftGraph(state)).viewport,
        ).not.toEqual(initialViewport);
      },
      { timeout: 3000 },
    );

    expect(agentNode).toHaveClass("selected");
    expect(
      screen.getByRole("button", { name: "收起节点配置" }),
    ).toBeInTheDocument();
  }, 20_000);
});

describe("useCreateWorkflow", () => {
  it("prepends the created workflow onto the library cache synchronously", async () => {
    const state = createFixtureState();
    seedDemoWorkflows(state);
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const { result, queryClient } = renderHookWithClient(
      () => useCreateWorkflow(),
      client,
    );
    await queryClient.fetchQuery({
      queryKey: ["workflow", "library"],
      queryFn: async () => (await client.workflow.list({})).workflows,
    });
    const before = queryClient.getQueryData(["workflow", "library"]) as Array<{
      id: string;
    }>;
    expect(before[0]?.id).toBe("code-review");

    await act(async () => {
      await result.current.mutateAsync({ name: "发布复盘" });
    });

    const after = queryClient.getQueryData(["workflow", "library"]) as Array<{
      id: string;
      name: string;
    }>;
    expect(after[0]?.name).toBe("发布复盘");
    expect(after[0]?.id).not.toBe("code-review");
  });
});

describe("useDeleteWorkflow", () => {
  it("removes the deleted workflow from the library cache synchronously", async () => {
    const state = createFixtureState();
    seedDemoWorkflows(state);
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const { result, queryClient } = renderHookWithClient(
      () => useDeleteWorkflow(),
      client,
    );
    // Pre-warm the library query like the editor does.
    await queryClient.fetchQuery({
      queryKey: ["workflow", "library"],
      queryFn: async () => (await client.workflow.list({})).workflows,
    });
    const before = queryClient.getQueryData(["workflow", "library"]) as Array<{
      id: string;
    }>;
    expect(before.some((item) => item.id === "code-review")).toBe(true);

    await act(async () => {
      await result.current.mutateAsync("code-review");
    });

    // The cache must drop the row immediately, before any invalidateQueries refetch lands,
    // so the editor auto-select reads a list that no longer contains the deleted id.
    const after = queryClient.getQueryData(["workflow", "library"]) as Array<{
      id: string;
    }>;
    expect(after.some((item) => item.id === "code-review")).toBe(false);
  });

  it("invalidates every cached run archive view when deleting its workflow", async () => {
    const state = createFixtureState();
    seedDemoWorkflows(state);
    const client = createTestClient(createFixtureHandlers(state));
    const { result, queryClient } = renderHookWithClient(
      () => useDeleteWorkflow(),
      client,
    );
    const runKeys = [
      workflowRunKeys.byProject("project-1"),
      workflowRunKeys.byProject("project-2"),
      workflowRunKeys.workflowLists,
      workflowRunKeys.detail("run-1"),
      workflowRunKeys.detail("run-2"),
      [
        ...workflowRunKeys.assetImpact,
        { pluginIds: ["official/ora-space.opencode"], skillIds: [] },
      ],
    ];
    const unrelatedKey = ["unrelated", "cache"];
    for (const key of [...runKeys, unrelatedKey]) {
      queryClient.setQueryData(key, { workflowDeleted: false });
      expect(queryClient.getQueryState(key)?.isInvalidated).toBe(false);
    }

    await act(async () => {
      await result.current.mutateAsync("code-review");
    });

    for (const key of runKeys) {
      expect(queryClient.getQueryState(key)?.isInvalidated).toBe(true);
    }
    expect(queryClient.getQueryState(unrelatedKey)?.isInvalidated).toBe(false);
  });

  it("resizes an iteration frame from its corner as one undoable edit", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedDemoWorkflows(state);
    seedIterationShowcase(state);
    useWorkflowEditorStore.setState({
      selectedWorkflowId: "iteration-showcase",
    });
    const restoreOffsetSize = stubNodeWrapperOffsetSize();
    renderEditor(undefined, state, undefined, false);

    try {
      expect(
        await screen.findByLabelText("评审迭代: 迭代"),
      ).toBeInTheDocument();
      const frame = () =>
        document.querySelector<HTMLElement>("[data-workflow-iteration-frame]")!;
      expect(frame()).toHaveStyle({
        width: `${WORKFLOW_ITERATION_NODE_WIDTH}px`,
        height: `${WORKFLOW_ITERATION_NODE_HEIGHT}px`,
      });
      const control = document.querySelector<HTMLElement>(
        ".react-flow__resize-control.handle.bottom.right",
      );
      expect(control).not.toBeNull();
      control!.setPointerCapture = () => {};

      await act(async () => {
        control!.dispatchEvent(
          windowedMouseEvent("mousedown", {
            button: 0,
            clientX: 600,
            clientY: 380,
          }),
        );
      });
      await act(async () => {
        window.dispatchEvent(
          windowedMouseEvent("mousemove", {
            button: 0,
            clientX: 700,
            clientY: 460,
          }),
        );
      });
      await act(async () => {
        window.dispatchEvent(
          windowedMouseEvent("mouseup", {
            button: 0,
            clientX: 700,
            clientY: 460,
          }),
        );
      });

      // The corner drag enlarged the frame and persisted the authored size.
      expect(frame()).toHaveStyle({
        width: `${WORKFLOW_ITERATION_NODE_WIDTH + 100}px`,
        height: `${WORKFLOW_ITERATION_NODE_HEIGHT + 80}px`,
      });

      // The resize is one semantic history step with a localized label.
      await user.click(screen.getByRole("button", { name: "变更历史" }));
      expect(
        await screen.findByText(/调整迭代区域大小：评审迭代/),
      ).toBeInTheDocument();

      // Undo restores the previous frame size in one step.
      await user.click(screen.getByRole("button", { name: "撤销" }));
      await waitFor(() => {
        expect(frame()).toHaveStyle({
          width: `${WORKFLOW_ITERATION_NODE_WIDTH}px`,
          height: `${WORKFLOW_ITERATION_NODE_HEIGHT}px`,
        });
      });
    } finally {
      restoreOffsetSize();
    }
  }, 20_000);

  it("adds an iteration member end-to-end by clicking the internal start port", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedDemoWorkflows(state);
    seedIterationShowcase(state);
    useWorkflowEditorStore.setState({
      selectedWorkflowId: "iteration-showcase",
    });
    renderEditor(undefined, state, undefined, false);

    expect(await screen.findByLabelText("评审迭代: 迭代")).toBeInTheDocument();
    // The entry port doubles as the picker trigger (Dify behavior), while the
    // hover plus stays decorative so port drags keep starting connections.
    await user.click(screen.getByLabelText("连接到循环体首节点"));
    await user.click(await screen.findByRole("menuitem", { name: "Agent" }));

    // The insert lands in the draft graph: one new member card selected on canvas.
    await waitFor(() => {
      expect(
        document.querySelector('[data-workflow-node-id="agent-1"]'),
      ).not.toBeNull();
    });
    const inserted = document.querySelector<HTMLElement>(
      '[data-workflow-node-id="agent-1"]',
    )!;
    expect(inserted).toHaveTextContent("Agent 1");
    expect(
      document.querySelector("[data-workflow-node-count]"),
    ).toHaveAttribute("data-workflow-node-count", "4");
  }, 20_000);

  it("appends an iteration member end-to-end from a member output port", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedDemoWorkflows(state);
    seedIterationShowcase(state);
    useWorkflowEditorStore.setState({
      selectedWorkflowId: "iteration-showcase",
    });
    renderEditor(undefined, state, undefined, false);

    // The unoccupied member output owns the append affordance.
    await user.click(await screen.findByLabelText("从评审成员开始连接"));
    await user.click(await screen.findByRole("menuitem", { name: "条件分支" }));

    await waitFor(() => {
      expect(
        document.querySelector('[data-workflow-node-id="condition-1"]'),
      ).not.toBeNull();
    });
    expect(
      document.querySelector("[data-workflow-node-count]"),
    ).toHaveAttribute("data-workflow-node-count", "4");
  }, 20_000);

  it("marks workflows whose marketplace source plugin is uninstalled without blocking editing, and clears after reinstall", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    const installedPlugin = {
      id: "official/ora.active-wf",
      namespace: "official",
      name: "ora.active-wf",
      displayName: "Active Workflow Pack",
      version: "1.0.0",
      description: "Active workflow plugin",
      homepage: null,
      license: null,
      origin: { kind: "official" as const },
      kind: "workflow" as const,
      logo: null,
      installationValidity: { validity: "valid" as const },
      configuration: { state: "not_declared" as const },
      runtime: "stopped" as const,
    };
    state.installedPlugins = [installedPlugin];
    const startOnlyGraph = serializeWorkflowGraph({
      nodes: [
        {
          id: "start",
          type: "workflow",
          deletable: false,
          position: { x: 72, y: 286 },
          data: {
            kind: "start",
            title: "来自已卸载插件的开始节点",
            description: "",
            input: "",
            inputVariables: [],
          },
        },
      ],
      edges: [],
      viewport: { x: 0, y: 0, zoom: 1 },
      annotations: [],
      globalVariables: [],
    });
    const makeRecord = (
      id: string,
      name: string,
      sourcePluginId: string | null,
    ) => ({
      workflow: {
        id,
        namespace: "local",
        name,
        publishedSnapshotId: null,
        createdAt: 1n,
        updatedAt: 1n,
      },
      draft: {
        id: `snap-${id}`,
        workflowId: id,
        version: "draft",
        graph: startOnlyGraph,
        createdAt: 1n,
        updatedAt: 1n,
      },
      published: [],
      sourcePluginId,
    });
    state.workflows = [
      makeRecord(
        "wf-uninstalled",
        "已卸载来源流程",
        "official/ora.cdase-workflow",
      ),
      makeRecord("wf-other-ns", "跨源同名流程", "community/ora.active-wf"),
      makeRecord("wf-installed", "在装来源流程", "official/ora.active-wf"),
      makeRecord("wf-local", "本地自建流程", null),
    ];
    const queryClient = createTestQueryClient();
    renderEditor(undefined, state, undefined, false, queryClient);

    const uninstalledBtn = await screen.findByRole("button", {
      name: /^已卸载来源流程/,
    });
    const otherNsBtn = screen.getByRole("button", { name: /^跨源同名流程/ });
    const installedBtn = screen.getByRole("button", { name: /^在装来源流程/ });
    const localBtn = screen.getByRole("button", { name: /^本地自建流程/ });

    expect(
      await within(uninstalledBtn).findByText("来源插件已卸载"),
    ).toBeVisible();
    expect(within(otherNsBtn).getByText("来源插件已卸载")).toBeVisible();
    // A removed plugin has no display name left; its identifier still says where it came from.
    expect(uninstalledBtn).toHaveAttribute(
      "title",
      "已卸载来源流程 · 来自插件「ora.cdase-workflow」",
    );
    expect(localBtn).toHaveAttribute("title", "本地自建流程");
    expect(within(installedBtn).queryByText("来源插件已卸载")).toBeNull();
    expect(within(localBtn).queryByText("来源插件已卸载")).toBeNull();

    // Selecting and editing the marked workflow remains fully enabled.
    expect(uninstalledBtn).toBeEnabled();
    await user.click(uninstalledBtn);
    expect(
      await screen.findByText("来自已卸载插件的开始节点"),
    ).toBeInTheDocument();

    // Reinstalling the exact canonical plugin id removes the badge for its workflows only.
    state.installedPlugins.push({
      ...installedPlugin,
      id: "official/ora.cdase-workflow",
      name: "ora.cdase-workflow",
    });
    await act(async () => {
      await queryClient.invalidateQueries({
        queryKey: pluginKeys.installedPlugins,
      });
    });

    await waitFor(() =>
      expect(within(uninstalledBtn).queryByText("来源插件已卸载")).toBeNull(),
    );
    expect(within(otherNsBtn).getByText("来源插件已卸载")).toBeVisible();
  }, 20_000);

  /** A minimal library record carrying a marketplace source, for the badge tests below. */
  function makeSourcedRecord(
    id: string,
    name: string,
    sourcePluginId: string | null,
  ) {
    const startOnlyGraph = serializeWorkflowGraph({
      nodes: [
        {
          id: "start",
          type: "workflow",
          deletable: false,
          position: { x: 72, y: 286 },
          data: {
            kind: "start",
            title: `${name}的开始节点`,
            description: "",
            input: "",
            inputVariables: [],
          },
        },
      ],
      edges: [],
      viewport: { x: 0, y: 0, zoom: 1 },
      annotations: [],
      globalVariables: [],
    });
    return {
      workflow: {
        id,
        namespace: "local",
        name,
        publishedSnapshotId: null,
        createdAt: 1n,
        updatedAt: 1n,
      },
      draft: {
        id: `snap-${id}`,
        workflowId: id,
        version: "draft",
        graph: startOnlyGraph,
        createdAt: 1n,
        updatedAt: 1n,
      },
      published: [],
      sourcePluginId,
    };
  }

  it("keeps rename, export, and delete available on a marked workflow", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.installedPlugins = [];
    state.workflows = [
      makeSourcedRecord(
        "wf-uninstalled",
        "已卸载来源流程",
        "official/ora.gone-wf",
      ),
    ];
    renderEditor(undefined, state, undefined, false);

    const markedBtn = await screen.findByRole("button", {
      name: /^已卸载来源流程/,
    });
    expect(within(markedBtn).getByText("来源插件已卸载")).toBeVisible();

    // Renaming a marked workflow works and the badge follows the renamed row.
    openWorkflowActions("已卸载来源流程");
    await user.click(screen.getByRole("menuitem", { name: "重命名" }));
    const renameDialog = await screen.findByRole("alertdialog", {
      name: "重命名“已卸载来源流程”",
    });
    const renameInput =
      within(renameDialog).getByDisplayValue("已卸载来源流程");
    await user.clear(renameInput);
    await user.type(renameInput, "改名后的流程");
    await user.click(
      within(renameDialog).getByRole("button", { name: "重命名" }),
    );
    const renamedBtn = await screen.findByRole("button", {
      name: /^改名后的流程/,
    });
    expect(within(renamedBtn).getByText("来源插件已卸载")).toBeVisible();

    // Exporting a marked workflow still opens its export dialog.
    openWorkflowActions("改名后的流程");
    await user.click(screen.getByRole("menuitem", { name: "导出…" }));
    const exportDialog = await screen.findByRole("dialog", {
      name: "导出「改名后的流程」",
    });
    await user.click(
      within(exportDialog).getByRole("button", { name: "取消" }),
    );
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    // Deleting a marked workflow still goes through the usual confirmation.
    openWorkflowActions("改名后的流程");
    await user.click(screen.getByRole("menuitem", { name: "删除" }));
    const deleteDialog = await screen.findByRole("alertdialog", {
      name: "删除“改名后的流程”？",
    });
    await user.click(
      within(deleteDialog).getByRole("button", { name: "删除" }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("button", { name: /^改名后的流程/ }),
      ).toBeNull(),
    );
  }, 20_000);

  it("surfaces the badge after a real uninstall without any manual cache refresh", async () => {
    const state = createFixtureState();
    state.installedPlugins = [
      {
        id: "official/ora.gone-wf",
        namespace: "official",
        name: "ora.gone-wf",
        displayName: "Gone Workflow Pack",
        version: "1.0.0",
        description: "Workflow plugin",
        homepage: null,
        license: null,
        origin: { kind: "official" as const },
        kind: "workflow",
        logo: null,
        installationValidity: { validity: "valid" },
        configuration: { state: "not_declared" },
        runtime: "stopped",
      },
    ];
    state.workflows = [
      makeSourcedRecord("wf-market", "市场导入流程", "official/ora.gone-wf"),
    ];
    const queryClient = createTestQueryClient();
    renderEditor(undefined, state, undefined, false, queryClient);

    // The source plugin is still installed, so the row carries no badge yet.
    const row = await screen.findByRole("button", { name: /^市场导入流程/ });
    expect(within(row).queryByText("来源插件已卸载")).toBeNull();

    // A real uninstall settles through the plugin mutation's own invalidation, so the
    // mounted library must pick up the missing source without any manual refresh.
    const uninstallClient = createTestClient(createFixtureHandlers(state));
    const { result } = renderHookWithClient(
      () => usePluginMutations("official/ora.gone-wf"),
      uninstallClient,
      queryClient,
    );
    await act(async () => {
      await result.current.uninstall.mutateAsync({
        dataDisposition: "retain",
      });
    });

    expect(await within(row).findByText("来源插件已卸载")).toBeVisible();
  }, 20_000);
});
