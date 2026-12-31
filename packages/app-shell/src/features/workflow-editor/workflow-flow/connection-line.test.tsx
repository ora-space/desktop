import { render, waitFor } from "@testing-library/react";
import {
  ConnectionLineType,
  Position,
  ReactFlow,
  ReactFlowProvider,
  useStore,
  type ConnectionLineComponentProps,
  type Node,
} from "@xyflow/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { WorkflowConnectionStateProvider } from "./connection-state";
import { WorkflowConnectionLine } from "./connection-line";

const CANDIDATE_NODE_ID = "loop-1";
const CANVAS_ZOOM = 0.8;
const SNAP_GRID: [number, number] = [20, 20];

const measuredHandles: HTMLElement[] = [];

afterEach(() => {
  measuredHandles.splice(0).forEach((handle) => handle.remove());
});

/** jsdom has no layout, so the rendered port reports an explicit client box. */
function mountMeasuredInputPort(rect: {
  left: number;
  top: number;
  width: number;
  height: number;
}): void {
  const handle = document.createElement("div");
  handle.setAttribute("data-workflow-input", CANDIDATE_NODE_ID);
  document.body.append(handle);
  measuredHandles.push(handle);
  vi.spyOn(handle, "getBoundingClientRect").mockReturnValue({
    ...rect,
    x: rect.left,
    y: rect.top,
    right: rect.left + rect.width,
    bottom: rect.top + rect.height,
    toJSON: () => ({}),
  } as DOMRect);
}

/**
 * Renders the production preview inside a snapped React Flow canvas once the
 * viewport and internal nodes are actually mounted, so the preview goes
 * through React Flow's real viewport conversion instead of a test stand-in.
 */
function Preview({
  toX,
  toY,
}: {
  toX: number;
  toY: number;
}): React.JSX.Element | null {
  const domNodeReady = useStore((state) => state.domNode !== null);
  const nodeReady = useStore((state) =>
    state.nodeLookup.has(CANDIDATE_NODE_ID),
  );
  if (!domNodeReady || !nodeReady) {
    return null;
  }
  return (
    <svg>
      <WorkflowConnectionLine
        {...({} as ConnectionLineComponentProps)}
        fromX={40}
        fromY={120}
        toX={toX}
        toY={toY}
        fromPosition={Position.Right}
        toPosition={Position.Left}
        connectionLineType={ConnectionLineType.Bezier}
        connectionStatus={null}
      />
    </svg>
  );
}

function renderPreviewInSnappedCanvas(): HTMLElement {
  const node: Node = {
    id: CANDIDATE_NODE_ID,
    type: "default",
    position: { x: 40, y: 40 },
    data: {},
  };
  const { container } = render(
    <ReactFlowProvider>
      <WorkflowConnectionStateProvider
        value={{
          connectionCandidateNodeId: CANDIDATE_NODE_ID,
          connectionCandidateEndpoint: "target",
        }}
      >
        <ReactFlow
          nodes={[node]}
          edges={[]}
          nodesConnectable
          snapToGrid
          snapGrid={SNAP_GRID}
          defaultViewport={{ x: 0, y: 0, zoom: CANVAS_ZOOM }}
        >
          <Preview toX={180} toY={280} />
        </ReactFlow>
      </WorkflowConnectionStateProvider>
    </ReactFlowProvider>,
  );
  return container;
}

/** The trailing coordinate pair of the preview's cubic bezier path. */
function pathEndpoint(path: SVGPathElement): { x: number; y: number } {
  const match = /(-?[\d.]+),(-?[\d.]+)\s*$/u.exec(path.getAttribute("d") ?? "");
  if (match === null) {
    throw new Error(`unexpected preview path: ${path.getAttribute("d")}`);
  }
  return { x: Number(match[1]), y: Number(match[2]) };
}

describe("WorkflowConnectionLine", () => {
  it("lands the snap preview on an off-grid measured port when the canvas snaps to a grid", async () => {
    // Client-space center (105, 205) converts to flow-space (131.25, 256.25)
    // at 80% zoom. Rounding to the canvas 20px grid would move it to (140, 260),
    // the visible jump after dropping a connection that this regression guards.
    mountMeasuredInputPort({ left: 100, top: 200, width: 10, height: 10 });
    const container = renderPreviewInSnappedCanvas();

    await waitFor(() => {
      expect(
        container.querySelector("path.workflow-connection-preview"),
      ).not.toBeNull();
    });
    const path = container.querySelector<SVGPathElement>(
      "path.workflow-connection-preview",
    );
    expect(path).not.toBeNull();

    const endpoint = pathEndpoint(path as SVGPathElement);
    expect(endpoint.x).toBeCloseTo(105 / CANVAS_ZOOM, 2);
    expect(endpoint.y).toBeCloseTo(205 / CANVAS_ZOOM, 2);
  });
});
