import { memo, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  BaseEdge,
  EdgeLabelRenderer,
  type EdgeProps,
  getBezierPath,
} from "@xyflow/react";
import { cn } from "@ora/ui";
import { IterationInsertMenu } from "./iteration-actions";
import { useWorkflowIterationActions } from "./iteration-actions-context";
import { useWorkflowEdgeHover } from "./workflow-edge-hover";
import { WORKFLOW_EDGE_CONTROL_Z_INDEX } from "./z-index";

/** Draws a selectable workflow edge with an accessible hit target and optional branch label. */
export const WorkflowFlowEdgeView = memo(function WorkflowFlowEdgeView({
  id,
  source,
  sourceHandleId,
  target,
  sourceX,
  sourceY,
  sourcePosition,
  targetX,
  targetY,
  targetPosition,
  label,
  selected,
  markerEnd,
  style,
  interactionWidth,
}: EdgeProps) {
  const { t } = useTranslation();
  const { insertionForEdge } = useWorkflowIterationActions();
  const { hoveredEdgeId, reveal, concealSoon } = useWorkflowEdgeHover();
  const insertion = insertionForEdge({
    id,
    source,
    sourceHandle: sourceHandleId,
    target,
  });
  const [menuOpen, setMenuOpen] = useState(false);
  const [edgePath, labelX, labelY] = getBezierPath({
    sourceX,
    sourceY,
    sourcePosition,
    targetX,
    targetY,
    targetPosition,
  });
  const hovered = hoveredEdgeId === id;
  const emphasized = selected || hovered || menuOpen;
  const edgeColor = selected
    ? "var(--wf-accent)"
    : hovered || menuOpen
      ? "color-mix(in oklab, var(--foreground) 64%, transparent)"
      : "color-mix(in oklab, var(--foreground) 44%, transparent)";
  const insertLabel =
    insertion?.type === "canvas-edge"
      ? t("settings.workflow.insertOnEdge")
      : t("settings.workflow.iteration.insertOnEdge");
  const showInsert =
    insertion !== null &&
    (insertion.type !== "canvas-edge" || hovered || selected || menuOpen);

  return (
    <>
      <BaseEdge
        id={id}
        path={edgePath}
        markerEnd={markerEnd}
        interactionWidth={interactionWidth}
        style={{
          ...style,
          strokeWidth: emphasized ? 2.25 : 1.75,
          stroke: edgeColor,
        }}
      />
      {selected && (
        <g className="pointer-events-none">
          {[
            { x: sourceX, y: sourceY },
            { x: targetX, y: targetY },
          ].map((endpoint) => (
            <g key={`${endpoint.x}-${endpoint.y}`}>
              <circle
                cx={endpoint.x}
                cy={endpoint.y}
                r={4.5}
                fill="var(--wf-surface-card)"
                stroke="var(--wf-accent)"
                strokeWidth={2}
              />
              <circle
                cx={endpoint.x}
                cy={endpoint.y}
                r={2}
                fill="var(--wf-accent)"
              />
            </g>
          ))}
        </g>
      )}
      <EdgeLabelRenderer>
        {showInsert && insertion !== null && (
          <div
            className="nodrag nopan pointer-events-auto absolute"
            style={{
              transform: `translate(-50%, -50%) translate(${labelX}px, ${labelY}px)`,
              // Edges that touch a parented member render above the node layer, so
              // the insert control must explicitly stack above every edge and node
              // elevation or the edge hit target swallows its clicks.
              zIndex: WORKFLOW_EDGE_CONTROL_Z_INDEX,
            }}
            onMouseEnter={() => reveal(id)}
            onMouseLeave={concealSoon}
            onClick={(event) => event.stopPropagation()}
          >
            <IterationInsertMenu
              insertion={insertion}
              label={insertLabel}
              side="top"
              open={menuOpen}
              onOpenChange={setMenuOpen}
            />
          </div>
        )}
        {label !== undefined && label !== null && label !== "" && (
          <div
            className={cn(
              "nodrag nopan pointer-events-none absolute rounded-[var(--wf-radius-chip)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-floating)] px-1.5 py-0.5 text-[11px] font-medium leading-tight text-muted-foreground shadow-xs",
              selected && "border-[color:var(--wf-accent)]/50 text-foreground",
            )}
            style={{
              transform: `translate(-50%, -50%) translate(${labelX}px, ${
                labelY - 16
              }px)`,
            }}
          >
            {String(label)}
          </div>
        )}
      </EdgeLabelRenderer>
    </>
  );
});
