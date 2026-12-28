import { env } from "node:process";
import { readFileSync } from "node:fs";
import type {
  DiscoverAgentRequest,
  GetWorkflowResponse,
  WorkflowSummary,
  InstalledPlugin,
  AgentRuntimeStatus,
  DiscoverAgentResponse,
} from "@ora/contracts";
import { act, render, screen, within, waitFor } from "@testing-library/react";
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

interface Fixture {
  record: GetWorkflowResponse;
  summary: WorkflowSummary;
  plugins: InstalledPlugin[];
  statuses: AgentRuntimeStatus[];
  discovery: Record<string, DiscoverAgentResponse>;
  workspaceId: string;
  expected: string;
}

afterEach(() => {
  vi.restoreAllMocks();
  useSettingsStore.getState().resetSettings();
});

async function openEditor(data?: Fixture) {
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
    ...(data
      ? {
          discoverAgent: async (req: DiscoverAgentRequest) => {
            expect(req.workspaceId).toBe(data.workspaceId);
            return data.discovery[req.agentRef]!;
          },
        }
      : {}),
  });
  if (!data)
    await client.workflow.create({
      name: "Routing",
      graph: JSON.stringify({
        nodes: [],
        edges: [],
        viewport: { x: 0, y: 0, zoom: 1 },
      }),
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
  return { user, view, updateDraft, state, refresh };
}

// The Desktop E2E supplies the actual marketplace reads before starting the run.
const fixture = env.ORA_MARKET_WORKFLOW;
it.runIf(fixture)(
  "opens the installed workflow before first dispatch",
  async () => {
    const data = JSON.parse(readFileSync(fixture!, "utf8")) as Fixture;
    const { user, view, updateDraft, refresh } = await openEditor(data);
    const card = await screen.findByLabelText("Agent节点: worker");
    await user.click(card.closest(".react-flow__node") ?? card);
    const button = await screen.findByLabelText("Agent 模型");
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
