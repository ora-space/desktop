import type { TFunction } from "i18next";
import type { InstalledPlugin, Skill } from "@ora/contracts";
import { pluginIdentifier } from "../../state/hooks/use-installed-plugins";
import { itemOriginText, skillOriginDisplay } from "../settings/origin-display";

/** The runtime keeps unavailable entries as candidates, so they can still cause ambiguity. */
export type WorkflowSkillResolution =
  | { status: "missing" }
  | { status: "ambiguous"; candidates: readonly Skill[] }
  | { status: "installed" | "unavailable"; skill: Skill };

/** Rust's eq_ignore_ascii_case intentionally does not fold non-ASCII characters. */
function asciiLower(value: string): string {
  return value.replace(/[A-Z]/g, (letter) => letter.toLowerCase());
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
      status: exact.availability === "available" ? "installed" : "unavailable",
      skill: exact,
    };
  }
  if (reference.startsWith("plugin:")) return { status: "missing" };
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
    status: skill.availability === "available" ? "installed" : "unavailable",
    skill,
  };
}

/**
 * Names a Skill and its source, separately and as one label.
 *
 * A plugin Skill names its plugin and that plugin's marketplace, because either alone can be
 * shared by two namesakes. The plugin is named even when its installed record is unavailable.
 */
export function workflowSkillLabel(
  skill: Skill,
  plugins: readonly InstalledPlugin[],
  t: TFunction,
): { label: string; parts: { name: string; source: string } } {
  const source =
    skill.source.kind === "local"
      ? t("settings.workflow.skillLocal")
      : itemOriginText(
          skillOriginDisplay(
            skill.source,
            (pluginId) =>
              plugins.find((plugin) => plugin.id === pluginId)?.displayName ??
              pluginIdentifier(pluginId),
          ),
          t,
        );
  return {
    label: `${skill.name} · ${source}`,
    parts: { name: skill.name, source },
  };
}

/** Extracts the install identity instead of searching the market for a catalog ID. */
export function workflowSkillInstallQuery(reference: string): string {
  if (!reference.startsWith("plugin:")) return reference;
  const suffix = reference.slice("plugin:".length);
  const separator = suffix.lastIndexOf(":");
  return separator < 0 ? suffix : suffix.slice(0, separator);
}
