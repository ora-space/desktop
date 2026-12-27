import { useStageMap } from "../workflow-stage-context";
import { stageColor } from "../workflow-stages";
import { memo, useLayoutEffect } from "react";
import { select } from "d3-selection";
import { useTranslation } from "react-i18next";
import { MiniMap, useStore, type Node } from "@xyflow/react";
import type { WorkflowNodeData } from "@ora/workflow-mock";

/** Resolves minimap node color without allocating a new callback on canvas renders. */
function workflowOverviewNodeColor(node: Node<WorkflowNodeData>): string {
  if (node.selected) {
    return "var(--ring)";
  }
  return "color-mix(in oklch, var(--foreground) 45%, var(--muted))";
}

/** Shows an interactive graph overview when multiple nodes benefit from spatial navigation. */
export const WorkflowFlowOverview = memo(function WorkflowFlowOverview({
  flowElement,
  nodeCount,
}: {
  flowElement: HTMLDivElement | null;
  nodeCount: number;
}) {
  const { t } = useTranslation();
  const stages = useStageMap();

  // The shared store can still contain the previous canvas's zoom controller
  // during a workflow switch. Mount the overview only once this canvas owns it.
  const initialized = useStore(
    (state) => flowElement !== null && state.domNode === flowElement,
  );
  const visible = nodeCount >= 2 && initialized;
  useLayoutEffect(() => {
    if (!visible) return;
    // The minimap can detach before its canvas when the last extra node is removed.
    const svg = flowElement?.querySelector(".react-flow__minimap-svg");
    return () => {
      if (svg) select(svg).on(".zoom", null);
    };
  }, [flowElement, visible]);
  if (!visible) {
    return null;
  }

  return (
    <MiniMap
      ariaLabel={t("settings.workflow.minimap")}
      bgColor="var(--background)"
      maskColor="color-mix(in oklch, var(--background) 72%, transparent)"
      maskStrokeColor="color-mix(in oklch, var(--foreground) 22%, transparent)"
      nodeBorderRadius={8}
      nodeColor={(node: Node<WorkflowNodeData>) => {
        const mark = stages?.marks.get(node.id);
        return mark
          ? stageColor(mark.stage.color)
          : workflowOverviewNodeColor(node);
      }}
      nodeStrokeColor="var(--background)"
      nodeStrokeWidth={2}
      pannable
      position="top-right"
      zoomable
    />
  );
});
