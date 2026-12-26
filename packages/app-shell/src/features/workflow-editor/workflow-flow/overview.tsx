import { useStageMap } from "../workflow-stage-context";
import { stageColor } from "../workflow-stages";
import { memo } from "react";
import { useTranslation } from "react-i18next";
import { MiniMap, type Node } from "@xyflow/react";
import type { WorkflowNodeData } from "@ora/workflow-mock";

/** Resolves minimap node color without allocating a new callback on canvas renders. */
function workflowOverviewNodeColor(node: Node<WorkflowNodeData>): string {
  if (node.selected) {
    return "var(--wf-accent)";
  }
  return "color-mix(in oklab, var(--foreground) 38%, var(--muted))";
}

/** Shows an interactive graph overview when multiple nodes benefit from spatial navigation. */
export const WorkflowFlowOverview = memo(function WorkflowFlowOverview({
  nodeCount,
}: {
  nodeCount: number;
}) {
  const { t } = useTranslation();
  const stages = useStageMap();

  if (nodeCount < 2) {
    return null;
  }

  return (
    <MiniMap
      ariaLabel={t("settings.workflow.minimap")}
      bgColor="var(--wf-surface-floating)"
      maskColor="color-mix(in oklab, var(--wf-surface-canvas) 72%, transparent)"
      maskStrokeColor="color-mix(in oklab, var(--wf-accent) 45%, transparent)"
      nodeBorderRadius={8}
      nodeColor={(node: Node<WorkflowNodeData>) => {
        const mark = stages?.marks.get(node.id);
        return mark
          ? stageColor(mark.stage.color)
          : workflowOverviewNodeColor(node);
      }}
      nodeStrokeColor="var(--wf-surface-floating)"
      nodeStrokeWidth={2}
      pannable
      position="top-right"
      zoomable
    />
  );
});
