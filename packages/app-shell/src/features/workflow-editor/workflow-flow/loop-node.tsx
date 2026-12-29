import type { CSSProperties } from "react";
import {
  Handle,
  NodeResizer,
  Position,
  useReactFlow,
  type Node,
} from "@xyflow/react";
import { useTranslation } from "react-i18next";
import { IconRepeat, IconTrash } from "@tabler/icons-react";
import {
  WORKFLOW_ITERATION_HEADER_HEIGHT,
  WORKFLOW_LOOP_NODE_HEIGHT,
  WORKFLOW_LOOP_NODE_WIDTH,
  type WorkflowNodeData,
} from "@ora/workflow-mock";
import { cn } from "@ora/ui";
import {
  getNodeMetadata,
  useWorkflowNodeUnused,
  WorkflowUnusedBadge,
} from "../../workflow-node-chrome";

export interface LoopNodeFrameProps {
  id: string;
  data: WorkflowNodeData;
  selected: boolean;
  deletable?: boolean;
  draggable?: boolean;
  width?: number;
  height?: number;
  isInputCandidate: boolean;
  isOutputCandidate: boolean;
  positionAbsoluteX: number;
  positionAbsoluteY: number;
  nodeKindLabel: string;
  stageSurfaceColor?: string;
}

/**
 * Renders the Loop composite container with the same structural rhythm and
 * token grammar as IterationNodeFrame while keeping Loop's sky identity.
 */
export function LoopNodeFrame({
  id,
  data,
  selected,
  deletable,
  draggable,
  width,
  height,
  isInputCandidate,
  isOutputCandidate,
  positionAbsoluteX,
  positionAbsoluteY,
  nodeKindLabel,
  stageSurfaceColor,
}: LoopNodeFrameProps) {
  const { t } = useTranslation();
  const unused = useWorkflowNodeUnused(id);
  const { deleteElements } = useReactFlow<Node<WorkflowNodeData, "workflow">>();
  const metadata = getNodeMetadata("loop");
  const maxIterations = data.loopConfig?.maxIterations;

  return (
    <>
      <NodeResizer
        isVisible={selected && draggable}
        minWidth={480}
        minHeight={260}
        handleClassName="!size-2.5 !rounded-full !border-[1.5px] !border-[color:var(--wf-accent)] !bg-[var(--wf-surface-card)]"
        lineClassName="!border-[color:var(--wf-accent)]/60"
      />
      <div
        data-workflow-node=""
        data-workflow-node-id={id}
        data-x={String(Math.round(positionAbsoluteX))}
        data-y={String(Math.round(positionAbsoluteY))}
        data-workflow-loop-frame=""
        data-workflow-stage-surface={
          stageSurfaceColor ? "container" : undefined
        }
        aria-label={`${t("settings.workflow.nodeSuffix", { type: nodeKindLabel })}: ${data.title}`}
        className={cn(
          unused && "opacity-60",
          "group/loop-frame relative overflow-visible rounded-[var(--wf-radius-container)] border bg-sky-500/[0.035] shadow-[var(--wf-shadow-card)] transition-[border-color,box-shadow] duration-150 ease-[var(--wf-ease-out)] dark:bg-sky-500/[0.06]",
          selected
            ? "border-solid border-[color:var(--wf-accent)] shadow-[var(--wf-shadow-card-hover)] ring-2 ring-[color:var(--wf-accent-ring)]"
            : "border-dashed border-sky-500/40 hover:border-sky-500/60",
          (isInputCandidate || isOutputCandidate) &&
            "border-solid border-[color:var(--wf-accent)] ring-2 ring-[color:var(--wf-accent-ring)]",
        )}
        style={{
          ...(stageSurfaceColor
            ? ({ "--workflow-stage-color": stageSurfaceColor } as CSSProperties)
            : undefined),
          width: width ?? WORKFLOW_LOOP_NODE_WIDTH,
          height: height ?? WORKFLOW_LOOP_NODE_HEIGHT,
        }}
      >
        {/* The header below paints at z-20 across the full frame width, so the
            frame ports must stack above it; otherwise the header swallows the
            card-side half of each 24px hit target and only ~10px stays grabbable. */}
        <Handle
          type="target"
          position={Position.Left}
          data-workflow-input={id}
          aria-label={t("settings.workflow.connectTo", { name: data.title })}
          className={cn(
            "workflow-port workflow-port-input z-30 !size-2.5 !border-0 !bg-transparent",
            isInputCandidate && "workflow-port-candidate",
          )}
          style={{ top: WORKFLOW_ITERATION_HEADER_HEIGHT / 2 }}
        />
        <Handle
          type="source"
          position={Position.Right}
          data-workflow-output={id}
          aria-label={t("settings.workflow.connectFrom", { name: data.title })}
          className={cn(
            "workflow-port workflow-port-output z-30 !size-2.5 !border-0 !bg-transparent",
            isOutputCandidate && "workflow-port-candidate",
          )}
          style={{ top: WORKFLOW_ITERATION_HEADER_HEIGHT / 2 }}
        />

        {selected && deletable && (
          <div className="nodrag nopan absolute -top-9 right-0 z-20 flex items-center gap-0.5 rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-floating)] p-0.5 shadow-[var(--wf-shadow-floating)]">
            <button
              type="button"
              className="flex size-7 shrink-0 items-center justify-center rounded-[var(--wf-radius-chip)] text-muted-foreground outline-none transition-colors hover:bg-destructive/10 hover:text-destructive focus-visible:ring-2 focus-visible:ring-[color:var(--wf-accent)]"
              aria-label={t("settings.workflow.deleteNamed", {
                name: data.title,
              })}
              title={t("settings.workflow.deleteNamed", {
                name: data.title,
              })}
              onClick={() => {
                void deleteElements({ nodes: [{ id }] });
              }}
            >
              <IconTrash className="size-3.5" />
            </button>
          </div>
        )}

        <div
          className="relative z-20 flex items-center gap-2.5 border-b border-sky-500/20 px-3"
          style={{ height: WORKFLOW_ITERATION_HEADER_HEIGHT }}
        >
          <span
            className={cn(
              "flex size-7 shrink-0 items-center justify-center rounded-[7px]",
              metadata.tone,
            )}
          >
            <IconRepeat className="size-4" stroke={1.85} />
          </span>
          <span className="min-w-0 flex-1 truncate text-[13px] font-semibold tracking-[-0.005em]">
            {data.title}
          </span>
          {unused && <WorkflowUnusedBadge />}
          {maxIterations !== undefined && (
            <span className="shrink-0 rounded-[var(--wf-radius-chip)] border border-sky-500/20 bg-sky-500/10 px-2 py-0.5 text-[11px] font-medium tabular-nums text-sky-700 dark:text-sky-300">
              {t("settings.workflow.field.maxIterations")}: {maxIterations}
            </span>
          )}
        </div>
      </div>
    </>
  );
}
