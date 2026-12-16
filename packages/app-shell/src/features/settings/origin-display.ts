import type { TFunction } from "i18next";
import type { PluginOrigin, SkillSource } from "@ora/contracts";

/**
 * Where a Skill or plugin comes from, as shown to the user.
 *
 * Plugin origins come from the host (`PluginOrigin`), which also computes the marketplace label;
 * the frontend never parses namespaces or URLs (registry ADR 20260831 D6). `user` marks Skills
 * the user created or imported, which belong to no plugin. A local package names its plugin so
 * the tooltip can say which uninstall removes it.
 */
export type OriginDisplay =
  | { kind: "user" }
  | { kind: "local_archive"; pluginName: string }
  | { kind: "official" }
  | { kind: "marketplace"; label: string };

/**
 * An origin together with the plugin that supplied the item, when the item is part of a plugin.
 *
 * The marketplace alone cannot tell two namesakes of one marketplace apart, so everything a
 * plugin contains names that plugin first. `pluginName` is absent when the origin describes the
 * plugin itself, or a Skill that belongs to no plugin.
 */
export interface ItemOrigin {
  origin: OriginDisplay;
  pluginName?: string;
}

/** Projects a host-computed plugin origin onto its display form. */
export function pluginOriginDisplay(
  origin: PluginOrigin,
  pluginName: string,
): OriginDisplay {
  switch (origin.kind) {
    case "local_archive":
      return { kind: "local_archive", pluginName };
    case "official":
      return { kind: "official" };
    case "marketplace":
      return { kind: "marketplace", label: origin.label };
  }
}

/**
 * Projects a Skill's source onto its display form; a plugin Skill shows its plugin's origin.
 *
 * `pluginName` resolves a plugin id to the name shown for the plugin that provides the Skill.
 */
export function skillOriginDisplay(
  source: SkillSource,
  pluginName: (pluginId: string) => string,
): ItemOrigin {
  if (source.kind === "local") return { origin: { kind: "user" } };
  const name = pluginName(source.pluginId);
  return { origin: pluginOriginDisplay(source.origin, name), pluginName: name };
}

/** Lists what an item's origin names, in display order: the providing plugin, then its marketplace. */
export function itemOriginParts(
  item: ItemOrigin,
  t: TFunction,
): readonly string[] {
  const { text } = originCopy(item.origin, t);
  return item.pluginName === undefined ? [text] : [item.pluginName, text];
}

/** Writes an item's origin as one line. */
export function itemOriginText(item: ItemOrigin, t: TFunction): string {
  return itemOriginParts(item, t).join(" · ");
}

/**
 * Chooses the badge text and the one-sentence tooltip for one origin.
 *
 * Rows that keep their own accessible name use the text to describe the origin separately.
 */
export function originCopy(
  origin: OriginDisplay,
  t: TFunction,
): { text: string; description: string } {
  switch (origin.kind) {
    case "user":
      return {
        text: t("plugins.origin.user"),
        description: t("plugins.origin.userDescription"),
      };
    case "local_archive":
      return {
        text: t("plugins.origin.localArchive"),
        description: t("plugins.origin.localArchiveDescription", {
          name: origin.pluginName,
        }),
      };
    case "official":
      return {
        text: t("plugins.origin.official"),
        description: t("plugins.origin.officialDescription"),
      };
    case "marketplace":
      return {
        text: origin.label,
        description: t("plugins.origin.marketplaceDescription"),
      };
  }
}
