import {
  RemoteContractError,
  type AvailablePlugin,
  type HookLifecycleOutcome,
  type HookLifecyclePhase,
  type HookLifecycleReport,
  type MarketplaceSource,
  type MarketplaceSourceSyncFailure,
  type InstalledPlugin,
  type ImportedWorkflowOutcome,
  type InstallOutcome,
  type MarketplaceWorkflowOutcome,
  type McpHealthEntry,
  type PackInstallationStatus,
  type PackUninstallPlan,
  type PluginConfigurationDetails,
  type PluginSettingValue,
} from "@ora/contracts";
import type { RuntimeLogLevel } from "@ora/contracts";
import type { TestHandlers } from "../contracts-transport";
import { seededAgentPackages } from "./agent-packages";

/** Mutable records owned by the plugins test adapter. */
export interface PluginMemoryState {
  installedPlugins: InstalledPlugin[];
  pluginConfigurations: Map<string, PluginConfigurationDetails>;
  /** Host-owned per-plugin log levels; absence means the default `debug` applies. */
  pluginLogLevels: Map<string, RuntimeLogLevel>;
  availablePlugins: AvailablePlugin[];
  /** README text served for one marketplace listing keyed by plugin id. */
  pluginReadmes: Map<string, string>;
  availablePluginsUpdatedAt: bigint;
  /**
   * Marketplace sources the last rebuild could not refresh. Served by both marketplace reads the
   * way the host serves them from the cached index, so a test can exercise the stale-listing
   * warning without driving a real sync.
   */
  marketplaceSourceFailures: MarketplaceSourceSyncFailure[];
  marketplaceSources: MarketplaceSource[];
  /** This session's Hook lifecycle results, keyed by plugin id the way the host stores them. */
  hookLifecycleReports: Map<string, HookLifecycleReport>;
  /**
   * The outcome every authorized Hook execution should produce. Defaults to success; a failure
   * here is how a test exercises the visible-failure and retry path.
   */
  hookOutcome?: HookLifecycleOutcome;
  /**
   * The package a local `.orax` import should materialize; `null` rejects that import.
   * Undefined means imports are not configured and always fail in tests. A concrete target is
   * committed as an installed package that is immediately available.
   */
  importTarget?: InstalledPlugin | null;
  /**
   * The typed install/import outcome returned by the mock plugin commands. Defaults to
   * `installed`; a pack test supplies `pack_installed`.
   */
  installOutcome?: InstallOutcome;
  /**
   * Per-document workflow outcomes a local `.orax` import should report. Defaults to none, which
   * is what every kind other than a Workflow package reports.
   */
  importedWorkflows?: ImportedWorkflowOutcome[];
  /**
   * Per-document workflow outcomes a marketplace install should report. Defaults to none, which is
   * what an ordinary package reports.
   */
  installedWorkflows?: MarketplaceWorkflowOutcome[];
  /** Per-document workflow outcomes an update should report; defaults to none. */
  updatedWorkflows?: MarketplaceWorkflowOutcome[];
  /** Per-document workflow outcomes an explicit retry should report; defaults to none. */
  retriedWorkflows?: MarketplaceWorkflowOutcome[];
  /** Rejects the explicit retry with this message, which is how a test drives its failure path. */
  retryWorkflowImportFailure?: string;
  /**
   * Host MCP health per view, keyed by the resolved Session cwd; the empty key is the plugin-card
   * view. A view a test never seeds answers "no health recorded yet", which is what an untouched
   * Host reports.
   */
  mcpHealthByView: Map<string, McpHealthEntry[]>;
  /**
   * The entry one explicit re-detect returns. Absent means the fixture refuses the operation, as
   * the host refuses to probe an ineligible member; `null` means it fails.
   */
  probeMcpHealthResult?: McpHealthEntry | null;
  /** Ownership journal rows served by the pack presentation queries. */
  packInstallations: PackInstallationStatus[];
  /** Installable member packages keyed by their owning pack listing id. */
  packMemberPlugins: Map<string, InstalledPlugin[]>;
  /** Uninstall plans served by the pack plan query, keyed by pack id. */
  packUninstallPlans: Map<string, PackUninstallPlan>;
}

/** Creates an independent plugins memory fixture. */
export function createPluginMemory(): PluginMemoryState {
  const installedPlugins = seededAgentPackages();
  return {
    installedPlugins,
    pluginConfigurations: new Map(),
    pluginLogLevels: new Map(),
    availablePlugins: [],
    pluginReadmes: new Map(),
    availablePluginsUpdatedAt: 0n,
    marketplaceSourceFailures: [],
    marketplaceSources: [],
    mcpHealthByView: new Map(),
    packInstallations: [],
    packMemberPlugins: new Map(),
    packUninstallPlans: new Map(),
    hookLifecycleReports: new Map(),
  };
}

/**
 * Records one Hook lifecycle result the way the host would after running a command.
 *
 * The store is keyed by plugin id and holds the latest result, so a retried initialization
 * replaces the failure a test previously produced instead of accumulating results.
 */
function recordHookExecution(
  state: PluginMemoryState,
  plugin: InstalledPlugin,
  phase: HookLifecyclePhase,
): void {
  const outcome = state.hookOutcome ?? {
    state: "succeeded" as const,
    durationMs: 12,
  };
  state.hookLifecycleReports.set(plugin.id, {
    pluginId: plugin.id,
    phase,
    executable: plugin.kind === "hook" ? plugin.executable : "",
    outcome,
    output:
      outcome.state === "failed"
        ? "the tool could not write the agent configuration"
        : "",
    outputTruncated: false,
  });
}

/** Seeds one Host MCP health view: the card view for `null`, a Session workspace otherwise. */
export function seedMcpHealth(
  state: PluginMemoryState,
  cwd: string | null,
  entries: McpHealthEntry[],
): void {
  state.mcpHealthByView.set(cwd ?? "", entries);
}

/** Materializes one installed plugin from a marketplace listing for mock install tests. */
function installedFromAvailable(available: AvailablePlugin): InstalledPlugin {
  const shared = {
    id: available.id,
    namespace: available.namespace,
    name: available.name,
    displayName: available.name,
    version: available.version,
    description: available.description,
    homepage: null,
    license: null,
    origin: available.origin,
    logo: available.logo,
    installationValidity: { validity: "valid" as const },
    configuration: { state: "not_declared" as const },
    runtime: "stopped" as const,
  };
  if (available.kind === "hook") {
    return {
      ...shared,
      kind: "hook",
      executable: "assets/rtk.exe",
      supportedAgents: ["claude-code", "codex"],
      target: "x86_64-pc-windows-msvc",
    };
  }
  return {
    ...shared,
    kind: "agent",
    agentDisplayName: available.name,
  };
}

/** Applies the production Pack model: members enter the tree while the Pack enters the journal. */
function installPack(
  state: PluginMemoryState,
  available: AvailablePlugin,
): InstallOutcome {
  const fixtures = state.packMemberPlugins.get(available.id) ?? [];
  const configured = state.installOutcome;
  if (configured?.state === "pack_installed" && configured.failed !== null) {
    const residualIds = new Set(
      configured.failed.rollbackFailures.map((failure) => failure.pluginId),
    );
    const residuals = fixtures.filter((member) => residualIds.has(member.id));
    for (const member of residuals) {
      if (
        !state.installedPlugins.some((installed) => installed.id === member.id)
      )
        state.installedPlugins.push({ ...member });
    }
    if (residuals.length > 0) {
      upsertPackInstallation(
        state,
        available,
        residuals.map((member) => ({
          memberId: member.id,
          versionAtInstall: member.version,
          ownership: "managed_by_pack" as const,
          state: { state: "expected_and_present" as const },
        })),
      );
    }
    return configured;
  }

  const previous = state.packInstallations.find(
    (pack) => pack.packId === available.id,
  );
  const installedMembers: Extract<
    InstallOutcome,
    { state: "pack_installed" }
  >["members"] = [];
  const skipped: string[] = [];
  const statuses = fixtures.map((member) => {
    const installed = state.installedPlugins.find(
      (candidate) => candidate.id === member.id,
    );
    const historical = previous?.members.find(
      (candidate) => candidate.memberId === member.id,
    );
    if (installed !== undefined) {
      skipped.push(member.id);
      return (
        historical ?? {
          memberId: member.id,
          versionAtInstall: installed.version,
          ownership: "pre_existing" as const,
          state: { state: "expected_and_present" as const },
        }
      );
    }
    state.installedPlugins.push({ ...member });
    installedMembers.push(member.id);
    return {
      memberId: member.id,
      versionAtInstall: member.version,
      ownership: "managed_by_pack" as const,
      state: { state: "expected_and_present" as const },
    };
  });
  upsertPackInstallation(state, available, statuses);
  return configured?.state === "pack_installed"
    ? configured
    : {
        state: "pack_installed",
        members: installedMembers,
        skipped,
        failed: null,
      };
}

/** Replaces one Pack projection without materializing the Pack as an installed package. */
function upsertPackInstallation(
  state: PluginMemoryState,
  available: AvailablePlugin,
  members: PackInstallationStatus["members"],
): void {
  const next = {
    packId: available.id,
    sourceUrl: available.sourceUrl,
    members,
  };
  const index = state.packInstallations.findIndex(
    (pack) => pack.packId === available.id,
  );
  if (index === -1) state.packInstallations.push(next);
  else state.packInstallations[index] = next;
}

/**
 * Commits one editor write into in-memory mock state.
 *
 * Save and reset share this so completeness and list-facing summaries cannot drift
 * between the two mock endpoints.
 */
function commitPluginConfiguration(
  state: PluginMemoryState,
  req: {
    pluginId: string;
    expectedRevision: bigint;
    declarationFingerprint: string;
    values: { [key in string]: PluginSettingValue };
    preserveSettingIds: string[];
  },
): PluginConfigurationDetails {
  const current = state.pluginConfigurations.get(req.pluginId);
  if (current === undefined)
    throw new Error(`plugin configuration ${req.pluginId} not found`);
  if (req.declarationFingerprint !== current.declarationFingerprint)
    throw configurationWriteConflict(
      "plugin_configuration_declaration_changed",
    );
  if (req.expectedRevision !== current.revision)
    throw configurationWriteConflict("configuration_revision_conflict");
  const settings = current.settings.map((field) => {
    const storedValue = req.values[field.declaration.id];
    if (storedValue !== undefined)
      return {
        ...field,
        storedValue,
        effectiveValue: storedValue,
        source: "stored" as const,
        valueErrorCode: null,
      };
    if (req.preserveSettingIds.includes(field.declaration.id)) return field;
    return {
      ...field,
      storedValue: null,
      effectiveValue: field.declaration.default,
      source:
        field.declaration.default === null
          ? ("absent" as const)
          : ("default" as const),
      valueErrorCode: null,
    };
  });
  // Mock never injects valueErrorCode; incompleteness is only a missing required value.
  const incomplete = settings.some(
    (field) =>
      field.declaration.required &&
      (field.effectiveValue === null ||
        (typeof field.effectiveValue === "string" &&
          field.effectiveValue.trim() === "")),
  );
  const configuration: PluginConfigurationDetails = {
    ...current,
    revision: current.revision + 1n,
    settings,
    summary: {
      state: "available",
      completeness: incomplete ? "incomplete" : "complete",
    },
  };
  state.pluginConfigurations.set(req.pluginId, configuration);
  const plugin = state.installedPlugins.find(
    (candidate) => candidate.id === req.pluginId,
  );
  if (plugin !== undefined) {
    plugin.configuration = {
      state: "available",
      completeness: incomplete ? "incomplete" : "complete",
    };
  }
  return configuration;
}

/** Projects host-owned values without returning hidden scalars to the editor. */
function editorConfiguration(
  configuration: PluginConfigurationDetails,
): PluginConfigurationDetails {
  const response = structuredClone(configuration);
  response.settings = response.settings.map((field) =>
    field.redacted
      ? {
          ...field,
          declaration: { ...field.declaration, default: null },
          storedValue: null,
          effectiveValue: null,
        }
      : field,
  );
  return response;
}

/** Mirrors the two optimistic-concurrency failures returned by the desktop contract. */
function configurationWriteConflict(
  code:
    | "configuration_revision_conflict"
    | "plugin_configuration_declaration_changed",
): RemoteContractError {
  return new RemoteContractError(
    {
      code,
      params: {},
      requestId: "00000000-0000-4000-8000-000000000001",
    },
    null,
  );
}

/** Registers only the plugins operations explicitly requested by a fixture. */
export function pluginHandlers(state: PluginMemoryState) {
  return {
    listInstalledPlugins: async () => ({
      plugins: [...state.installedPlugins],
    }),
    listMcpHealth: async (req) => ({
      entries: structuredClone(state.mcpHealthByView.get(req.cwd ?? "") ?? []),
    }),
    probeMcpHealth: async (req) => {
      if (state.probeMcpHealthResult === undefined) {
        throw new Error(
          "mcp health re-detect is not configured in this fixture",
        );
      }
      if (state.probeMcpHealthResult === null) {
        throw new Error("mcp health re-detect fails in this fixture");
      }
      const entry = structuredClone(state.probeMcpHealthResult);
      const key = req.cwd ?? "";
      const current = state.mcpHealthByView.get(key) ?? [];
      state.mcpHealthByView.set(
        key,
        current.some(
          (candidate) =>
            candidate.identity.pluginId === entry.identity.pluginId,
        )
          ? current.map((candidate) =>
              candidate.identity.pluginId === entry.identity.pluginId
                ? entry
                : candidate,
            )
          : [...current, entry],
      );
      return { entry };
    },
    getPluginConfiguration: async (req) => {
      const configuration = state.pluginConfigurations.get(req.pluginId);
      if (configuration === undefined)
        throw new Error(`plugin configuration ${req.pluginId} not found`);
      return { configuration: editorConfiguration(configuration) };
    },
    savePluginConfiguration: async (req) => ({
      configuration: editorConfiguration(commitPluginConfiguration(state, req)),
    }),
    resetPluginConfiguration: async (req) => ({
      configuration: editorConfiguration(
        commitPluginConfiguration(state, {
          pluginId: req.pluginId,
          expectedRevision:
            req.mode === "reset_all" ? req.expectedRevision : 0n,
          declarationFingerprint: req.declarationFingerprint,
          values: {},
          preserveSettingIds: [],
        }),
      ),
    }),
    listAvailablePlugins: async () => ({
      updatedAt: state.availablePluginsUpdatedAt,
      plugins: [...state.availablePlugins],
      failedSources: [...state.marketplaceSourceFailures],
    }),
    listMarketplaceSources: async () => ({
      sources: [...state.marketplaceSources],
    }),
    addMarketplaceSource: async (req) => {
      if (state.marketplaceSources.some((source) => source.url === req.url))
        throw new Error(`marketplace source ${req.url} already exists`);
      const source = {
        url: req.url,
        branch: req.branch,
        useProxy: req.useProxy,
        enabled: true,
        artifactRetrieval: { type: "direct_https" } as const,
      };
      state.marketplaceSources.push(source);
      return { sources: [...state.marketplaceSources] };
    },
    deleteMarketplaceSource: async (req) => {
      const idx = state.marketplaceSources.findIndex(
        (source) => source.url === req.url,
      );
      if (idx < 0) throw new Error(`marketplace source ${req.url} not found`);
      state.marketplaceSources.splice(idx, 1);
      return { sources: [...state.marketplaceSources] };
    },
    updateMarketplaceSource: async (req) => {
      const idx = state.marketplaceSources.findIndex(
        (candidate) => candidate.url === req.url,
      );
      if (idx < 0) throw new Error(`marketplace source ${req.url} not found`);
      if (
        req.newUrl !== req.url &&
        state.marketplaceSources.some((source) => source.url === req.newUrl)
      ) {
        throw new Error(`marketplace source ${req.newUrl} already exists`);
      }
      state.marketplaceSources[idx] = {
        url: req.newUrl,
        branch: req.branch,
        useProxy: req.useProxy,
        enabled: req.enabled,
        artifactRetrieval:
          req.artifactRetrieval.type === "direct_https"
            ? req.artifactRetrieval
            : {
                type: "s3_sigv4" as const,
                endpoint: req.artifactRetrieval.endpoint,
                bucket: req.artifactRetrieval.bucket,
                region: req.artifactRetrieval.region,
              },
      };
      return { sources: [...state.marketplaceSources] };
    },
    syncAvailablePlugins: async () => ({
      updatedAt: state.availablePluginsUpdatedAt,
      plugins: [...state.availablePlugins],
      failedSources: [...state.marketplaceSourceFailures],
    }),
    readPluginReadme: async (req) => ({
      readme: state.pluginReadmes.get(req.pluginId) ?? null,
    }),
    scanPlugins: async () => ({ plugins: [...state.installedPlugins] }),
    activatePlugin: async (req) => {
      const plugin = state.installedPlugins.find((p) => p.id === req.pluginId);
      if (!plugin)
        throw new Error(`installed plugin ${req.pluginId} not found`);
      plugin.runtime = "running";
      return { plugin };
    },
    stopPlugin: async (req) => {
      const plugin = state.installedPlugins.find((p) => p.id === req.pluginId);
      if (!plugin)
        throw new Error(`installed plugin ${req.pluginId} not found`);
      plugin.runtime = "stopped";
      return { plugin };
    },
    uninstallPlugin: async (req) => {
      if (
        state.packInstallations.some((pack) => pack.packId === req.pluginId)
      ) {
        throw new Error("pack removal requires the dedicated operation");
      }
      const idx = state.installedPlugins.findIndex(
        (p) => p.id === req.pluginId,
      );
      if (idx < 0)
        throw new Error(`installed plugin ${req.pluginId} not found`);
      const removed = state.installedPlugins[idx];
      // `deinit` runs while the package is still in place, which is why the report is recorded
      // from the entry that is about to be spliced out rather than after its removal.
      if (removed.kind === "hook" && req.hookExecutionAcknowledged)
        recordHookExecution(state, removed, "deinit");
      state.installedPlugins.splice(idx, 1);
      if (req.dataDisposition === "delete") {
        state.pluginConfigurations.delete(req.pluginId);
        state.pluginLogLevels.delete(req.pluginId);
      }
      return { pluginId: req.pluginId };
    },
    getPluginLogLevel: async (req) => {
      const level = state.pluginLogLevels.get(req.pluginId);
      return {
        pluginId: req.pluginId,
        level: level ?? "debug",
        configured: level !== undefined,
        readOnlyPath: null,
      };
    },
    setPluginLogLevel: async (req) => {
      if (!state.installedPlugins.some((p) => p.id === req.pluginId))
        throw new Error(`installed plugin ${req.pluginId} not found`);
      state.pluginLogLevels.set(req.pluginId, req.level);
      return {
        pluginId: req.pluginId,
        level: req.level,
        configured: true,
        readOnlyPath: null,
      };
    },
    importPlugin: async (req) => {
      const target = state.importTarget;
      if (target === undefined)
        throw new Error(`import not configured for ${req.path}`);
      if (target === null) throw new Error(`import failed for ${req.path}`);
      const outcome = state.installOutcome ?? {
        state: "installed" as const,
      };
      state.installedPlugins.push({ ...target });
      if (target.kind === "hook" && req.hookExecutionAcknowledged)
        recordHookExecution(state, target, "init");
      return {
        pluginId: target.id,
        outcome,
        workflows: state.importedWorkflows ?? [],
      };
    },
    installPlugin: async (req) => {
      const available = state.availablePlugins.find(
        (p) => p.id === req.pluginId,
      );
      if (!available)
        throw new Error(`available plugin ${req.pluginId} not found`);
      if (available.kind === "pack") {
        // Pack members land without running anything, exactly like the host: the member Hook
        // shows up uninitialized until the user authorizes it on its own.
        return {
          pluginId: req.pluginId,
          outcome: installPack(state, available),
          workflows: state.installedWorkflows ?? [],
        };
      }
      const outcome = state.installOutcome ?? {
        state: "installed" as const,
      };
      const installed = installedFromAvailable(available);
      state.installedPlugins.push(installed);
      if (installed.kind === "hook" && req.hookExecutionAcknowledged)
        recordHookExecution(state, installed, "init");
      return {
        pluginId: req.pluginId,
        outcome,
        workflows: state.installedWorkflows ?? [],
      };
    },
    updatePlugin: async (req) => {
      const available = state.availablePlugins.find(
        (p) => p.id === req.pluginId,
      );
      if (!available)
        throw new Error(`available plugin ${req.pluginId} not found`);
      const installed = state.installedPlugins.find(
        (p) => p.id === req.pluginId,
      );
      if (!installed)
        throw new Error(`installed plugin ${req.pluginId} not found`);
      installed.version = available.version;
      available.updateStatus = "up_to_date";
      installed.description = available.description;
      installed.logo = available.logo;
      if (installed.kind === "hook" && req.hookExecutionAcknowledged)
        recordHookExecution(state, installed, "init");
      return {
        pluginId: req.pluginId,
        workflows: state.updatedWorkflows ?? [],
      };
    },
    retryWorkflowImport: async (req) => {
      if (state.retryWorkflowImportFailure !== undefined)
        throw new Error(state.retryWorkflowImportFailure);
      if (!state.installedPlugins.some((p) => p.id === req.pluginId))
        throw new Error(`installed plugin ${req.pluginId} not found`);
      return {
        pluginId: req.pluginId,
        workflows: state.retriedWorkflows ?? [],
      };
    },
    listHookLifecycleReports: async () => ({
      reports: [...state.hookLifecycleReports.values()],
    }),
    initializeHook: async (req) => {
      const plugin = state.installedPlugins.find((p) => p.id === req.pluginId);
      if (!plugin)
        throw new Error(`installed plugin ${req.pluginId} not found`);
      if (!req.hookExecutionAcknowledged)
        throw new Error(`hook execution was not authorized: ${req.pluginId}`);
      recordHookExecution(state, plugin, "init");
      const report = state.hookLifecycleReports.get(req.pluginId);
      if (report === undefined)
        throw new Error(`no hook report for ${req.pluginId}`);
      return { report };
    },
    listPackInstallations: async () => ({
      packs: [...state.packInstallations],
    }),
    uninstallPack: async (req) => {
      const plan = state.packUninstallPlans.get(req.packId);
      const packIndex = state.packInstallations.findIndex(
        (pack) => pack.packId === req.packId,
      );
      if (!plan || packIndex < 0)
        throw new Error("pack uninstall plan not configured");
      const removalIds = [
        ...req.expectedRemoveMemberIds,
        ...req.forceRemoveMemberIds,
      ];
      const hookDeinitReports: HookLifecycleReport[] = [];
      for (const memberId of removalIds) {
        const index = state.installedPlugins.findIndex(
          (plugin) => plugin.id === memberId,
        );
        if (index < 0) continue;
        const plugin = state.installedPlugins[index];
        if (
          plugin.kind === "hook" &&
          req.acknowledgedHooks.some((hook) => hook.memberId === memberId)
        ) {
          recordHookExecution(state, plugin, "deinit");
          const report = state.hookLifecycleReports.get(memberId);
          if (report) hookDeinitReports.push(report);
        }
        state.installedPlugins.splice(index, 1);
        const disposition = req.forceRemoveMemberIds.includes(memberId)
          ? req.forceRemoveDataDisposition
          : req.dataDisposition;
        if (disposition === "delete") {
          state.pluginConfigurations.delete(memberId);
          state.pluginLogLevels.delete(memberId);
        }
      }
      state.packInstallations.splice(packIndex, 1);
      state.packUninstallPlans.delete(req.packId);
      return {
        packId: req.packId,
        removedMemberIds: removalIds,
        preservedMembers: plan.preserve
          .filter((entry) => !removalIds.includes(entry.memberId))
          .map((entry) => ({
            memberId: entry.memberId,
            adoptedByPackId: null,
          })),
        alreadyMissingMemberIds: plan.alreadyMissing,
        hookDeinitReports,
        hookConfigurationRetainedMemberIds: plan.hooks
          .filter(
            (hook) => !hook.hasDeinit && removalIds.includes(hook.memberId),
          )
          .map((hook) => hook.memberId),
        failed: null,
      };
    },
    packUninstallPlan: async (req) => {
      const plan = state.packUninstallPlans.get(req.pluginId);
      return { plan: plan ?? null };
    },
  } satisfies TestHandlers;
}
