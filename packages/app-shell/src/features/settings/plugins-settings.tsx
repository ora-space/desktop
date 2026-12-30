import {
  PluginInstallStatus,
  type InstallStatus,
} from "./plugin-install-status";
import {
  useCatalogNavigation,
  useCatalogScroll,
} from "./use-catalog-navigation";
import { Catalog, CatalogSearch } from "./catalog";
import {
  operationConflicts,
  packOperationIds,
  usePluginOperationConflict,
  usePluginOperationStore,
} from "../../state/stores/plugin-operation-store";
import { workflowSkillInstallQuery } from "../workflow-editor/workflow-skill-reference";
import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { useTranslation } from "react-i18next";
import type {
  AvailablePlugin,
  InstalledPlugin,
  InstallPluginResponse,
  MarketplaceWorkflowOutcome,
  PackInstallationStatus,
  PackMemberReconciliationState,
  UpdatePluginResponse,
} from "@ora/contracts";
import {
  Alert,
  AlertDescription,
  AlertTitle,
  Badge,
  Button,
  ScrollArea,
  Tabs,
  TabsList,
  TabsTrigger,
  TabsContent,
  toast,
} from "@ora/ui";
import {
  IconAlertTriangle,
  IconArrowBigUpLines,
  IconBuildingStore,
  IconCheck,
  IconDatabase,
  IconDownload,
  IconLoader2,
  IconPuzzle,
  IconRefresh,
  IconTrash,
} from "@tabler/icons-react";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import { usePlatform } from "../../platform";
import { useAvailablePlugins } from "../../state/hooks/use-available-plugins";
import { PackUninstallConfirm } from "./pack-uninstall-confirm";
import { useUninstallPack } from "./use-uninstall-pack";
import { usePackInstallations } from "../../state/hooks/use-pack-installations";
import { useInstallPlugin } from "../../state/hooks/use-install-plugin";
import { useUpdatePlugin } from "../../state/hooks/use-update-plugin";
import {
  useInstalledPlugins,
  usePluginDisplayName,
} from "../../state/hooks/use-installed-plugins";
import { packMemberLabel, packTitle } from "./pack-members";
import { usePluginImport } from "../../state/hooks/use-plugin-import";
import { usePluginRegistrySync } from "../../state/hooks/use-plugin-registry-sync";
import { useMarketplaceSyncStore } from "../../state/stores/marketplace-sync-store";
import { PluginLogo } from "./plugin-logo";
import { pluginOriginDisplay } from "./origin-display";
import { OriginTag } from "./origin-tag";
import { OverflowText } from "../../components/overflow-text";
import { PluginSourcesManager } from "./plugin-sources-manager";
import type { InstalledPluginFilter } from "./filter-discovered-plugins";
import { PluginManager } from "./plugin-manager";
import { PluginReadmeView } from "./plugin-readme-view";
import { PluginConfigurationEditor } from "./plugin-configuration-editor";
import type { PluginConfigurationNavigationGuard } from "./plugin-configuration-editor";
import { PluginDownloadProgress } from "./plugin-download-progress";
import {
  documentsUndelivered,
  packSkippedMemberIds,
  showPluginInstallOutcome,
  type MarketplaceImportTrigger,
  workflowDocumentSummary,
} from "./plugin-install-feedback";
import {
  HookExecutionConfirm,
  type HookExecutionAction,
} from "./hook-execution-confirm";
import { useUiStore } from "../../state/stores/ui-store";
import {
  type WorkflowDependency,
  type WorkflowDependencyFix,
} from "../workflow-editor/workflow-transfer";
import {
  WorkflowImportReportDialog,
  type WorkflowImportReportInput,
} from "./workflow-import-report-dialog";
import {
  importedArchiveName,
  marketplaceWorkflowReportInput,
} from "./workflow-import-report";

/** The registry kind order shown in the marketplace, mirroring the contracts docs. */
const MARKETPLACE_KIND_ORDER = [
  "agent",
  "workbench",
  "webview",
  "skill",
  "mcp",
  "hook",
];

/** Readable marketplace section labels for the known plugin kinds. */
const MARKETPLACE_KIND_LABELS: Record<string, string> = {
  agent: "Agent",
  workbench: "Workbench",
  webview: "Webview",
  skill: "Skill",
  mcp: "MCP",
  hook: "Hook",
  workflow: "Workflow",
  pack: "Pack",
};

/** The manager opens on the complete installed list; navigation replaces this with a target. */
const EMPTY_PACKS: readonly PackInstallationStatus[] = [];
const EMPTY_MANAGER_FILTER: InstalledPluginFilter = {
  kind: "search",
  text: "",
};

type PluginsSettingsProps = {
  onNavigationGuardChange?: (
    guard: PluginConfigurationNavigationGuard | null,
  ) => void;
  detailPluginId?: string | null;
  onDetailClose?: () => void;
};

type PluginSection = "market" | "installed" | "sources";

function PluginTabs({
  section,
  installedCount,
}: {
  section: PluginSection;
  installedCount: number | undefined;
}) {
  const { t } = useTranslation();
  const viewportRef = useRef<HTMLDivElement>(null);

  useLayoutEffect(() => {
    const viewport = viewportRef.current;
    const list = viewport?.querySelector<HTMLElement>('[role="tablist"]');
    if (!viewport || !list) return;

    // Scroll only this strip. scrollIntoView can also move the settings dialog.
    const reveal = () => {
      const tab = list.querySelector<HTMLElement>('[aria-selected="true"]');
      if (!tab || viewport.scrollWidth <= viewport.clientWidth) return;
      const bounds = viewport.getBoundingClientRect();
      const target = tab.getBoundingClientRect();
      // Center the selection to keep adjacent tabs reachable by mouse.
      viewport.scrollLeft +=
        target.left - bounds.left + (target.width - bounds.width) / 2;
    };

    reveal();
    // The installed count, locale or text size can change after selection.
    const observer = new ResizeObserver(reveal);
    observer.observe(viewport);
    observer.observe(list);
    return () => observer.disconnect();
  }, [section]);

  return (
    <div
      ref={viewportRef}
      className="@container mx-5 min-w-0 shrink-0 overflow-x-auto border-b px-1 pt-5 sm:ml-[min(2rem,32px)] sm:mr-8 sm:pt-6"
    >
      <TabsList
        variant="line"
        activateOnFocus
        aria-label={t("settings.plugins.title")}
        className="gap-1 p-0 pb-1 group-data-horizontal/tabs:h-10 @min-[22rem]:gap-3 @max-[22rem]:[&_svg]:hidden"
      >
        <TabsTrigger value="market">
          <IconBuildingStore aria-hidden="true" />
          {t("settings.plugins.marketplace")}
        </TabsTrigger>
        <TabsTrigger value="installed" autoFocus={section === "installed"}>
          <IconPuzzle aria-hidden="true" />
          {t("settings.plugins.installed")}
          {installedCount !== undefined && (
            <span
              aria-hidden="true"
              className="rounded-md bg-foreground/10 px-1.5 text-xs tabular-nums text-foreground"
            >
              {installedCount}
            </span>
          )}
        </TabsTrigger>
        <TabsTrigger value="sources">
          <IconDatabase aria-hidden="true" />
          {t("settings.plugins.sources")}
        </TabsTrigger>
      </TabsList>
    </div>
  );
}

/** Keep unread reports across category switches without keeping the marketplace mounted. */
export function PluginsSettings({
  active = true,
  ...props
}: PluginsSettingsProps & { active?: boolean }) {
  // Independent installs can settle while a previous report is still being read.
  const [reports, setReports] = useState<WorkflowImportReportInput[]>([]);
  const importReport = reports[0] ?? null;
  const enqueueReport = (report: WorkflowImportReportInput) =>
    setReports((current) => [...current, report]);
  const dismissReport = () =>
    setReports((current) =>
      current[0] === importReport ? current.slice(1) : current,
    );
  return active ? (
    <PluginsPane
      {...props}
      importReport={importReport}
      enqueueReport={enqueueReport}
      dismissReport={dismissReport}
    />
  ) : null;
}

/**
 * The plugin marketplace pane backed by the registry contract: the browse grid reads the
 * cached registry index, installs and lifecycle changes go through the backend commands,
 * and the installed-plugin manager drives the durable lifecycle surface.
 */
function PluginsPane({
  importReport,
  enqueueReport,
  dismissReport,
  onNavigationGuardChange,
  detailPluginId = null,
  onDetailClose,
}: PluginsSettingsProps & {
  importReport: WorkflowImportReportInput | null;
  enqueueReport: (report: WorkflowImportReportInput) => void;
  dismissReport: () => void;
}) {
  const { t } = useTranslation();
  const showContractError = useContractErrorToast();
  // Another surface may deep-link here (e.g. a workflow dependency to install or
  // configure). Adopt the request once so later visits start from the default view.
  const [initialRequest] = useState(
    () => useUiStore.getState().pluginSettingsRequest,
  );
  const clearPluginSettingsRequest = useUiStore(
    (state) => state.clearPluginSettingsRequest,
  );
  useEffect(() => {
    clearPluginSettingsRequest();
  }, [clearPluginSettingsRequest]);
  const [query, setQuery] = useState(
    initialRequest?.kind === "marketplaceSearch" ? initialRequest.query : "",
  );
  const [section, setSection] = useState<PluginSection>(
    initialRequest?.kind === "manage" || initialRequest?.kind === "configure"
      ? "installed"
      : "market",
  );
  const [managerFilter, setManagerFilter] =
    useState<InstalledPluginFilter>(EMPTY_MANAGER_FILTER);
  const [configurationPlugin, setConfigurationPlugin] = useState<{
    id: string;
    displayName: string;
  } | null>(
    initialRequest?.kind === "configure"
      ? {
          id: initialRequest.pluginId,
          displayName: initialRequest.displayName,
        }
      : null,
  );
  const [selecting, setSelecting] = useState(false);
  const [readmePluginId, setReadmePluginId] = useState<string | null>(null);
  const openSettingsAt = useUiStore((state) => state.openSettingsAt);
  const [uninstallingPack, setUninstallingPack] = useState<string | null>(null);
  const packInstallations = usePackInstallations();
  const uninstallMembers =
    packInstallations.data
      ?.find((pack) => pack.packId === uninstallingPack)
      ?.members.map((member) => member.memberId) ?? [];
  const uninstallConflict = usePluginOperationConflict(
    uninstallingPack ?? "",
    uninstallMembers,
  );
  const uninstallPackMutation = useUninstallPack((packId) => {
    setUninstallingPack((current) => (current === packId ? null : current));
  });
  const platform = usePlatform();
  const available = useAvailablePlugins();
  const installed = useInstalledPlugins();
  const sync = usePluginRegistrySync();
  const importPlugin = usePluginImport();
  // The host admits one rebuild at a time and discards the rest, so a click made while its own
  // refresh is running would be dropped rather than served. The action stands down instead.
  // `sync.isPending` covers the user's own sync and, unlike the mutation, survives this page
  // being left and reopened mid-sync.
  const hostRefreshing = useMarketplaceSyncStore(
    (state) => state.hostRefreshing,
  );
  const syncing = sync.isPending || hostRefreshing;

  const installedById = useMemo(() => {
    const byId = new Map<string, InstalledPlugin>();
    for (const plugin of installed.data ?? []) byId.set(plugin.id, plugin);
    return byId;
  }, [installed.data]);

  const packsById = useMemo(
    () => new Map(packInstallations.data?.map((pack) => [pack.packId, pack])),
    [packInstallations.data],
  );

  function retryStatus(plugin: AvailablePlugin) {
    void (plugin.kind === "pack" ? packInstallations : installed).refetch({
      cancelRefetch: false,
    });
  }

  // Only pack members have installed directories. The pack itself lives in the journal.
  function installStatusFor(plugin: AvailablePlugin): InstallStatus | null {
    const isPack = plugin.kind === "pack";
    const query = isPack ? packInstallations : installed;
    // A failed post-install refresh may still expose a cached empty list.
    if (query.isError) return "unavailable";
    if (query.data === undefined) return "checking";
    if (!isPack) return null;
    const pack = packsById.get(plugin.id);
    if (!pack || pack.sourceUrl !== plugin.sourceUrl) return null;
    // Pack updates install only the additions admitted by the backend preflight.
    if (!available.isError && plugin.updateStatus === "update_available")
      return "additions";
    // The registry includes Agent-specific members skipped by this host's preflight.
    // Only the reconciled journal can say whether an installed member is missing.
    if (
      !pack.members.length ||
      pack.members.some(
        (member) =>
          member.state.state !== "expected_and_present" &&
          member.state.state !== "version_changed",
      )
    )
      return "attention";
    return "recorded";
  }

  const availableById = useMemo(() => {
    const byId = new Map<string, AvailablePlugin>();
    for (const plugin of available.data?.plugins ?? [])
      byId.set(plugin.id, plugin);
    return byId;
  }, [available.data]);

  const needle = query.trim().toLowerCase();
  const [category, setCategory] = useState<string | null>(null);
  const visiblePlugins = useMemo(
    () =>
      (available.data?.plugins ?? []).filter(
        (plugin) =>
          !needle ||
          [
            plugin.title,
            plugin.name,
            plugin.kind,
            plugin.namespace,
            plugin.sourceUrl,
            plugin.description,
            plugin.id,
          ].some((value) => value.toLowerCase().includes(needle)),
      ),
    [available.data, needle],
  );

  const groupedPlugins = useMemo(() => {
    const byKind = new Map<string, AvailablePlugin[]>();
    for (const plugin of visiblePlugins) {
      const group = byKind.get(plugin.kind) ?? [];
      group.push(plugin);
      byKind.set(plugin.kind, group);
    }
    return [...byKind.entries()].sort(([left], [right]) => {
      const leftRank = MARKETPLACE_KIND_ORDER.indexOf(left);
      const rightRank = MARKETPLACE_KIND_ORDER.indexOf(right);
      const leftIndex =
        leftRank === -1 ? MARKETPLACE_KIND_ORDER.length : leftRank;
      const rightIndex =
        rightRank === -1 ? MARKETPLACE_KIND_ORDER.length : rightRank;
      return leftIndex - rightIndex || left.localeCompare(right);
    });
  }, [visiblePlugins]);

  const [searchCategory, setSearchCategory] = useState<string | null>(null);
  const selected = needle ? searchCategory : category;
  const activeKind =
    groupedPlugins.length >= 3 &&
    groupedPlugins.some(([kind]) => kind === selected)
      ? selected
      : null;
  const groups = activeKind
    ? groupedPlugins.filter(([kind]) => kind === activeKind)
    : groupedPlugins;
  const scope = activeKind ? JSON.stringify([activeKind, needle]) : needle;
  const navigation = useCatalogNavigation(scope);
  const contentRef = useCatalogScroll(scope);
  const updatedAt = available.data?.updatedAt;
  // The host keeps serving the listings a source published before its refresh failed, so the
  // page states which sources those stale listings come from instead of presenting them as fresh.
  // The wording is built here rather than in JSX because the failure description is a transport
  // diagnostic the UI only relays.
  const syncFailures = (available.data?.failedSources ?? []).map((failure) => ({
    url: failure.url,
    label: t("settings.plugins.syncFailures.entry", {
      url: failure.url,
      message: failure.message,
    }),
  }));
  const lastSynced =
    updatedAt === undefined || updatedAt === 0n
      ? t("settings.plugins.neverSynced")
      : t("settings.plugins.lastSynced", {
          time: new Date(Number(updatedAt) * 1000).toLocaleString(),
        });

  /**
   * Resolves one dependency of an imported workflow without leaving this pane.
   *
   * The report is a nested dialog of the plugin manager, so the shared Settings deep link would
   * only be adopted by the next mount of this pane. The manager already holds every destination
   * the report links to, so it moves its own view instead.
   */
  const resolveImportDependency = (
    dependency: WorkflowDependency,
    fix: WorkflowDependencyFix,
  ) => {
    switch (fix) {
      case "install":
        // Missing MCPs and Skills are installed from the marketplace, which is this pane's list.
        setConfigurationPlugin(null);
        setSection("market");
        setCategory(null);
        setSearchCategory(null);
        setQuery(
          dependency.kind === "skill"
            ? workflowSkillInstallQuery(dependency.id)
            : dependency.id,
        );
        return;
      case "configureMcp":
        setSection("installed");
        setConfigurationPlugin({
          id: dependency.id,
          displayName: dependency.label,
        });
        return;
      case "manageMcp":
        setConfigurationPlugin(null);
        setManagerFilter({ kind: "locate", pluginId: dependency.id });
        setSection("installed");
        return;
      case "importSkill":
      case "reviewSkill":
        openSettingsAt("skills");
        return;
    }
  };

  /** Navigates from an unresolved workflow entry directly to the owning installed plugin card. */
  const openInstalledPlugin = (pluginId: string) => {
    setConfigurationPlugin(null);
    setManagerFilter({ kind: "locate", pluginId });
    setSection("installed");
  };

  const resolveReportDependency = (
    dependency: WorkflowDependency,
    fix: WorkflowDependencyFix,
  ) => {
    dismissReport();
    resolveImportDependency(dependency, fix);
  };
  const openReportPlugin = (pluginId: string) => {
    dismissReport();
    openInstalledPlugin(pluginId);
  };

  // When an external jump targets a plugin absent from the marketplace catalog (hidden pack
  // member, locally imported package, or removed-source plugin), hand it over to the ordinary
  // installed-manager state once both queries settle so every manager action (search, configure,
  // import, in-place uninstall) behaves identically to opening the manager directly.
  const detailResolved =
    detailPluginId !== null &&
    !available.isPending &&
    !installed.isPending &&
    !available.isFetching &&
    !installed.isFetching;
  const detailInstalledFallbackId =
    detailResolved &&
    !availableById.has(detailPluginId) &&
    installedById.has(detailPluginId)
      ? detailPluginId
      : null;
  const detailMissingId =
    detailResolved &&
    !availableById.has(detailPluginId) &&
    !installedById.has(detailPluginId) &&
    !available.isError &&
    !installed.isError
      ? detailPluginId
      : null;

  const [handedOffDetailPluginId, setHandedOffDetailPluginId] = useState<
    string | null
  >(null);
  if (
    detailInstalledFallbackId !== null &&
    handedOffDetailPluginId !== detailInstalledFallbackId
  ) {
    setHandedOffDetailPluginId(detailInstalledFallbackId);
    openInstalledPlugin(detailInstalledFallbackId);
  }
  if (detailPluginId === null && handedOffDetailPluginId !== null) {
    setHandedOffDetailPluginId(null);
  }

  // Remembers which `detailPluginId` was already resolved (either opened or reported missing) so
  // uninstalling or delisting a previously opened plugin does not falsely toast "not found", and
  // missing `onDetailClose` callbacks cannot trigger duplicate toasts.
  const resolvedDetailPluginIdRef = useRef<string | null>(null);
  useEffect(() => {
    if (detailPluginId === null) {
      resolvedDetailPluginIdRef.current = null;
      return;
    }
    if (handedOffDetailPluginId === detailPluginId) {
      resolvedDetailPluginIdRef.current = detailPluginId;
      onDetailClose?.();
      return;
    }
    if (
      availableById.has(detailPluginId) ||
      installedById.has(detailPluginId)
    ) {
      resolvedDetailPluginIdRef.current = detailPluginId;
      return;
    }
    if (detailMissingId === null) {
      return;
    }
    if (resolvedDetailPluginIdRef.current !== detailMissingId) {
      resolvedDetailPluginIdRef.current = detailMissingId;
      toast.info(t("settings.plugins.sourcePluginNotFound"));
    }
    onDetailClose?.();
  }, [
    availableById,
    detailMissingId,
    detailPluginId,
    handedOffDetailPluginId,
    installedById,
    onDetailClose,
    t,
  ]);

  const handleImport = async () => {
    setSelecting(true);
    try {
      const path = await platform.selectPath({ kind: "file" });
      if (path === null) return;
      importPlugin.mutate(
        { path },
        {
          onSuccess: (response) => {
            // A package that carried workflow documents gets a result surface of its own: the
            // documents are installed whatever their plugin readiness is, so the dialog reports
            // what arrived and which references are still missing. Every other kind keeps the
            // plain success toast its callers already match against.
            showPluginInstallOutcome(
              response.outcome,
              t,
              "settings.plugins.importSuccess",
            );
            if (response.workflows.length > 0) {
              enqueueReport({
                fileName: importedArchiveName(path),
                outcomes: response.workflows,
              });
            }
          },
          onError: (cause) =>
            showContractError(cause, t("settings.plugins.importFailed")),
        },
      );
    } catch (error) {
      // Surface the picker failure through the toast instead of the console: app-shell tests
      // run under a clean-stderr gate, so a console write here would fail the whole suite.
      toast.error(t("settings.plugins.pathSelectionError"), {
        description: error instanceof Error ? error.message : String(error),
      });
    } finally {
      setSelecting(false);
    }
  };

  // A withdrawn listing must not reopen its detail if a later sync restores it.
  if (
    readmePluginId !== null &&
    available.data !== undefined &&
    !availableById.has(readmePluginId)
  ) {
    setReadmePluginId(null);
  }

  const detailPlugin =
    (detailPluginId === null ? undefined : availableById.get(detailPluginId)) ??
    (readmePluginId === null ? undefined : availableById.get(readmePluginId));

  if (detailPlugin !== null && detailPlugin !== undefined) {
    return (
      <PluginsScroll>
        <PluginReadmeView
          key={detailPlugin.id}
          plugin={detailPlugin}
          installed={installedById.get(detailPlugin.id)}
          installStatus={installStatusFor(detailPlugin)}
          onRetryStatus={() => retryStatus(detailPlugin)}
          onBack={() => {
            setReadmePluginId(null);
            onDetailClose?.();
          }}
          onWorkflowReport={enqueueReport}
        />
        {importReport !== null && (
          <WorkflowImportReportDialog
            input={importReport}
            onClose={dismissReport}
            onResolve={(dependency, fix) => {
              // The marketplace list owns every destination the report links to, so the detail view
              // steps aside before the list moves to the requested plugin or configuration.
              setReadmePluginId(null);
              onDetailClose?.();
              resolveReportDependency(dependency, fix);
            }}
            onOpenInstalledPlugin={(memberPluginId) => {
              setReadmePluginId(null);
              onDetailClose?.();
              openReportPlugin(memberPluginId);
            }}
          />
        )}
      </PluginsScroll>
    );
  }

  if (configurationPlugin !== null) {
    return (
      <PluginsScroll>
        <PluginConfigurationEditor
          requiresRestart={
            installedById.get(configurationPlugin.id)?.kind === "skill"
          }
          pluginId={configurationPlugin.id}
          displayName={configurationPlugin.displayName}
          onBack={() => {
            setConfigurationPlugin(null);
            setManagerFilter((filter) =>
              filter.kind === "locate" ? EMPTY_MANAGER_FILTER : filter,
            );
          }}
          onNavigationGuardChange={onNavigationGuardChange}
        />
      </PluginsScroll>
    );
  }

  const marketplace = (
    <>
      <header className="shrink-0 border-b border-border px-5 py-4 sm:px-[min(2rem,32px)]">
        <div className="space-y-3">
          <div className="flex flex-wrap items-center gap-3">
            <CatalogSearch
              wide
              label={t("settings.plugins.search")}
              value={query}
              onChange={(value) => {
                setSearchCategory(null);
                setQuery(value);
              }}
            />
            <Button
              variant="ghost"
              size="sm"
              className="h-auto min-h-8 max-w-full min-w-32 shrink-0 whitespace-normal"
              disabled={syncing}
              onClick={() =>
                sync.mutate(undefined, {
                  onError: (cause) => {
                    showContractError(cause, t("settings.plugins.syncFailed"));
                  },
                  // A sync that refreshed nothing still answers with the listings it kept, so a
                  // plain success toast would hide the fact that part of the catalog is stale.
                  onSuccess: (response) => {
                    if (response.failedSources.length === 0) return;
                    toast.warning(
                      t("settings.plugins.syncFailures.title", {
                        count: response.failedSources.length,
                      }),
                      {
                        description: response.failedSources
                          .map((failure) => failure.url)
                          .join(" "),
                      },
                    );
                  },
                })
              }
              aria-label={t("settings.plugins.syncMarketplace")}
            >
              {syncing ? (
                <IconLoader2 className="animate-spin" />
              ) : (
                <IconRefresh />
              )}
              <span className="hidden sm:inline">
                {syncing
                  ? t("settings.plugins.syncingMarketplace")
                  : t("settings.plugins.syncMarketplace")}
              </span>
            </Button>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2">
            {groupedPlugins.length >= 3 && (
              <div className="flex flex-wrap gap-1">
                {[null, ...groupedPlugins.map(([kind]) => kind)].map((kind) => {
                  const label = kind
                    ? (MARKETPLACE_KIND_LABELS[kind] ?? kind)
                    : t("settings.catalog.all");
                  return (
                    <button
                      key={kind ?? "all"}
                      type="button"
                      aria-label={
                        kind ? t("settings.catalog.filter", { label }) : label
                      }
                      aria-pressed={activeKind === kind}
                      onClick={() =>
                        needle ? setSearchCategory(kind) : setCategory(kind)
                      }
                      className="rounded-lg px-2.5 py-1 text-xs font-medium text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring aria-pressed:bg-foreground aria-pressed:text-background"
                    >
                      {label}
                    </button>
                  );
                })}
              </div>
            )}
            <span className="text-xs text-muted-foreground">{lastSynced}</span>
          </div>
        </div>
      </header>
      <ScrollArea className="min-h-0 flex-1">
        <div
          ref={contentRef}
          className="space-y-5 px-5 pt-2 pb-12 sm:px-[min(2rem,32px)]"
        >
          {syncFailures.length > 0 && (
            <Alert>
              <IconAlertTriangle />
              <AlertTitle>
                {t("settings.plugins.syncFailures.title", {
                  count: syncFailures.length,
                })}
              </AlertTitle>
              <AlertDescription>
                <p>{t("settings.plugins.syncFailures.description")}</p>
                <ul className="mt-1 space-y-0.5">
                  {syncFailures.map((failure) => (
                    <li key={failure.url} className="break-all">
                      {failure.label}
                    </li>
                  ))}
                </ul>
              </AlertDescription>
            </Alert>
          )}

          {available.isError && (
            <p role="alert">{t("settings.plugins.marketLoadFailed")}</p>
          )}
          {available.isPending ? (
            <p role="status">{t("settings.plugins.marketLoading")}</p>
          ) : visiblePlugins.length === 0 ? (
            !available.isError && (
              <p className="py-10 text-center text-sm text-muted-foreground">
                {t("settings.plugins.empty")}
              </p>
            )
          ) : (
            <div className="space-y-6">
              {groups.map(([kind, plugins]) => (
                <Catalog
                  key={kind}
                  navigation={navigation(kind)}
                  label={MARKETPLACE_KIND_LABELS[kind] ?? kind}
                  items={plugins}
                  preview={4}
                >
                  {(visible) => (
                    <div className="grid grid-cols-[repeat(auto-fill,minmax(min(100%,18rem),1fr))] gap-3">
                      {visible.map((plugin) => (
                        <AvailablePluginCard
                          key={plugin.id}
                          plugin={plugin}
                          installed={installedById.get(plugin.id)}
                          installStatus={installStatusFor(plugin)}
                          onRetryStatus={() => retryStatus(plugin)}
                          onSelect={(listing) => setReadmePluginId(listing.id)}
                          onWorkflowReport={enqueueReport}
                        />
                      ))}
                    </div>
                  )}
                </Catalog>
              ))}
            </div>
          )}

          {!activeKind && packInstallations.isError && (
            <div className="flex flex-wrap items-center gap-2">
              <p role="alert">{t("settings.plugins.packLoadFailed")}</p>
              <Button
                variant="outline"
                size="sm"
                disabled={packInstallations.isFetching}
                onClick={() =>
                  void packInstallations.refetch({ cancelRefetch: false })
                }
              >
                {t("settings.plugins.retryPackList")}
              </Button>
            </div>
          )}
          {!activeKind && (
            <InstalledPacksSection
              packs={
                packInstallations.isError ? [] : (packInstallations.data ?? [])
              }
              availableById={availableById}
              listingsPending={available.isPending}
              onUninstall={(packId) => setUninstallingPack(packId)}
            />
          )}

          {uninstallingPack !== null && (
            <PackUninstallConfirm
              packId={uninstallingPack}
              open
              onOpenChange={(open) => {
                if (!open) setUninstallingPack(null);
              }}
              onConfirm={(request) => {
                if (
                  usePluginOperationStore
                    .getState()
                    .begin(request.packId, "uninstall", uninstallMembers)
                ) {
                  uninstallPackMutation.mutate(request);
                }
              }}
              submitting={
                uninstallPackMutation.isPending &&
                uninstallPackMutation.variables.packId === uninstallingPack
              }
              busy={uninstallConflict || uninstallPackMutation.isPending}
            />
          )}
        </div>
      </ScrollArea>
      {importReport !== null && (
        // A market install that delivered workflow documents reports them here, with the same
        // per-workflow dependency rows and install shortcuts as the local import.
        <WorkflowImportReportDialog
          input={importReport}
          onClose={dismissReport}
          onResolve={resolveReportDependency}
          onOpenInstalledPlugin={openReportPlugin}
        />
      )}
    </>
  );

  return (
    <Tabs
      value={section}
      className="min-h-0 flex-1 gap-0"
      onValueChange={(next) => {
        if (next === "market" || next === "installed" || next === "sources")
          setSection(next);
      }}
    >
      <PluginTabs section={section} installedCount={installed.data?.length} />
      <TabsContent
        value="market"
        hidden={section !== "market"}
        className="flex min-h-0 flex-col hidden:hidden"
      >
        {section === "market" && marketplace}
      </TabsContent>
      <TabsContent
        value="installed"
        hidden={section !== "installed"}
        className="flex min-h-0 flex-col hidden:hidden"
      >
        <ScrollArea className="min-h-0 flex-1">
          <div className="px-5 pt-2 pb-4 sm:px-[min(2rem,32px)]">
            <PluginManager
              plugins={installed.data ?? []}
              directoryStatus={installed.status}
              filter={managerFilter}
              onFilterChange={setManagerFilter}
              availableById={availableById}
              packs={packInstallations.data ?? EMPTY_PACKS}
              onImport={() => void handleImport()}
              importing={importPlugin.isPending || selecting}
              onConfigure={(plugin) =>
                setConfigurationPlugin({
                  id: plugin.id,
                  displayName: plugin.displayName,
                })
              }
              onResolveDependency={resolveImportDependency}
            />
            {/* The report belongs to the manager step that started the import, so it is composed
            beside the list and closes with it rather than outliving the surface it came from. */}
            {importReport !== null && (
              <WorkflowImportReportDialog
                input={importReport}
                onClose={dismissReport}
                onResolve={resolveReportDependency}
                onOpenInstalledPlugin={openReportPlugin}
              />
            )}
          </div>
        </ScrollArea>
      </TabsContent>
      <TabsContent
        value="sources"
        hidden={section !== "sources"}
        className="flex min-h-0 flex-col hidden:hidden"
      >
        <ScrollArea className="min-h-0 flex-1">
          <div className="px-5 py-4 sm:px-[min(2rem,32px)]">
            <PluginSourcesManager />
          </div>
        </ScrollArea>
      </TabsContent>
    </Tabs>
  );
}

/** Scrolls a plugin subview inside the fixed-height settings pane. */
function PluginsScroll({ children }: { children: ReactNode }) {
  return (
    <ScrollArea className="min-h-0 flex-1">
      <div className="p-5 pb-12 sm:p-8 sm:pb-12">{children}</div>
    </ScrollArea>
  );
}

/**
 * The installed-packs presentation is sourced from the ownership journal plus its
 * reconciliation — packs are never faked into the installed-plugin directory (extension-pack
 * decision D7 / D3-A).
 */
function InstalledPacksSection({
  packs,
  availableById,
  listingsPending,
  onUninstall,
}: {
  packs: PackInstallationStatus[];
  availableById: Map<string, AvailablePlugin>;
  /** Until listings load, a pack without one is not yet known to be delisted. */
  listingsPending: boolean;
  onUninstall: (packId: string) => void;
}) {
  const { t } = useTranslation();
  const pluginDisplayName = usePluginDisplayName(packs.length > 0);
  const activities = usePluginOperationStore((state) => state.activities);
  const navigation = useCatalogNavigation();
  if (packs.length === 0) return null;

  return (
    <Catalog
      navigation={navigation()}
      label={t("settings.plugins.packsSection")}
      items={packs}
      preview={4}
    >
      {(visible) => (
        <div className="space-y-3">
          {visible.map((pack) => {
            const listing = availableById.get(pack.packId);
            // Keep reconciliation warnings visible without requiring a disclosure.
            const foldMembers =
              pack.members.length > 6 &&
              pack.members.every(
                (member) => member.state.state === "expected_and_present",
              );
            return (
              <div
                key={pack.packId}
                data-catalog-item
                tabIndex={-1}
                className="rounded-lg border border-border p-3"
              >
                <div className="flex items-center gap-2">
                  <div className="min-w-0 flex-1">
                    <OverflowText
                      text={packTitle(pack.packId, availableById)}
                      className="text-sm font-medium"
                    />
                    {listing !== undefined ? (
                      <div className="mt-0.5 flex min-w-0">
                        <OriginTag
                          origin={pluginOriginDisplay(
                            listing.origin,
                            listing.title,
                          )}
                        />
                      </div>
                    ) : (
                      // Only the listing carries a marketplace label. Once it is gone, the journaled
                      // address is all that separates two packs sharing an identifier.
                      !listingsPending && (
                        <OverflowText
                          text={pack.sourceUrl}
                          className="mt-0.5 text-xs text-muted-foreground"
                        />
                      )
                    )}
                  </div>
                  {!foldMembers && (
                    <span className="shrink-0 text-xs text-muted-foreground">
                      {t("settings.plugins.packMembersCount", {
                        count: pack.members.length,
                      })}
                    </span>
                  )}
                  <Button
                    variant="outline"
                    size="sm"
                    className="shrink-0 text-destructive hover:bg-destructive/10 hover:text-destructive"
                    disabled={operationConflicts(activities, [
                      pack.packId,
                      ...pack.members.map((member) => member.memberId),
                    ])}
                    onClick={() => onUninstall(pack.packId)}
                  >
                    <IconTrash aria-hidden="true" />
                    {t("settings.plugins.packUninstall")}
                  </Button>
                </div>
                <PackMembers count={pack.members.length} fold={foldMembers}>
                  {pack.members.map((member) => (
                    <li
                      key={member.memberId}
                      className="flex items-center justify-between gap-2 text-xs"
                    >
                      <OverflowText
                        text={[
                          packMemberLabel(member.memberId, pluginDisplayName),
                          ...(member.ownership === "pre_existing"
                            ? [t("settings.plugins.packMemberPreExisting")]
                            : []),
                        ].join(" · ")}
                        className="text-muted-foreground"
                      />
                      {member.ownership === "adopted" && (
                        <Badge variant="secondary">
                          {t("settings.plugins.packMemberAdopted")}
                        </Badge>
                      )}
                      <PackMemberStateBadge
                        state={member.state}
                        versionAtInstall={member.versionAtInstall}
                      />
                    </li>
                  ))}
                </PackMembers>
              </div>
            );
          })}
        </div>
      )}
    </Catalog>
  );
}

function PackMembers({
  count,
  children,
  fold,
}: {
  count: number;
  children: ReactNode;
  fold: boolean;
}) {
  const { t } = useTranslation();
  const members = <ul className="mt-2 space-y-1">{children}</ul>;
  if (!fold) return members;
  return (
    <details className="mt-2">
      <summary className="cursor-pointer rounded-sm text-xs text-muted-foreground hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring">
        {t("settings.plugins.packMembersCount", { count })}
      </summary>
      {members}
    </details>
  );
}

/** Presents one reconciled pack member state as a restrained badge. */
function PackMemberStateBadge({
  state,
  versionAtInstall,
}: {
  state: PackMemberReconciliationState;
  versionAtInstall: string;
}) {
  const { t } = useTranslation();
  const label =
    state.state === "expected_and_present"
      ? t("settings.plugins.packMemberExpected")
      : state.state === "version_changed"
        ? t("settings.plugins.packMemberVersionChanged", {
            version: state.currentVersion,
          })
        : state.state === "resolver_unsupported"
          ? t("settings.plugins.packMemberResolverUnsupported", {
              version: versionAtInstall,
            })
          : state.state === "unreadable"
            ? t("settings.plugins.packMemberUnreadable", {
                version: versionAtInstall,
              })
            : t("settings.plugins.packMemberMissing");
  const destructive =
    state.state === "missing" || state.state === "version_changed";
  return (
    <Badge variant={destructive ? "destructive" : "secondary"}>{label}</Badge>
  );
}

/** One marketplace entry presented as a compact card with its brand, title, source, and summary. */
function AvailablePluginCard({
  plugin,
  installed,
  installStatus,
  onRetryStatus,
  onSelect,
  onWorkflowReport,
}: {
  plugin: AvailablePlugin;
  installed: InstalledPlugin | undefined;
  installStatus: InstallStatus | null;
  onRetryStatus: () => void;
  onSelect: (plugin: AvailablePlugin) => void;
  /** Opens the import report when the package delivered workflow documents. */
  onWorkflowReport: (input: WorkflowImportReportInput) => void;
}) {
  const { t } = useTranslation();
  const showContractError = useContractErrorToast();
  const members = packOperationIds(plugin.id, plugin.packMembers ?? []);
  const conflictingOperation = usePluginOperationConflict(plugin.id, members);
  const install = useInstallPlugin(plugin.id, members);
  const update = useUpdatePlugin(plugin.id);
  const hasUpdate = plugin.updateStatus === "update_available";
  const incompatible = plugin.compatibility === "incompatible";
  const isHook = plugin.kind === "hook";
  const [confirmAction, setConfirmAction] =
    useState<HookExecutionAction | null>(null);

  const failInstall = (cause: unknown) => {
    showContractError(cause, t("settings.plugins.installFailed"));
  };
  const succeedInstall = (response: InstallPluginResponse) => {
    showPluginInstallOutcome(
      response.outcome,
      t,
      "settings.plugins.installSuccess",
      response.workflows,
      "install",
    );
    reportWorkflowDocuments(
      response.pluginId,
      response.workflows,
      "install",
      packSkippedMemberIds(response.outcome),
    );
  };
  /**
   * Opens the same dependency report the local import shows when a market install or upgrade
   * delivered documents, so both entries answer "can these workflows run here?".
   *
   * The trigger decides which skips are news: an install or a retry reports every conflict it hit,
   * while an upgrade only opens the report for a conflict it is reporting for the first time and
   * keeps a known conflict in its neutral summary.
   */
  const reportWorkflowDocuments = (
    pluginId: string,
    workflows: readonly MarketplaceWorkflowOutcome[],
    trigger: MarketplaceImportTrigger,
    skippedMemberIds?: ReadonlySet<string>,
  ) => {
    const report = marketplaceWorkflowReportInput(
      pluginId,
      workflows,
      trigger,
      skippedMemberIds,
    );
    if (report !== null) onWorkflowReport(report);
  };
  const failUpdate = (cause: unknown) => {
    showContractError(cause, t("settings.plugins.updateFailed"));
  };
  /**
   * Reports an upgrade that delivered document outcomes.
   *
   * An upgrade of any other kind keeps its previous silent success: the only news an upgrade can
   * bring is a workflow document that arrived, was skipped, or failed to import.
   */
  const succeedUpdate = (response: UpdatePluginResponse) => {
    if (response.workflows.length === 0) return;
    if (documentsUndelivered(response.workflows, "update")) {
      toast.warning(t("settings.plugins.updateSuccessDocumentsNotImported"), {
        description: workflowDocumentSummary(response.workflows, t, "update"),
      });
    } else {
      toast.success(t("settings.plugins.updateSuccess"), {
        description: workflowDocumentSummary(response.workflows, t, "update"),
      });
    }
    reportWorkflowDocuments(response.pluginId, response.workflows, "update");
  };
  /** Asks for the Hook execution disclosure before the one action that would run a program. */
  const start = (action: HookExecutionAction) => {
    if (isHook) {
      setConfirmAction(action);
      return;
    }
    execute(action, false);
  };
  // A card can unmount during search or collapse. Promise handlers still deliver
  // the outcome to the pane even when its mutation observer has gone away.
  const execute = (
    action: HookExecutionAction,
    hookExecutionAcknowledged: boolean,
  ) => {
    if (action === "install") {
      void install
        .mutateAsync({ hookExecutionAcknowledged })
        .then(succeedInstall, failInstall);
    } else {
      void update
        .mutateAsync({ hookExecutionAcknowledged })
        .then(succeedUpdate, failUpdate);
    }
  };
  const confirm = (action: HookExecutionAction) => {
    setConfirmAction(null);
    execute(action, true);
  };

  return (
    <>
      <div
        role="button"
        data-catalog-item
        tabIndex={0}
        aria-label={t("settings.plugins.viewReadme", {
          title: plugin.title || plugin.name,
        })}
        aria-describedby={`marketplace-origin-${plugin.id}`}
        onClick={() => onSelect(plugin)}
        onKeyDown={(event) => {
          // Nested install, reinstall and update buttons own their keyboard activation.
          if (event.target !== event.currentTarget) return;
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            // A held expansion key can repeat on the newly focused card.
            if (!event.repeat) onSelect(plugin);
          }
        }}
        className="flex cursor-pointer items-center gap-3 rounded-lg border border-border p-3 outline-none transition-colors hover:bg-accent/50 focus-visible:ring-2 focus-visible:ring-ring"
      >
        <PluginLogo logo={plugin.logo} />
        <span className="min-w-0 flex-1">
          <OverflowText
            text={plugin.title || plugin.name}
            className="text-sm font-medium"
          />
          {/* Two sources may publish look-alike cards; the origin tells them apart (ADR 20260831 D6). */}
          <span
            id={`marketplace-origin-${plugin.id}`}
            className="mt-0.5 flex min-w-0 flex-col items-start"
          >
            <OriginTag
              origin={pluginOriginDisplay(
                plugin.origin,
                plugin.title || plugin.name,
              )}
            />
            {installed && plugin.updateStatus === "local_newer" && (
              <span className="text-xs wrap-anywhere text-muted-foreground">
                {t("settings.plugins.localNewer", {
                  installed: installed.version,
                  market: plugin.version,
                })}
              </span>
            )}
          </span>
          {plugin.description !== "" && (
            <OverflowText
              text={plugin.description}
              className="mt-0.5 text-xs text-muted-foreground"
            />
          )}
          {plugin.packMembers !== null && plugin.packMembers !== undefined && (
            <OverflowText
              text={`${t("settings.plugins.packMembersCount", {
                count: plugin.packMembers.length,
              })}: ${plugin.packMembers.join(", ")}`}
              className="mt-0.5 text-xs text-muted-foreground"
            />
          )}
          {incompatible && (
            <span className="mt-0.5 block text-xs text-muted-foreground">
              {plugin.reason}
            </span>
          )}
        </span>
        <span className="flex shrink-0 items-center">
          {install.isPending ? (
            <Button
              variant="ghost"
              size="icon"
              disabled
              className="shrink-0 disabled:opacity-100"
              aria-label={t(
                installStatus === "additions"
                  ? "settings.plugins.updating"
                  : "settings.plugins.installing",
              )}
            >
              <PluginDownloadProgress
                progress={install.progress}
                label={t("settings.plugins.downloadProgress")}
              />
            </Button>
          ) : update.isPending ? (
            <Button
              variant="ghost"
              size="icon"
              disabled
              className="shrink-0 disabled:opacity-100"
              aria-label={t("settings.plugins.updating")}
            >
              <PluginDownloadProgress
                progress={update.progress}
                label={t("settings.plugins.downloadProgress")}
              >
                <IconArrowBigUpLines className="size-3.5" />
              </PluginDownloadProgress>
            </Button>
          ) : installStatus ? (
            <PluginInstallStatus
              compact
              status={installStatus}
              onRetryStatus={onRetryStatus}
              disabled={incompatible || conflictingOperation}
              onReinstall={() => start("install")}
            />
          ) : installed === undefined ? (
            <Button
              variant="outline"
              size="icon"
              className="shrink-0"
              disabled={incompatible || conflictingOperation}
              aria-label={t("settings.plugins.install")}
              onClick={(event) => {
                event.stopPropagation();
                start("install");
              }}
            >
              <IconDownload />
            </Button>
          ) : hasUpdate ? (
            <Button
              variant="ghost"
              size="icon"
              className="shrink-0"
              disabled={conflictingOperation}
              aria-label={t("settings.plugins.update")}
              onClick={(event) => {
                event.stopPropagation();
                start("update");
              }}
            >
              <IconArrowBigUpLines />
            </Button>
          ) : (
            <Button
              variant="ghost"
              size="icon"
              disabled
              className="shrink-0"
              aria-label={t("settings.plugins.installed")}
            >
              <CompletedInstallIcon
                animate={install.completionId !== null}
                onAnimationComplete={install.consumeCompletion}
              />
            </Button>
          )}
        </span>
      </div>
      {/*
        Sits beside the card rather than inside it: the card is one big button, and React portals
        still bubble their events along the React tree, so a dialog rendered within it would open
        the detail page as soon as the user answered the confirmation.
      */}
      {isHook && (
        <HookExecutionConfirm
          name={plugin.title || plugin.name}
          action={confirmAction ?? "install"}
          open={confirmAction !== null}
          onOpenChange={(open) => setConfirmAction(open ? "install" : null)}
          onConfirm={() => confirm(confirmAction ?? "install")}
          busy={conflictingOperation}
        />
      )}
    </>
  );
}

/** Matches the download ring's footprint and lets a newly installed check spring into place. */
function CompletedInstallIcon({
  animate,
  onAnimationComplete,
}: {
  animate: boolean;
  onAnimationComplete: () => void;
}) {
  return (
    <span
      data-slot="plugin-install-complete"
      data-animated={animate}
      className="relative grid size-6 place-items-center"
    >
      <span
        className={
          animate
            ? "absolute inset-0 rounded-full border-2 border-current animate-in fade-in-0 zoom-in-75 duration-200 motion-reduce:animate-none"
            : "absolute inset-0 rounded-full border-2 border-current"
        }
      />
      <IconCheck
        onAnimationEnd={animate ? onAnimationComplete : undefined}
        className={
          animate
            ? "size-3.5 stroke-[2.5] animate-in fade-in-0 zoom-in-0 delay-100 duration-300 fill-mode-both ease-[cubic-bezier(0.34,1.56,0.64,1)] motion-reduce:animate-none"
            : "size-3.5 stroke-[2.5]"
        }
      />
    </span>
  );
}
