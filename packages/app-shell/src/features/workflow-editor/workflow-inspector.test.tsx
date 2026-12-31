import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, it } from "vitest";
import type { Node } from "@xyflow/react";
import {
  createMockWorkflowCapabilities,
  resolveConditionCases,
  type WorkflowNodeData,
  type WorkflowOutputBinding,
  type WorkflowVariableCatalogEntry,
} from "@ora/workflow-mock";
import { appI18n } from "../../i18n/i18n-instance";
import { AppI18nProvider } from "../../i18n/i18n";
import { LocalModelPreview } from "./local-model-preview";
import { AgentExecutionFields } from "./workflow-agent-execution-fields";
import { WorkflowInspector } from "./workflow-inspector";
import { AGENT_REF } from "../../test/agent-identity";

const LONG_MODEL_LABEL =
  "OpenCode · deepseek/deepseek-v4-pro-with-an-extremely-long-model-identifier";

/** Builds one Agent node whose long labels would overflow a narrow inspector without min-width constraints. */
function createAgentNode(): Node<WorkflowNodeData, "workflow"> {
  return {
    id: "agent-1",
    type: "workflow",
    position: { x: 0, y: 0 },
    data: {
      kind: "agent",
      title: "探索",
      description: "只读探索项目现状和影响范围",
      agentConfig: {
        schemaVersion: 3,
        executor: {
          agentCli: AGENT_REF.opencode,
          modelId:
            "deepseek/deepseek-v4-pro-with-an-extremely-long-model-identifier",
        },
        roleId: "Researcher",
        skills: [{ skillId: "openspec-explore", enabled: true }],
        mcps: [],
        prompt:
          "阅读相关代码、文档和现有规范，输出现状、约束、风险与可选路径。",
      },
    },
  };
}

/** Builds one Condition node with a structured branch rule to exercise the IF/ELSE panel. */
function createConditionNode(): Node<WorkflowNodeData, "workflow"> {
  return {
    id: "condition-1",
    type: "workflow",
    position: { x: 0, y: 0 },
    data: {
      kind: "condition",
      title: "质量门禁",
      description: "判断是否需要执行测试",
      cases: [
        {
          id: "case-1",
          conditions: [
            {
              variableSelector: ["工具1", "exit_code"],
              operator: "equals",
              value: "0",
            },
          ],
        },
      ],
    },
  };
}

/** Builds one Start node to exercise the inputs panel. */
function createStartNode(): Node<WorkflowNodeData, "workflow"> {
  return {
    id: "start-1",
    type: "workflow",
    position: { x: 0, y: 0 },
    data: {
      kind: "start",
      title: "开始",
      description: "定义工作流输入",
      input: "检查当前工作区的未提交改动",
    },
  };
}

/** Mounts the inspector inside a fixed-width clip container that mirrors the editor rail. */
function renderNarrowInspector(): HTMLElement {
  const capabilities = createMockWorkflowCapabilities("zh-CN", [
    {
      agentCli: AGENT_REF.opencode,
      modelId:
        "deepseek/deepseek-v4-pro-with-an-extremely-long-model-identifier",
      label: LONG_MODEL_LABEL,
    },
  ]);
  const container = document.createElement("div");
  container.dataset.testid = "narrow-inspector-host";
  container.style.width = "240px";
  container.style.overflow = "hidden";
  container.className = "flex min-h-0 min-w-0 flex-col";
  document.body.append(container);

  render(
    <AppI18nProvider>
      <WorkflowInspector
        variableCatalog={[]}
        node={createAgentNode()}
        capabilities={capabilities}
        onUpdate={() => undefined}
        onDelete={() => undefined}
        onCloseNode={() => undefined}
      />
    </AppI18nProvider>,
    { container },
  );
  return container;
}

describe("WorkflowInspector layout", () => {
  it("prefers the declared default when changing an explicit Agent without a shared model", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    const agentCli = "local/other";
    const updates: unknown[] = [];
    render(
      <AppI18nProvider>
        <AgentExecutionFields
          allowAgentRestriction
          config={{
            executor: { agentCli: "local/original", modelId: "old" },
            prompt: "review",
          }}
          capabilities={{
            agentModels: ["first", "preferred"].map((modelId) => ({
              agentCli,
              modelId,
              label: "Other · " + modelId,
            })),
          }}
          agents={[{ agentRef: agentCli, label: "Other", logo: null }]}
          cliStatus={{
            [agentCli]: {
              isLoading: false,
              isError: false,
              defaultId: "preferred",
            },
          }}
          variableCatalog={[]}
          onChange={(patch) => {
            if (patch.executor) updates.push(patch.executor);
          }}
        />
      </AppI18nProvider>,
    );
    await user.click(screen.getByLabelText("Agent 模型"));
    await user.click(await screen.findByRole("option", { name: "Other" }));
    expect(updates).toEqual([{ agentCli, modelId: "preferred" }]);
  });
  it.each(["", "@auto"])(
    "only saves a repaired executor after choosing a model (%s)",
    async (modelId) => {
      await appI18n.changeLanguage("zh-CN");
      const updates: unknown[] = [];
      const user = userEvent.setup();
      const agentCli = "local/other";
      const agentModels = ["first", "second"].map((id) => ({
        agentCli,
        modelId: id,
        label: "Other · " + id,
      }));
      render(
        <AppI18nProvider>
          <AgentExecutionFields
            allowAgentRestriction
            config={{
              executor: { agentCli: "local/original", modelId },
              prompt: "",
            }}
            capabilities={{ agentModels }}
            agents={[{ agentRef: agentCli, label: "Other", logo: null }]}
            variableCatalog={[]}
            onChange={(patch) => {
              if (patch.executor) updates.push(patch);
            }}
          />
        </AppI18nProvider>,
      );
      const browse = async () => {
        await user.click(screen.getByLabelText("Agent 模型"));
        await user.click(await screen.findByRole("option", { name: "Other" }));
      };
      await browse();
      await user.keyboard("{Escape}");
      expect(updates).toEqual([]);
      await browse();
      await user.click(await screen.findByRole("option", { name: "second" }));
      expect(updates).toEqual([{ executor: { agentCli, modelId: "second" } }]);
    },
  );
  it("keeps the original executor when restricting an agent with a local preview", async () => {
    await appI18n.changeLanguage("zh-CN");
    const node = createAgentNode();
    const updates: unknown[] = [];
    render(
      <AppI18nProvider>
        <LocalModelPreview.Provider
          value={() => ({ agentCli: "other", modelId: "new", label: "Other" })}
        >
          <WorkflowInspector
            variableCatalog={[]}
            node={node}
            capabilities={createMockWorkflowCapabilities("zh-CN", [])}
            onUpdate={(patch) => updates.push(patch)}
            onDelete={() => undefined}
            onCloseNode={() => undefined}
          />
        </LocalModelPreview.Provider>
      </AppI18nProvider>,
    );
    const user = userEvent.setup();
    await user.click(screen.getByRole("switch", { name: /仅限原 Agent/ }));
    expect(updates.at(-1)).toMatchObject({
      data: {
        agentConfig: {
          executor: { ...node.data.agentConfig?.executor, onlyAgent: true },
        },
      },
    });
  });

  it("never offers an automatic executor for an empty catalog", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    const updates: unknown[] = [];
    render(
      <AppI18nProvider>
        <WorkflowInspector
          variableCatalog={[]}
          node={createAgentNode()}
          capabilities={createMockWorkflowCapabilities("zh-CN", [])}
          onUpdate={(patch) => updates.push(patch)}
          onDelete={() => undefined}
          onCloseNode={() => undefined}
        />
      </AppI18nProvider>,
    );
    await user.click(screen.getByRole("switch", { name: "仅限此 Agent" }));
    expect(updates.at(-1)).toMatchObject({
      data: { agentConfig: { executor: { onlyAgent: true } } },
    });
    await user.click(screen.getByLabelText("Agent 模型"));
    expect(screen.queryByRole("option", { name: /自动/ })).toBeNull();
    expect(JSON.stringify(updates)).not.toContain("@auto");
  });

  it("keeps picker chevrons and skill controls inside a narrow clipped rail", async () => {
    await appI18n.changeLanguage("zh-CN");
    const host = renderNarrowInspector();
    const inspector = host.querySelector("[data-workflow-inspector]");
    expect(inspector).not.toBeNull();
    expect(inspector).toHaveClass("min-w-0", "w-full", "overflow-hidden");

    const modelTrigger = screen.getByLabelText("Agent 模型");
    expect(modelTrigger).toHaveClass(
      "min-w-0",
      "shrink",
      "overflow-hidden",
      "w-full",
    );
    expect(
      within(modelTrigger).getByTestId("workflow-agent-model-chevron"),
    ).toBeInTheDocument();

    const roleTrigger = screen.getByLabelText("角色");
    expect(roleTrigger).toHaveClass(
      "min-w-0",
      "shrink",
      "overflow-hidden",
      "w-full",
    );
    expect(
      within(roleTrigger).getByTestId("workflow-agent-role-chevron"),
    ).toBeInTheDocument();

    const addSkill = screen.getByRole("button", { name: "添加 Skill" });
    expect(addSkill).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "添加 MCP" }),
    ).toBeInTheDocument();
    expect(screen.getByText(/1\/1/)).toBeInTheDocument();
    expect(screen.getByText("本节点未获授权使用任何 MCP")).toBeInTheDocument();
    expect(
      screen.getByRole("switch", {
        name: "启用或禁用 openspec-explore",
      }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", {
        name: "移除 openspec-explore",
      }),
    ).toBeInTheDocument();

    const orderedSections = [
      screen.getByText("Agent 模型"),
      screen.getByText("自定义 Prompt"),
      screen.getByText("角色"),
      screen.getByText("必需 Skill"),
      screen.getByText("允许的 MCP"),
      screen.getByText("交互模式"),
      screen.getByText("结构化输出"),
      screen.getByText("发送前失败自动重试"),
    ];
    for (let index = 1; index < orderedSections.length; index += 1) {
      expect(
        orderedSections[index - 1].compareDocumentPosition(
          orderedSections[index],
        ) & globalThis.Node.DOCUMENT_POSITION_FOLLOWING,
      ).not.toBe(0);
    }

    host.remove();
  });

  it("keeps a read-failed Skill badge visible beside a long name", async () => {
    await appI18n.changeLanguage("zh-CN");
    const name =
      "openspec-explore-with-an-extremely-long-skill-name-that-a-narrow-rail-cannot-show-in-full";
    const capabilities = {
      ...createMockWorkflowCapabilities("zh-CN"),
      resolveSkill: (reference: string) => ({
        value: reference,
        label: `${name} · 本地 · 读取失败`,
        parts: { name, source: ["本地"], status: "读取失败" },
        status: "unknown" as const,
      }),
    };
    render(
      <AppI18nProvider>
        <WorkflowInspector
          variableCatalog={[]}
          node={createAgentNode()}
          capabilities={capabilities}
          onUpdate={() => undefined}
          onDelete={() => undefined}
          onCloseNode={() => undefined}
        />
      </AppI18nProvider>,
    );

    // The name truncates on its own line, so the status cannot ride along with it.
    const badge = screen.getByText("读取失败");
    expect(badge).toHaveClass("shrink-0", "whitespace-nowrap");
    const inspector = document.querySelector("[data-workflow-inspector]");
    if (!(inspector instanceof HTMLElement)) {
      throw new Error("the inspector is not rendered");
    }
    for (
      let ancestor = badge.parentElement;
      ancestor !== null && ancestor !== inspector;
      ancestor = ancestor.parentElement
    ) {
      expect(ancestor.getAttribute("class") ?? "").not.toMatch(
        /truncate|line-clamp/,
      );
    }
    // The accessible names keep the complete label, status included.
    expect(
      screen.getByRole("switch", {
        name: `启用或禁用 ${name} · 本地 · 读取失败`,
      }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", {
        name: `移除 ${name} · 本地 · 读取失败`,
      }),
    ).toBeInTheDocument();
  });
});

describe("WorkflowInspector Agent model check mark", () => {
  const opencode = AGENT_REF.opencode;
  const other = "local/other";

  /** Builds the three-model catalog offered under one Agent CLI. */
  function offeredModels(agentCli: string, agentName: string) {
    return ["first", "selected", "third"].map((modelId) => ({
      agentCli,
      modelId,
      label: `${agentName} · ${modelId}`,
    }));
  }

  it("marks only the configured Agent model as checked", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    const models = offeredModels(opencode, "OpenCode");
    render(
      <AppI18nProvider>
        <WorkflowInspector
          variableCatalog={[]}
          node={{
            ...createAgentNode(),
            data: {
              ...createAgentNode().data,
              agentConfig: {
                ...createAgentNode().data.agentConfig!,
                executor: { agentCli: opencode, modelId: "selected" },
              },
            },
          }}
          capabilities={createMockWorkflowCapabilities("zh-CN", [])}
          agents={[{ agentRef: opencode, label: "OpenCode", logo: null }]}
          modelsByCli={new Map([[opencode, models]])}
          cliStatus={{ [opencode]: { isLoading: false, isError: false } }}
          onUpdate={() => undefined}
          onDelete={() => undefined}
          onCloseNode={() => undefined}
        />
      </AppI18nProvider>,
    );

    await user.click(screen.getByLabelText("Agent 模型"));
    expect(
      await screen.findByRole("option", { name: "selected" }),
    ).toHaveAttribute("data-checked", "true");
    for (const modelId of ["first", "third"]) {
      expect(screen.getByRole("option", { name: modelId })).not.toHaveAttribute(
        "data-checked",
      );
    }
  });

  it("marks the local preview model when its Agent CLI is the one being browsed", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    const models = offeredModels(other, "Other");
    render(
      <AppI18nProvider>
        <LocalModelPreview.Provider
          value={() => ({
            agentCli: other,
            modelId: "selected",
            label: "Other · selected",
          })}
        >
          <WorkflowInspector
            variableCatalog={[]}
            node={{
              ...createAgentNode(),
              data: {
                ...createAgentNode().data,
                agentConfig: {
                  ...createAgentNode().data.agentConfig!,
                  executor: { agentCli: "local/original", modelId: "original" },
                },
              },
            }}
            capabilities={createMockWorkflowCapabilities("zh-CN", [])}
            agents={[{ agentRef: other, label: "Other", logo: null }]}
            modelsByCli={new Map([[other, models]])}
            cliStatus={{ [other]: { isLoading: false, isError: false } }}
            onUpdate={() => undefined}
            onDelete={() => undefined}
            onCloseNode={() => undefined}
          />
        </LocalModelPreview.Provider>
      </AppI18nProvider>,
    );

    expect(await screen.findByText(/本机自动匹配.*original/)).toBeVisible();
    await user.click(screen.getByLabelText("Agent 模型"));
    expect(
      await screen.findByRole("option", { name: "selected" }),
    ).toHaveAttribute("data-checked", "true");
    for (const modelId of ["first", "third"]) {
      expect(screen.getByRole("option", { name: modelId })).not.toHaveAttribute(
        "data-checked",
      );
    }
  });

  it("does not mark a local preview model offered by another Agent CLI", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    const openCodeModels = offeredModels(opencode, "OpenCode");
    const otherModels = offeredModels(other, "Other");
    render(
      <AppI18nProvider>
        <LocalModelPreview.Provider
          value={() => ({
            agentCli: opencode,
            modelId: "selected",
            label: "OpenCode · selected",
          })}
        >
          <WorkflowInspector
            variableCatalog={[]}
            node={{
              ...createAgentNode(),
              data: {
                ...createAgentNode().data,
                agentConfig: {
                  ...createAgentNode().data.agentConfig!,
                  executor: { agentCli: other, modelId: "retired" },
                },
              },
            }}
            capabilities={createMockWorkflowCapabilities("zh-CN", [])}
            agents={[
              { agentRef: opencode, label: "OpenCode", logo: null },
              { agentRef: other, label: "Other", logo: null },
            ]}
            modelsByCli={
              new Map([
                [opencode, openCodeModels],
                [other, otherModels],
              ])
            }
            cliStatus={{
              [opencode]: { isLoading: false, isError: false },
              [other]: { isLoading: false, isError: false },
            }}
            onUpdate={() => undefined}
            onDelete={() => undefined}
            onCloseNode={() => undefined}
          />
        </LocalModelPreview.Provider>
      </AppI18nProvider>,
    );

    expect(await screen.findByText(/本机自动匹配.*retired/)).toBeVisible();
    await user.click(screen.getByLabelText("Agent 模型"));
    await screen.findByRole("option", { name: "selected" });
    for (const modelId of ["first", "selected", "third"]) {
      expect(screen.getByRole("option", { name: modelId })).not.toHaveAttribute(
        "data-checked",
      );
    }
  });
});

/** Applies inspector updates to local state so interactions like adding rows take effect. */
function StatefulInspectorHarness({
  node,
  capabilities,
  variableCatalog = [
    {
      selector: ["工具1", "exit_code"],
      sourceNodeId: "工具1",
      variableName: "exit_code",
      valueType: "integer",
    },
    {
      selector: ["writer", "output"],
      sourceNodeId: "writer",
      variableName: "output",
      valueType: "string",
    },
    {
      selector: ["writer", "text"],
      sourceNodeId: "writer",
      variableName: "text",
      valueType: "string",
    },
  ],
}: {
  node: Node<WorkflowNodeData, "workflow">;
  capabilities: ReturnType<typeof createMockWorkflowCapabilities>;
  variableCatalog?: WorkflowVariableCatalogEntry[];
}) {
  const [current, setCurrent] = useState(node);
  return (
    <AppI18nProvider>
      <WorkflowInspector
        variableCatalog={variableCatalog}
        node={current}
        capabilities={capabilities}
        onUpdate={setCurrent}
        onDelete={() => undefined}
        onCloseNode={() => undefined}
      />
    </AppI18nProvider>
  );
}

describe("WorkflowInspector kind-specific layouts", () => {
  it("starts IF empty and adds a fully blank condition row", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    const conditionNode = createConditionNode();
    render(
      <StatefulInspectorHarness
        node={{
          ...conditionNode,
          data: {
            ...conditionNode.data,
            cases: [{ id: "case-1", logic: "and", conditions: [] }],
          },
        }}
        capabilities={createMockWorkflowCapabilities("zh-CN")}
      />,
    );

    expect(screen.queryByLabelText("变量 1")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "添加条件" }));
    expect(screen.getByLabelText("变量 1")).toHaveTextContent(
      "如 工具1.exit_code",
    );
    expect(screen.getByLabelText("条件 1")).toHaveTextContent("选择条件");
    expect(screen.getByLabelText("值 1")).toHaveTextContent("");
  });

  it("renders an IF/ELSE branch panel for condition nodes", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    render(
      <StatefulInspectorHarness
        node={createConditionNode()}
        capabilities={createMockWorkflowCapabilities("zh-CN")}
      />,
    );

    expect(
      screen.getByRole("heading", { name: "质量门禁" }),
    ).toBeInTheDocument();
    expect(screen.getByText("IF")).toBeInTheDocument();
    const firstVariable = screen.getByLabelText("变量 1");
    expect(
      firstVariable.querySelector('[data-workflow-variable-part="node-name"]'),
    ).toHaveTextContent("工具1");
    expect(
      firstVariable.querySelector(
        '[data-workflow-variable-part="variable-name"]',
      ),
    ).toHaveTextContent("exit_code");
    expect(screen.getByLabelText("条件 1")).toHaveTextContent("等于");
    expect(screen.getByLabelText("值 1")).toHaveTextContent("0");
    await user.click(screen.getByLabelText("插入变量"));
    await user.click(
      await screen.findByRole("option", { name: "writer.output" }),
    );
    expect(screen.getByLabelText("值 1").dataset.composerText).toContain(
      "{{#writer.output#}}",
    );
    expect(
      screen.getByRole("button", { name: "添加条件" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "ELIF" })).toBeInTheDocument();
    expect(screen.getByText("ELSE")).toBeInTheDocument();

    expect(screen.queryByLabelText("执行指令")).not.toBeInTheDocument();
    expect(
      screen.queryByLabelText("模拟执行耗时 (ms)"),
    ).not.toBeInTheDocument();

    await user.click(firstVariable);
    const option = await screen.findByRole("option", { name: "writer.output" });
    expect(option.className).toContain(
      "[&_[data-workflow-variable-part=variable-mark]]:text-blue-600!",
    );
    expect(
      option.querySelector('[data-workflow-variable-part="variable-mark"]'),
    ).toHaveClass("text-blue-600");
    expect(
      option.querySelector('[data-workflow-variable-part="variable-name"]'),
    ).toHaveClass("text-foreground");
    await user.keyboard("{Escape}");
  });

  it("places the shared AND/OR selector between conditions in one branch", async () => {
    await appI18n.changeLanguage("zh-CN");
    const conditionNode = createConditionNode();
    render(
      <StatefulInspectorHarness
        node={{
          ...conditionNode,
          data: {
            ...conditionNode.data,
            cases: [
              {
                id: "case-1",
                logic: "or",
                conditions: [
                  ...resolveConditionCases(conditionNode.data)[0].conditions,
                  {
                    variableSelector: ["writer", "text"],
                    operator: "contains",
                    value: "done",
                  },
                ],
              },
            ],
          },
        }}
        capabilities={createMockWorkflowCapabilities("zh-CN")}
      />,
    );

    expect(screen.getByLabelText("分支 1 逻辑 · 1")).toHaveTextContent("OR");
    const user = userEvent.setup();
    await user.click(screen.getByLabelText("分支 1 逻辑 · 1"));
    expect(
      await screen.findByRole("option", { name: "AND · 满足以下所有条件" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("option", { name: "OR · 满足以下任一条件" }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");
    const secondVariable = screen.getByLabelText("变量 2");
    expect(
      secondVariable.querySelector(
        '[data-workflow-variable-part="variable-name"]',
      ),
    ).toHaveTextContent("text");
  });

  it("renders and edits an agent structured output contract", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    const structuredAgent: Node<WorkflowNodeData, "workflow"> = {
      ...createAgentNode(),
      data: {
        ...createAgentNode().data,
        agentConfig: {
          ...createAgentNode().data.agentConfig!,
          outputContract: {
            type: "structured",
            schema: {
              type: "object",
              properties: { approved: { type: "boolean" } },
            },
          },
        },
      },
    };
    render(
      <StatefulInspectorHarness
        node={structuredAgent}
        capabilities={createMockWorkflowCapabilities("zh-CN")}
      />,
    );

    expect(screen.getByRole("switch", { name: "结构化输出" })).toBeChecked();
    expect(screen.queryByLabelText("文本暴露")).not.toBeInTheDocument();
    expect(screen.getByText("structured_output")).toBeInTheDocument();
    expect(screen.getByText("approved")).toBeInTheDocument();
    expect(screen.getByText("boolean")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "配置" }));
    expect(screen.getByRole("dialog")).toHaveTextContent("结构化输出 Schema");
    await user.click(screen.getByRole("tab", { name: "JSON Schema" }));
    const schemaEditor = screen.getByLabelText("JSON Schema");
    fireEvent.change(schemaEditor, {
      target: {
        value: '{"type":"object","properties":{"created":{"type":"date"}}}',
      },
    });
    await user.click(screen.getByRole("button", { name: "保存" }));
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("有效 JSON Schema");
    fireEvent.change(schemaEditor, {
      target: {
        value:
          '{"type":"object","properties":{"score":{"type":"number","description":"评分"}},"required":["score"],"additionalProperties":false}',
      },
    });
    await user.click(screen.getByRole("button", { name: "保存" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.getByText("score")).toBeInTheDocument();
    expect(screen.getByText("评分")).toBeInTheDocument();
    expect(screen.getByText("必填")).toBeInTheDocument();
  });

  it("visually configures nested structured output fields", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    render(
      <StatefulInspectorHarness
        node={createAgentNode()}
        capabilities={createMockWorkflowCapabilities("zh-CN")}
      />,
    );

    await user.click(screen.getByRole("switch", { name: "结构化输出" }));
    expect(screen.getByText("结构化输出尚未配置")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "配置" }));
    await user.click(screen.getByRole("button", { name: "添加字段" }));
    expect(
      screen.getByRole("button", { name: "为 field_1 添加子字段" }),
    ).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "编辑字段 field_1" }));
    const fieldName = screen.getByLabelText("字段名");
    await user.clear(fieldName);
    await user.type(fieldName, "feedback");
    await user.click(screen.getByRole("combobox", { name: "字段类型" }));
    await user.click(
      await screen.findByRole("option", { name: "array[object]" }),
    );
    await user.click(screen.getByRole("switch", { name: "必填" }));
    await user.type(screen.getByLabelText("字段描述"), "餐厅回复");
    await user.click(screen.getByRole("button", { name: "编辑字段 feedback" }));
    const addChild = screen.getByRole("button", {
      name: "为 feedback 添加子字段",
    });
    expect(addChild).toBeEnabled();
    await user.click(addChild);
    await user.click(screen.getByRole("button", { name: "编辑字段 field_1" }));
    await user.clear(screen.getByLabelText("字段名"));
    await user.type(screen.getByLabelText("字段名"), "reply");
    await user.click(screen.getByRole("button", { name: "保存" }));

    expect(screen.getByText("feedback")).toBeInTheDocument();
    expect(screen.getByText("array[object]")).toBeInTheDocument();
    expect(screen.getByText("reply")).toBeInTheDocument();
    expect(screen.getByText("餐厅回复")).toBeInTheDocument();
  });

  it("always exposes output and enables structured output independently", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    render(
      <StatefulInspectorHarness
        node={createAgentNode()}
        capabilities={createMockWorkflowCapabilities("zh-CN")}
      />,
    );

    expect(
      screen.getByRole("switch", { name: "结构化输出" }),
    ).not.toBeChecked();
    expect(screen.queryByText("使用输出策略")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("输出策略")).not.toBeInTheDocument();
    expect(screen.getByLabelText(/\d+ 个字符/)).toBeInTheDocument();

    await user.click(screen.getByRole("switch", { name: "结构化输出" }));
    expect(screen.getByText("结构化输出尚未配置")).toBeInTheDocument();

    await user.click(screen.getByLabelText("插入变量"));
    expect(
      screen.getByLabelText("自定义 Prompt").dataset.composerText,
    ).toContain("/");
    await user.click(screen.getByRole("option", { name: "writer.output" }));
    const prompt = screen.getByLabelText("自定义 Prompt");
    expect(prompt).toHaveTextContent("writer");
    expect(prompt.dataset.composerText).toContain("{{#writer.output#}}");
    expect(prompt.querySelector("[data-workflow-prompt-variable]")).toHaveClass(
      "composer-mention",
    );
    expect(
      prompt.querySelector('[data-workflow-variable-part="node-name"]'),
    ).toHaveTextContent("writer");
    expect(
      prompt.querySelector('[data-workflow-variable-part="variable-mark"]'),
    ).toHaveTextContent("{x}");
    expect(
      prompt.querySelector('[data-workflow-variable-part="variable-name"]'),
    ).toHaveTextContent("output");
    expect(
      prompt.querySelector('[data-workflow-variable-part="variable-type"]'),
    ).not.toBeInTheDocument();

    await user.clear(prompt);
    await user.type(prompt, "输出完整方案。/");
    expect(
      screen.getByRole("listbox", { name: "插入变量" }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("option", { name: "writer.output" }));
    expect(prompt).toHaveTextContent("输出完整方案。");
    expect(prompt).toHaveTextContent("output");
    expect(prompt.dataset.composerText).toBe(
      "输出完整方案。{{#writer.output#}} ",
    );

    await user.clear(prompt);
    await user.click(screen.getByLabelText("插入变量"));
    const options = screen.getAllByRole("option");
    expect(options[0]).toHaveAttribute("aria-selected", "true");
    await user.keyboard("{ArrowDown}");
    expect(options[0]).toHaveAttribute("aria-selected", "false");
    expect(options[1]).toHaveAttribute("aria-selected", "true");
    await user.keyboard("{Enter}");
    expect(prompt.dataset.composerText).toContain("{{#writer.output#}}");

    const writeText = vi.spyOn(navigator.clipboard, "writeText");
    await user.click(screen.getByLabelText("复制文本"));
    expect(writeText).toHaveBeenCalledWith(
      expect.stringContaining("{{#writer.output#}}"),
    );
    writeText.mockRestore();

    await user.click(screen.getByLabelText("放大文本框"));
    const dialog = screen.getByRole("dialog");
    expect(dialog).toHaveTextContent("自定义 Prompt");
    // Expanded dialog lifts the shared 200px cap and scrolls on the editor shell
    // once content exceeds the filled dialog height.
    const expandedEditor = dialog.querySelector(
      '[data-slot="composer-editor"]',
    );
    expect(expandedEditor?.className ?? "").toMatch(/max-h-none/);
    expect(expandedEditor?.className ?? "").toMatch(/overflow-y-auto/);
  });

  it("restores persisted prompt variables with their rich node and type display", async () => {
    await appI18n.changeLanguage("zh-CN");
    const node = createAgentNode();
    render(
      <StatefulInspectorHarness
        node={{
          ...node,
          data: {
            ...node.data,
            agentConfig: {
              ...node.data.agentConfig!,
              prompt: "使用 {{#writer.output#}} 继续处理。",
            },
          },
        }}
        capabilities={createMockWorkflowCapabilities("zh-CN")}
      />,
    );

    const prompt = screen.getByLabelText("自定义 Prompt");
    expect(prompt.dataset.composerText).toBe(
      "使用 {{#writer.output#}} 继续处理。",
    );
    await waitFor(() => {
      expect(
        prompt.querySelector('[data-workflow-variable-part="node-name"]'),
      ).toHaveTextContent("writer");
      expect(
        prompt.querySelector('[data-workflow-variable-part="variable-name"]'),
      ).toHaveTextContent("output");
      expect(
        prompt.querySelector('[data-workflow-variable-part="variable-type"]'),
      ).not.toBeInTheDocument();
    });
  });

  it("groups prompt variables by global scope and producer node title", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    render(
      <StatefulInspectorHarness
        node={createAgentNode()}
        capabilities={createMockWorkflowCapabilities("zh-CN")}
        variableCatalog={[
          {
            selector: ["sys", "workflow_id"],
            sourceNodeId: "sys",
            scope: "global",
            variableName: "workflow_id",
            valueType: "string",
          },
          {
            selector: ["research", "output"],
            sourceNodeId: "research",
            sourceNodeTitle: "资料检索",
            scope: "node",
            variableName: "output",
            valueType: "string",
          },
          {
            selector: ["research", "structured_output", "summary"],
            sourceNodeId: "research",
            sourceNodeTitle: "资料检索",
            scope: "node",
            variableName: "structured_output.summary",
            valueType: "string",
          },
        ]}
      />,
    );

    await user.click(screen.getByLabelText("插入变量"));
    const menu = screen.getByRole("listbox", { name: "插入变量" });
    expect(within(menu).getByLabelText("全局变量")).toHaveTextContent(
      "workflow_id",
    );
    expect(within(menu).getByLabelText("资料检索")).toHaveTextContent(
      /output.*structured_output\.summary/,
    );

    await user.click(
      within(menu).getByRole("option", { name: "research.output" }),
    );
    expect(
      screen.getByLabelText("自定义 Prompt").dataset.composerText,
    ).toContain("{{#research.output#}}");
  });

  it("edits output result bindings", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    const outputNode: Node<WorkflowNodeData, "workflow"> = {
      id: "output-1",
      type: "workflow",
      position: { x: 0, y: 0 },
      data: {
        kind: "output",
        title: "输出",
        description: "",
        outputs: [{ name: "summary", variableSelector: ["writer", "text"] }],
      },
    };
    render(
      <StatefulInspectorHarness
        node={outputNode}
        capabilities={createMockWorkflowCapabilities("zh-CN")}
      />,
    );

    expect(screen.getByLabelText("结果名 1")).toHaveValue("summary");
    const outputVariable = screen.getByLabelText("结果变量 1");
    expect(
      outputVariable.querySelector(
        '[data-workflow-variable-part="variable-name"]',
      ),
    ).toHaveTextContent("text");
    expect(screen.queryByLabelText("执行指令")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "添加结果" }));
    expect(screen.getByLabelText("结果名 2")).toHaveValue("result-2");
    expect(screen.getByLabelText("结果变量 1")).toHaveAttribute(
      "aria-invalid",
      "false",
    );
    expect(screen.getByLabelText("结果变量 2")).toHaveAttribute(
      "aria-invalid",
      "true",
    );
  });

  it("marks output binding selectors invalid using the backend rule", async () => {
    await appI18n.changeLanguage("zh-CN");
    const outputNode: Node<WorkflowNodeData, "workflow"> = {
      id: "output-1",
      type: "workflow",
      position: { x: 0, y: 0 },
      data: {
        kind: "output",
        title: "输出",
        description: "",
        outputs: [
          { name: "valid", variableSelector: ["writer", "text"] },
          { name: "empty", variableSelector: [] },
          { name: "single", variableSelector: ["writer"] },
          { name: "blankPart", variableSelector: ["writer", ""] },
          { name: "   ", variableSelector: [] },
        ],
      },
    };
    render(
      <StatefulInspectorHarness
        node={outputNode}
        capabilities={createMockWorkflowCapabilities("zh-CN")}
      />,
    );

    expect(screen.getByLabelText("结果变量 1")).toHaveAttribute(
      "aria-invalid",
      "false",
    );
    expect(screen.getByLabelText("结果变量 2")).toHaveAttribute(
      "aria-invalid",
      "true",
    );
    expect(screen.getByLabelText("结果变量 3")).toHaveAttribute(
      "aria-invalid",
      "true",
    );
    expect(screen.getByLabelText("结果变量 4")).toHaveAttribute(
      "aria-invalid",
      "true",
    );
    expect(screen.getByLabelText("结果变量 5")).toHaveAttribute(
      "aria-invalid",
      "false",
    );
  });

  it("checks output binding selector boundaries and tolerates a missing name", async () => {
    await appI18n.changeLanguage("zh-CN");
    const outputNode: Node<WorkflowNodeData, "workflow"> = {
      id: "output-1",
      type: "workflow",
      position: { x: 0, y: 0 },
      data: {
        kind: "output",
        title: "输出",
        description: "",
        outputs: [
          { name: "emptyRoot", variableSelector: ["", "text"] },
          { name: "extraBlank", variableSelector: ["writer", "text", ""] },
          // Imported graphs may omit `name`; the backend skips such bindings.
          { variableSelector: [] } as unknown as WorkflowOutputBinding,
        ],
      },
    };
    render(
      <StatefulInspectorHarness
        node={outputNode}
        capabilities={createMockWorkflowCapabilities("zh-CN")}
      />,
    );

    expect(screen.getByLabelText("结果变量 1")).toHaveAttribute(
      "aria-invalid",
      "true",
    );
    expect(screen.getByLabelText("结果变量 2")).toHaveAttribute(
      "aria-invalid",
      "false",
    );
    expect(screen.getByLabelText("结果变量 3")).toHaveAttribute(
      "aria-invalid",
      "false",
    );
  });

  it("renders a start panel with input variables and an initial prompt", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    render(
      <StatefulInspectorHarness
        node={createStartNode()}
        capabilities={createMockWorkflowCapabilities("zh-CN")}
      />,
    );

    expect(screen.getByRole("heading", { name: "开始" })).toBeInTheDocument();
    expect(screen.queryByLabelText("名称")).not.toBeInTheDocument();
    expect(screen.getByLabelText("说明")).toHaveValue("定义工作流输入");
    await user.dblClick(screen.getByRole("button", { name: "开始" }));
    const title = screen.getByLabelText("名称");
    await user.clear(title);
    await user.type(title, "启动{Enter}");
    expect(screen.getByRole("heading", { name: "启动" })).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { name: "输入变量" }),
    ).toBeInTheDocument();
    expect(screen.getByText("尚未添加输入字段")).toBeInTheDocument();
    expect(screen.getByLabelText("初始 Prompt")).toHaveValue(
      "检查当前工作区的未提交改动",
    );

    await user.click(screen.getByRole("button", { name: "添加变量" }));
    expect(
      screen.getByRole("heading", { name: "新增变量" }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("combobox", { name: "字段类型" }));
    for (const fieldType of [
      "文本",
      "段落",
      "下拉选项",
      "数字",
      "复选框",
      "单文件",
      "文件列表",
      "JSON",
    ]) {
      expect(
        await screen.findByRole("option", { name: new RegExp(fieldType) }),
      ).toBeInTheDocument();
    }
    await user.click(screen.getByRole("option", { name: /文本/ }));
    await user.type(screen.getByLabelText("变量名称"), "priority");
    await user.type(screen.getByLabelText(/显示名称/), "优先级");
    const maxLength = screen.getByLabelText(/最大长度/);
    await user.type(maxLength, "1");
    const defaultValue = screen.getByLabelText(/初始值/);
    await user.type(defaultValue, "too long");
    await user.click(screen.getByRole("button", { name: "保存" }));
    expect(defaultValue).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByText("内容不能超过 1 个字符。")).toBeInTheDocument();
    await user.clear(maxLength);
    await user.type(maxLength, "20");
    await user.click(screen.getByRole("button", { name: "保存" }));
    expect(screen.getByText("priority")).toBeInTheDocument();
    expect(screen.getByText(/优先级/)).toBeInTheDocument();
    expect(screen.getByText(/文本 · 最多 20 字符/)).toHaveTextContent(
      "too long",
    );

    await user.click(screen.getByRole("button", { name: "编辑变量 priority" }));
    expect(
      screen.getByRole("heading", { name: "编辑变量" }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "取消" }));

    expect(screen.queryByText("可用变量")).not.toBeInTheDocument();
    expect(screen.queryByText("repository")).not.toBeInTheDocument();

    expect(screen.queryByLabelText("执行指令")).not.toBeInTheDocument();
    expect(
      screen.queryByLabelText("模拟执行耗时 (ms)"),
    ).not.toBeInTheDocument();
  });
});

describe("WorkflowInspector aggregator panel", () => {
  it("edits ordered candidates, reorders them explicitly, and flags type mismatches", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    render(
      <StatefulInspectorHarness
        node={{
          id: "agg",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: {
            kind: "aggregator",
            title: "变量聚合器",
            description: "",
            aggregatorConfig: { variables: [] },
          },
        }}
        capabilities={createMockWorkflowCapabilities("zh-CN")}
      />,
    );

    expect(screen.getByText(/尚无候选变量/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "添加候选变量" }));
    await user.click(screen.getByLabelText("候选变量 1"));
    await user.click(
      await screen.findByRole("option", { name: "writer.output" }),
    );
    expect(
      within(screen.getByLabelText("候选变量 1").parentElement!).getByText(
        "string",
      ),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "添加候选变量" }));
    await user.click(screen.getByLabelText("候选变量 2"));
    await user.click(
      await screen.findByRole("option", { name: "工具1.exit_code" }),
    );
    expect(
      within(screen.getByLabelText("候选变量 2").parentElement!).getByText(
        "integer",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText("候选变量类型不一致，运行前需要统一为相同类型。"),
    ).toBeInTheDocument();

    // Declaration order is the priority contract, so only the explicit move buttons reorder.
    const moveUpButtons = screen.getAllByRole("button", {
      name: "上移候选变量",
    });
    expect(moveUpButtons[0]).toBeDisabled();
    await user.click(moveUpButtons[1]!);
    expect(
      within(screen.getByLabelText("候选变量 1")).getByText("exit_code"),
    ).toBeInTheDocument();
    expect(
      within(screen.getByLabelText("候选变量 2")).getByText("output"),
    ).toBeInTheDocument();
  });
});

function createIterationNode(): Node<WorkflowNodeData, "workflow"> {
  return {
    id: "iter-1",
    type: "workflow",
    position: { x: 0, y: 0 },
    data: {
      kind: "iteration",
      title: "迭代 1",
      description: "",
      iterationConfig: {
        iteratorSelector: [],
        collectSelector: [],
        errorStrategy: "fail",
        maxIterations: 50,
      },
    },
  };
}

describe("WorkflowInspector empty iteration selectors", () => {
  it("shows an empty-menu hint instead of a blank popup", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    render(
      <StatefulInspectorHarness
        node={createIterationNode()}
        capabilities={createMockWorkflowCapabilities("zh-CN")}
        variableCatalog={[]}
      />,
    );

    expect(screen.getByText("选择一个数组变量")).toBeInTheDocument();
    expect(screen.getByText("选择区域内节点变量")).toBeInTheDocument();

    await user.click(screen.getByRole("combobox", { name: "迭代源" }));
    expect(await screen.findAllByText("暂无可用变量")).toHaveLength(1);

    await user.click(screen.getByRole("combobox", { name: "收集目标" }));
    expect(screen.getAllByText("暂无可用变量")).toHaveLength(2);
  });
});

it("offers structured-output arrays in the definition editor and keeps incomplete fields free of run errors", async () => {
  await appI18n.changeLanguage("en-US");
  const node = createIterationNode();
  const entry: WorkflowVariableCatalogEntry = {
    selector: ["rev", "structured_output", "items"],
    sourceNodeId: "rev",
    variableName: "items",
    valueType: "array",
  };
  render(
    <StatefulInspectorHarness
      node={node}
      capabilities={createMockWorkflowCapabilities("en-US")}
      variableCatalog={[entry]}
    />,
  );
  expect(screen.getByLabelText("Collect target")).not.toHaveAttribute(
    "aria-invalid",
    "true",
  );
  const user = userEvent.setup();
  await user.click(screen.getByLabelText("Iterator source"));
  await user.click(
    await screen.findByRole("option", { name: "rev.structured_output.items" }),
  );
  expect(screen.getByLabelText("Iterator source")).toHaveTextContent("items");
});

it.each([createAgentNode, createConditionNode])(
  "leaves definition inputs without run validation messages",
  async (makeNode) => {
    await appI18n.changeLanguage("en-US");
    const node = makeNode();
    if (node.data.agentConfig)
      node.data.agentConfig.prompt = "{{#missing.value#}}";
    const { container } = render(
      <StatefulInspectorHarness
        node={node}
        capabilities={createMockWorkflowCapabilities("en-US")}
        variableCatalog={[]}
      />,
    );
    if (node.data.agentConfig) {
      await waitFor(() =>
        expect(
          container.querySelector('[data-prompt-token="variable"]'),
        ).toBeInTheDocument(),
      );
    }
    expect(container.querySelector('[aria-invalid="true"]')).toBeNull();
    expect(
      screen.queryByText(/Check the value and variable scope/),
    ).not.toBeInTheDocument();
  },
);

it("offers same-named Skill sources separately and preserves legacy references until reselected", async () => {
  await appI18n.changeLanguage("zh-CN");
  const user = userEvent.setup();
  const capabilities = createMockWorkflowCapabilities("zh-CN");
  const local = { value: "local-review", label: "review · 本地" };
  const plugin = {
    value: "plugin:official/review:review",
    label: "review · Review Pack",
  };
  capabilities.skills = [local, plugin];
  capabilities.resolveSkill = (ref) => ({
    ...(ref === "legacy:review" || ref === local.value ? local : plugin),
    status: "installed",
    catalogId: ref === "legacy:review" ? local.value : ref,
  });
  const node = createAgentNode();
  node.data.agentConfig!.skills = [{ skillId: "legacy:review", enabled: true }];
  let saved = node;
  render(
    <AppI18nProvider>
      <WorkflowInspector
        node={node}
        capabilities={capabilities}
        variableCatalog={[]}
        onUpdate={(value) => {
          saved = value;
        }}
        onDelete={() => undefined}
        onCloseNode={() => undefined}
      />
    </AppI18nProvider>,
  );
  expect(
    screen.getByRole("switch", { name: "启用或禁用 review · 本地" }),
  ).toBeChecked();
  await user.click(screen.getByRole("button", { name: "添加 Skill" }));
  expect(
    screen.queryByRole("option", { name: local.label }),
  ).not.toBeInTheDocument();
  await user.click(await screen.findByRole("option", { name: plugin.label }));
  expect(saved.data.agentConfig!.skills).toEqual([
    { skillId: "legacy:review", enabled: true },
    { skillId: plugin.value, enabled: true },
  ]);
});

it("warns about different graph Skills sharing an invocation without blocking edits", async () => {
  await appI18n.changeLanguage("zh-CN");
  const user = userEvent.setup();
  const capabilities = createMockWorkflowCapabilities("zh-CN");
  capabilities.resolveSkill = (reference) => ({
    value: reference,
    label: reference,
    catalogId: reference,
    invocationName: "review",
    status: "installed",
  });
  const node = createAgentNode();
  node.data.agentConfig!.skills = [{ skillId: "skill-a", enabled: true }];
  const other = {
    ...node,
    id: "agent-2",
    data: {
      ...node.data,
      agentConfig: {
        ...node.data.agentConfig!,
        skills: [{ skillId: "skill-b", enabled: true }],
      },
    },
  };
  let saved = node;
  render(
    <AppI18nProvider>
      <WorkflowInspector
        node={node}
        executionNodes={[node, other]}
        capabilities={capabilities}
        variableCatalog={[]}
        onUpdate={(value) => {
          saved = value;
        }}
        onDelete={() => undefined}
        onCloseNode={() => undefined}
      />
    </AppI18nProvider>,
  );
  expect(screen.getByRole("status")).toHaveTextContent(
    "不同 Skill 使用了相同调用名 /review",
  );
  await user.click(screen.getByRole("switch", { name: "启用或禁用 skill-a" }));
  expect(saved.data.agentConfig!.skills).toEqual([
    { skillId: "skill-a", enabled: false },
  ]);
});

it("does not scan unused canvas nodes for invocation conflicts", async () => {
  await appI18n.changeLanguage("zh-CN");
  const capabilities = createMockWorkflowCapabilities("zh-CN");
  capabilities.resolveSkill = (reference) => ({
    value: reference,
    label: reference,
    catalogId: reference,
    invocationName: "review",
    status: "installed",
  });
  const node = createAgentNode();
  node.data.agentConfig!.skills = [{ skillId: "local-review", enabled: true }];
  const unused = {
    ...node,
    id: "unused",
    data: {
      ...node.data,
      agentConfig: {
        ...node.data.agentConfig!,
        skills: [{ skillId: "plugin-review", enabled: true }],
      },
    },
  };
  render(
    <AppI18nProvider>
      <WorkflowInspector
        node={node}
        graphNodes={[node, unused]}
        executionNodes={[node]}
        capabilities={capabilities}
        variableCatalog={[]}
        onUpdate={() => undefined}
        onDelete={() => undefined}
        onCloseNode={() => undefined}
      />
    </AppI18nProvider>,
  );
  expect(
    screen.queryByText(/不同 Skill 使用了相同调用名/),
  ).not.toBeInTheDocument();
});
