import { cleanup, render, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  GraphWorkflowRound,
  GraphWorkflowRun,
} from "@ora/workflow-runtime";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import type { RunPathRegionStage } from "./run-path-structure";
import { RunTheaterRegionNavigator } from "./run-theater-region-navigator";

beforeEach(async () => {
  await appI18n.changeLanguage("zh-CN");
});

afterEach(() => {
  cleanup();
});

function foreachMultiWaitingRun(): GraphWorkflowRun {
  return {
    id: "run-foreach-waiting",
    projectId: "project",
    definitionId: "definition",
    definitionSnapshot: {
      id: "snapshot",
      name: "Foreach waiting run",
      description: "",
      updatedAt: "2026-12-23T10:00:00+08:00",
      viewport: { x: 0, y: 0, zoom: 1 },
      nodes: [
        {
          id: "start",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: { kind: "start", title: "Start", description: "" },
        },
        {
          id: "iter",
          type: "workflow",
          position: { x: 200, y: 0 },
          data: { kind: "iteration", title: "Batch", description: "" },
        },
        {
          id: "worker-a",
          type: "workflow",
          parentId: "iter",
          position: { x: 20, y: 20 },
          data: { kind: "agent", title: "Review A", description: "" },
        },
        {
          id: "worker-b",
          type: "workflow",
          parentId: "iter",
          position: { x: 20, y: 120 },
          data: { kind: "agent", title: "Verify B", description: "" },
        },
      ],
      edges: [
        { id: "s-i", source: "start", target: "iter" },
        { id: "i-a", source: "iter", target: "worker-a" },
        { id: "i-b", source: "iter", target: "worker-b" },
      ],
    },
    name: "Foreach waiting run",
    status: "running",
    nodeStates: {
      start: { status: "succeeded" },
      iter: { status: "running" },
      "worker-a": {
        status: "awaiting_input",
        nodeRunId: "nr-item0-a",
        iteration: 0,
      },
      "worker-b": {
        status: "task_blocked",
        nodeRunId: "nr-item0-b",
        iteration: 0,
      },
    },
    roundStates: {
      "worker-a": [
        {
          iteration: 0,
          status: "awaiting_input",
          nodeRunId: "nr-item0-a",
        },
      ],
      "worker-b": [
        {
          iteration: 0,
          status: "task_blocked",
          nodeRunId: "nr-item0-b",
        },
      ],
    },
    openHitls: [],
    createdAt: "2026-12-23T10:00:00+08:00",
    updatedAt: "2026-12-23T10:00:00+08:00",
  };
}

function whileMultiWaitingRun(): {
  run: GraphWorkflowRun;
  round: GraphWorkflowRound;
} {
  const round: GraphWorkflowRound = {
    id: "scope-loop-r1",
    parentLoopNodeId: "loop",
    parentLoopNodeRunId: "nr-loop-1",
    roundIndex: 0,
    status: "running",
    nodeStates: {
      "worker-a": {
        status: "awaiting_input",
        nodeRunId: "nr-loop-r1-a",
      },
      "worker-b": {
        status: "task_blocked",
        nodeRunId: "nr-loop-r1-b",
      },
    },
    createdAt: "2026-12-23T10:00:00+08:00",
    updatedAt: "2026-12-23T10:00:00+08:00",
  };
  const run: GraphWorkflowRun = {
    id: "run-while-waiting",
    projectId: "project",
    definitionId: "definition",
    definitionSnapshot: {
      id: "snapshot",
      name: "While waiting run",
      description: "",
      updatedAt: "2026-12-23T10:00:00+08:00",
      viewport: { x: 0, y: 0, zoom: 1 },
      nodes: [
        {
          id: "start",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: { kind: "start", title: "Start", description: "" },
        },
        {
          id: "loop",
          type: "workflow",
          position: { x: 200, y: 0 },
          data: {
            kind: "loop",
            title: "Refine Loop",
            description: "",
            loopConfig: {
              maxIterations: 3,
              maxIterationsBehavior: "fail",
              variables: [],
              until: { logic: "and", conditions: [] },
              outputs: [],
            },
          },
        },
        {
          id: "worker-a",
          type: "workflow",
          parentId: "loop",
          position: { x: 20, y: 20 },
          data: {
            kind: "agent",
            title: "Draft A",
            description: "",
            containerId: "loop",
          },
        },
        {
          id: "worker-b",
          type: "workflow",
          parentId: "loop",
          position: { x: 20, y: 120 },
          data: {
            kind: "agent",
            title: "Check B",
            description: "",
            containerId: "loop",
          },
        },
      ],
      edges: [
        { id: "s-l", source: "start", target: "loop" },
        { id: "l-a", source: "loop", target: "worker-a" },
        { id: "l-b", source: "loop", target: "worker-b" },
      ],
    },
    name: "While waiting run",
    status: "running",
    nodeStates: {
      start: { status: "succeeded" },
      loop: { status: "running" },
      "worker-a": { status: "awaiting_input", nodeRunId: "nr-loop-r1-a" },
      "worker-b": { status: "task_blocked", nodeRunId: "nr-loop-r1-b" },
    },
    rounds: [round],
    openHitls: [],
    createdAt: "2026-12-23T10:00:00+08:00",
    updatedAt: "2026-12-23T10:00:00+08:00",
  };
  return { run, round };
}

describe("RunTheaterRegionNavigator multi-waiting entries", () => {
  it("renders separate waiting buttons with nodeRunId for foreach siblings and focuses each on click", async () => {
    const user = userEvent.setup();
    const onFocusNode = vi.fn();
    const region: RunPathRegionStage = {
      type: "region",
      nodeId: "iter",
      memberCount: 2,
      phases: [
        { id: "phase-1", kind: "parallel", nodeIds: ["worker-a", "worker-b"] },
      ],
    };

    const { container } = render(
      <AppI18nProvider>
        <RunTheaterRegionNavigator
          run={foreachMultiWaitingRun()}
          region={region}
          primaryId="worker-a"
          selectedRound={0}
          artifactCountByNode={{}}
          onFocusNode={onFocusNode}
        />
      </AppI18nProvider>,
    );

    const waitingBar = container.querySelector("[data-scoped-waiting-entries]");
    expect(waitingBar).not.toBeNull();
    const phaseScroll = container.querySelector<HTMLElement>(
      "[data-iteration-region] ol",
    )?.parentElement;
    expect(phaseScroll?.className).toContain("theater-scroll-x");
    expect(phaseScroll?.className).not.toContain("scrollbar-hide");
    const entryA = within(waitingBar as HTMLElement).getByRole("button", {
      name: /Review A/i,
    });
    const entryB = within(waitingBar as HTMLElement).getByRole("button", {
      name: /Verify B/i,
    });
    expect(entryA).toHaveAttribute("data-waiting-member", "worker-a");
    expect(entryA).toHaveAttribute("data-waiting-node-run-id", "nr-item0-a");
    expect(entryB).toHaveAttribute("data-waiting-member", "worker-b");
    expect(entryB).toHaveAttribute("data-waiting-node-run-id", "nr-item0-b");

    await user.click(entryB);
    await user.click(entryA);
    expect(onFocusNode).toHaveBeenNthCalledWith(1, "worker-b");
    expect(onFocusNode).toHaveBeenNthCalledWith(2, "worker-a");
  });

  it("renders separate waiting buttons with nodeRunId for while round siblings and focuses each on click", async () => {
    const user = userEvent.setup();
    const onFocusNode = vi.fn();
    const { run, round } = whileMultiWaitingRun();
    const region: RunPathRegionStage = {
      type: "region",
      nodeId: "loop",
      memberCount: 2,
      phases: [
        { id: "phase-1", kind: "parallel", nodeIds: ["worker-a", "worker-b"] },
      ],
    };

    const { container } = render(
      <AppI18nProvider>
        <RunTheaterRegionNavigator
          run={run}
          region={region}
          primaryId="worker-a"
          selectedRound={null}
          artifactCountByNode={{}}
          onFocusNode={onFocusNode}
          loopRound={round}
        />
      </AppI18nProvider>,
    );

    const waitingBar = container.querySelector("[data-scoped-waiting-entries]");
    expect(waitingBar).not.toBeNull();
    const entryA = within(waitingBar as HTMLElement).getByRole("button", {
      name: /Draft A/i,
    });
    const entryB = within(waitingBar as HTMLElement).getByRole("button", {
      name: /Check B/i,
    });
    expect(entryA).toHaveAttribute("data-waiting-member", "worker-a");
    expect(entryA).toHaveAttribute("data-waiting-node-run-id", "nr-loop-r1-a");
    expect(entryB).toHaveAttribute("data-waiting-member", "worker-b");
    expect(entryB).toHaveAttribute("data-waiting-node-run-id", "nr-loop-r1-b");

    await user.click(entryB);
    await user.click(entryA);
    expect(onFocusNode).toHaveBeenNthCalledWith(1, "worker-b");
    expect(onFocusNode).toHaveBeenNthCalledWith(2, "worker-a");
  });

  it("shows while round/maxIterations progress and hides waiting entries when viewing a completed historical round", async () => {
    const user = userEvent.setup();
    const onLoopRoundChange = vi.fn();
    const { run, round: activeRound } = whileMultiWaitingRun();
    const loopNode = run.definitionSnapshot.nodes.find((n) => n.id === "loop")!;
    loopNode.data = {
      ...loopNode.data,
      loopConfig: {
        maxIterations: 5,
        maxIterationsBehavior: "fail",
        variables: [],
        until: { logic: "and", conditions: [] },
        outputs: [],
      },
    };
    const historicalRound: GraphWorkflowRound = {
      ...activeRound,
      id: "round-0",
      roundIndex: 0,
      status: "succeeded",
      nodeStates: {
        "worker-a": { status: "succeeded", nodeRunId: "nr-loop-r0-a" },
        "worker-b": { status: "succeeded", nodeRunId: "nr-loop-r0-b" },
      },
    };
    const activeRound2: GraphWorkflowRound = {
      ...activeRound,
      id: "round-1",
      roundIndex: 1,
    };
    run.rounds = [historicalRound, activeRound2];

    const region: RunPathRegionStage = {
      type: "region",
      nodeId: "loop",
      memberCount: 2,
      phases: [
        { id: "phase-1", kind: "parallel", nodeIds: ["worker-a", "worker-b"] },
      ],
    };

    const { container, rerender } = render(
      <AppI18nProvider>
        <RunTheaterRegionNavigator
          run={run}
          region={region}
          primaryId="worker-a"
          selectedRound={null}
          artifactCountByNode={{}}
          onFocusNode={vi.fn()}
          loopRound={activeRound2}
          onLoopRoundChange={onLoopRoundChange}
        />
      </AppI18nProvider>,
    );

    // Progress summary displays current round count and maxIterations cap (2 / 5).
    expect(
      within(container).getByText("已开始 2 轮 / 最大 5 轮"),
    ).toBeVisible();
    expect(
      container.querySelector("[data-scoped-waiting-entries]"),
    ).not.toBeNull();

    await user.click(
      within(container).getByRole("button", { name: /^第 0 轮 · / }),
    );
    expect(onLoopRoundChange).toHaveBeenLastCalledWith("round-0");

    // Switching to historical round 0 hides interactive waiting entries (read-only historical view).
    rerender(
      <AppI18nProvider>
        <RunTheaterRegionNavigator
          run={run}
          region={region}
          primaryId="worker-a"
          selectedRound={null}
          artifactCountByNode={{}}
          onFocusNode={vi.fn()}
          loopRound={historicalRound}
          onLoopRoundChange={onLoopRoundChange}
        />
      </AppI18nProvider>,
    );
    expect(container.querySelector("[data-scoped-waiting-entries]")).toBeNull();

    // Clicking the active round's tab requests switching back to it.
    await user.click(
      within(container).getByRole("button", { name: /^第 1 轮 · / }),
    );
    expect(onLoopRoundChange).toHaveBeenLastCalledWith("round-1");
  });

  it("shows input total item count instead of started round count in foreach summary and round badge", () => {
    const run = foreachMultiWaitingRun();
    run.nodeStates.iter = { status: "running", totalItems: 5 };
    const region: RunPathRegionStage = {
      type: "region",
      nodeId: "iter",
      memberCount: 2,
      phases: [
        { id: "phase-1", kind: "parallel", nodeIds: ["worker-a", "worker-b"] },
      ],
    };

    const { getByRole, getByText } = render(
      <AppI18nProvider>
        <RunTheaterRegionNavigator
          run={run}
          region={region}
          primaryId="worker-a"
          selectedRound={null}
          artifactCountByNode={{}}
          onFocusNode={vi.fn()}
        />
      </AppI18nProvider>,
    );

    expect(
      getByRole("region", { name: "Batch，第 1/5 轮" }),
    ).toBeInTheDocument();
    expect(getByText("2 个成员 · 5 轮")).toBeInTheDocument();
    expect(getByRole("button", { name: "选择迭代轮次" })).toHaveTextContent(
      "第 1/5 轮",
    );
    expect(getByRole("button", { name: "上一轮" })).toBeDisabled();
    expect(getByRole("button", { name: "下一轮" })).toBeDisabled();
  });
});
