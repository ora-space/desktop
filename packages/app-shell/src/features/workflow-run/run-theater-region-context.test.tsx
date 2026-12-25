import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createChatStore } from "@ora/chat";
import type { GraphWorkflowRun } from "@ora/workflow-runtime";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import { createTestClient } from "../../test/contracts-transport";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { createAgentMemory, agentHandlers } from "../../test/memory/agents";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import { useRunNodeFocusStore } from "../../state/stores/run-node-focus-store";
import { RunTheater } from "./run-theater";
import { RunTheaterRegionContext } from "./run-theater-region-context";

describe("RunTheaterRegionContext", () => {
  beforeEach(async () => {
    await appI18n.changeLanguage("zh-CN");
    useRunNodeFocusStore.setState({ request: null, staged: null });
    const matchMedia = window.matchMedia.bind(window);
    vi.spyOn(window, "matchMedia").mockImplementation((query) => ({
      ...matchMedia(query),
      matches:
        query === "(prefers-reduced-motion: reduce)" ||
        matchMedia(query).matches,
    }));
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("keeps iteration, round, and parallel position visible above node details", () => {
    render(
      <AppI18nProvider>
        <RunTheaterRegionContext
          regionTitle="逐项处理"
          nodeTitle="Agent 1"
          round={1}
          roundCount={3}
          phaseKind="parallel"
          peerIndex={0}
          peerCount={2}
        />
      </AppI18nProvider>,
    );

    expect(
      screen.getByRole("navigation", { name: "节点执行上下文" }),
    ).toHaveTextContent("逐项处理/第 2/3 轮/并行 1/2/Agent 1");
  });

  it("uses foreach input totalItems consistently across region navigator and member detail breadcrumb while navigating started rounds only", async () => {
    const user = userEvent.setup();
    const now = "2026-12-24T10:00:00+08:00";
    const run: GraphWorkflowRun = {
      id: "run-foreach-context",
      projectId: "project",
      definitionId: "definition",
      definitionSnapshot: {
        id: "snapshot",
        name: "Foreach context run",
        description: "",
        updatedAt: now,
        viewport: { x: 0, y: 0, zoom: 1 },
        nodes: [
          {
            id: "start",
            type: "workflow",
            position: { x: 0, y: 0 },
            data: { kind: "start", title: "开始", description: "" },
          },
          {
            id: "iter",
            type: "workflow",
            position: { x: 200, y: 0 },
            data: { kind: "iteration", title: "逐项处理", description: "" },
          },
          {
            id: "body-a",
            type: "workflow",
            parentId: "iter",
            position: { x: 20, y: 20 },
            data: { kind: "agent", title: "Agent 1", description: "" },
          },
          {
            id: "body-b",
            type: "workflow",
            parentId: "iter",
            position: { x: 20, y: 120 },
            data: { kind: "agent", title: "Agent 2", description: "" },
          },
        ],
        edges: [
          { id: "s-i", source: "start", target: "iter" },
          {
            id: "i-a",
            source: "iter",
            sourceHandle: "iteration-entry",
            target: "body-a",
          },
          {
            id: "i-b",
            source: "iter",
            sourceHandle: "iteration-entry",
            target: "body-b",
          },
        ],
      },
      name: "Foreach context run",
      status: "running",
      nodeStates: {
        start: { status: "succeeded" },
        iter: { status: "running", boundItemIndex: 0, totalItems: 5 },
        "body-a": { status: "running", iteration: 0 },
        "body-b": { status: "idle", iteration: 0 },
      },
      roundStates: {
        "body-a": [{ status: "running", iteration: 0 }],
      },
      openHitls: [],
      createdAt: now,
      updatedAt: now,
    };

    const state = { ...createPluginMemory(), ...createAgentMemory() };
    const client = createTestClient({
      ...pluginHandlers(state),
      ...agentHandlers(state),
    });
    const chat = createChatStore(client.session);

    render(
      <RunTheater
        run={run}
        focusNodeId="body-a"
        onFocusNode={vi.fn()}
        artifacts={[]}
        conversationByNodeId={new Map()}
        revealedArtifactId={null}
        onShowOverview={vi.fn()}
      />,
      { wrapper: createHookWrapper(client, createTestQueryClient(), chat) },
    );

    const navigator = screen.getByRole("region", {
      name: "逐项处理，第 1/5 轮",
    });
    expect(
      within(navigator).getByRole("button", { name: "选择迭代轮次" }),
    ).toHaveTextContent("第 1/5 轮");
    expect(
      within(navigator).getByRole("button", { name: "上一轮" }),
    ).toBeDisabled();
    expect(
      within(navigator).getByRole("button", { name: "下一轮" }),
    ).toBeDisabled();

    expect(
      screen.getByRole("navigation", { name: "节点执行上下文" }),
    ).toHaveTextContent("逐项处理/第 1/5 轮/并行 1/2/Agent 1");

    await user.click(
      within(navigator).getByRole("button", { name: "选择迭代轮次" }),
    );
    const roundList = screen.getByRole("listbox", { name: "迭代轮次" });
    expect(
      within(roundList)
        .getAllByRole("option")
        .map((option) => option.textContent),
    ).toEqual(["第 1 轮"]);
  });
});
