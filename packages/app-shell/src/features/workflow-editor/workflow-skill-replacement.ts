import type { Skill } from "@ora/contracts";
import {
  localSkillNameForReference,
  rebindWorkflowSkills,
  resolveWorkflowSkill,
  retiredLocalSkillName,
  workflowSkillReferenceKey,
} from "./workflow-skill-reference";

/** Swaps one missing local Skill for the plugin Skill or current local Skill the user confirmed. */
export interface LocalSkillReplacement {
  /** The missing local reference (any spelling of `local:<name>` or a retired local catalog ID). */
  reference: string;
  /** Catalog ID of the Skill that takes its place. */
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

/** Reports whether a reference names a local Skill this machine does not have. */
export function isMissingLocalSkill(
  reference: string,
  skills: readonly Skill[],
  retiredIds: readonly string[] = [],
  localSkillNames: Readonly<Record<string, string>> = {},
): boolean {
  const localName = localSkillNameForReference(
    reference,
    retiredIds,
    localSkillNames,
  );
  if (localName === null) return false;
  if (retiredLocalSkillName(reference, retiredIds, localSkillNames) !== null) {
    return true;
  }
  return (
    resolveWorkflowSkill(reference, skills, retiredIds).status === "missing"
  );
}

/**
 * Returns the current active local Skill that matches a retired local catalog ID by name.
 *
 * Existing workflows store a local catalog UUID. After delete and re-import (especially before
 * identity continuity existed) that UUID is retired while a same-named local row is available.
 */
export function currentLocalSkillReplacement(
  reference: string,
  skills: readonly Skill[],
  retiredIds: readonly string[] = [],
  localSkillNames: Readonly<Record<string, string>> = {},
): Skill | null {
  const name = retiredLocalSkillName(reference, retiredIds, localSkillNames);
  if (name === null) return null;
  const key = workflowSkillReferenceKey(`local:${name}`);
  return (
    skills.find(
      (skill) =>
        skill.source.kind === "local" &&
        workflowSkillReferenceKey(`local:${skill.name}`) === key,
    ) ?? null
  );
}

/**
 * Lists the plugin Skills that may stand in for a missing local Skill.
 *
 * Candidates are a suggestion the user confirms, never a resolution rule: a shared name does not
 * mean shared content. A reference that resolves, even to an unusable Skill, has none. A retired
 * local catalog ID with a usable same-named local Skill offers that local Skill instead.
 */
export function localSkillReplacementCandidates(
  reference: string,
  skills: readonly Skill[],
  retiredIds: readonly string[] = [],
  localSkillNames: Readonly<Record<string, string>> = {},
): Skill[] {
  if (!isMissingLocalSkill(reference, skills, retiredIds, localSkillNames)) {
    return [];
  }
  const currentLocal = currentLocalSkillReplacement(
    reference,
    skills,
    retiredIds,
    localSkillNames,
  );
  if (currentLocal?.availability === "available") return [];
  const name = localSkillNameForReference(
    reference,
    retiredIds,
    localSkillNames,
  );
  if (name === null) return [];
  const key = workflowSkillReferenceKey(`local:${name}`);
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
  localSkillNames: Readonly<Record<string, string>> = {},
): boolean {
  return replacements.every(({ reference, catalogId }) => {
    if (
      localSkillReplacementCandidates(
        reference,
        skills,
        retiredIds,
        localSkillNames,
      ).some((skill) => skill.id === catalogId)
    ) {
      return true;
    }
    const currentLocal = currentLocalSkillReplacement(
      reference,
      skills,
      retiredIds,
      localSkillNames,
    );
    return (
      currentLocal !== null &&
      currentLocal.id === catalogId &&
      currentLocal.availability === "available"
    );
  });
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
 * back. Untouched nodes are returned as they were.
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
  return nodes.map((node) => {
    if (!replacements.some((item) => bindsLocalSkill(node, item.reference))) {
      return node;
    }
    const skills = rebindWorkflowSkills(
      node.data.agentConfig!.skills!,
      (skillId) => catalogIds.get(workflowSkillReferenceKey(skillId)),
    );
    return {
      ...node,
      data: {
        ...node.data,
        agentConfig: { ...node.data.agentConfig, skills },
      },
    };
  });
}
