import type { Skill } from "@ora/contracts";
import {
  localSkillReferenceName,
  resolveWorkflowSkill,
  workflowSkillReferenceKey,
} from "./workflow-skill-reference";

/** Swaps one missing local Skill for the plugin Skill the user confirmed. */
export interface LocalSkillReplacement {
  /** Any spelling of the `local:<name>` reference; every spelling of it is rewritten. */
  reference: string;
  /** Catalog ID of the plugin Skill that takes its place. */
  catalogId: string;
}

/**
 * What the user picked per reference, keyed by `workflowSkillReferenceKey`. `null` keeps the
 * Skill missing; an absent key means the user has not chosen yet.
 */
export type LocalSkillChoices = Readonly<Record<string, string | null>>;

/** The part of a graph node a replacement reads and rewrites. */
interface SkillBindingNode {
  data: {
    agentConfig?: {
      skills?: readonly { skillId: string; enabled: boolean }[];
    } | null;
  };
}

/**
 * Lists the plugin Skills that may stand in for a missing local Skill.
 *
 * Candidates are a suggestion the user confirms, never a resolution rule: a shared name does not
 * mean shared content. A reference that resolves, even to an unusable Skill, has none.
 */
export function localSkillReplacementCandidates(
  reference: string,
  skills: readonly Skill[],
  retiredIds: readonly string[] = [],
): Skill[] {
  const name = localSkillReferenceName(reference);
  if (
    name === null ||
    resolveWorkflowSkill(reference, skills, retiredIds).status !== "missing"
  ) {
    return [];
  }
  const key = workflowSkillReferenceKey(reference);
  return skills.filter(
    (skill) =>
      skill.source.kind === "plugin" &&
      skill.availability === "available" &&
      workflowSkillReferenceKey(`local:${skill.name}`) === key,
  );
}

/**
 * The replacement in effect for one reference: the user's pick while it is still offered,
 * otherwise the only candidate. Several candidates have no default, because choosing between
 * plugins is the user's decision.
 */
export function chosenLocalSkillReplacement(
  reference: string,
  candidates: readonly Skill[],
  choices: LocalSkillChoices,
): string | null {
  const choice = choices[workflowSkillReferenceKey(reference)];
  if (choice === null) return null;
  if (candidates.some((skill) => skill.id === choice)) return choice!;
  return candidates.length === 1 ? candidates[0]!.id : null;
}

/** Collects the replacements a confirmation would apply to the listed references. */
export function plannedLocalSkillReplacements(
  dependencies: readonly { id: string; replacements?: readonly Skill[] }[],
  choices: LocalSkillChoices,
): LocalSkillReplacement[] {
  return dependencies.flatMap(({ id, replacements = [] }) => {
    const catalogId = chosenLocalSkillReplacement(id, replacements, choices);
    return catalogId === null ? [] : [{ reference: id, catalogId }];
  });
}

/** Rechecks a plan against a fresh catalog, so a confirmation never writes a stale candidate. */
export function localSkillReplacementsStillValid(
  replacements: readonly LocalSkillReplacement[],
  skills: readonly Skill[],
  retiredIds: readonly string[] = [],
): boolean {
  return replacements.every(({ reference, catalogId }) =>
    localSkillReplacementCandidates(reference, skills, retiredIds).some(
      (skill) => skill.id === catalogId,
    ),
  );
}

/** Reports whether a node binds the same local Skill as `reference`, enabled or not. */
export function bindsLocalSkill(
  node: SkillBindingNode,
  reference: string,
): boolean {
  const key = workflowSkillReferenceKey(reference);
  return (node.data.agentConfig?.skills ?? []).some(
    (binding) => workflowSkillReferenceKey(binding.skillId) === key,
  );
}

/**
 * Rewrites every binding of the replaced local Skills, keeping each binding's enabled state.
 *
 * Disabled bindings are rewritten too, so enabling one later does not bring the missing Skill
 * back. A node that ends up binding the same Skill twice keeps the first binding, enabled if
 * either was. Untouched nodes are returned as they were.
 */
export function replaceLocalSkills<T extends SkillBindingNode>(
  nodes: readonly T[],
  replacements: readonly LocalSkillReplacement[],
): T[] {
  const catalogIds = new Map(
    replacements.map(({ reference, catalogId }) => [
      workflowSkillReferenceKey(reference),
      catalogId,
    ]),
  );
  const replacedIds = new Set(catalogIds.values());
  return nodes.map((node) => {
    if (!replacements.some((item) => bindsLocalSkill(node, item.reference))) {
      return node;
    }
    const skills: { skillId: string; enabled: boolean }[] = [];
    for (const binding of node.data.agentConfig!.skills!) {
      const skillId =
        catalogIds.get(workflowSkillReferenceKey(binding.skillId)) ??
        binding.skillId;
      const duplicate = replacedIds.has(skillId)
        ? skills.find((existing) => existing.skillId === skillId)
        : undefined;
      if (duplicate === undefined) skills.push({ ...binding, skillId });
      else duplicate.enabled ||= binding.enabled;
    }
    return {
      ...node,
      data: {
        ...node.data,
        agentConfig: { ...node.data.agentConfig, skills },
      },
    };
  });
}

/** Applies replacements to a persisted graph, leaving every field it does not own untouched. */
export function replaceLocalSkillsInGraph(
  graph: string,
  replacements: readonly LocalSkillReplacement[],
): string {
  const envelope = JSON.parse(graph) as { nodes: SkillBindingNode[] };
  return JSON.stringify({
    ...envelope,
    nodes: replaceLocalSkills(envelope.nodes, replacements),
  });
}
