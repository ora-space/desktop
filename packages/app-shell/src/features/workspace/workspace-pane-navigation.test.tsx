import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createChatStore } from "@ora/chat";
import {
  createMockWorkflowVersions,
  createMockWorkflows,
} from "@ora/workflow-mock";
import {
  serializeWorkflowGraph,
  type WorkflowDefinitionEdge,
  type WorkflowDefinitionNode,
} from "@ora/workflow-runtime";
import { TooltipProvider } from "@ora/ui";
import { PlatformProvider } from "../../platform";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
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
import { createStubPlatform } from "../../test/stub-platform";
import { useUiStore } from "../../state/stores/ui-store";
import { useWorkflowEditorStore } from "../workflow-editor/workflow-editor-store";
import { WorkflowEditor } from "../workflow-editor/workflow-editor";
import {
  openNativeSessionsPane,
  openScheduledTasksPane,
} from "./workspace-pane-navigation";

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
  const demo = createMockWorkflows("zh-CN");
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
    if (record.published.length > 0) {
      record.workflow.publishedSnapshotId = record.published[0].id;
    }
    return record;
  });
}

/** Mirrors WorkspaceView: the editor is mounted only while its pane flag is open. */
function EditorHost() {
  const open = useUiStore((state) => state.workflowEditorOpen);
  return open ? <WorkflowEditor /> : null;
}

/**
 * Stands in for the sidebar's action-stack entries at the layer where the switch can run
 * while the editor is mounted: WorkspaceSidebar itself replaces those entries with
 * WorkflowEditorList while workflowEditorOpen is true, leaving only Back.
 */
function PaneSwitchHarness({ mountEditor }: { mountEditor: boolean }) {
  return (
    <>
      <button type="button" onClick={() => void openScheduledTasksPane()}>
        Open scheduled tasks
      </button>
      <button type="button" onClick={() => void openNativeSessionsPane()}>
        Open native sessions
      </button>
      {mountEditor && <EditorHost />}
    </>
  );
}

/** Renders the pane-switch entries with the provider stack the shell gives the editor. */
function renderHarness(
  mountEditor = true,
  configureHandlers?: (handlers: TestHandlers) => void,
) {
  const state = createFixtureState();
  seedDemoWorkflows(state);
  state.projects = [{ id: "p1", name: "Demo" }];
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
    createTestQueryClient(),
    createChatStore(client.session),
  );
  return render(
    <Wrapper>
      <PlatformProvider adapter={createStubPlatform()}>
        <AppI18nProvider>
          <TooltipProvider>
            <PaneSwitchHarness mountEditor={mountEditor} />
          </TooltipProvider>
        </AppI18nProvider>
      </PlatformProvider>
    </Wrapper>,
  );
}

describe("workspace pane navigation", () => {
  beforeEach(async () => {
    useUiStore.setState({
      sidebarCollapsed: false,
      workflowEditorOpen: false,
      scheduledTasksOpen: false,
      nativeSessionsOpen: false,
    });
    useWorkflowEditorStore.setState({
      selectedWorkflowId: null,
      managerError: null,
      actions: null,
      importedWorkflowIds: [],
    });
    await act(() => appI18n.changeLanguage("zh-CN"));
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
    // The editor stays mounted until Testing Library's cleanup hook runs, so resetting
    // the shared i18n instance must flush its subscriber updates first.
    await act(() => appI18n.changeLanguage("zh-CN"));
  });

  it.each([
    { entry: "Open scheduled tasks" },
    { entry: "Open native sessions" },
  ])(
    "keeps the editor open with its save error and no pane switch when $entry cannot save the draft",
    async ({ entry }) => {
      const user = userEvent.setup();
      useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
      renderHarness(true, (handlers) => {
        handlers.updateDraft = async () => {
          throw new Error("disk full");
        };
      });

      await screen.findByLabelText("工作流名称");
      await user.click(await screen.findByRole("button", { name: entry }));

      expect(await screen.findByRole("alert")).toBeInTheDocument();
      expect(useUiStore.getState()).toMatchObject({
        workflowEditorOpen: true,
        scheduledTasksOpen: false,
        nativeSessionsOpen: false,
      });
      expect(screen.getByLabelText("工作流名称")).toBeInTheDocument();
    },
  );

  it.each([
    {
      entry: "Open scheduled tasks",
      panes: { scheduledTasksOpen: true, nativeSessionsOpen: false },
    },
    {
      entry: "Open native sessions",
      panes: { scheduledTasksOpen: false, nativeSessionsOpen: true },
    },
  ])(
    "closes the editor and opens the target pane after $entry saves the draft",
    async ({ entry, panes }) => {
      const user = userEvent.setup();
      useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
      renderHarness();

      await screen.findByLabelText("工作流名称");
      await user.click(await screen.findByRole("button", { name: entry }));

      await waitFor(() => {
        expect(useUiStore.getState()).toMatchObject({
          workflowEditorOpen: false,
          ...panes,
        });
      });
      expect(screen.queryByLabelText("工作流名称")).not.toBeInTheDocument();
    },
  );

  it("opens the target pane directly when the editor is closed", async () => {
    const user = userEvent.setup();
    renderHarness(false);

    await user.click(
      await screen.findByRole("button", { name: "Open scheduled tasks" }),
    );
    await waitFor(() => {
      expect(useUiStore.getState()).toMatchObject({
        workflowEditorOpen: false,
        scheduledTasksOpen: true,
        nativeSessionsOpen: false,
      });
    });

    await user.click(
      await screen.findByRole("button", { name: "Open native sessions" }),
    );
    await waitFor(() => {
      expect(useUiStore.getState()).toMatchObject({
        workflowEditorOpen: false,
        scheduledTasksOpen: false,
        nativeSessionsOpen: true,
      });
    });
  });

  it.each([
    {
      entry: "Open scheduled tasks",
      panes: { scheduledTasksOpen: true, nativeSessionsOpen: false },
    },
    {
      entry: "Open native sessions",
      panes: { scheduledTasksOpen: false, nativeSessionsOpen: true },
    },
  ])(
    "clears a stale editor flag and opens the target pane when no editor holds a draft ($entry)",
    async ({ entry, panes }) => {
      const user = userEvent.setup();
      useUiStore.setState({ workflowEditorOpen: true });
      renderHarness(false);

      await user.click(await screen.findByRole("button", { name: entry }));

      await waitFor(() => {
        expect(useUiStore.getState()).toMatchObject({
          workflowEditorOpen: false,
          ...panes,
        });
      });
    },
  );

  it("shares one draft flush between repeated clicks and switches only after it succeeds", async () => {
    const user = userEvent.setup();
    useUiStore.setState({ sidebarCollapsed: true, workflowEditorOpen: true });
    let release: () => void = () => undefined;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const updateDraft = vi.fn();
    renderHarness(true, (handlers) => {
      const original = handlers.updateDraft;
      if (original === undefined) {
        throw new Error("fixture handlers must expose updateDraft");
      }
      handlers.updateDraft = async (req) => {
        updateDraft(req);
        await gate;
        return original(req);
      };
    });

    await screen.findByLabelText("工作流名称");
    const entry = await screen.findByRole("button", {
      name: "Open scheduled tasks",
    });
    await user.click(entry);
    await user.click(entry);
    await waitFor(() => expect(updateDraft).toHaveBeenCalledTimes(1));

    expect(useUiStore.getState()).toMatchObject({
      workflowEditorOpen: true,
      scheduledTasksOpen: false,
    });

    release();
    await waitFor(() => {
      expect(useUiStore.getState()).toMatchObject({
        workflowEditorOpen: false,
        scheduledTasksOpen: true,
      });
    });
    expect(updateDraft).toHaveBeenCalledTimes(1);
  });
});
