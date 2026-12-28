import { render, screen, within } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import { createChatStore } from "@ora/chat";
import type {
  GraphWorkflowNodeState,
  WorkflowNodeData,
} from "@ora/workflow-runtime";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { createTestClient } from "../../test/contracts-transport";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import { createAgentMemory, agentHandlers } from "../../test/memory/agents";
import { appI18n } from "../../i18n/i18n-instance";
import { AGENT_REF } from "../../test/agent-identity";

import { RunTheaterActCard } from "./run-theater-act-card";

const AGENT_NODE: WorkflowNodeData = {
  kind: "agent",
  title: "验证终点",
  description: "交给模型自动执行",
  agentConfig: {
    schemaVersion: 3,
    executor: {
      agentCli: AGENT_REF.opencode,
      modelId: "deepseek/deepseek-v4-flash",
    },
    roleId: "reviewer",
    skills: [],
    mcps: [],
    prompt: "## 这一轮输出\n\n- 先跑 `go build ./...`\n\n> 结论写进产物包。",
  },
};

const STARTED_AT = "2026-09-24T13:59:10+08:00";
const FINISHED_AT = "2026-09-24T14:01:20+08:00";

function createWrapper() {
  const state = { ...createPluginMemory(), ...createAgentMemory() };
  const client = createTestClient({
    ...pluginHandlers(state),
    ...agentHandlers(state),
  });
  return createHookWrapper(
    client,
    createTestQueryClient(),
    createChatStore(client.session),
  );
}

function renderCard(
  data: WorkflowNodeData,
  state: GraphWorkflowNodeState,
  props: { showCompletedOutput?: boolean } = {},
) {
  return render(
    <RunTheaterActCard
      data={data}
      state={state}
      live={false}
      showCompletedOutput={props.showCompletedOutput ?? false}
    />,
    { wrapper: createWrapper() },
  );
}

beforeEach(async () => {
  await appI18n.changeLanguage("zh-CN");
});

describe("RunTheaterActCard stage detail", () => {
  it("fills the stage column instead of capping the card at the old width", () => {
    renderCard(AGENT_NODE, { status: "idle" });
    const card = screen.getByRole("article", { name: "验证终点: 未执行" });
    expect(card.className).not.toContain("max-w-xl");
    expect(card.className).toContain("w-full");
  });

  it("renders the instruction as Markdown instead of raw markup", () => {
    renderCard(AGENT_NODE, { status: "idle" });
    const instruction = screen.getByRole("group", { name: "指令" });
    expect(
      within(instruction).getByRole("heading", { name: "这一轮输出" }),
    ).toBeInTheDocument();
    expect(within(instruction).getByRole("listitem")).toHaveTextContent(
      "先跑 go build ./...",
    );
    expect(
      within(instruction).getByText("结论写进产物包。"),
    ).toBeInTheDocument();
    // Markdown syntax never reaches the reader as literal text.
    expect(instruction.textContent).not.toContain("##");
    expect(instruction.textContent).not.toContain("`");
  });

  it("names the run facts the stage reports", async () => {
    renderCard(AGENT_NODE, {
      status: "succeeded",
      startedAt: STARTED_AT,
      finishedAt: FINISHED_AT,
    });
    expect(
      await screen.findByText("OpenCode · deepseek/deepseek-v4-flash"),
    ).toBeInTheDocument();
    expect(screen.getByText("执行器")).toBeInTheDocument();
    expect(screen.getByText("时间")).toBeInTheDocument();
    expect(screen.getByText("用时")).toBeInTheDocument();
    expect(screen.getByText("2m 10s")).toBeInTheDocument();
  });

  it("reports the actual binding of a legacy snapshot", async () => {
    renderCard(
      {
        ...AGENT_NODE,
        agentConfig: {
          ...AGENT_NODE.agentConfig!,
          executor: { agentCli: "@auto", modelId: "@auto" },
        },
      },
      {
        status: "succeeded",
        effectiveExecutor: {
          agentCli: AGENT_REF.opencode,
          modelId: "deepseek/deepseek-v4-flash",
        },
      },
    );
    expect(
      await screen.findByText("OpenCode · deepseek/deepseek-v4-flash"),
    ).toBeInTheDocument();
    expect(screen.getByText("执行器")).toBeInTheDocument();
  });

  it("does not expose retired markers in an unbound historical snapshot", () => {
    renderCard(
      {
        ...AGENT_NODE,
        agentConfig: {
          ...AGENT_NODE.agentConfig!,
          executor: { agentCli: "@auto", modelId: "@auto" },
        },
      },
      { status: "idle" },
    );
    expect(screen.queryByText(/@auto/)).toBeNull();
    expect(screen.queryByText(/请重新选择/)).toBeNull();
  });

  it("reports a running node's start without inventing a duration", () => {
    renderCard(AGENT_NODE, { status: "running", startedAt: STARTED_AT });
    expect(screen.getByText("时间")).toBeInTheDocument();
    expect(screen.queryByText("用时")).not.toBeInTheDocument();
  });

  it("shows committed output on the stage without opening the inspector", () => {
    renderCard(AGENT_NODE, {
      status: "succeeded",
      output: { summary: "## 审查完成\n\n- 无回归" },
    });
    const output = screen.getByRole("group", { name: "输出" });
    expect(
      within(output).getByRole("heading", { name: "审查完成" }),
    ).toBeInTheDocument();
    expect(within(output).getByRole("listitem")).toHaveTextContent("无回归");
  });

  it("keeps structured output verbatim in a monospace block", () => {
    // The displayed and copied JSON must preserve integers beyond JavaScript's safe range.
    renderCard(AGENT_NODE, {
      status: "succeeded",
      output: { summary: '{"files":2,"id":9223372036854775807}' },
    });
    const output = screen.getByRole("group", { name: "输出" });
    expect(output.textContent).toBe('{"files":2,"id":9223372036854775807}');
    expect(output.querySelector("code")).toBeNull();
    expect(output.className).not.toContain("overflow-y-auto");
  });

  it("surfaces a failed node's error next to its instruction", () => {
    renderCard(AGENT_NODE, {
      status: "failed",
      errorMessage: "go test ./... 退出码 1",
    });
    expect(screen.getByText("错误信息")).toBeInTheDocument();
    expect(screen.getByText("go test ./... 退出码 1")).toBeInTheDocument();
  });

  it("leaves no empty instruction panel behind", () => {
    renderCard(
      { kind: "agent", title: "无指令", description: "只有说明" },
      { status: "idle" },
    );
    expect(screen.queryByRole("group", { name: "指令" })).toBeNull();
    expect(screen.queryByText("指令")).toBeNull();
  });

  it("keeps a running draft out of the copyable output section", () => {
    renderCard(AGENT_NODE, {
      status: "running",
      output: { summary: "尚未提交的草稿" },
    });
    expect(screen.queryByRole("group", { name: "输出" })).toBeNull();
    expect(screen.queryByText("尚未提交的草稿")).toBeNull();
  });

  it("shows the pending placeholder for a running loop round with a draft", () => {
    renderCard(
      AGENT_NODE,
      { status: "running", output: { summary: "尚未提交的草稿" } },
      { showCompletedOutput: true },
    );
    expect(screen.getByText("输出")).toBeInTheDocument();
    expect(
      screen.getByText("尚未产生最终输出，可通过对话查看执行过程。"),
    ).toBeInTheDocument();
    expect(screen.queryByText("尚未提交的草稿")).toBeNull();
  });

  it("keeps the loop-round output placeholder when the round produced nothing", () => {
    renderCard(
      AGENT_NODE,
      { status: "inactive" },
      { showCompletedOutput: true },
    );
    expect(screen.getByText("输出")).toBeInTheDocument();
    expect(screen.getByText("本轮未执行")).toBeInTheDocument();
  });
});

describe("RunTheaterActCard pending interaction placement", () => {
  it("puts pending controls beside the title, ahead of a multi-screen instruction", () => {
    const longInstruction = Array.from(
      { length: 60 },
      (_, index) => `- 第 ${index + 1} 步：读完全部上下文后再继续执行`,
    ).join("\n");
    render(
      <RunTheaterActCard
        data={{
          ...AGENT_NODE,
          agentConfig: {
            ...AGENT_NODE.agentConfig!,
            interactive: true,
            prompt: longInstruction,
          },
        }}
        state={{ status: "awaiting_input" }}
        live
        interaction={<button type="button">批准执行</button>}
      />,
      { wrapper: createWrapper() },
    );

    const title = screen.getByRole("heading", { name: "验证终点" });
    const control = screen.getByRole("button", { name: "批准执行" });
    const instruction = screen.getByRole("group", { name: "指令" });
    expect(
      title.compareDocumentPosition(control) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      control.compareDocumentPosition(instruction) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    // The controls render once, near the title, not again at the card bottom.
    expect(screen.getAllByRole("button", { name: "批准执行" })).toHaveLength(1);
  });

  it("still renders the panel chrome for plain interaction nodes", () => {
    render(
      <RunTheaterActCard
        data={AGENT_NODE}
        state={{ status: "awaiting_input" }}
        live
        interaction={<p>请确认权限</p>}
      />,
      { wrapper: createWrapper() },
    );
    expect(screen.getByText("需要你的参与")).toBeInTheDocument();
    expect(screen.getByText("请确认权限")).toBeInTheDocument();
  });
});
