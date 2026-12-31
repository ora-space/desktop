import { StageProvider } from "../workflow-editor/workflow-stage-navigation";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { createChatStore } from "@ora/chat";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import { createAgentMemory, agentHandlers } from "../../test/memory/agents";
import { createSkillMemory, skillHandlers } from "../../test/memory/skills";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { appI18n } from "../../i18n/i18n-instance";
import { RunActInspector } from "./run-act-inspector";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import type {
  GraphWorkflowNodeState,
  GraphWorkflowRunStatus,
  WorkflowAgentConfig,
  WorkflowNodeData,
} from "@ora/workflow-runtime";
import { AGENT_REF } from "../../test/agent-identity";
import { parseWorkflowGraph } from "@ora/workflow-runtime";

/** State for this test surface; no unrelated domain fixtures are initialized. */
function createFixtureState() {
  return {
    ...createPluginMemory(),
    ...createAgentMemory(),
    ...createSkillMemory(),
  };
}

type FixtureState = ReturnType<typeof createFixtureState>;

/** Explicit domain composition for the behaviors exercised by this test file. */
function createFixtureHandlers(state: FixtureState): TestHandlers {
  return {
    ...pluginHandlers(state),
    ...agentHandlers(state),
    ...skillHandlers(state),
  };
}

const AGENT_DATA: WorkflowNodeData = {
  kind: "agent",
  title: "探索",
  description: "只读探索项目现状",
  agentConfig: {
    schemaVersion: 3,
    executor: {
      agentCli: AGENT_REF.opencode,
      modelId: "deepseek/deepseek-v4-pro",
    },
    roleId: "研究员",
    skills: [
      { skillId: "openspec-explore", enabled: true },
      { skillId: "hidden-skill", enabled: false },
    ],
    mcps: [],
    prompt: "阅读相关代码并输出风险。",
  },
};

const START_DATA: WorkflowNodeData = {
  kind: "start",
  title: "开始",
  description: "接收输入",
};

/** Mounts the act inspector with catalog-backed Agent/Skill names. */
function renderInspector(
  nodeState: GraphWorkflowNodeState = { status: "succeeded" },
  options: {
    stageLayout?: unknown;
    data?: WorkflowNodeData;
    handlers?: TestHandlers;
    runStatus?: GraphWorkflowRunStatus;
    runId?: string;
    archived?: boolean;
    runSnapshotId?: string;
    roundStates?: Record<string, GraphWorkflowNodeState[]>;
    selectedRound?: number | null;
  } = {},
) {
  useWorkspaceSelectionStore.getState().selectWorkflowRun("run-1", "project-1");
  const state = createFixtureState();
  state.agents = [
    {
      id: "ag-researcher",
      namespace: "local",
      name: "研究员",
      description: "只读探索项目现状和影响范围",
    },
  ];
  state.skills = [
    {
      id: "sk-explore",
      namespace: "local",
      name: "openspec-explore",
      description: "探索仓库结构与约束",
      source: { kind: "local" } as const,
      availability: "available",
    },
    {
      id: "sk-disabled",
      namespace: "local",
      name: "hidden-skill",
      description: "Should not appear",
      source: { kind: "local" } as const,
      availability: "available",
    },
  ];
  const clientHandlers: TestHandlers = {
    ...createFixtureHandlers(state),
    ...options.handlers,
  };
  const client = createTestClient(clientHandlers);
  const queryClient = createTestQueryClient();
  const Wrapper = createHookWrapper(
    client,
    queryClient,
    createChatStore(client.session),
  );

  return {
    user: userEvent.setup(),
    clientHandlers,
    ...render(
      <Wrapper>
        <StageProvider nodes={[{ id: "agent-1" }]} raw={options.stageLayout}>
          <RunActInspector
            nodeId="agent-1"
            data={options.data ?? AGENT_DATA}
            state={nodeState}
            roundStates={options.roundStates}
            selectedRound={options.selectedRound ?? null}
            onRoundChange={() => undefined}
            artifacts={[]}
            revealedArtifactId={null}
            onClose={() => undefined}
            runId={options.runId}
            archived={options.archived}
            runStatus={options.runStatus}
            runSnapshotId={options.runSnapshotId}
          />
        </StageProvider>
      </Wrapper>,
    ),
  };
}

it("does not flash a retired model before the first routing event", () => {
  renderInspector({ status: "running" }, { data: AGENT_DATA });
  expect(screen.queryByText(/deepseek\/deepseek-v4-pro/)).toBeNull();
});

it("keeps an unbound request in the route details only", () => {
  renderInspector(
    {
      status: "running",
      executorRoute: {
        requested: AGENT_DATA.agentConfig!.executor,
        reason: "code",
        skipped: [],
      },
    },
    { data: AGENT_DATA },
  );
  const matches = screen.getAllByText(/deepseek\/deepseek-v4-pro/);
  expect(matches).toHaveLength(1);
  expect(matches[0]!.closest("details")).not.toBeNull();
});

describe("RunActInspector archived execution", () => {
  it("keeps a cancelled attempt readable and hides edit-and-resume only when archived", async () => {
    await appI18n.changeLanguage("en-US");
    const state: GraphWorkflowNodeState = {
      status: "cancelled",
      nodeRunId: "attempt-1",
    };
    const live = renderInspector(state, {
      runId: "run-1",
      runStatus: "cancelled",
    });
    expect(
      await screen.findByRole("button", { name: "Edit and resume from here" }),
    ).toBeInTheDocument();
    live.unmount();

    renderInspector(state, {
      runId: "run-1",
      runStatus: "cancelled",
      archived: true,
    });
    expect(await screen.findByText("探索")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Edit and resume from here" }),
    ).not.toBeInTheDocument();
    expect(screen.getByText(/attempt-1/)).toBeInTheDocument();
  });
});
describe("RunActInspector agent config", () => {
  it.each([
    ["a missing executor", { executor: undefined }],
    ["a null executor", { executor: null }],
    ["an object instead of a skill list", { skills: {} }],
    ["null members in the skill list", { skills: [null] }],
    ["a string instead of an MCP list", { mcps: "invalid" }],
    ["null members in the MCP list", { mcps: [null] }],
    ["an object instead of a role identity", { roleId: {} }],
    ["an object instead of a prompt", { prompt: {} }],
    ["an object instead of a model identity", { executor: { modelId: {} } }],
  ])("keeps an imported agent inspectable with %s", async (_name, patch) => {
    await appI18n.changeLanguage("en-US");
    const graph = JSON.stringify({
      nodes: [
        {
          id: "agent-1",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: {
            kind: "agent",
            title: "Imported agent",
            description: "",
            agentConfig: { ...AGENT_DATA.agentConfig, ...patch },
          },
        },
      ],
      edges: [],
    });
    const { nodes } = parseWorkflowGraph(graph);
    const { user } = renderInspector(
      { status: "succeeded" },
      { data: nodes[0]!.data },
    );
    expect(await screen.findByText("Imported agent")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /close/i }));
  });

  it("keeps an act whose snapshot carries a null agentConfig inspectable", async () => {
    await appI18n.changeLanguage("en-US");
    // A snapshot is JSON, so it can carry an explicit null config that no domain type models.
    const graph = JSON.stringify({
      nodes: [
        {
          id: "agent-1",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: {
            kind: "agent",
            title: "Unbound agent",
            description: "",
            agentConfig: null,
          },
        },
      ],
      edges: [],
    });
    const { nodes } = parseWorkflowGraph(graph);
    const { user } = renderInspector(
      { status: "succeeded" },
      { data: nodes[0]!.data },
    );

    // A null config declares no bindings, so the read-only agent section stays out; the act
    // itself must still open instead of rendering an empty executor and role.
    expect(await screen.findByText("Unbound agent")).toBeInTheDocument();
    expect(screen.queryByText("Agent model")).not.toBeInTheDocument();
    expect(screen.queryByText("Retry before sending")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /close/i }));
  });

  it("distinguishes unavailable file observations from empty outcomes", async () => {
    await appI18n.changeLanguage("en-US");
    renderInspector({ status: "succeeded", fileChangesStatus: "unavailable" });
    expect(
      screen.getByText(/File changes for this step could not be determined/),
    ).toBeInTheDocument();
  });

  it("shows completed Agent output alongside file changes instead of the empty outcome placeholder", async () => {
    await appI18n.changeLanguage("zh-CN");
    renderInspector({
      status: "succeeded",
      output: { summary: "DRAFT_1|previous=EMPTY" },
      fileChanges: [{ path: "result.txt", additions: 1, deletions: 0 }],
    });
    expect(screen.getByText("DRAFT_1|previous=EMPTY")).toBeInTheDocument();
    expect(screen.getByText("result.txt")).toBeInTheDocument();
    expect(
      screen.queryByText("该步骤产出后会显示在这里。"),
    ).not.toBeInTheDocument();
  });

  it("does not display unfinished Agent output in the outcomes sidebar", async () => {
    await appI18n.changeLanguage("zh-CN");
    renderInspector({
      status: "running",
      output: { summary: "partial stream" },
    });
    expect(screen.queryByText("partial stream")).not.toBeInTheDocument();
  });
  it("shows read-only agent fields and skill briefs for enabled skills only", async () => {
    await appI18n.changeLanguage("zh-CN");
    const { user } = renderInspector();

    await waitFor(() => {
      expect(
        screen.getByText("OpenCode · deepseek/deepseek-v4-pro"),
      ).toBeInTheDocument();
      expect(
        screen.getByRole("button", { name: "查看角色「研究员」简介" }),
      ).toBeInTheDocument();
      expect(
        screen.getByRole("button", {
          name: "查看 Skill「openspec-explore · 本地」简介",
        }),
      ).toBeInTheDocument();
    });
    expect(screen.getByText("阅读相关代码并输出风险。")).toBeInTheDocument();
    expect(screen.queryByText("hidden-skill")).not.toBeInTheDocument();
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "查看角色「研究员」简介" }),
    );
    expect(
      await screen.findByText("只读探索项目现状和影响范围"),
    ).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", {
        name: "查看 Skill「openspec-explore · 本地」简介",
      }),
    );
    expect(await screen.findByText("探索仓库结构与约束")).toBeInTheDocument();
  });

  it("marks an unreadable Skill as read failed in the run inspector", async () => {
    await appI18n.changeLanguage("zh-CN");
    renderInspector(undefined, {
      handlers: {
        listSkills: async () => ({
          skills: [
            {
              id: "sk-explore",
              namespace: "local",
              name: "openspec-explore",
              description: "探索仓库结构与约束",
              source: { kind: "local" } as const,
              availability: "unknown",
            },
          ],
          storageRootReachable: true,
        }),
      },
    });

    expect(
      await screen.findByRole("button", {
        name: "查看 Skill「openspec-explore · 本地 · 读取失败」简介",
      }),
    ).toBeInTheDocument();
    // The status is a badge of its own, so the clamped name cannot carry it out of sight.
    expect(screen.getByText("读取失败")).toHaveClass(
      "shrink-0",
      "whitespace-nowrap",
    );
  });

  it("safely renders an agent config when optional fields like skills, mcps, or roleId are undefined", async () => {
    await appI18n.changeLanguage("zh-CN");
    renderInspector(
      { status: "succeeded" },
      {
        data: {
          kind: "agent",
          title: "Minimal Agent",
          description: "",
          agentConfig: {
            schemaVersion: 3,
            executor: {
              agentCli: "official/ora-space.opencode",
              modelId: "bluezone/zhipu/glm-5.3",
            },
            prompt: "Say hello",
            interactive: false,
          } as unknown as WorkflowAgentConfig,
        },
      },
    );

    expect(screen.getByText("Say hello")).toBeInTheDocument();
    expect(
      await screen.findByText("OpenCode · bluezone/zhipu/glm-5.3"),
    ).toBeInTheDocument();
  });
});

/** The shared Agent fixture with extra snapshot settings merged into its contract. */
function agentDataWith(
  patch: Partial<NonNullable<WorkflowNodeData["agentConfig"]>>,
): WorkflowNodeData {
  return {
    ...AGENT_DATA,
    agentConfig: { ...AGENT_DATA.agentConfig!, ...patch },
  };
}

describe("RunActInspector retry settings", () => {
  it.each([
    {
      name: "the implicit default when the snapshot has no retry",
      locale: "zh-CN" as const,
      data: AGENT_DATA,
      label: "发送前失败自动重试",
      text: "默认：最多重试 2 次，首次等待 10 秒",
    },
    {
      name: "the implicit default in English",
      locale: "en-US" as const,
      data: AGENT_DATA,
      label: "Retry before sending",
      text: "Default: up to 2 retries, first wait 10 s",
    },
    {
      name: "custom values",
      locale: "zh-CN" as const,
      data: agentDataWith({
        retry: { enabled: true, maxRetries: 4, initialDelaySeconds: 30 },
      }),
      label: "发送前失败自动重试",
      text: "最多重试 4 次，首次等待 30 秒",
    },
    {
      name: "a single custom retry with singular English copy",
      locale: "en-US" as const,
      data: agentDataWith({
        retry: { enabled: true, maxRetries: 1, initialDelaySeconds: 5 },
      }),
      label: "Retry before sending",
      text: "Up to 1 retry, first wait 5 s",
    },
    {
      name: "a turned-off policy",
      locale: "zh-CN" as const,
      data: agentDataWith({
        retry: { enabled: false, maxRetries: 2, initialDelaySeconds: 10 },
      }),
      label: "发送前失败自动重试",
      text: "已关闭",
    },
    {
      name: "an enabled policy with zero retries",
      locale: "zh-CN" as const,
      data: agentDataWith({
        retry: { enabled: true, maxRetries: 0, initialDelaySeconds: 10 },
      }),
      label: "发送前失败自动重试",
      text: "不重试（最多重试次数为 0）",
    },
    {
      name: "an enabled policy with zero retries in English",
      locale: "en-US" as const,
      data: agentDataWith({
        retry: { enabled: true, maxRetries: 0, initialDelaySeconds: 10 },
      }),
      label: "Retry before sending",
      text: "Not retried (max retries is 0)",
    },
    {
      name: "an interactive node",
      locale: "zh-CN" as const,
      data: agentDataWith({
        interactive: true,
        retry: { enabled: true, maxRetries: 3, initialDelaySeconds: 10 },
      }),
      label: "发送前失败自动重试",
      text: "不重试（交互模式节点）",
    },
    {
      name: "an interactive node in English",
      locale: "en-US" as const,
      data: agentDataWith({ interactive: true }),
      label: "Retry before sending",
      text: "Not retried (interactive node)",
    },
  ])("shows $name", async ({ locale, data, label, text }) => {
    await appI18n.changeLanguage(locale);
    renderInspector({ status: "succeeded" }, { data });

    const heading = await screen.findByText(label);
    expect(heading.nextElementSibling?.textContent).toBe(text);
  });
});

describe("RunActInspector frozen inactivity setting", () => {
  it.each([
    {
      locale: "zh-CN",
      config: {},
      label: "长时间未收到进展时",
      text: "按默认超时规则处理",
    },
    {
      locale: "en-US",
      config: { promptInactivity: null },
      label: "When no progress is reported",
      text: "Use default timeout handling",
    },
    {
      locale: "en-US",
      config: { promptInactivity: "timeout" },
      label: "When no progress is reported",
      text: "Use default timeout handling",
    },
    {
      locale: "zh-CN",
      config: { promptInactivity: "wait" },
      label: "长时间未收到进展时",
      text: "持续等待，无进展 30 分钟后失败",
    },
    {
      locale: "en-US",
      config: { promptInactivity: "wait", interactive: true },
      label: "When no progress is reported",
      text: "Keep waiting, fail after 30 minutes without progress",
    },
    {
      locale: "en-US",
      config: { promptInactivity: "unbounded" },
      label: "When no progress is reported",
      text: "Wait indefinitely (stop manually)",
    },
  ] as const)(
    "shows the snapshot policy $config in $locale",
    async ({ locale, config, label, text }) => {
      await appI18n.changeLanguage(locale);
      renderInspector({ status: "running" }, { data: agentDataWith(config) });

      const heading = await screen.findByText(label);
      expect(heading.nextElementSibling?.textContent).toBe(text);
      expect(
        screen.queryByRole("combobox", { name: label }),
      ).not.toBeInTheDocument();
    },
  );
});

describe("RunActInspector failure detail", () => {
  it("explains recovery when automatic routing exhausted the catalog", async () => {
    await appI18n.changeLanguage("zh-CN");
    renderInspector({
      status: "failed",
      executorRoute: {
        requested: { agentCli: "@auto", modelId: "@auto" },
        reason: "unavailable",
        skipped: [],
      },
      errorMessage: "model @auto is not advertised by agent @auto",
      errorDetail: {
        kind: "workflow_model_not_found",
        message: "unavailable",
        sourceChain: [],
        attempt: 1,
        resumable: true,
        injectsPreviousFailure: false,
        recordedAt: 50,
      },
    });
    expect(screen.getByRole("alert")).toHaveTextContent("安装或启用");
    expect(screen.getByRole("alert")).not.toHaveTextContent("@auto");
  });
  it("renders the kind title, hint, and attempt line for a failed node", async () => {
    await appI18n.changeLanguage("zh-CN");
    renderInspector({
      status: "failed",
      executorRoute: {
        requested: { agentCli: "official/ora.example", modelId: "m" },
        reason: "unavailable",
        skipped: [],
      },
      errorMessage: "prompt references a missing variable",
      errorDetail: {
        kind: "prompt_template",
        message: "prompt references a missing variable",
        sourceChain: [],
        attempt: 2,
        resumable: false,
        injectsPreviousFailure: false,
        recordedAt: 50,
      },
    });

    expect(await screen.findByText("提示词模板无法渲染")).toBeInTheDocument();
    expect(
      screen.getByText("修正模板中引用的变量后发布新版本"),
    ).toBeInTheDocument();
    expect(screen.getByText("第 2 次尝试")).toBeInTheDocument();
    expect(
      screen.getByText(
        "这类失败通常源于工作流本身，直接续跑很可能再次失败；建议修改工作流后重新运行。",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText("prompt references a missing variable"),
    ).toBeInTheDocument();
  });

  it("omits the not-resumable hint when the failure is resumable", async () => {
    await appI18n.changeLanguage("zh-CN");
    renderInspector({
      status: "failed",
      errorMessage: '{"reason":"interrupted_by_restart"}',
      errorDetail: {
        kind: "interrupted_by_restart",
        message: '{"reason":"interrupted_by_restart"}',
        sourceChain: [],
        attempt: 1,
        resumable: true,
        injectsPreviousFailure: false,
        recordedAt: 80,
      },
    });

    expect(await screen.findByText("被应用重启打断")).toBeInTheDocument();
    expect(
      screen.getByText("应用重启时该节点仍在运行，可直接续跑"),
    ).toBeInTheDocument();
    expect(screen.getByText("第 1 次尝试")).toBeInTheDocument();
    expect(
      screen.queryByText(
        "这类失败通常源于工作流本身，直接续跑很可能再次失败；建议修改工作流后重新运行。",
      ),
    ).not.toBeInTheDocument();
  });

  it("renders the injected-resume hint for a structured_output failure", async () => {
    await appI18n.changeLanguage("zh-CN");
    renderInspector({
      status: "failed",
      errorMessage: "agent node review structured output failed: not json",
      errorDetail: {
        kind: "structured_output",
        message: "agent node review structured output failed: not json",
        sourceChain: ["not json"],
        attempt: 2,
        resumable: false,
        injectsPreviousFailure: true,
        recordedAt: 50,
      },
    });

    expect(
      await screen.findByText(
        "同版本续跑时，Ora 会把这次失败的类型、原因和上次输出告诉智能体让它重试；若仍失败，再修改工作流并发布新版本。",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "智能体的回复不符合输出结构；可直接续跑让它带着失败信息重试，或调整提示词/输出结构后发布新版本",
      ),
    ).toBeInTheDocument();
    expect(
      screen.queryByText(
        "这类失败通常源于工作流本身，直接续跑很可能再次失败；建议修改工作流后重新运行。",
      ),
    ).not.toBeInTheDocument();
    expect(screen.queryByText(/关闭了失败信息注入/u)).not.toBeInTheDocument();
  });

  // The run was created with failure injection off, so the backend recorded
  // `injects_previous_failure: false` for a kind that is normally injected.
  it("does not promise injection when the run switched it off", async () => {
    await appI18n.changeLanguage("zh-CN");
    renderInspector({
      status: "failed",
      errorMessage: "agent node review structured output failed: not json",
      errorDetail: {
        kind: "structured_output",
        message: "agent node review structured output failed: not json",
        sourceChain: ["not json"],
        attempt: 2,
        resumable: false,
        injectsPreviousFailure: false,
        recordedAt: 50,
      },
    });

    expect(
      await screen.findByText(
        "智能体的回复不符合输出结构；可直接续跑让它按原提示词重试，或调整提示词/输出结构后发布新版本",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "本次运行关闭了失败信息注入：同版本续跑时，智能体不会得知这次失败的原因；若仍失败，再修改工作流并发布新版本。",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText(/带着失败信息/u)).not.toBeInTheDocument();
    expect(screen.queryByText(/告诉智能体/u)).not.toBeInTheDocument();
    expect(
      screen.queryByText(
        "这类失败通常源于工作流本身，直接续跑很可能再次失败；建议修改工作流后重新运行。",
      ),
    ).not.toBeInTheDocument();
  });

  it("makes no claim about the injection switch for a row recorded without the flag", async () => {
    await appI18n.changeLanguage("zh-CN");
    renderInspector({
      status: "failed",
      errorMessage: "agent node review structured output failed: not json",
      errorDetail: {
        kind: "structured_output",
        message: "agent node review structured output failed: not json",
        sourceChain: ["not json"],
        attempt: 1,
        resumable: false,
        recordedAt: 50,
      },
    });

    expect(await screen.findByText("结构化输出不合格")).toBeInTheDocument();
    expect(screen.queryByText(/关闭了失败信息注入/u)).not.toBeInTheDocument();
    expect(screen.queryByText(/按原提示词/u)).not.toBeInTheDocument();
    expect(
      screen.getByText(
        "这类失败通常源于工作流本身，直接续跑很可能再次失败；建议修改工作流后重新运行。",
      ),
    ).toBeInTheDocument();
  });

  it("words the agent_refusal hints by the run's injection switch in English", async () => {
    await appI18n.changeLanguage("en-US");
    const refusal = (injectsPreviousFailure: boolean) =>
      ({
        status: "failed",
        errorMessage: "agent refused",
        errorDetail: {
          kind: "agent_refusal",
          message: "agent refused",
          sourceChain: [],
          attempt: 1,
          resumable: false,
          injectsPreviousFailure,
          recordedAt: 50,
        },
      }) satisfies GraphWorkflowNodeState;
    const injected =
      "The agent refused; resume to let it retry with the failure context, or adjust the prompt and publish a new version";
    const notInjected =
      "The agent refused; resume to let it retry with the same prompt, or adjust the prompt and publish a new version";
    const offLine =
      "This run does not pass failures to the agent: resuming on the same version will not tell it why this attempt failed; if it still fails, revise the workflow and publish a new version.";

    const on = renderInspector(refusal(true));
    expect(await screen.findByText(injected)).toBeInTheDocument();
    expect(
      screen.getByText(
        "Resuming on the same version tells the agent this failure's kind, reason and previous output so it can retry; if it still fails, revise the workflow and publish a new version.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText(notInjected)).not.toBeInTheDocument();
    expect(screen.queryByText(offLine)).not.toBeInTheDocument();
    on.unmount();

    renderInspector(refusal(false));
    expect(await screen.findByText(notInjected)).toBeInTheDocument();
    expect(screen.getByText(offLine)).toBeInTheDocument();
    expect(screen.queryByText(injected)).not.toBeInTheDocument();
    expect(screen.queryByText(/tells the agent/u)).not.toBeInTheDocument();
  });

  it("renders injected previous-failure context in a collapsed details element", async () => {
    await appI18n.changeLanguage("zh-CN");
    renderInspector({
      status: "running",
      injectedFailureContext:
        "## 上一次尝试（第 1 次）失败信息\n类型：结构化输出不合格",
    });
    expect(
      await screen.findByText("本次尝试注入的上次失败信息"),
    ).toBeInTheDocument();
    expect(
      screen.getByLabelText("本次尝试注入的上次失败信息").textContent,
    ).toBe("## 上一次尝试（第 1 次）失败信息\n类型：结构化输出不合格");
  });

  it("omits injected previous-failure context when the node has none", async () => {
    await appI18n.changeLanguage("zh-CN");
    renderInspector({ status: "running" });
    expect(
      screen.queryByText("本次尝试注入的上次失败信息"),
    ).not.toBeInTheDocument();
  });
});

describe("RunActInspector run context hints", () => {
  it("renders the resume-from-top hint for a failed node on a failed run", async () => {
    await appI18n.changeLanguage("zh-CN");
    renderInspector(
      {
        status: "failed",
        errorMessage: "boom",
      },
      { runStatus: "failed" },
    );
    expect(
      await screen.findByText("可在顶部点「从失败处继续」重跑这个节点"),
    ).toBeInTheDocument();
  });

  it("omits the resume-from-top hint while the run is still running", async () => {
    await appI18n.changeLanguage("zh-CN");
    renderInspector(
      {
        status: "failed",
        errorMessage: "boom",
      },
      { runStatus: "running" },
    );
    expect(await screen.findByText("boom")).toBeInTheDocument();
    expect(
      screen.queryByText("可在顶部点「从失败处继续」重跑这个节点"),
    ).not.toBeInTheDocument();
  });

  it("renders the older-snapshot hint when node and run snapshot ids differ", async () => {
    await appI18n.changeLanguage("zh-CN");
    renderInspector(
      { status: "succeeded", snapshotId: "snap-old" },
      { runSnapshotId: "snap-new" },
    );
    expect(
      await screen.findByText(
        "此节点的结果来自本运行之前使用的版本（续跑时已切换版本）",
      ),
    ).toBeInTheDocument();
  });

  it("omits the older-snapshot hint when snapshot ids match or either is missing", async () => {
    await appI18n.changeLanguage("zh-CN");
    const matching = renderInspector(
      { status: "succeeded", snapshotId: "snap-1" },
      { runSnapshotId: "snap-1" },
    );
    expect(
      screen.queryByText(
        "此节点的结果来自本运行之前使用的版本（续跑时已切换版本）",
      ),
    ).not.toBeInTheDocument();
    matching.unmount();
    const missingRun = renderInspector({
      status: "succeeded",
      snapshotId: "snap-old",
    });
    expect(
      screen.queryByText(
        "此节点的结果来自本运行之前使用的版本（续跑时已切换版本）",
      ),
    ).not.toBeInTheDocument();
    missingRun.unmount();
    renderInspector({ status: "succeeded" }, { runSnapshotId: "snap-new" });
    expect(
      screen.queryByText(
        "此节点的结果来自本运行之前使用的版本（续跑时已切换版本）",
      ),
    ).not.toBeInTheDocument();
  });
});

describe("RunActInspector AI diagnosis", () => {
  it("renders the analyze button only for a failed agent node", async () => {
    await appI18n.changeLanguage("zh-CN");
    const succeeded = renderInspector({ status: "succeeded" });
    expect(
      screen.queryByRole("button", { name: "让 AI 分析" }),
    ).not.toBeInTheDocument();
    succeeded.unmount();
    const failedStart = renderInspector(
      { status: "failed", errorMessage: "boom" },
      { data: START_DATA },
    );
    expect(
      screen.queryByRole("button", { name: "让 AI 分析" }),
    ).not.toBeInTheDocument();
    failedStart.unmount();
    renderInspector({ status: "failed", errorMessage: "boom" });
    expect(
      await screen.findByRole("button", { name: "让 AI 分析" }),
    ).toBeInTheDocument();
  });

  it("calls diagnoseNodeFailure with the selected run and node once", async () => {
    await appI18n.changeLanguage("zh-CN");
    const diagnoseNodeFailure = vi.fn(
      async (request: { runId: string; nodeId: string }) => {
        expect(request).toEqual({ runId: "run-1", nodeId: "agent-1" });
        return {
          diagnosis: {
            text: "guess",
            agentCli: "open_code",
            model: "m",
            generatedAt: 1n,
          },
        };
      },
    );
    const { user } = renderInspector(
      { status: "failed", errorMessage: "boom" },
      { handlers: { diagnoseWorkflowNodeFailure: diagnoseNodeFailure } },
    );
    await user.click(await screen.findByRole("button", { name: "让 AI 分析" }));
    expect(diagnoseNodeFailure).toHaveBeenCalledTimes(1);
  });

  it("renders the guess title, text, and disclaimer when aiDiagnosis is present", async () => {
    await appI18n.changeLanguage("zh-CN");
    renderInspector({
      status: "failed",
      errorMessage: "boom",
      aiDiagnosis: {
        text: "模型推测根因是输出结构。",
        agentCli: "open_code",
        model: "deepseek/deepseek-v4-pro",
        generatedAt: 50,
      },
    });
    expect(
      await screen.findByText("AI 推测（deepseek/deepseek-v4-pro）"),
    ).toBeInTheDocument();
    expect(screen.getByText("模型推测根因是输出结构。")).toBeInTheDocument();
    expect(
      screen.getByText("这是模型的推测，不参与任何自动判断。"),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "重新分析" }),
    ).toBeInTheDocument();
  });

  it("renders the selected round's error block and injected context", async () => {
    await appI18n.changeLanguage("zh-CN");
    const round0: GraphWorkflowNodeState = {
      status: "succeeded",
      iteration: 0,
      errorMessage: undefined,
    };
    const round1: GraphWorkflowNodeState = {
      status: "failed",
      iteration: 1,
      errorMessage: "round 2 exploded",
      errorDetail: {
        kind: "session",
        message: "round 2 exploded",
        sourceChain: [],
        attempt: 1,
        resumable: true,
        injectsPreviousFailure: true,
        recordedAt: 50,
      },
      injectedFailureContext:
        "## 上一次尝试（第 1 次）失败信息\n类型：会话失败",
    };
    renderInspector(round1, {
      runStatus: "failed",
      selectedRound: 1,
      roundStates: { "agent-1": [round0, round1] },
    });
    expect(await screen.findByText("round 2 exploded")).toBeInTheDocument();
    expect(screen.getByText("智能体会话失败")).toBeInTheDocument();
    expect(screen.getByText("本次尝试注入的上次失败信息")).toBeInTheDocument();
    expect(
      screen.getByLabelText("本次尝试注入的上次失败信息").textContent,
    ).toBe("## 上一次尝试（第 1 次）失败信息\n类型：会话失败");
  });

  describe("RunActInspector handoff tab", () => {
    it("projects submitted inline/spilled handoff facts without reading session history", async () => {
      const { user } = renderInspector({
        status: "succeeded",
        handoff: {
          status: "submitted",
          agentCli: "claude_code",
          attempt: 2,
          attemptId: "attempt-2",
          storage: "spilled",
          chars: 2400,
          spillPath: "/data/sessions/node-handoffs/run-1/node-1/sub.md",
          variableValue: "pointer text",
          sections: {
            decisions: "选择方案 A",
            verified: "测试通过",
            deadEnds: "无",
            assumptions: "尚未验证并发",
          },
        },
      });
      await user.click(screen.getByTestId("inspector-tab-handoff"));
      const panel = screen.getByTestId("run-handoff-submitted");
      expect(panel).toHaveTextContent("选择方案 A");
      expect(panel).toHaveTextContent("测试通过");
      expect(panel).toHaveTextContent("无");
      expect(panel).toHaveTextContent("尚未验证并发");
      expect(panel).toHaveTextContent(
        "/data/sessions/node-handoffs/run-1/node-1/sub.md",
      );
      expect(panel).toHaveTextContent("claude_code");
    });

    it("shows a missing hint when the final parked attempt has no handoff payload", async () => {
      const { user } = renderInspector(
        { status: "succeeded" },
        {
          data: {
            ...AGENT_DATA,
            agentConfig: {
              ...AGENT_DATA.agentConfig!,
              schemaVersion: 6,
              handoff: true,
            },
          },
        },
      );
      await user.click(screen.getByTestId("inspector-tab-handoff"));
      expect(screen.getByTestId("run-handoff-missing")).toBeInTheDocument();
      await user.click(screen.getByTestId("inspector-tab-details"));
      expect(screen.queryByTestId("run-handoff-missing")).toBeNull();
    });

    it("shows unsupported agents distinctly from missing submissions", async () => {
      const { user } = renderInspector({
        status: "succeeded",
        handoff: {
          status: "unsupported",
          agentCli: "legacy_agent",
          attempt: 1,
          attemptId: "attempt-1",
        },
      });
      await user.click(screen.getByTestId("inspector-tab-handoff"));
      expect(screen.getByTestId("run-handoff-unsupported")).toHaveTextContent(
        "legacy_agent",
      );
    });
  });
});

describe("run detail stage badge", () => {
  const stages = [{ id: "s", name: "Build", color: "blue" }];
  it("shows the snapshot stage number, name and color below the title", () => {
    renderInspector(
      { status: "succeeded" },
      { stageLayout: { stages, byNode: { "agent-1": "s" } } },
    );
    const badge = screen.getByTitle("1 · Build");
    expect(badge).toHaveTextContent("1Build");
    expect(badge).toHaveStyle({ borderColor: "#3478d4" });
  });
  it("does not show a badge for an unassigned node", () => {
    renderInspector(
      { status: "succeeded" },
      { stageLayout: { stages, byNode: {} } },
    );
    expect(screen.queryByTitle("1 · Build")).not.toBeInTheDocument();
  });
});
