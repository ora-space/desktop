import type {
  InspectWorkflowSkillAmbiguitiesResponse,
  Skill,
  SkillReferenceReplacement,
} from "@ora/contracts";
import type { TFunction } from "i18next";
import {
  localSkillNameForReference,
  resolveWorkflowSkill,
} from "../workflow-editor/workflow-skill-reference";
import {
  ambiguityBlockingReasons,
  ambiguityNodeIds,
} from "./skill-ambiguity-navigation";

/** One retired local catalog ID the run can safely rewrite to the current local Skill. */
export interface StaleLocalSkillRepair {
  oldReference: string;
  newReference: string;
  localSkillName: string;
}

/** How a frozen run can recover from a missing local Skill binding. */
export type FrozenLocalSkillRecovery =
  /** A same-named local Skill exists with a different ID; re-import cannot restore this ID. */
  | "different-local-id"
  /** The bound local Skill's package exists in the catalog but cannot be read. */
  | "read-failed"
  /** No conflicting local ID exists; re-importing the same name restores the bound ID. */
  | "reimport-to-continue";

/** Distinguishes a conflicting re-imported ID, a read failure on the bound ID, and re-import recovery. */
export function frozenLocalSkillRecovery(
  failedSkillId: string,
  localSkillName: string,
  skills: readonly Skill[],
): FrozenLocalSkillRecovery {
  // A switched snapshot or a receipt without a frozen ID can report a portable
  // reference. Its name identifies the local candidate, never a conflicting UUID.
  if (localSkillNameForReference(failedSkillId) !== null) {
    return resolveWorkflowSkill(failedSkillId, skills).status === "unknown"
      ? "read-failed"
      : "reimport-to-continue";
  }
  const key = localSkillName.toLowerCase();
  const differentId = skills.some(
    (skill) =>
      skill.source.kind === "local" &&
      skill.name.toLowerCase() === key &&
      skill.id !== failedSkillId,
  );
  if (differentId) return "different-local-id";
  const readFailed = skills.some(
    (skill) =>
      skill.source.kind === "local" &&
      skill.id === failedSkillId &&
      skill.availability === "unknown",
  );
  return readFailed ? "read-failed" : "reimport-to-continue";
}

/** Every node an ambiguity or retired-local skill repair must locate in the editor. */
export function staleLocalSkillNodeIds(
  inspection: InspectWorkflowSkillAmbiguitiesResponse,
): string[] {
  return [
    ...new Set([
      ...ambiguityNodeIds(inspection),
      ...(inspection.staleLocalSkills ?? []).flatMap((group) =>
        group.affectedNodes.map((node) => node.nodeId),
      ),
    ]),
  ];
}

/**
 * Plans replacing every retired local catalog ID in the graph with the current same-named local
 * Skill. Returns `null` when no retired local ID is bound or any one lacks a usable local target,
 * because a partial rewrite would leave the workflow unstartable.
 */
export function staleLocalSkillRepairPlan(
  inspection: InspectWorkflowSkillAmbiguitiesResponse,
): StaleLocalSkillRepair[] | null {
  const groups = inspection.staleLocalSkills ?? [];
  if (groups.length === 0) return null;
  if (!groups.every((group) => group.candidate?.availability === "available")) {
    return null;
  }
  return groups.map((group) => ({
    oldReference: group.oldReference,
    newReference: group.candidate!.catalogSkillId,
    localSkillName: group.localSkillName,
  }));
}

/**
 * Auto-repair only when starting a new run against the current published snapshot whose draft
 * has no unpublished edits and no bare-name or multi-skill-plugin ambiguity coexists in the graph.
 * Coexisting ambiguity always guides to the editor instead of replying on a failed full preflight.
 */
export function canAutoRepairStaleLocalSkills(
  inspection: InspectWorkflowSkillAmbiguitiesResponse,
): boolean {
  return (
    inspection.isCurrentPublished &&
    inspection.draftMatchesPublished &&
    inspection.groups.length === 0 &&
    inspection.blockingNodes.length === 0 &&
    staleLocalSkillRepairPlan(inspection) !== null
  );
}

/** Distinct local Skill names involved in a repair plan, in graph order. */
export function staleLocalSkillRepairNames(
  plan: readonly StaleLocalSkillRepair[],
): string[] {
  return [...new Set(plan.map((item) => item.localSkillName))];
}

/** Converts a repair plan into the backend's exact string replacement payload. */
export function staleLocalSkillReplacements(
  plan: readonly StaleLocalSkillRepair[],
): SkillReferenceReplacement[] {
  return plan.map(({ oldReference, newReference }) => ({
    oldReference,
    newReference,
  }));
}

/** Explains why a graph with retired local bindings cannot be repaired automatically. */
export function staleLocalSkillBlockingReasons(
  inspection: InspectWorkflowSkillAmbiguitiesResponse,
  t: TFunction,
  separator: string,
): string[] {
  const groups = inspection.staleLocalSkills ?? [];
  if (groups.length === 0) return [];
  const reasons: string[] = [];
  if (!inspection.isCurrentPublished) {
    reasons.push(t("workflowRun.disambiguation.historicalSnapshot"));
  }
  if (!inspection.draftMatchesPublished) {
    reasons.push(t("workflowRun.disambiguation.unpublishedDraft"));
  }
  const namesFor = (
    predicate: (
      group: NonNullable<
        InspectWorkflowSkillAmbiguitiesResponse["staleLocalSkills"]
      >[number],
    ) => boolean,
  ) =>
    [
      ...new Set(groups.filter(predicate).map((group) => group.localSkillName)),
    ].join(separator);
  const missingNames = namesFor((group) => group.candidate === null);
  if (missingNames !== "") {
    reasons.push(
      t("workflowRun.staleLocalSkill.missingCandidate", {
        names: missingNames,
      }),
    );
  }
  const unavailableNames = namesFor(
    (group) =>
      group.candidate !== null && group.candidate.availability !== "available",
  );
  if (unavailableNames !== "") {
    reasons.push(
      t("workflowRun.staleLocalSkill.unavailableCandidate", {
        names: unavailableNames,
      }),
    );
  }
  reasons.push(...ambiguityBlockingReasons(inspection, t));
  if (inspection.groups.length > 0 || inspection.blockingNodes.length > 0) {
    reasons.push(t("workflowRun.staleLocalSkill.coexistingAmbiguity"));
  }
  if (reasons.length === 0) {
    reasons.push(t("workflowRun.staleLocalSkill.editorRequired"));
  }
  return reasons;
}
