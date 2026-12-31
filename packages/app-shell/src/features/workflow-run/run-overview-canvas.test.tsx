import { useStageFold } from "../workflow-editor/use-stage-fold";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { GraphWorkflowRun } from "@ora/workflow-runtime";
import { parseWorkflowGraph } from "@ora/workflow-runtime";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import { executableRun } from "./executable-run";
import { RunOverviewCanvas } from "./run-overview-canvas";
import { WorkflowMembershipProvider } from "../workflow-node-chrome";

const fits = vi.hoisted(() => vi.fn());
vi.mock("@xyflow/react", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@xyflow/react")>();
  const { useMemo } = await import("react");
  return {
    ...actual,
    useReactFlow: function useReactFlow() {
      const flow = actual.useReactFlow();
      return useMemo(
        () => ({
          ...flow,
          fitView: (options: Parameters<typeof flow.fitView>[0]) => {
            fits(options);
            return flow.fitView(options);
          },
        }),
        [flow],
      );
    },
  };
});

const run: GraphWorkflowRun = {
  id: "run",
  projectId: "project",
  definitionId: "definition",
  definitionSnapshot: {
    id: "snapshot",
    name: "Iteration run",
    description: "",
    updatedAt: "2026-09-17T12:00:00+08:00",
    viewport: { x: 0, y: 0, zoom: 1 },
    nodes: [
      {
        id: "iter",
        type: "workflow",
        position: { x: 100, y: 80 },
        initialWidth: 720,
        initialHeight: 420,
        data: { kind: "iteration", title: "Iteration", description: "" },
      },
      {
        id: "body-a",
        type: "workflow",
        parentId: "iter",
        position: { x: 120, y: 100 },
        data: { kind: "agent", title: "Agent A", description: "" },
      },
      {
        id: "body-b",
        type: "workflow",
        parentId: "iter",
        position: { x: 120, y: 250 },
        data: { kind: "agent", title: "Agent B", description: "" },
      },
    ],
    edges: [
      {
        id: "entry-a",
        source: "iter",
        sourceHandle: "iteration-entry",
        target: "body-a",
      },
      {
        id: "entry-b",
        source: "iter",
        sourceHandle: "iteration-entry",
        target: "body-b",
      },
    ],
  },
  name: "Iteration run",
  status: "succeeded",
  nodeStates: {
    iter: { status: "succeeded" },
    "body-a": { status: "succeeded", iteration: 1 },
    "body-b": { status: "succeeded", iteration: 1 },
  },
  openHitls: [],
  createdAt: "2026-09-17T12:00:00+08:00",
  updatedAt: "2026-09-17T12:00:10+08:00",
};

describe("run overview canvas", () => {
  it("folds by default and switches stages without opening Theater", async () => {
    const user = userEvent.setup();
    const onFocusNode = vi.fn();
    const staged = {
      ...run,
      definitionSnapshot: {
        ...run.definitionSnapshot,
        stageLayout: {
          stages: [
            { id: "s", name: "Review", color: "teal" },
            { id: "t", name: "Release", color: "blue" },
          ],
          byNode: { "body-a": "s", "body-b": "t" },
        },
      },
    };
    const renderRun = (value: GraphWorkflowRun) => (
      <AppI18nProvider>
        <RunOverviewCanvas
          run={value}
          focusedNodeId={null}
          onFocusNode={onFocusNode}
        />
      </AppI18nProvider>
    );
    const { rerender } = render(renderRun(staged));
    const first = await screen.findByTitle("1 · Review");
    first.focus();
    await user.keyboard("{Enter}");
    expect(screen.getByTitle("Agent A")).toBeInTheDocument();
    expect(screen.getByTitle("2 · Release")).toBeInTheDocument();
    rerender(
      renderRun({ ...staged, nodeStates: { "body-b": { status: "running" } } }),
    );
    expect(screen.getByTitle("Agent A")).toBeInTheDocument();
    await user.click(screen.getByTitle("Review"));
    expect(await screen.findByTitle("1 · Review")).toHaveFocus();
    expect(onFocusNode).not.toHaveBeenCalled();
    await user.click(screen.getByTitle("1 · Review"));
    screen.getByTitle("Release").focus();
    await user.keyboard("{Enter}");
    expect(screen.getByTitle("Release")).toHaveFocus();
    await user.keyboard(" ");
    expect(await screen.findByTitle("2 · Release")).toHaveFocus();
    await user.click(screen.getByTitle("2 · Release"));
    await user.click(screen.getByTitle("Agent B"));
    expect(onFocusNode).toHaveBeenCalledWith("body-b");
  });
  it("restores a non-default camera and the open stage after the overview unmounts", async () => {
    const staged = {
      ...run,
      definitionSnapshot: {
        ...run.definitionSnapshot,
        stageLayout: {
          stages: [
            { id: "s", name: "Review", color: "teal" },
            { id: "t", name: "Release", color: "blue" },
          ],
          byNode: { "body-a": "s", "body-b": "t" },
        },
      },
    };
    function Workspace({ away }: { away: boolean }) {
      const stageFold = useStageFold("run/snapshot", true);
      return (
        <AppI18nProvider>
          {!away && (
            <>
              <button
                type="button"
                onClick={() => stageFold.remember({ x: 45, y: 78, zoom: 0.55 })}
              >
                Set saved camera
              </button>
              <RunOverviewCanvas
                stageFold={stageFold}
                run={staged}
                focusedNodeId={null}
                onFocusNode={vi.fn()}
              />
            </>
          )}
        </AppI18nProvider>
      );
    }
    const { rerender } = render(<Workspace away={false} />);
    fireEvent.click(await screen.findByTitle("2 · Release"));
    expect(await screen.findByTitle("Agent B")).toBeInTheDocument();
    fireEvent.click(screen.getByText("Set saved camera"));
    rerender(<Workspace away />);
    rerender(<Workspace away={false} />);
    expect(await screen.findByTitle("1 · Review")).toBeInTheDocument();
    expect(screen.getByTitle("Agent B")).toBeInTheDocument();
    await waitFor(() =>
      expect(
        document.querySelector<HTMLElement>(
          "[data-stage-overview] .react-flow__viewport",
        )?.style.transform,
      ).toContain("translate(45px,78px) scale(0.55)"),
    );
  });
  it("tints grouped nodes and containers but excludes inactive and dimmed nodes", async () => {
    const user = userEvent.setup();
    const staged: GraphWorkflowRun = {
      ...run,
      definitionSnapshot: {
        ...run.definitionSnapshot,
        stageLayout: {
          stages: [
            { id: "s", name: "Review", color: "teal" },
            { id: "t", name: "Release", color: "rose" },
          ],
          byNode: { iter: "s", "body-a": "s", "body-b": "t" },
        },
      },
      nodeStates: {
        ...run.nodeStates,
        "body-b": { status: "inactive", iteration: 1 },
      },
    };
    render(
      <AppI18nProvider>
        <RunOverviewCanvas
          run={staged}
          focusedNodeId={null}
          onFocusNode={vi.fn()}
        />
      </AppI18nProvider>,
    );
    await user.click(await screen.findByRole("button", { name: "Expand all" }));
    expect(
      await screen.findByLabelText("Iteration: Succeeded"),
    ).toHaveAttribute("data-workflow-stage-surface", "container");
    expect(screen.getByLabelText("Agent A: Succeeded")).toHaveAttribute(
      "data-workflow-stage-surface",
      "run",
    );
    expect(screen.getByLabelText(/Agent B:/)).not.toHaveAttribute(
      "data-workflow-stage-surface",
    );
    const nav = screen.getByRole("navigation", { name: "Stage navigation" });
    await user.click(within(nav).getByTitle("Release"));
    expect(screen.getByLabelText("Agent A: Succeeded")).not.toHaveAttribute(
      "data-workflow-stage-surface",
    );
  });

  it("opens the selected item from a frozen stage without switching to the latest item", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    const onFocusNode = vi.fn();
    const staged: GraphWorkflowRun = {
      ...run,
      definitionSnapshot: {
        ...run.definitionSnapshot,
        stageLayout: {
          stages: [{ id: "s", name: "Review", color: "teal" }],
          byNode: { "body-a": "s" },
        },
      },
      nodeStates: {
        ...run.nodeStates,
        iter: { status: "running", nodeRunId: "owner" },
      },
      roundStates: {
        "body-a": [
          { iteration: 1, status: "failed" },
          { iteration: 2, status: "running" },
          { iteration: 3, status: "awaiting_input" },
          { iteration: 4, status: "task_blocked" },
          { iteration: 5, status: "running" },
        ],
      },
    };
    render(
      <AppI18nProvider>
        <RunOverviewCanvas
          run={staged}
          focusedNodeId={null}
          onFocusNode={onFocusNode}
        />
      </AppI18nProvider>,
    );
    const summary = await screen.findByTitle("1 · Review");
    const card = within(summary.parentElement!);
    for (const [status, index] of [
      ["failed", 1],
      ["awaiting_input", 3],
    ] as const) {
      const section = card.getByText(
        appI18n.t("workflowRun.status." + status) + " 1",
        { selector: "summary" },
      );
      await user.click(section);
      await user.click(
        within(section.parentElement!).getByRole("button", { name: /Agent A/ }),
      );
      expect(onFocusNode).toHaveBeenLastCalledWith("body-a", {
        kind: "iteration",
        iteration: index,
      });
    }
    onFocusNode.mockClear();
    await user.click(await screen.findByRole("button", { name: "Expand all" }));
    const nav = await screen.findByRole("navigation", {
      name: "Stage navigation",
    });
    expect(screen.getByLabelText(/Agent B:/)).not.toHaveAttribute(
      "data-workflow-stage-surface",
    );
    const review = within(nav).getByTitle("Review");
    for (const status of [
      "failed",
      "running",
      "awaiting_input",
      "task_blocked",
    ] as const) {
      expect(
        within(review).getByRole("img", {
          name: appI18n.t(`workflowRun.status.${status}`),
        }),
      ).toBeVisible();
    }
    await user.click(
      within(nav).getByRole("button", { name: "Stage details · Review" }),
    );
    const popover = await screen.findByRole("dialog");
    await user.click(
      within(popover).getAllByRole("button", { name: /Agent A/ })[0],
    );
    expect(onFocusNode).toHaveBeenCalledWith("body-a", {
      kind: "iteration",
      iteration: 1,
    });
  });

  it.each(["loop", "iteration"])(
    "keeps recovered %s children distinct and detached nodes selectable",
    async (kind) => {
      const graph = JSON.stringify({
        nodes: [
          { id: "container", data: { kind, title: "Container" } },
          ...["First", "Second", "Third"].map((title) => ({
            id: title,
            ...(kind === "iteration" ? { parentId: "container" } : {}),
            data: {
              kind: "agent",
              title,
              ...(kind === "loop" ? { containerId: "container" } : {}),
            },
          })),
          {
            id: "orphan",
            parentId: "absent",
            extent: "parent",
            data: { kind: "agent", title: "Orphan", containerId: "absent" },
          },
        ],
      });
      const importedRun = {
        ...run,
        definitionSnapshot: {
          ...run.definitionSnapshot,
          ...parseWorkflowGraph(graph),
          stageLayout: {
            stages: [{ id: "s", name: "Group", color: "amber" }],
            byNode: { container: "s" },
          },
        },
        nodeStates: {},
      };
      const onFocusNode = vi.fn();
      render(
        <AppI18nProvider>
          <div style={{ width: 1200, height: 800 }}>
            <RunOverviewCanvas
              run={importedRun}
              focusedNodeId={null}
              onFocusNode={onFocusNode}
            />
          </div>
        </AppI18nProvider>,
      );
      expect(await screen.findByLabelText(/^Container:/)).toHaveAttribute(
        "data-workflow-stage-surface",
        "container",
      );
      const cards = await Promise.all(
        ["First", "Second", "Third"].map((title) =>
          screen.findByLabelText(new RegExp(`^${title}:`)),
        ),
      );
      expect(
        new Set(
          cards.map(
            (card) =>
              card.closest<HTMLElement>(".react-flow__node")?.style.transform,
          ),
        ).size,
      ).toBe(3);
      for (const card of [
        ...cards,
        await screen.findByLabelText("Orphan: Idle"),
      ])
        fireEvent.click(card);
      expect(onFocusNode.mock.calls).toEqual([
        ["First"],
        ["Second"],
        ["Third"],
        ["orphan"],
      ]);
    },
  );

  it("opens a generated snapshot without layout fields and keeps zoom controls usable", async () => {
    await appI18n.changeLanguage("en-US");
    const graph = JSON.stringify({
      nodes: [
        {
          id: "start",
          data: { kind: "start", title: "Imported start", description: "" },
        },
        {
          id: "agent",
          data: { kind: "agent", title: "Imported agent", description: "" },
        },
      ],
      edges: [{ source: "start", target: "agent" }],
    });
    const importedRun: GraphWorkflowRun = {
      ...run,
      definitionSnapshot: {
        ...run.definitionSnapshot,
        ...parseWorkflowGraph(graph),
      },
      nodeStates: {},
    };
    const user = userEvent.setup();
    render(
      <AppI18nProvider>
        <div style={{ width: 1200, height: 800 }}>
          <RunOverviewCanvas
            run={importedRun}
            focusedNodeId={null}
            onFocusNode={vi.fn()}
          />
        </div>
      </AppI18nProvider>,
    );
    expect(
      await screen.findByLabelText("Imported start: Idle"),
    ).toBeInTheDocument();
    expect(
      await screen.findByLabelText("Imported agent: Idle"),
    ).toBeInTheDocument();
    const controls = screen.getByRole("toolbar", {
      name: "Run canvas view controls",
    });
    const percentage = within(controls).getByText(/%$/);
    const before = percentage.textContent;
    await user.click(
      screen.getByRole("button", { name: "Zoom in run canvas" }),
    );
    await waitFor(() => expect(percentage.textContent).not.toBe(before));
  });

  it("keeps spare nodes on the canvas but out of stage progress and focus targets", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    const staged: GraphWorkflowRun = {
      ...run,
      definitionSnapshot: {
        ...run.definitionSnapshot,
        nodes: [
          ...run.definitionSnapshot.nodes,
          {
            id: "spare",
            type: "workflow",
            position: { x: 850, y: 100 },
            data: { kind: "agent", title: "Spare", description: "" },
          },
        ],
        stageLayout: {
          stages: [{ id: "s", name: "Mixed", color: "red" }],
          byNode: { iter: "s", spare: "s" },
        },
      },
    };
    render(
      <AppI18nProvider>
        <WorkflowMembershipProvider unusedNodeIds={["spare"]}>
          <RunOverviewCanvas
            run={staged}
            progressRun={executableRun(staged, ["spare"])}
            focusedNodeId={null}
            onFocusNode={vi.fn()}
          />
        </WorkflowMembershipProvider>
      </AppI18nProvider>,
    );
    await user.click(await screen.findByRole("button", { name: "Expand all" }));
    const button = await screen.findByTitle("Mixed");
    expect(button).toHaveTextContent("1/1");
    expect(
      (await screen.findByText("Spare")).closest(".react-flow__node"),
    ).toBeInTheDocument();
    fits.mockClear();
    await user.click(button);
    await waitFor(() =>
      expect(fits).toHaveBeenCalledWith(
        expect.objectContaining({ nodes: [{ id: "iter" }] }),
      ),
    );
    await user.click(
      screen.getByRole("button", { name: "Stage details · Mixed" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Mixed" });
    expect(within(dialog).queryByText("Spare")).toBeNull();
    expect(within(dialog).getByText("Iteration")).toBeVisible();
    await user.keyboard("{Escape}");
    fits.mockClear();
    await user.click(screen.getByRole("button", { name: "Show all" }));
    await waitFor(() =>
      expect(fits).toHaveBeenCalledWith(
        expect.objectContaining({ nodes: undefined, duration: 200 }),
      ),
    );
  });

  it("shows excluded nodes independently of pending runtime status", async () => {
    await appI18n.changeLanguage("en-US");
    const unusedRun = {
      ...run,
      definitionSnapshot: {
        ...run.definitionSnapshot,
        stageLayout: {
          stages: [{ id: "s", name: "Review", color: "red" }],
          byNode: { iter: "s", "body-a": "s" },
        },
      },
      nodeStates: {},
    };
    render(
      <AppI18nProvider>
        <WorkflowMembershipProvider
          unusedNodeIds={["iter", "body-a", "body-b"]}
        >
          <div style={{ width: 1200, height: 800 }}>
            <RunOverviewCanvas
              run={unusedRun}
              focusedNodeId={null}
              onFocusNode={vi.fn()}
            />
          </div>
        </WorkflowMembershipProvider>
      </AppI18nProvider>,
    );
    fireEvent.click(await screen.findByRole("button", { name: "Expand all" }));
    await screen.findByTitle("Review");
    expect(document.querySelector("[data-workflow-stage-surface]")).toBeNull();
    await waitFor(() =>
      expect(screen.getAllByText("Excluded from execution")).toHaveLength(3),
    );
    expect(
      screen.getByLabelText("Iteration: Excluded from execution"),
    ).toBeInTheDocument();
    expect(
      screen.getByLabelText("Agent A: Excluded from execution"),
    ).toBeInTheDocument();
  });
  beforeEach(async () => {
    await appI18n.changeLanguage("en-US");
    Object.defineProperty(HTMLElement.prototype, "clientWidth", {
      configurable: true,
      get: () => 1200,
    });
    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      configurable: true,
      get: () => 800,
    });
  });

  it("keeps the iteration frame and internal entry handle after the run finishes", async () => {
    render(
      <AppI18nProvider>
        <div style={{ width: 1200, height: 800 }}>
          <RunOverviewCanvas
            run={run}
            focusedNodeId={null}
            onFocusNode={vi.fn()}
          />
        </div>
      </AppI18nProvider>,
    );

    expect(
      await screen.findByLabelText("Iteration: Succeeded"),
    ).toHaveAttribute("data-workflow-run-iteration-frame");
    expect(
      document.querySelector("[data-workflow-run-iteration-start]"),
    ).not.toBeNull();
  });

  it("offers explicit zoom controls in addition to wheel and pinch gestures", async () => {
    const user = userEvent.setup();
    render(
      <AppI18nProvider>
        <div style={{ width: 1200, height: 800 }}>
          <RunOverviewCanvas
            run={run}
            focusedNodeId={null}
            onFocusNode={vi.fn()}
          />
        </div>
      </AppI18nProvider>,
    );

    const zoomIn = await screen.findByRole("button", {
      name: "Zoom in run canvas",
    });
    const controls = screen.getByRole("toolbar", {
      name: "Run canvas view controls",
    });
    const percentage = within(controls).getByText(/%$/);
    const before = percentage.textContent;
    expect(zoomIn).toBeEnabled();
    await user.click(zoomIn);
    await waitFor(() => {
      expect(percentage.textContent).not.toBe(before);
    });
    expect(
      screen.getByRole("button", { name: "Zoom out run canvas" }),
    ).toBeEnabled();
  });
});

describe("stage details before dispatch", () => {
  it.each(["idle", "succeeded"] as const)(
    "isolates pending routes across segments when the first node is %s",
    async (first) => {
      const staged: GraphWorkflowRun = {
        ...run,
        status: "running",
        definitionSnapshot: {
          ...run.definitionSnapshot,
          nodes: ["first", "gate", "last"].map((id, i) => ({
            id,
            type: "workflow" as const,
            position: { x: i * 300, y: 0 },
            data: {
              title: id,
              description: "",
              kind: i === 1 ? ("condition" as const) : ("agent" as const),
            },
          })),
          edges: [
            { id: "a", source: "first", target: "gate" },
            { id: "b", source: "gate", target: "last", sourceHandle: "yes" },
          ],
          stageLayout: {
            stages: [{ id: "s", name: "Build", color: "blue" }],
            byNode: { first: "s", last: "s" },
          },
        },
        nodeStates: {
          first: { status: first },
          gate: { status: first === "idle" ? "idle" : "running" },
        },
      };
      render(
        <AppI18nProvider>
          <div style={{ width: 1200, height: 800 }}>
            <RunOverviewCanvas
              run={staged}
              focusedNodeId={null}
              onFocusNode={vi.fn()}
            />
          </div>
        </AppI18nProvider>,
      );
      const cards = await screen.findAllByTitle(/^1 · Build · /);
      expect(cards).toHaveLength(2);
      const before = cards[0].parentElement!;
      const after = cards[1].parentElement!;
      expect(before).not.toHaveTextContent("Undetermined");
      expect(before).toHaveTextContent(
        first === "idle"
          ? "Not started 1"
          : appI18n.t("workflowRun.status.succeeded") + " 1",
      );
      expect(after).toHaveTextContent("Undetermined");
      expect(after).not.toHaveTextContent("Not started");
    },
  );

  it.each(["cancelled", "failed", "running", "resolved"] as const)(
    "shows only the applicable state for %s",
    async (scenario) => {
      const user = userEvent.setup();
      const selected = scenario === "resolved";
      const status = selected ? "running" : scenario;
      const staged: GraphWorkflowRun = {
        ...run,
        status,
        definitionSnapshot: {
          ...run.definitionSnapshot,
          nodes: ["gate", "left", "right"].map((id, i) => ({
            id,
            type: "workflow" as const,
            position: { x: i * 300, y: 0 },
            data: {
              title: id,
              description: "",
              kind: i === 0 ? ("condition" as const) : ("agent" as const),
            },
          })),
          edges: [
            { id: "a", source: "gate", target: "left", sourceHandle: "yes" },
            { id: "b", source: "gate", target: "right", sourceHandle: "no" },
          ],
          stageLayout: {
            stages: [{ id: "s", name: "Build", color: "blue" }],
            byNode: { left: "s", right: "s" },
          },
        },
        nodeStates: {
          gate: selected
            ? { status: "succeeded", selectedBranchId: "yes" }
            : { status },
        },
      };
      render(
        <AppI18nProvider>
          <div style={{ width: 1200, height: 800 }}>
            <RunOverviewCanvas
              run={staged}
              focusedNodeId={null}
              onFocusNode={vi.fn()}
            />
          </div>
        </AppI18nProvider>,
      );
      const card = (await screen.findByTitle("1 · Build")).parentElement!;
      if (selected) expect(card).toHaveTextContent("Not started 1");
      else expect(card).not.toHaveTextContent("Not started");
      if (scenario === "running")
        expect(card).toHaveTextContent("Undetermined");
      else expect(card).not.toHaveTextContent("Undetermined");
      if (status === "cancelled" || status === "failed")
        expect(card).toHaveTextContent(
          appI18n.t("workflowRun.status." + status),
        );
      await user.click(
        within(
          await screen.findByRole("navigation", { name: "Stage navigation" }),
        ).getByRole("button", { name: "Stage details · Build" }),
      );
      const dialog = await screen.findByRole("dialog");
      expect(dialog).toHaveTextContent(selected ? "0/1" : "0/2");
      expect(dialog).toHaveTextContent("Settled 0");
      if (selected) expect(dialog).toHaveTextContent("Not started 1");
      else expect(dialog).not.toHaveTextContent("Not started");
      if (scenario === "running")
        expect(dialog).toHaveTextContent("Undetermined");
      else expect(dialog).not.toHaveTextContent("Undetermined");
      if (status === "cancelled" || status === "failed")
        expect(dialog).toHaveTextContent(
          appI18n.t("workflowRun.status." + status),
        );
    },
  );
});
