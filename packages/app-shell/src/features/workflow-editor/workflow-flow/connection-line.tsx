import {
  getBezierPath,
  Position,
  useReactFlow,
  type ConnectionLineComponentProps,
} from "@xyflow/react";
import {
  WORKFLOW_NODE_ANCHOR_Y,
  WORKFLOW_NODE_WIDTH,
} from "@ora/workflow-mock";
import { measureCandidateHandlePoint } from "./connection-target";
import { useWorkflowConnectionState } from "./use-connection-state";

/** Uses the same soft curve for a connection preview as for a committed edge. */
export function WorkflowConnectionLine({
  fromX,
  fromY,
  toX,
  toY,
  fromPosition,
  toPosition,
  connectionLineStyle,
  connectionStatus,
}: ConnectionLineComponentProps) {
  const {
    connectionCandidateEndpoint,
    connectionCandidateNodeId,
    connectionCandidateHandleId,
  } = useWorkflowConnectionState();
  const { getInternalNode, screenToFlowPosition } = useReactFlow();
  const candidateNode =
    connectionCandidateNodeId === null ||
    connectionCandidateNodeId === undefined
      ? undefined
      : getInternalNode(connectionCandidateNodeId);
  const endpoint =
    connectionCandidateEndpoint === "source"
      ? ("source" as const)
      : connectionCandidateEndpoint === "target"
        ? ("target" as const)
        : undefined;
  // The highlighted port is the truth: composite containers and condition
  // branches sit away from the default anchor line, so measure the rendered
  // handle (the branch the pointer is closest to) instead of assuming the
  // card's card-level anchor.
  const measuredTarget =
    candidateNode !== undefined && endpoint !== undefined
      ? measureCandidateHandlePoint(
          candidateNode.id,
          endpoint,
          screenToFlowPosition,
          connectionCandidateHandleId ?? null,
        )
      : null;
  const target =
    measuredTarget !== null
      ? measuredTarget
      : candidateNode !== undefined && endpoint !== undefined
        ? {
            x:
              candidateNode.internals.positionAbsolute.x +
              (endpoint === "source" ? WORKFLOW_NODE_WIDTH : 0),
            y:
              candidateNode.internals.positionAbsolute.y +
              WORKFLOW_NODE_ANCHOR_Y,
          }
        : { x: toX, y: toY };
  const targetPosition =
    measuredTarget !== null && endpoint !== undefined
      ? endpoint === "source"
        ? Position.Right
        : Position.Left
      : toPosition;
  const [path] = getBezierPath({
    sourceX: fromX,
    sourceY: fromY,
    sourcePosition: fromPosition,
    targetX: target.x,
    targetY: target.y,
    targetPosition,
  });

  return (
    <path
      d={path}
      fill="none"
      className="workflow-connection-preview"
      style={connectionLineStyle}
      data-status={connectionStatus ?? undefined}
    />
  );
}
