import { NewAgentModelDialog } from "./new-agent-model";
import { useWorkflowEditorStore } from "./workflow-editor-store";
import { env } from "node:process";
import { readFileSync, writeFileSync } from "node:fs";
import type {
  DiscoverAgentRequest,
  GetWorkflowResponse,
  WorkflowSummary,
  InstalledPlugin,
  AgentRuntimeStatus,
  DiscoverAgentResponse,
} from "@ora/contracts";
import {
  act,
  fireEvent,
  render,
  screen,
  within,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { WorkflowDefinitionNode } from "@ora/workflow-runtime";
import { it, expect, vi, afterEach } from "vitest";
import { createChatStore } from "@ora/chat";
import { TooltipProvider } from "@ora/ui";
import { PlatformProvider } from "../../platform";
import { appI18n } from "../../i18n/i18n-instance";
import { AppI18nProvider } from "../../i18n/i18n";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { createTestClient } from "../../test/contracts-transport";
import {
  createWorkspaceMemory,
  workspaceHandlers,
} from "../../test/memory/workspaces";
import { createAgentMemory, agentHandlers } from "../../test/memory/agents";
import { createSkillMemory, skillHandlers } from "../../test/memory/skills";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import {
  createAgentRuntimeMemory,
  agentRuntimeHandlers,
} from "../../test/memory/agent-runtime";
import {
  createWorkflowMemory,
  workflowHandlers,
} from "../../test/memory/workflows";
import { createStubPlatform } from "../../test/stub-platform";
import { agentRuntimeKeys } from "../../state/data/agent-runtime";
import { useSettingsStore } from "../../state/stores/settings-store";
import { WorkflowEditor } from "./workflow-editor";
import { WorkflowEditorList } from "./workflow-editor-list";

interface Fixture {
  record: GetWorkflowResponse;
  summary: WorkflowSummary;
  plugins: InstalledPlugin[];
  statuses: AgentRuntimeStatus[];
  discovery: Record<string, DiscoverAgentResponse>;
  workspaceId: string;
  expected: string;
}

afterEach(async () => {
  vi.restoreAllMocks();
  await act(async () => useSettingsStore.getState().resetSettings());
});

async function openEditor(
  data?: Fixture,
  delay?: Promise<void>,
  repair?: "missing" | "legacy",
) {
  await appI18n.changeLanguage("zh-CN");
  for (const size of ["clientWidth", "clientHeight"] as const) {
    vi.spyOn(HTMLElement.prototype, size, "get").mockReturnValue(800);
  }
  const state = {
    ...createWorkspaceMemory(),
    ...createAgentMemory(),
    ...createSkillMemory(),
    ...createPluginMemory(),
    ...createAgentRuntimeMemory(),
    ...createWorkflowMemory(),
  };
  state.projects = [{ id: "p1", name: "Routing" }];
  if (env.ORA_WORKFLOW_IMPORT) {
    const model = env.ORA_WORKFLOW_DEFAULT!;
    state.agentModelsByCli = Object.fromEntries(
      state.installedPlugins.map((p) => [
        p.id,
        p.id === env.ORA_WORKFLOW_AGENT
          ? [
              {
                id: "model",
                category: "model",
                name: "Model",
                type: "select",
                currentValue: model,
                options: [{ value: model, name: model }],
              },
            ]
          : null,
      ]),
    );
  }
  if (data) {
    state.workspaces = [
      {
        id: data.workspaceId,
        projectId: "p1",
        kind: "main",
        lifecycle: "active",
        directory: { kind: "present", git: "repository" },
      },
    ];
    state.agentRuntimeStatuses = data.statuses;
    state.installedPlugins = data.plugins;
    state.workflows = [
      {
        ...data.record,
        sourcePluginId: data.summary.sourcePluginId,
        published: [data.record.published!],
      },
    ];
  }
  const updateDraft = vi.fn(workflowHandlers(state).updateDraft);
  const client = createTestClient({
    ...workspaceHandlers(state),
    ...agentHandlers(state),
    ...skillHandlers(state),
    ...pluginHandlers(state),
    ...agentRuntimeHandlers(state),
    ...workflowHandlers(state),
    updateDraft,
    ...(delay
      ? {
          discoverAgent: async (req: DiscoverAgentRequest) => {
            if (
              req.agentRef ===
              state.installedPlugins.find((p) => p.kind === "agent")!.id
            )
              await delay;
            return agentRuntimeHandlers(state).discoverAgent(req);
          },
        }
      : {}),
    ...(data
      ? {
          discoverAgent: async (req: DiscoverAgentRequest) => {
            expect(req.workspaceId).toBe(data.workspaceId);
            const response = data.discovery[req.agentRef];
            if (!response)
              throw new Error("Unexpected discovery for " + req.agentRef);
            return response;
          },
        }
      : {}),
  });
  if (!data)
    await client.workflow.create({
      name: "Routing",
      graph: JSON.stringify({
        nodes: repair
          ? [
              {
                id: "repair",
                type: "workflow",
                position: { x: 0, y: 0 },
                data: {
                  kind: "agent",
                  title: "Repair",
                  agentConfig:
                    repair === "missing"
                      ? null
                      : {
                          executor: {
                            agentCli: "foreign/agent",
                            modelId: "@auto",
                          },
                          prompt: "review",
                        },
                },
              },
            ]
          : env.ORA_WORKFLOW_IMPORT
            ? [
                {
                  id: "start",
                  type: "workflow",
                  position: { x: 0, y: 0 },
                  data: { kind: "start", title: "Start" },
                },
              ]
            : [],
        edges: [],
        viewport: { x: 0, y: 0, zoom: 1 },
      }),
    });
  if (delay || repair)
    await client.workflow.create({
      name: "Second",
      graph: repair
        ? JSON.stringify({
            nodes: [],
            edges: [],
            viewport: { x: 0, y: 0, zoom: 1 },
          })
        : state.workflows[0]!.draft.graph,
    });
  const cache = createTestQueryClient();
  const Wrapper = createHookWrapper(
    client,
    cache,
    createChatStore(client.session),
  );
  const user = userEvent.setup();
  const view = render(
    <Wrapper>
      <PlatformProvider adapter={createStubPlatform()}>
        <AppI18nProvider>
          <TooltipProvider>
            {env.ORA_WORKFLOW_IMPORT && <WorkflowEditorList />}
            <WorkflowEditor />
          </TooltipProvider>
        </AppI18nProvider>
      </PlatformProvider>
    </Wrapper>,
  );
  await screen.findByLabelText("工作流画布");
  const refresh = async () =>
    act(async () => {
      await cache.refetchQueries({
        queryKey: agentRuntimeKeys.agentDiscoveries,
      });
    });
  return { user, view, updateDraft, state, refresh, cache };
}

it.runIf(env.ORA_WORKFLOW_IMPORT)(
  "imports a portable JSON file for Desktop dispatch",
  async () => {
    const { user, state } = await openEditor();
    const source = readFileSync(env.ORA_WORKFLOW_IMPORT!, "utf8");
    fireEvent.click(screen.getByRole("button", { name: "新建或导入工作流" }));
    await user.click(
      await screen.findByRole("menuitem", { name: "导入工作流…" }),
    );
    const dialog = await screen.findByRole("dialog");
    await user.upload(
      within(dialog).getByLabelText("拖入文件，或点击选择"),
      new File([source], "Portable.v1.reactflow.json", {
        type: "application/json",
      }),
    );
    await screen.findByText("确认导入");
    await user.click(screen.getByRole("button", { name: /^(仍然)?导入$/ }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await screen.findByDisplayValue("Portable");
    if (env.ORA_WORKFLOW_INSPECT === "true") {
      const node = await screen.findByLabelText("Agent节点: worker");
      await user.click(node.closest(".react-flow__node") ?? node);
      expect(await screen.findByText(/本机自动匹配.*old-model/)).toBeVisible();
      expect(screen.getByLabelText("Agent 模型")).toHaveTextContent(
        env.ORA_WORKFLOW_DEFAULT!,
      );
    }
    const record = state.workflows.find((w) => w.workflow.name === "Portable")!;
    expect(record.sourcePluginId).toBeFalsy();
    writeFileSync(env.ORA_WORKFLOW_RESULT!, record.published[0]!.graph);
  },
);

// The Desktop E2E supplies the actual marketplace reads before starting the run.
const fixture = env.ORA_MARKET_WORKFLOW;
it.runIf(fixture)(
  "opens the installed workflow before first dispatch",
  async () => {
    const data = JSON.parse(readFileSync(fixture!, "utf8")) as Fixture;
    // Play the supervisor's transient retry before the stable public snapshot.
    const retrying = data.statuses.some(
      (s) => s.agentRef === "official/test.other" && s.status === "unavailable",
    );
    const initial = retrying
      ? {
          ...data,
          statuses: data.statuses.map((s) =>
            s.agentRef === "official/test.other"
              ? { ...s, status: "starting" as const }
              : s,
          ),
        }
      : data;
    const { user, view, updateDraft, refresh, state, cache } =
      await openEditor(initial);
    const card = await screen.findByLabelText("Agent节点: worker");
    await user.click(card.closest(".react-flow__node") ?? card);
    const button = await screen.findByLabelText("Agent 模型");
    if (retrying) {
      expect(button).toHaveTextContent("openai/gpt-5");
      expect(screen.queryByText(/本机自动匹配/)).toBeNull();
      await act(async () => {
        state.agentRuntimeStatuses = data.statuses;
        await cache.invalidateQueries({
          queryKey: agentRuntimeKeys.agentRuntimeStatus,
        });
      });
    }
    const model = Object.values(data.discovery)
      .flatMap((d) => d.models)
      .find((m) => m.id === data.expected);
    const label = model?.displayName ?? data.expected;
    await waitFor(() => expect(button).toHaveTextContent(label));
    expect(within(card).getByLabelText("配置参数")).toHaveTextContent(
      button.textContent!,
    );
    expect(screen.queryByText(/本机自动匹配/) !== null).toBe(
      data.expected === "anthropic/claude-sonnet-4",
    );
    await refresh();
    await waitFor(() => expect(button).toHaveTextContent(label));
    expect(within(card).getByLabelText("配置参数")).toHaveTextContent(
      button.textContent!,
    );
    view.unmount();
    expect(updateDraft).not.toHaveBeenCalled();
  },
);

it("offers ready models while another provider is still loading", async () => {
  await appI18n.changeLanguage("zh-CN");
  const model = { agentCli: "local/ready", modelId: "m", label: "Ready · M" };
  const finish = vi.fn();
  render(
    <AppI18nProvider>
      <NewAgentModelDialog
        catalog={{
          agents: [
            { agentRef: "local/slow", label: "Slow", logo: null },
            { agentRef: model.agentCli, label: "Ready", logo: null },
          ],
          cliStatus: {
            "local/slow": { isLoading: true, isError: false },
            [model.agentCli]: { isLoading: false, isError: false },
          },
          agentModels: [model],
          modelsByCli: new Map([[model.agentCli, [model]]]),
          isLoading: true,
          isError: false,
          refetch: vi.fn(),
        }}
        finish={finish}
      />
    </AppI18nProvider>,
  );
  expect(screen.getByRole("status")).toHaveTextContent("Slow");
  await userEvent.click(screen.getByRole("button", { name: model.label }));
  expect(finish).toHaveBeenCalledExactlyOnceWith(model);
});

it.each([false, true])(
  "consumes a delayed default once unless the workflow changed (%s)",
  async (switchWorkflow) => {
    let release!: () => void;
    const delay = new Promise<void>((resolve) => {
      release = resolve;
    });
    const { user, state, refresh } = await openEditor(undefined, delay);
    const store = () => useWorkflowEditorStore.getState();
    await waitFor(() => expect(store().selectedWorkflowId).toBeTruthy());
    const first = store().selectedWorkflowId!;
    const other = state.workflows.find((w) => w.workflow.id !== first)!.workflow
      .id;
    const agentCli = state.installedPlugins.find((p) => p.kind === "agent")!.id;
    act(() => useSettingsStore.getState().updateSettings({ agentCli }));
    await user.click(screen.getByRole("button", { name: "Agent" }));
    await screen.findByRole("dialog");
    if (switchWorkflow) {
      act(() => store().setSelectedWorkflowId(other));
      await screen.findByLabelText("工作流画布");
      expect(store().selectedWorkflowId).toBe(other);
      act(() => store().setSelectedWorkflowId(first));
      await screen.findByLabelText("工作流画布");
      expect(store().selectedWorkflowId).toBe(first);
      expect(screen.queryByRole("dialog")).toBeNull();
    }
    await act(async () => release());
    await refresh();
    if (!switchWorkflow) await screen.findByLabelText("Agent 模型");
    await refresh();
    expect(screen.queryByRole("dialog")).toBeNull();
    if (switchWorkflow)
      expect(screen.queryByLabelText("Agent节点: Agent 1")).toBeNull();
    await waitFor(
      () =>
        expect(
          state.workflows.flatMap((w) =>
            (
              JSON.parse(w.draft.graph) as { nodes: WorkflowDefinitionNode[] }
            ).nodes.filter((n) => n.data.kind === "agent"),
          ),
        ).toHaveLength(switchWorkflow ? 0 : 1),
      { timeout: 4000 },
    );
  },
);
it.each(["missing", "legacy"] as const)(
  "keeps the original draft across cancelled model repair and saves only a deliberate choice (%s)",
  async (repair) => {
    const { user, state } = await openEditor(undefined, undefined, repair);
    const draft = state.workflows.find((w) => w.workflow.name === "Routing")!;
    const other = state.workflows.find((w) => w.workflow.name === "Second")!;
    const select = async (id: string) => {
      if (id === other.workflow.id)
        await act(async () => {
          await useWorkflowEditorStore
            .getState()
            .actions!.saveDraft(draft.workflow.id);
        });
      act(() => useWorkflowEditorStore.getState().setSelectedWorkflowId(id));
      await waitFor(() =>
        expect(useWorkflowEditorStore.getState().selectedWorkflowId).toBe(id),
      );
    };
    const inspect = async () => {
      await select(draft.workflow.id);
      const card = await screen.findByLabelText("Agent节点: Repair");
      await user.click(card.closest(".react-flow__node") ?? card);
      return screen.findByLabelText("Agent 模型");
    };
    const browse = async () => {
      const button = await inspect();
      expect(button).toHaveTextContent("请重新选择");
      await user.click(button);
      await user.click(await screen.findByRole("option", { name: "OpenCode" }));
      await screen.findByRole("option", { name: "Small Pickle" });
    };
    const before = draft.draft.graph;
    await browse();
    await user.keyboard("{Escape}");
    await select(other.workflow.id);
    expect(draft.draft.graph).toBe(before);
    await browse();
    await user.click(screen.getByRole("option", { name: "Small Pickle" }));
    await select(other.workflow.id);
    expect(
      JSON.parse(draft.draft.graph).nodes[0].data.agentConfig.executor.modelId,
    ).toBe("opencode/small-pickle");
    expect(await inspect()).toHaveTextContent("Small Pickle");
  },
);
it("waits for an explicit choice when no personal default is configured", async () => {
  const { user, state } = await openEditor();
  const original = state.workflows[0]!.draft.graph;
  await user.click(screen.getByRole("button", { name: "Agent" }));
  const dialog = await screen.findByRole("dialog");
  await user.click(within(dialog).getByRole("button", { name: "取消" }));
  expect(screen.queryByLabelText("Agent节点: Agent 1")).toBeNull();
  expect(state.workflows[0]!.draft.graph).toBe(original);
  await user.click(screen.getByRole("button", { name: "Agent" }));
  await user.click(
    await screen.findByRole("button", { name: /OpenCode · Small Pickle/ }),
  );
  expect(await screen.findByLabelText("Agent 模型")).toHaveTextContent(
    "Small Pickle",
  );
  await waitFor(
    () => {
      const graph = JSON.parse(state.workflows[0]!.draft.graph) as {
        nodes: WorkflowDefinitionNode[];
      };
      expect(
        graph.nodes
          .filter((n) => n.data.kind === "agent")
          .map((n) => n.data.agentConfig?.executor),
      ).toEqual([
        {
          agentCli: state.installedPlugins.find(
            (p) => p.displayName === "OpenCode",
          )!.id,
          modelId: "opencode/small-pickle",
        },
      ]);
    },
    { timeout: 4000 },
  );
});

it("saves the personal default in nested nodes and retains a manual top-level choice", async () => {
  const { user, state, refresh } = await openEditor();
  const add = async (name: string) =>
    user.click(screen.getByRole("button", { name }));
  const agentCli = state.installedPlugins.find((p) => p.kind === "agent")!.id;
  act(() => useSettingsStore.getState().updateSettings({ agentCli }));
  await add("Agent");
  const button = await screen.findByLabelText("Agent 模型");
  await waitFor(
    () => {
      const graph = JSON.parse(state.workflows[0]!.draft.graph) as {
        nodes: WorkflowDefinitionNode[];
      };
      expect(
        graph.nodes.find((n) => n.id === "agent-1")?.data.agentConfig?.executor,
      ).toEqual({ agentCli, modelId: "opencode/big-pickle" });
    },
    { timeout: 4000 },
  );
  await user.click(button);
  const provider = state.installedPlugins.find(
    (plugin) => plugin.kind === "agent",
  )!;
  await user.click(
    await screen.findByRole("option", { name: provider.displayName }),
  );
  await user.click(await screen.findByRole("option", { name: "Small Pickle" }));
  await refresh();
  await waitFor(() => expect(button).toHaveTextContent("Small Pickle"));
  await add("循环");
  await user.click(await screen.findByLabelText("从循环 Agent开始连接"));
  await user.click(await screen.findByRole("menuitem", { name: "Agent" }));
  await add("迭代");
  await user.click(await screen.findByLabelText("内部起点"));
  await user.click(await screen.findByRole("menuitem", { name: "Agent" }));
  await waitFor(
    () => {
      const graph = JSON.parse(state.workflows[0]!.draft.graph) as {
        nodes: WorkflowDefinitionNode[];
      };
      const agents = graph.nodes.filter((n) => n.data.kind === "agent");
      expect(agents).toHaveLength(4);
      expect(
        agents.find((n) => n.id === "agent-1")?.data.agentConfig?.executor,
      ).toMatchObject({
        agentCli: provider.id,
        modelId: "opencode/small-pickle",
      });
      const nested = agents.filter((n) => n.parentId ?? n.data.containerId);
      expect(
        nested.map((n) => n.parentId ?? n.data.containerId).sort(),
      ).toEqual(["iteration-1", "loop-1", "loop-1"]);
      for (const node of nested)
        expect(node.data.agentConfig?.executor).toEqual({
          agentCli,
          modelId: "opencode/big-pickle",
        });
    },
    { timeout: 4000 },
  );
});
it("restores the chosen model across undo, redo, first save and reopen", async () => {
  const { user, state } = await openEditor(undefined, Promise.resolve());
  const store = () => useWorkflowEditorStore.getState();
  await waitFor(() => expect(store().selectedWorkflowId).toBeTruthy());
  const first = store().selectedWorkflowId!;
  const second = state.workflows.find((w) => w.workflow.id !== first)!.workflow
    .id;
  const agentCli = state.installedPlugins.find((p) => p.kind === "agent")!.id;
  act(() => useSettingsStore.getState().updateSettings({ agentCli }));
  const click = async (name: string) =>
    user.click(screen.getByRole("button", { name }));
  await click("Agent");
  await user.click(await screen.findByLabelText("Agent 模型"));
  await user.click(await screen.findByRole("option", { name: "Small Pickle" }));
  const verify = async () => {
    await click("撤销");
    expect(
      await screen.findByLabelText("Agent节点: Agent 1"),
    ).toHaveTextContent("Big Pickle");
    await click("重做");
    expect(
      await screen.findByLabelText("Agent节点: Agent 1"),
    ).toHaveTextContent("Small Pickle");
  };
  await verify();
  await act(async () => {
    await store().actions!.saveDraft(first);
  });
  await verify();
  await act(async () => {
    await store().actions!.saveDraft(first);
  });
  act(() => store().setSelectedWorkflowId(second));
  await waitFor(() =>
    expect(screen.queryByLabelText("Agent节点: Agent 1")).toBeNull(),
  );
  act(() => store().setSelectedWorkflowId(first));
  const card = await screen.findByLabelText("Agent节点: Agent 1");
  await user.click(card.closest(".react-flow__node") ?? card);
  expect(await screen.findByLabelText("Agent节点: Agent 1")).toHaveTextContent(
    "Small Pickle",
  );
});
