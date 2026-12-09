import { DEMO_AGENT_REF } from "../src/agent-identity";
import { describe, expect, it } from "vitest";
import {
  createMockWorkflowCapabilities,
  createMockWorkflowLoopGroup,
  createMockWorkflowNode,
  WORKFLOW_LOOP_NODE_HEIGHT,
  WORKFLOW_LOOP_NODE_WIDTH,
} from "../src";

describe("createMockWorkflowNode", () => {
  it("keeps localized prototype defaults inside the mock package", () => {
    expect([
      createMockWorkflowNode({
        kind: "agent",
        sequence: 2,
        position: { x: 120, y: 240 },
        locale: "zh-CN",
      }),
      createMockWorkflowNode({
        kind: "condition",
        sequence: 3,
        position: { x: 360, y: 240 },
        locale: "en-US",
      }),
    ]).toEqual([
      {
        id: "agent-2",
        type: "workflow",
        position: { x: 120, y: 240 },
        data: {
          kind: "agent",
          title: "Agent 2",
          description: "交给模型自主执行",
          agentConfig: {
            schemaVersion: 3,
            executor: {
              agentCli: DEMO_AGENT_REF.codeagentcli,
              modelId: "gpt-5",
            },
            roleId: "Architect",
            skills: [],
            mcps: [],
            prompt: "",
            interactive: false,
          },
        },
      },
      {
        id: "condition-3",
        type: "workflow",
        position: { x: 360, y: 240 },
        data: {
          kind: "condition",
          title: "Condition 3",
          description: "Route execution based on rules",
          condition: "Condition is met",
          cases: [{ id: "case-1", logic: "and", conditions: [] }],
        },
      },
    ]);
  });

  it("creates Agent nodes without a retry field so they use the default policy", () => {
    const capabilities = createMockWorkflowCapabilities("en-US");
    expect(capabilities.defaultAgentConfig).not.toHaveProperty("retry");
    for (const locale of ["zh-CN", "en-US"] as const) {
      const agent = createMockWorkflowNode({
        kind: "agent",
        sequence: 1,
        position: { x: 0, y: 0 },
        locale,
      });
      expect(agent.data.agentConfig).toBeDefined();
      expect(agent.data.agentConfig).not.toHaveProperty("retry");
    }
    const loopAgent = createMockWorkflowLoopGroup({
      sequence: 1,
      position: { x: 0, y: 0 },
      locale: "en-US",
    }).nodes.find((node) => node.data.kind === "agent");
    expect(loopAgent?.data.agentConfig).toBeDefined();
    expect(loopAgent?.data.agentConfig).not.toHaveProperty("retry");
  });

  it("copies a caller-supplied retry policy instead of sharing it", () => {
    const agentConfig = {
      ...createMockWorkflowCapabilities("en-US").defaultAgentConfig,
      retry: { enabled: false, maxRetries: 1, initialDelaySeconds: 5 },
    };
    const agent = createMockWorkflowNode({
      kind: "agent",
      sequence: 1,
      position: { x: 0, y: 0 },
      locale: "en-US",
      agentConfig,
    });
    expect(agent.data.agentConfig?.retry).toEqual({
      enabled: false,
      maxRetries: 1,
      initialDelaySeconds: 5,
    });
    expect(agent.data.agentConfig?.retry).not.toBe(agentConfig.retry);
  });

  it("creates Output nodes without an execution instruction", () => {
    expect(
      createMockWorkflowNode({
        kind: "output",
        sequence: 4,
        position: { x: 480, y: 240 },
        locale: "zh-CN",
      }),
    ).toEqual({
      id: "output-4",
      type: "workflow",
      position: { x: 480, y: 240 },
      data: {
        kind: "output",
        title: "输出 4",
        description: "返回最终结果",
      },
    });
  });

  it("creates an executable bounded Loop group with isolated child ownership", () => {
    const group = createMockWorkflowLoopGroup({
      sequence: 2,
      position: { x: 400, y: 120 },
      locale: "en-US",
    });

    expect(group.nodes.map((node) => node.id)).toEqual([
      "loop-2",
      "loop-2-start",
      "loop-2-agent",
    ]);
    expect(group.nodes[0]).toMatchObject({
      initialWidth: WORKFLOW_LOOP_NODE_WIDTH,
      initialHeight: WORKFLOW_LOOP_NODE_HEIGHT,
      data: {
        kind: "loop",
        loopConfig: {
          maxIterations: 3,
          maxIterationsBehavior: "fail",
          variables: [
            {
              name: "value",
              valueType: "string",
              initial: { kind: "constant", value: "" },
              feedback: ["loop-2-agent", "output"],
            },
          ],
          until: {
            logic: "and",
            conditions: [
              {
                variableSelector: ["loop-2-agent", "output"],
                operator: "not_empty",
              },
            ],
          },
          outputs: [
            {
              name: "result",
              variableSelector: ["loop-2-agent", "output"],
            },
          ],
        },
      },
    });
    expect(group.nodes.slice(1)).toEqual([
      expect.objectContaining({
        id: "loop-2-start",
        parentId: "loop-2",
        data: expect.objectContaining({ containerId: "loop-2" }),
      }),
      expect.objectContaining({
        id: "loop-2-agent",
        parentId: "loop-2",
        data: expect.objectContaining({
          containerId: "loop-2",
          agentConfig: expect.objectContaining({
            prompt: expect.stringContaining("{{#loop-2.value#}}"),
          }),
        }),
      }),
    ]);
    expect(group.edges).toEqual([
      {
        id: "e-loop-2-start-loop-2-agent",
        source: "loop-2-start",
        target: "loop-2-agent",
        type: "workflow",
      },
    ]);
  });

  it("provides localized model and tool capabilities for the inspector", () => {
    expect(createMockWorkflowCapabilities("zh-CN")).toEqual({
      nodeTypes: [
        {
          kind: "start",
          label: "开始",
          description: "定义工作流输入",
          configFields: ["initialPrompt"],
          supportedScopes: ["workflow"],
        },
        {
          kind: "agent",
          label: "Agent",
          description: "交给模型自主执行",
          configFields: ["agent"],
          supportedScopes: ["workflow", "iteration", "loop"],
        },
        {
          kind: "script",
          label: "脚本运行",
          description:
            "在工作区运行 Python、JavaScript、Bash 或 PowerShell 脚本",
          configFields: ["script"],
          supportedScopes: ["workflow", "iteration", "loop"],
        },
        {
          kind: "condition",
          label: "条件分支",
          description: "根据规则选择路径",
          configFields: ["condition"],
          supportedScopes: ["workflow", "iteration", "loop"],
        },
        {
          kind: "aggregator",
          label: "变量聚合器",
          description:
            "将多分支变量聚合为一个变量，按声明顺序取第一个已产出的值",
          configFields: ["aggregation"],
          supportedScopes: ["workflow", "iteration"],
        },
        {
          kind: "iteration",
          label: "迭代",
          description: "对数组逐项执行区域内节点",
          configFields: ["iteration"],
          supportedScopes: ["workflow"],
        },
        {
          kind: "loop",
          label: "循环",
          description: "重复执行直到满足条件",
          configFields: [
            "maxIterations",
            "maxIterationsBehavior",
            "loopInitialValue",
          ],
          supportedScopes: ["workflow"],
        },
        {
          kind: "output",
          label: "输出",
          description: "返回最终结果",
          configFields: [],
          supportedScopes: ["workflow", "loop"],
        },
        {
          kind: "loopExit",
          label: "退出循环",
          description: "结束当前循环并继续外部流程",
          configFields: [],
          supportedScopes: ["loop"],
        },
      ],
      models: [
        { value: "GPT-5", label: "GPT-5" },
        { value: "Claude Sonnet 4", label: "Claude Sonnet 4" },
        { value: "Local model", label: "本地模型" },
      ],
      agentModels: [
        {
          agentCli: DEMO_AGENT_REF.codeagentcli,
          modelId: "gpt-5",
          label: "CodeAgentCLI · GPT-5",
        },
        {
          agentCli: DEMO_AGENT_REF.opencode,
          modelId: "opencode/sonnet",
          label: "OpenCode · Sonnet",
        },
        {
          agentCli: DEMO_AGENT_REF.opencode,
          modelId: "deepseek/deepseek-v4-flash",
          label: "OpenCode · deepseek/deepseek-v4-flash",
        },
        {
          agentCli: DEMO_AGENT_REF.opencode,
          modelId: "deepseek/deepseek-v4-pro",
          label: "OpenCode · deepseek/deepseek-v4-pro",
        },
        {
          agentCli: DEMO_AGENT_REF.nga,
          modelId: "nga/default",
          label: "NGA · Default",
        },
      ],
      roles: [
        { value: "Architect", label: "架构师" },
        { value: "Planner", label: "规划师" },
        { value: "Researcher", label: "研究员" },
        { value: "Implementer", label: "实施者" },
        { value: "Reviewer", label: "审查员" },
        { value: "Tester", label: "测试员" },
        { value: "Debugger", label: "调试员" },
        { value: "Documentation Agent", label: "文档专员" },
      ],
      skills: [
        { value: "cdase:sfmea_review", label: "cdase:sfmea_review" },
        { value: "code-defect-scan", label: "code-defect-scan" },
      ],
      mcps: [
        { value: "filesystem", label: "Filesystem" },
        { value: "github", label: "GitHub" },
        { value: "browser", label: "Browser" },
        { value: "postgres", label: "Postgres" },
        { value: "notion", label: "Notion" },
      ],
      tools: [
        { value: "Terminal", label: "Terminal" },
        { value: "File system", label: "File system" },
        { value: "GitHub", label: "GitHub" },
      ],
      conditionOperators: [
        { value: "equals", label: "等于" },
        { value: "not_equals", label: "不等于" },
        { value: "contains", label: "包含" },
        { value: "not_contains", label: "不包含" },
        { value: "starts_with", label: "开头是" },
        { value: "ends_with", label: "结尾是" },
        { value: "greater_than", label: "大于" },
        { value: "less_than", label: "小于" },
        { value: "greater_than_or_equal", label: "大于等于" },
        { value: "less_than_or_equal", label: "小于等于" },
        { value: "empty", label: "为空" },
        { value: "not_empty", label: "不为空" },
      ],
      toolOperations: {
        Terminal: [{ value: "run_command", label: "执行命令" }],
        "File system": [
          { value: "read_file", label: "读取文件" },
          { value: "write_file", label: "写入文件" },
        ],
        GitHub: [
          { value: "create_pr", label: "创建 Pull Request" },
          { value: "merge_pr", label: "合并 Pull Request" },
        ],
      },
      defaultModel: "GPT-5",
      defaultAgentConfig: {
        schemaVersion: 3,
        executor: { agentCli: DEMO_AGENT_REF.codeagentcli, modelId: "gpt-5" },
        roleId: "Architect",
        skills: [],
        mcps: [],
        prompt: "",
        interactive: false,
      },
      defaultTool: "Terminal",
    });
  });
});
