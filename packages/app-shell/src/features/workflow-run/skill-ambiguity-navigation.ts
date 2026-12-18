import type { InspectWorkflowSkillAmbiguitiesResponse } from "@ora/contracts";
import type { TFunction } from "i18next";
import { useUiStore } from "../../state/stores/ui-store";
import { useWorkflowEditorStore } from "../workflow-editor/workflow-editor-store";

/** All ambiguous nodes are needed in the editor, including otherwise resolvable groups. */
export function ambiguityNodeIds(
  inspection: InspectWorkflowSkillAmbiguitiesResponse,
): string[] {
  return [
    ...new Set([
      ...inspection.blockingNodes.map((node) => node.nodeId),
      ...inspection.groups.flatMap((group) =>
        group.affectedNodes.map((node) => node.nodeId),
      ),
    ]),
  ];
}

/** Separates the two reasons an entire graph cannot be resolved automatically. */
export function ambiguityBlockingReasons(
  inspection: InspectWorkflowSkillAmbiguitiesResponse,
  t: TFunction,
): string[] {
  const unavailableNodes = inspection.groups
    .filter(
      (group) =>
        !group.candidates.some(
          (candidate) => candidate.availability === "available",
        ),
    )
    .flatMap((group) => group.affectedNodes);
  const reasons = [];
  if (inspection.blockingNodes.length > 0) {
    reasons.push(
      t("workflowRun.disambiguation.multiSkillPlugin", {
        nodes: [
          ...new Set(inspection.blockingNodes.map((node) => node.nodeTitle)),
        ].join("、"),
      }),
    );
  }
  if (unavailableNodes.length > 0) {
    reasons.push(
      t("workflowRun.disambiguation.noAvailableCandidate", {
        nodes: [
          ...new Set(unavailableNodes.map((node) => node.nodeTitle)),
        ].join("、"),
      }),
    );
  }
  return reasons;
}

/** Switches through the editor's autosave boundary before locating nodes in the current draft. */
export async function openEditorForAmbiguity(
  workflowId: string,
  nodeIds: readonly string[],
): Promise<boolean> {
  const editor = useWorkflowEditorStore.getState();
  if (editor.actions) {
    await editor.actions.select(workflowId);
    if (useWorkflowEditorStore.getState().selectedWorkflowId !== workflowId)
      return false;
  } else {
    editor.setSelectedWorkflowId(workflowId);
  }
  useWorkflowEditorStore.getState().requestNodeFocus(workflowId, nodeIds);
  useUiStore.getState().setWorkflowEditorOpen(true);
  return true;
}
