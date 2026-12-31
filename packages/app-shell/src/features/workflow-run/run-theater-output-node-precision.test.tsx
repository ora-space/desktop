import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it } from "vitest";
import { createChatStore } from "@ora/chat";
import type { WorkflowNodeData } from "@ora/workflow-runtime";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { createTestClient } from "../../test/contracts-transport";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import { createAgentMemory, agentHandlers } from "../../test/memory/agents";
import { appI18n } from "../../i18n/i18n-instance";
import { RunTheaterActCard } from "./run-theater-act-card";

const OUTPUT_NODE: WorkflowNodeData = {
  kind: "output",
  title: "汇总输出",
  description: "输出本轮结果",
};

function renderOutput(summary: string) {
  const state = { ...createPluginMemory(), ...createAgentMemory() };
  const client = createTestClient({
    ...pluginHandlers(state),
    ...agentHandlers(state),
  });
  return render(
    <RunTheaterActCard
      data={OUTPUT_NODE}
      state={{ status: "succeeded", output: { summary } }}
      live={false}
    />,
    {
      wrapper: createHookWrapper(
        client,
        createTestQueryClient(),
        createChatStore(client.session),
      ),
    },
  );
}

beforeEach(async () => {
  await appI18n.changeLanguage("zh-CN");
});

describe("RunTheaterActCard Output node precision", () => {
  it("keeps large integers intact in the display and on copy", async () => {
    const user = userEvent.setup();
    const formatted =
      '{\n  "id": 9223372036854775807,\n  "files": 2,\n  "snowflake": 18446744073709551615\n}';
    renderOutput(
      '{"id":9223372036854775807,"files":2,"snowflake":18446744073709551615}',
    );

    const output = screen.getByRole("group", { name: "输出" });
    expect(output.textContent).toBe(formatted);
    expect(output.textContent).not.toContain("9223372036854776000");
    expect(output.textContent).not.toContain("18446744073709552000");

    await user.click(screen.getByRole("button", { name: "复制输出" }));
    expect(await navigator.clipboard.readText()).toBe(formatted);
  });

  it("pretty-prints nested structured output for reading", () => {
    renderOutput('{"files":[{"path":"a.ts","lines":[1,2]}],"ok":true}');
    const output = screen.getByRole("group", { name: "输出" });
    expect(output.textContent).toBe(
      JSON.stringify(
        { files: [{ path: "a.ts", lines: [1, 2] }], ok: true },
        null,
        2,
      ),
    );
  });
});
