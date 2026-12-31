import { describe, expect, it, vi } from "vitest";
import { render } from "@testing-library/react";
import { ReactFlow, ReactFlowProvider, type Node } from "@xyflow/react";
import {
  createMockWorkflowCapabilities,
  WORKFLOW_ITERATION_NODE_HEIGHT,
  WORKFLOW_ITERATION_NODE_WIDTH,
  type WorkflowNodeData,
} from "@ora/workflow-mock";
import { AppI18nProvider } from "../../../i18n/i18n";
import { WorkflowIterationActionsProvider } from "./iteration-actions";
import { WorkflowConnectionStateProvider } from "./connection-state";
import { WorkflowFlowNodeView } from "./node";

vi.mock("./node-parameter-summary", () => ({
  WorkflowNodeParameterSummary: () => null,
}));

const nodeTypes = { workflow: WorkflowFlowNodeView };

/** Renders a Loop and an Iteration container as top-level canvas frames. */
function renderFrames() {
  const nodes: Node<WorkflowNodeData, "workflow">[] = [
    {
      id: "loop-1",
      type: "workflow",
      position: { x: 40, y: 40 },
      initialWidth: 520,
      initialHeight: 300,
      data: { kind: "loop", title: "Loop", description: "" },
    },
    {
      id: "iter-1",
      type: "workflow",
      position: { x: 40, y: 420 },
      initialWidth: WORKFLOW_ITERATION_NODE_WIDTH,
      initialHeight: WORKFLOW_ITERATION_NODE_HEIGHT,
      data: {
        kind: "iteration",
        title: "Iteration",
        description: "",
        regionMemberCount: 0,
      },
    },
  ];
  return render(
    <AppI18nProvider>
      <div style={{ width: 800, height: 800 }}>
        <ReactFlowProvider>
          <WorkflowConnectionStateProvider
            value={{
              connectionCandidateEndpoint: null,
              connectionCandidateNodeId: null,
            }}
          >
            <WorkflowIterationActionsProvider
              capabilities={createMockWorkflowCapabilities("en-US")}
              nodes={nodes}
              edges={[]}
              readOnly={false}
              onInsert={vi.fn()}
              onToggleCollapsed={vi.fn()}
            >
              <ReactFlow
                nodes={nodes}
                edges={[]}
                nodeTypes={nodeTypes}
                nodesConnectable
              />
            </WorkflowIterationActionsProvider>
          </WorkflowConnectionStateProvider>
        </ReactFlowProvider>
      </div>
    </AppI18nProvider>,
  );
}

/** Resolves the Tailwind `z-<n>` utility to a stack level (`z-auto` counts as 0). */
function stackLevel(element: Element): number {
  const match = /(?:^|\s)z-(\d+)(?:\s|$)/.exec(
    element.getAttribute("class") ?? "",
  );
  return match === null ? 0 : Number(match[1]);
}

describe("container frame ports", () => {
  /**
   * The frame header spans the full card width at z-20 and sits exactly over
   * the port centers, so a port below it only exposes the outer half of its
   * 24×24px hit target (reviewers measured ~10px instead of ~20px at 80%
   * zoom). jsdom cannot hit-test, so the stacking order is asserted directly.
   */
  it.each([
    ["loop", "loop-1", "[data-workflow-loop-frame]"],
    ["iteration", "iter-1", "[data-workflow-iteration-frame]"],
  ])(
    "stacks the %s frame's input and output ports above its header",
    (_kind, id, frameSelector) => {
      const { container } = renderFrames();
      const frame = container.querySelector(frameSelector);
      expect(frame).not.toBeNull();
      const header = [...frame!.children].find((child) =>
        (child.getAttribute("class") ?? "").includes("z-20"),
      );
      expect(header).toBeDefined();
      for (const direction of ["input", "output"]) {
        const port = frame!.querySelector(
          `[data-workflow-${direction}="${id}"]`,
        );
        expect(port, `${direction} port`).not.toBeNull();
        expect(
          stackLevel(port!),
          `${direction} port stacks above the frame header`,
        ).toBeGreaterThan(stackLevel(header!));
      }
    },
  );
});
