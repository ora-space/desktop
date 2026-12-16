import { waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { InstalledPlugin, PluginOrigin } from "@ora/contracts";
import { createTestClient } from "../../test/contracts-transport";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import { renderHookWithClient } from "../../test/hook-harness";
import { pluginKeys } from "../data/plugins";
import {
  pluginSourceNames,
  useInstalledPlugins,
} from "./use-installed-plugins";

describe("useInstalledPlugins", () => {
  it("loads the cached installed plugin list through the contracts client", async () => {
    const state = createPluginMemory();
    state.installedPlugins.push({
      id: "official/ora.reviewer",
      namespace: "official",
      name: "ora.reviewer",
      description: "ora.reviewer plugin",
      homepage: null,
      license: null,
      origin: { kind: "official" },
      displayName: "Reviewer",
      version: "0.1.0",
      kind: "agent",
      agentDisplayName: "Reviewer",
      logo: null,
      installationValidity: { validity: "valid" },
      configuration: { state: "not_declared" },
      runtime: "stopped",
    });
    const { result, queryClient } = renderHookWithClient(
      () => useInstalledPlugins(),
      createTestClient(pluginHandlers(state)),
    );

    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(result.current.data).toEqual(state.installedPlugins);
    expect(queryClient.getQueryData(pluginKeys.installedPlugins)).toEqual(
      state.installedPlugins,
    );
  });
});

describe("pluginSourceNames", () => {
  const marketplace = (label: string): PluginOrigin => ({
    kind: "marketplace",
    sourceUrl: `https://github.com/${label}`,
    label,
  });
  const plugin = (
    id: string,
    displayName: string,
    origin: PluginOrigin,
  ): InstalledPlugin => ({
    id,
    namespace: id.split("/")[0]!,
    name: id.split("/")[1]!,
    displayName,
    description: "",
    homepage: null,
    license: null,
    origin,
    version: "1.0.0",
    kind: "skill",
    logo: null,
    installationValidity: { validity: "valid" },
    configuration: { state: "not_declared" },
    runtime: "stopped",
  });

  it("adds identifiers only to plugins whose name and marketplace are both shared", () => {
    const names = pluginSourceNames([
      plugin("official/arch", "Architect", { kind: "official" }),
      plugin("official/arch-pro", "Architect", { kind: "official" }),
      plugin("marketplace.1/arch", "Architect", marketplace("a/market")),
      plugin("marketplace.2/arch", "Architect", marketplace("b/market")),
      plugin("official/lint", "Lint", { kind: "official" }),
    ]);

    expect([...names]).toEqual([
      ["official/arch", "arch (Architect)"],
      ["official/arch-pro", "arch-pro (Architect)"],
      ["marketplace.1/arch", "Architect"],
      ["marketplace.2/arch", "Architect"],
      ["official/lint", "Lint"],
    ]);
  });
});
