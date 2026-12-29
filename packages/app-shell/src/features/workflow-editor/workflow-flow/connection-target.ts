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

/** One rendered output port of a candidate card, in client space. */
export interface CandidateOutputHandle {
  /** React Flow's handle id; `null` for the port rendered without an id. */
  id: string | null;
  center: FlowPoint;
}

/** Escapes one node id for use inside a quoted attribute selector. */
function escapeAttributeValue(value: string): string {
  if (typeof CSS !== "undefined" && typeof CSS.escape === "function") {
    return CSS.escape(value);
  }
  return value.replace(/["\\]/g, "\\$&");
}

/** Reads React Flow's `data-handleid`, which it renders as the string "null" for id-less ports. */
function domHandleId(element: HTMLElement): string | null {
  const value = element.dataset.handleid;
  return value === undefined || value === "null" ? null : value;
}

/** Lists the layout boxes of a card's rendered ports on one side. */
function renderedHandles(
  nodeId: string,
  endpoint: "source" | "target",
): HTMLElement[] {
  if (typeof document === "undefined") {
    return [];
  }
  const attribute =
    endpoint === "source" ? "data-workflow-output" : "data-workflow-input";
  return [
    ...document.querySelectorAll<HTMLElement>(
      `[${attribute}="${escapeAttributeValue(nodeId)}"]`,
    ),
  ].filter((handle) => {
    const rect = handle.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0;
  });
}

/** The client-space center of a rendered port. */
function handleCenter(handle: HTMLElement): FlowPoint {
  const rect = handle.getBoundingClientRect();
  return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
}

/**
 * Measures the candidate node's real port so the snap preview lands exactly
 * where the committed edge will anchor. Composite containers (loop, iteration)
 * and condition branches place their handles away from the node card's default
 * anchor line, so a fixed formula drifts from the highlighted port. When the
 * candidate provides the source end, `handleId` names the exact branch port;
 * `null` selects the port rendered without an id. Returns `null` when that port
 * is not rendered (or has no layout box yet) so callers can fall back to the
 * geometric estimate.
 */
export function measureCandidateHandlePoint(
  nodeId: string,
  endpoint: "source" | "target",
  screenToFlowPosition: ScreenToFlowPoint,
  handleId: string | null,
): FlowPoint | null {
  const handle =
    renderedHandles(nodeId, endpoint).find(
      (element) => endpoint !== "source" || domHandleId(element) === handleId,
    ) ?? null;
  if (handle === null) {
    return null;
  }
  // A measured port is already exact geometry. React Flow's conversion
  // inherits the canvas `snapToGrid`, which would round this center onto the
  // grid and make the preview (and whole-card snap) drift from the port.
  return screenToFlowPosition(handleCenter(handle), { snapToGrid: false });
}

/**
 * The candidate card's output port closest to the pointer, so a card with
 * several mutually exclusive outputs (a condition's branches) highlights,
 * previews and commits the same branch instead of defaulting to the first.
 * Returns `null` when the card renders no output port with a layout box.
 */
export function nearestCandidateOutput(
  nodeId: string,
  point: FlowPoint,
): CandidateOutputHandle | null {
  let nearest: CandidateOutputHandle | null = null;
  let nearestDistance = Number.POSITIVE_INFINITY;
  for (const handle of renderedHandles(nodeId, "source")) {
    const center = handleCenter(handle);
    const distance = Math.hypot(center.x - point.x, center.y - point.y);
    if (distance < nearestDistance) {
      nearest = { id: domHandleId(handle), center };
      nearestDistance = distance;
    }
  }
  return nearest;
}
