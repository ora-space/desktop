import { useCallback, useMemo } from "react";
import { useQuery } from "@tanstack/react-query";
import type { InstalledPlugin } from "@ora/contracts";
import { useContractsClient } from "../../contracts-client-context";
import { pluginKeys } from "../data/plugins";

/** Loads the backend's immutable startup snapshot of installed plugin manifests. */
export function useInstalledPlugins(enabled = true) {
  const client = useContractsClient();
  return useQuery({
    queryKey: pluginKeys.installedPlugins,
    queryFn: () =>
      client.plugin.listInstalled({}).then((response) => response.plugins),
    enabled,
  });
}

/** Drops the namespace of a Canonical Plugin ID, leaving the identifier its author chose. */
export function pluginIdentifier(pluginId: string): string {
  return pluginId.slice(pluginId.indexOf("/") + 1);
}

/**
 * Resolves a Canonical Plugin ID to the display name of the installed plugin.
 *
 * Until the installed snapshot loads, or for a plugin it does not list, the name segment of the
 * id stands in: an origin naming the package identifier is still accurate, while the namespace
 * before it is an identity users never see.
 */
export function usePluginDisplayName(
  enabled = true,
): (pluginId: string) => string {
  const installed = useInstalledPlugins(enabled);
  const names = useMemo(
    () =>
      new Map(
        (installed.data ?? []).map((plugin) => [plugin.id, plugin.displayName]),
      ),
    [installed.data],
  );
  return useCallback(
    (pluginId: string) => names.get(pluginId) ?? pluginIdentifier(pluginId),
    [names],
  );
}

/**
 * Names every installed plugin for use in a source line, where the marketplace follows the name.
 *
 * Authors choose display names freely, so two plugins of one marketplace may share one and their
 * source lines would be identical. Only those plugins get their identifier added. It leads, so a
 * narrow line cuts off the name they share rather than what separates them. The namespace stays
 * hidden because the marketplace label already stands for it.
 */
export function pluginSourceNames(
  plugins: readonly InstalledPlugin[],
): ReadonlyMap<string, string> {
  const sourceKey = ({ displayName, origin }: InstalledPlugin) =>
    JSON.stringify([
      displayName,
      origin.kind,
      origin.kind === "marketplace" ? origin.label : null,
    ]);
  const uses = new Map<string, number>();
  for (const plugin of plugins) {
    const key = sourceKey(plugin);
    uses.set(key, (uses.get(key) ?? 0) + 1);
  }
  return new Map(
    plugins.map((plugin) => {
      const identifier = pluginIdentifier(plugin.id);
      const shared = (uses.get(sourceKey(plugin)) ?? 0) > 1;
      return [
        plugin.id,
        shared && plugin.displayName !== identifier
          ? `${identifier} (${plugin.displayName})`
          : plugin.displayName,
      ];
    }),
  );
}

/**
 * Resolves a Canonical Plugin ID to the name a source line uses for that plugin.
 *
 * Every surface naming a Skill's plugin goes through this hook, so namesakes read the same in the
 * composer, the Skills page, and the workflow editor. Unknown plugins fall back as in
 * `usePluginDisplayName`.
 */
export function usePluginSourceName(): (pluginId: string) => string {
  const installed = useInstalledPlugins();
  const names = useMemo(
    () => pluginSourceNames(installed.data ?? []),
    [installed.data],
  );
  return useCallback(
    (pluginId: string) => names.get(pluginId) ?? pluginIdentifier(pluginId),
    [names],
  );
}
