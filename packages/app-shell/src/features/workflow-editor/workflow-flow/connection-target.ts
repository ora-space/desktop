/** One point in React Flow's own coordinate space. */
export interface FlowPoint {
  x: number;
  y: number;
}

/**
 * Converts a client-space point (e.g. a measured handle center) into flow space.
 * Accepts React Flow's conversion options so callers can opt out of canvas
 * snapping when exact screen geometry must survive the conversion.
 */
export type ScreenToFlowPoint = (
  point: FlowPoint,
  options?: { snapToGrid?: boolean },
) => FlowPoint;

/** Escapes one node id for use inside a quoted attribute selector. */
function escapeAttributeValue(value: string): string {
  if (typeof CSS !== "undefined" && typeof CSS.escape === "function") {
    return CSS.escape(value);
  }
  return value.replace(/["\\]/g, "\\$&");
}

/**
 * Measures the candidate node's real port so the snap preview lands exactly
 * where the committed edge will anchor. Composite containers (loop, iteration)
 * and condition branches place their handles away from the node card's default
 * anchor line, so a fixed formula drifts from the highlighted port. Returns
 * `null` when the port is not rendered (or has no layout box yet) so callers
 * can fall back to the geometric estimate.
 */
export function measureCandidateHandlePoint(
  nodeId: string,
  endpoint: "source" | "target",
  screenToFlowPosition: ScreenToFlowPoint,
): FlowPoint | null {
  if (typeof document === "undefined") {
    return null;
  }
  const attribute =
    endpoint === "source" ? "data-workflow-output" : "data-workflow-input";
  const handle = document.querySelector<HTMLElement>(
    `[${attribute}="${escapeAttributeValue(nodeId)}"]`,
  );
  if (handle === null) {
    return null;
  }
  const rect = handle.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) {
    return null;
  }
  // A measured port is already exact geometry. React Flow's conversion
  // inherits the canvas `snapToGrid`, which would round this center onto the
  // grid and make the preview (and whole-card snap) drift from the port.
  return screenToFlowPosition(
    {
      x: rect.left + rect.width / 2,
      y: rect.top + rect.height / 2,
    },
    { snapToGrid: false },
  );
}
