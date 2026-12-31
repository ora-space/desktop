import type { TFunction } from "i18next";
import type { Skill } from "@ora/contracts";
import type { WorkflowChoice } from "@ora/workflow-mock";
import {
  itemOriginParts,
  skillOriginDisplay,
} from "../settings/origin-display";

/** The runtime keeps unavailable entries as candidates, so they can still cause ambiguity. */
export type WorkflowSkillResolution =
  | { status: "missing" }
  | { status: "ambiguous"; candidates: readonly Skill[] }
  | { status: "installed" | "unavailable" | "unknown"; skill: Skill };

const AVAILABILITY_STATUS: Record<
  Skill["availability"],
  "installed" | "unavailable" | "unknown"
> = {
  available: "installed",
  unavailable: "unavailable",
  unknown: "unknown",
};

/** Rust's eq_ignore_ascii_case intentionally does not fold non-ASCII characters. */
function asciiLower(value: string): string {
  return value.replace(/[A-Z]/g, (letter) => letter.toLowerCase());
}

const LOCAL_REFERENCE_PREFIX = "local:";

/**
 * Writes the portable form of a local Skill. Its catalog ID is a UUID of this machine, so an
 * exported file names the Skill and records that it came from the author's local library.
 */
export function localSkillReference(name: string): string {
  return `${LOCAL_REFERENCE_PREFIX}${name}`;
}

/** Reads the Skill name out of a `local:<name>` reference; `null` for every other reference. */
export function localSkillReferenceName(reference: string): string | null {
  // Imported graphs are stored as they are, and the backend accepts a disabled binding without a
  // `skillId`; one of those must not stop the other bindings from being replaced.
  if (
    typeof reference !== "string" ||
    !reference.startsWith(LOCAL_REFERENCE_PREFIX)
  ) {
    return null;
  }
  const name = reference.slice(LOCAL_REFERENCE_PREFIX.length);
  // Mirrors validate_skill_name: a name no Skill can have stays a raw, missing reference.
  return /^[A-Za-z0-9_-][A-Za-z0-9._-]*$/.test(name) ? name : null;
}

/** Groups spellings of one local Skill, which match ignoring ASCII case; others stay exact. */
export function workflowSkillReferenceKey(reference: string): string {
  const name = localSkillReferenceName(reference);
  return name === null ? reference : localSkillReference(asciiLower(name));
}

/**
 * Returns the local Skill name a retired local catalog ID belonged to.
 *
 * `localSkillNames` is the catalog's `localSkillNamesForExport` map, which includes soft-deleted
 * local rows so an old UUID stays readable after delete and re-import.
 */
export function retiredLocalSkillName(
  reference: string,
  retiredIds: readonly string[] = [],
  localSkillNames: Readonly<Record<string, string>> = {},
): string | null {
  if (!retiredIds.includes(reference)) return null;
  return Object.prototype.hasOwnProperty.call(localSkillNames, reference)
    ? localSkillNames[reference]!
    : null;
}

/** Reads either a `local:<name>` spelling or a known retired local catalog ID. */
export function localSkillNameForReference(
  reference: string,
  retiredIds: readonly string[] = [],
  localSkillNames: Readonly<Record<string, string>> = {},
): string | null {
  return (
    localSkillReferenceName(reference) ??
    retiredLocalSkillName(reference, retiredIds, localSkillNames)
  );
}

/** Mirrors resolve_graph_ref_skill_entry; canonical identities never fall back to names. */
export function resolveWorkflowSkill(
  reference: string,
  skills: readonly Skill[],
  retiredIds: readonly string[] = [],
): WorkflowSkillResolution {
  if (retiredIds.includes(reference)) return { status: "missing" };
  const exact = skills.find((skill) => skill.id === reference);
  if (exact) {
    return {
      status: AVAILABILITY_STATUS[exact.availability],
      skill: exact,
    };
  }
  if (reference.startsWith("plugin:")) return { status: "missing" };
  if (reference.startsWith(LOCAL_REFERENCE_PREFIX)) {
    // Only this machine's local library can satisfy it; a same-named plugin Skill is offered as
    // a replacement instead of being substituted silently.
    const key = workflowSkillReferenceKey(reference);
    const local = skills.find(
      (skill) =>
        skill.source.kind === "local" &&
        workflowSkillReferenceKey(localSkillReference(skill.name)) === key,
    );
    return local === undefined
      ? { status: "missing" }
      : { status: AVAILABILITY_STATUS[local.availability], skill: local };
  }
  const pluginReference =
    !reference.includes(":") && reference.split("/").length === 2;
  const name = asciiLower(reference.split(":").at(-1)!);
  const candidates = skills.filter((skill) =>
    pluginReference
      ? skill.namespace === reference
      : asciiLower(skill.name) === name,
  );
  if (candidates.length === 0) return { status: "missing" };
  if (candidates.length > 1) return { status: "ambiguous", candidates };
  const skill = candidates[0]!;
  return {
    status: AVAILABILITY_STATUS[skill.availability],
    skill,
  };
}

/**
 * Names a Skill and its source, separately and as one label.
 *
 * A plugin Skill names its plugin and that plugin's marketplace, because either alone can be
 * shared by two namesakes. `pluginName` comes from `usePluginSourceName`, which also covers a
 * plugin whose installed record is unavailable. A Skill whose package cannot be read says so, as
 * the workflow will not launch with it.
 */
export function workflowSkillLabel(
  skill: Skill,
  pluginName: (pluginId: string) => string,
  t: TFunction,
): Required<Pick<WorkflowChoice, "label" | "parts">> {
  const source =
    skill.source.kind === "local"
      ? [t("settings.workflow.skillLocal")]
      : itemOriginParts(skillOriginDisplay(skill.source, pluginName), t);
  const status =
    skill.availability === "unknown"
      ? [t("settings.workflow.transfer.status.unknown")]
      : [];
  return {
    label: [skill.name, ...source, ...status].join(" · "),
    parts: {
      name: skill.name,
      source,
      ...(status[0] === undefined ? {} : { status: status[0] }),
    },
  };
}

/**
 * Names a reference that resolves to no single Skill. A local reference reads as the Skill's name
 * and source, like a resolved one; anything else has only its stored form to show.
 */
export function unresolvedWorkflowSkillLabel(
  reference: string,
  status: "missing" | "ambiguous",
  t: TFunction,
  localSkillName: string | null = null,
): Pick<WorkflowChoice, "label" | "parts"> {
  const name = localSkillName ?? localSkillReferenceName(reference);
  if (name === null) {
    return {
      label: `${reference} · ${t(`settings.workflow.transfer.status.${status}`)}`,
    };
  }
  const source = [t("settings.workflow.skillLocal")];
  const statusLabel =
    localSkillReferenceName(reference) === null
      ? t("settings.workflow.transfer.status.needsUpdate")
      : t(`settings.workflow.transfer.status.${status}`);
  return {
    label: [name, ...source, statusLabel].join(" · "),
    parts: { name, source, status: statusLabel },
  };
}

/**
 * The name and source of a labelled Skill, leaving out the status a surface shows as its own badge.
 *
 * The status stays out of this text so a long name or source truncates on its own; `label` keeps
 * it for accessible names and search.
 */
export function workflowSkillNameAndSource(
  choice: Pick<WorkflowChoice, "label" | "parts">,
): string {
  return choice.parts === undefined
    ? choice.label
    : [choice.parts.name, ...choice.parts.source].join(" · ");
}

/** Extracts the install identity instead of searching the market for a catalog ID. */
export function workflowSkillInstallQuery(reference: string): string {
  if (!reference.startsWith("plugin:")) return reference;
  const suffix = reference.slice("plugin:".length);
  const separator = suffix.lastIndexOf(":");
  return separator < 0 ? suffix : suffix.slice(0, separator);
}

/**
 * Points a node's Skill bindings at other references, keeping order and every other binding.
 *
 * `rebind` returns the new reference, or `undefined` to keep the binding as it is. Two bindings that
 * end up on the same Skill become one, at the first position and enabled if either was: the
 * inspector and launch treat a binding by its reference, so a repeated one could not be edited on
 * its own.
 */
export function rebindWorkflowSkills<
  T extends { skillId: string; enabled: boolean },
>(
  bindings: readonly T[],
  rebind: (skillId: string) => string | undefined,
): T[] {
  const targets = new Set(
    bindings.flatMap(({ skillId }) => {
      const target = rebind(skillId);
      return target === undefined ? [] : [workflowSkillReferenceKey(target)];
    }),
  );
  const rebound: T[] = [];
  for (const binding of bindings) {
    const skillId = rebind(binding.skillId) ?? binding.skillId;
    const key = workflowSkillReferenceKey(skillId);
    const duplicate = targets.has(key)
      ? rebound.find((item) => workflowSkillReferenceKey(item.skillId) === key)
      : undefined;
    if (duplicate === undefined) rebound.push({ ...binding, skillId });
    else duplicate.enabled ||= binding.enabled;
  }
  return rebound;
}
