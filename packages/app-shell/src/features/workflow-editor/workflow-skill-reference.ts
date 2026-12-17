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
  if (!reference.startsWith(LOCAL_REFERENCE_PREFIX)) return null;
  const name = reference.slice(LOCAL_REFERENCE_PREFIX.length);
  // Mirrors validate_skill_name: a name no Skill can have stays a raw, missing reference.
  return /^[A-Za-z0-9_-][A-Za-z0-9._-]*$/.test(name) ? name : null;
}

/** Groups spellings of one local Skill, which match ignoring ASCII case; others stay exact. */
export function workflowSkillReferenceKey(reference: string): string {
  const name = localSkillReferenceName(reference);
  return name === null ? reference : localSkillReference(asciiLower(name));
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
): Pick<WorkflowChoice, "label" | "parts"> {
  const statusLabel = t(`settings.workflow.transfer.status.${status}`);
  const name = localSkillReferenceName(reference);
  if (name === null) return { label: `${reference} · ${statusLabel}` };
  const source = [t("settings.workflow.skillLocal")];
  return {
    label: [name, ...source, statusLabel].join(" · "),
    parts: { name, source, status: statusLabel },
  };
}

/** Extracts the install identity instead of searching the market for a catalog ID. */
export function workflowSkillInstallQuery(reference: string): string {
  if (!reference.startsWith("plugin:")) return reference;
  const suffix = reference.slice("plugin:".length);
  const separator = suffix.lastIndexOf(":");
  return separator < 0 ? suffix : suffix.slice(0, separator);
}
