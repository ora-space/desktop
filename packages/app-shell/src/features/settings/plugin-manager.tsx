import { usePluginOperationConflict } from "../../state/stores/plugin-operation-store";
import { useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type {
  AvailablePlugin,
  InstalledPlugin,
  MarketplaceWorkflowOutcome,
  PackInstallationStatus,
  UpdatePluginResponse,
} from "@ora/contracts";
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Badge,
  Breadcrumb,
  BreadcrumbItem,
  BreadcrumbLink,
  BreadcrumbList,
  BreadcrumbPage,
  BreadcrumbSeparator,
  Button,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  Input,
  toast,
} from "@ora/ui";
import {
  IconArrowBigUpLines,
  IconDots,
  IconLoader2,
  IconRefresh,
  IconSearch,
  IconSettingsBolt,
  IconTrash,
  IconUpload,
  IconX,
} from "@tabler/icons-react";
import {
  filterInstalledPlugins,
  type InstalledPluginFilter,
} from "./filter-discovered-plugins";
import { McpHealthRow } from "./mcp-health-row";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import { PluginLogo } from "./plugin-logo";
import { OverflowText } from "../../components/overflow-text";
import { pluginOriginDisplay } from "./origin-display";
import { OriginTag } from "./origin-tag";
import { packTitle, packsProviding } from "./pack-members";
import {
  documentsUndelivered,
  workflowDocumentSummary,
} from "./plugin-install-feedback";
import { marketplaceWorkflowReportInput } from "./workflow-import-report";
import { useWorkflowUninstallImpact } from "./use-workflow-uninstall-impact";
import { WorkflowUninstallImpact } from "./workflow-uninstall-impact";
import { RemovalDialogBody, RemovalDialogContent } from "./removal-dialog-body";
import {
  WorkflowImportReportDialog,
  type WorkflowImportReportInput,
} from "./workflow-import-report-dialog";
import type {
  WorkflowDependency,
  WorkflowDependencyFix,
} from "../workflow-editor/workflow-transfer";
import { useRetryWorkflowImport } from "../../state/hooks/use-retry-workflow-import";
import { usePluginMutations } from "../../state/hooks/use-plugin-mutations";
import { usePluginScan } from "../../state/hooks/use-plugin-scan";
import { useUpdatePlugin } from "../../state/hooks/use-update-plugin";
import { useInitializeHook } from "../../state/hooks/use-initialize-hook";
import { useHookLifecycleReports } from "../../state/hooks/use-hook-lifecycle-reports";
import { PluginDownloadProgress } from "./plugin-download-progress";
import {
  HookExecutionConfirm,
  HookRemovalDisclosure,
} from "./hook-execution-confirm";
import { PluginLogMenuItems } from "./plugin-log-menu";
import { useDeveloperMode } from "../../state/hooks/use-developer-mode";

/** The installed-plugin manager exposes package lifecycle commands without process start/stop. */
export function PluginManager({
  plugins,
  onBack,
  onConfigure,
  onResolveDependency,
  availableById,
  packs = [],
  onImport,
  importing,
  filter,
  onFilterChange,
}: {
  plugins: InstalledPlugin[];
  onBack: () => void;
  onConfigure: (plugin: Pick<InstalledPlugin, "id" | "displayName">) => void;
  /**
   * Resolves a reported workflow dependency inside the hosting settings pane, rather than queuing
   * a Settings deep link that would only be read on a later mount.
   */
  onResolveDependency?: (
    dependency: WorkflowDependency,
    fix: WorkflowDependencyFix,
  ) => void;
  availableById?: ReadonlyMap<string, AvailablePlugin>;
  /** Recorded pack installations, so a plugin a pack brought in can name that pack. */
  packs?: readonly PackInstallationStatus[];
  onImport: () => void;
  importing: boolean;
  /** The settings pane owns the filter so navigation can reveal one exact target plugin. */
  filter: InstalledPluginFilter;
  onFilterChange: (filter: InstalledPluginFilter) => void;
}) {
  const { t } = useTranslation();
  const scan = usePluginScan();
  // Plugin log controls are developer tooling: they only appear once developer mode is on.
  const developerTools = useDeveloperMode().state?.enabled === true;

  const visible = useMemo(
    () => filterInstalledPlugins(plugins, filter),
    [filter, plugins],
  );
  // A located id stays in the box so the user sees why the list is narrowed; the first edit turns
  // it back into an ordinary fuzzy search.
  const searchText = filter.kind === "locate" ? filter.pluginId : filter.text;
  // The clear button leaves together with the text it cleared, which would drop focus to the body;
  // the box is where the next search starts, so it takes the focus back.
  const searchBox = useRef<HTMLInputElement>(null);

  return (
    <div className="space-y-5">
      <Breadcrumb>
        <BreadcrumbList>
          <BreadcrumbItem>
            <BreadcrumbLink render={<button type="button" onClick={onBack} />}>
              {t("settings.plugins.title")}
            </BreadcrumbLink>
          </BreadcrumbItem>
          <BreadcrumbSeparator />
          <BreadcrumbItem>
            <BreadcrumbPage>
              {t("settings.plugins.manageInstalled")}
            </BreadcrumbPage>
          </BreadcrumbItem>
        </BreadcrumbList>
      </Breadcrumb>

      <header>
        <h2 className="text-lg font-semibold">
          {t("settings.plugins.manageInstalled")}
        </h2>
        <p className="mt-1 max-w-2xl text-sm leading-6 text-muted-foreground">
          {t("settings.plugins.manageDescription")}
        </p>
      </header>

      <div className="flex flex-col gap-3 sm:flex-row sm:items-center">
        <Badge
          variant="secondary"
          className="h-7 shrink-0 gap-1.5 rounded-lg px-2.5 text-sm font-medium"
        >
          {t("settings.plugins.installed")}
          <span className="font-normal text-muted-foreground">
            {plugins.length}
          </span>
        </Badge>
        <div className="relative min-w-0 flex-1 sm:max-w-xs sm:ml-auto">
          <IconSearch className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-muted-foreground" />
          <Input
            ref={searchBox}
            value={searchText}
            onChange={(event) =>
              onFilterChange({ kind: "search", text: event.target.value })
            }
            placeholder={t("settings.plugins.search")}
            aria-label={t("settings.plugins.search")}
            className="px-8"
          />
          {searchText !== "" && (
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              className="absolute right-1 top-1/2 -translate-y-1/2"
              aria-label={t("settings.plugins.clearSearch")}
              onClick={() => {
                onFilterChange({ kind: "search", text: "" });
                searchBox.current?.focus();
              }}
            >
              <IconX />
            </Button>
          )}
        </div>
        <Button
          variant="outline"
          size="sm"
          disabled={scan.isPending}
          onClick={() => scan.mutate()}
          aria-label={t("settings.plugins.scanInstalled")}
        >
          {scan.isPending ? (
            <IconLoader2 className="animate-spin" />
          ) : (
            <IconRefresh />
          )}
        </Button>
        <Button
          variant="outline"
          size="sm"
          className="shrink-0"
          disabled={importing}
          onClick={onImport}
          aria-label={t("settings.plugins.import")}
        >
          {importing ? (
            <IconLoader2 className="animate-spin" />
          ) : (
            <IconUpload />
          )}
          <span className="hidden sm:inline">
            {t("settings.plugins.import")}
          </span>
        </Button>
      </div>

      {visible.length === 0 ? (
        <p className="py-10 text-center text-sm text-muted-foreground">
          {plugins.length === 0
            ? t("settings.plugins.noneInstalled")
            : t("settings.plugins.empty")}
        </p>
      ) : (
        <div className="divide-y divide-border border-y border-border">
          {visible.map((plugin) => (
            <InstalledPluginRow
              key={plugin.id}
              plugin={plugin}
              onConfigure={onConfigure}
              onResolveDependency={onResolveDependency}
              available={availableById?.get(plugin.id)}
              packTitles={packsProviding(plugin.id, packs).map((pack) =>
                packTitle(pack.packId, availableById),
              )}
              developerTools={developerTools}
            />
          ))}
        </div>
      )}
    </div>
  );
}

function InstalledPluginRow({
  plugin,
  onConfigure,
  onResolveDependency,
  available,
  packTitles,
  developerTools,
}: {
  plugin: InstalledPlugin;
  onConfigure: (plugin: Pick<InstalledPlugin, "id" | "displayName">) => void;
  onResolveDependency:
    | ((dependency: WorkflowDependency, fix: WorkflowDependencyFix) => void)
    | undefined;
  available: AvailablePlugin | undefined;
  /** Titles of the packs that brought this plugin in. */
  packTitles: string[];
  developerTools: boolean;
}) {
  const { t } = useTranslation();
  const showContractError = useContractErrorToast();
  const update = useUpdatePlugin(plugin.id);
  const mutations = usePluginMutations(
    plugin.id,
    plugin.kind === "agent" ? plugin.id : undefined,
  );
  const isHook = plugin.kind === "hook";
  const initialize = useInitializeHook(plugin.id);
  const retryImport = useRetryWorkflowImport(plugin.id);
  const reports = useHookLifecycleReports(isHook);
  // Only an `init` result answers "is this Hook initialized": a `deinit` result belongs to a
  // removal, and a package reinstalled after one has not run anything in this session yet.
  const lastInit = reports.data?.get(plugin.id);
  const report = lastInit?.phase === "init" ? lastInit : undefined;
  const uninstalling = mutations.uninstall.isPending;
  const conflictingOperation = usePluginOperationConflict(plugin.id);
  const busy =
    conflictingOperation ||
    uninstalling ||
    update.isPending ||
    initialize.isPending ||
    retryImport.isPending;
  const hasUpdate = available?.updateStatus === "update_available";
  const [uninstallOpen, setUninstallOpen] = useState(false);
  const [deleteData, setDeleteData] = useState(true);
  const [confirmOpen, setConfirmOpen] = useState(false);
  const [importReport, setImportReport] =
    useState<WorkflowImportReportInput | null>(null);
  const uninstallImpact = useWorkflowUninstallImpact(
    [plugin.id],
    uninstallOpen &&
      (plugin.kind === "mcp" ||
        plugin.kind === "skill" ||
        plugin.kind === "workflow"),
  );
  const failUpdate = (cause: unknown) => {
    showContractError(cause, t("settings.plugins.updateFailed"));
  };
  /**
   * Reports an upgrade that delivered document outcomes.
   *
   * Every other upgrade keeps its previous silent success: the only news an upgrade of a Workflow
   * package can bring is a document that arrived, was already handled, or failed to import.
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
    // An upgrade that added documents gets the same readiness report an install gets, so a
    // package the user already owns is not the one entry that hides a missing reference.
    const report = marketplaceWorkflowReportInput(
      response.pluginId,
      response.workflows,
      "update",
    );
    if (report !== null) setImportReport(report);
  };
  const failUninstall = (cause: unknown) => {
    showContractError(cause, t("settings.plugins.uninstallFailed"));
  };
  const failInitialize = (cause: unknown) => {
    showContractError(cause, t("settings.plugins.hook.initializeFailed"));
  };
  const failRetryImport = (cause: unknown) => {
    showContractError(cause, t("settings.plugins.retryWorkflowImportFailed"));
  };
  /**
   * Presents one document retry without pretending it is a reinstall.
   *
   * The toast carries the counts for every state the retry reported, and the report dialog opens
   * only when there is a document to read about, so a retry that only skipped handled paths stays
   * a one-line answer.
   */
  const succeedRetryImport = (response: {
    pluginId: string;
    workflows: MarketplaceWorkflowOutcome[];
  }) => {
    const description = workflowDocumentSummary(response.workflows, t, "retry");
    if (description !== "") {
      if (documentsUndelivered(response.workflows, "retry")) {
        toast.warning(
          t("settings.plugins.retryWorkflowImportDocumentsNotImported"),
          { description },
        );
      } else {
        toast.success(t("settings.plugins.retryWorkflowImportDone"), {
          description,
        });
      }
    }
    const report = marketplaceWorkflowReportInput(
      response.pluginId,
      response.workflows,
      "retry",
    );
    if (report !== null) setImportReport(report);
  };
  /**
   * Runs the update the user just authorized.
   *
   * An authorized update re-runs the Hook's `init`, so the confirmation has to be answered before
   * the request leaves; every other kind updates directly, the way it always has.
   */
  const startUpdate = () => {
    if (isHook) {
      setConfirmOpen(true);
      return;
    }
    update.mutate({}, { onError: failUpdate, onSuccess: succeedUpdate });
  };
  const confirmUpdate = () => {
    setConfirmOpen(false);
    update.mutate(
      { hookExecutionAcknowledged: true },
      { onError: failUpdate, onSuccess: succeedUpdate },
    );
  };

  return (
    <>
      <div className="flex items-center gap-3 py-3">
        <PluginLogo logo={plugin.logo} />
        <span className="min-w-0 flex-1">
          <OverflowText
            text={plugin.displayName}
            className="text-sm font-medium"
          />
          <span className="my-0.5 flex min-w-0 flex-wrap items-center gap-1">
            <OriginTag
              origin={pluginOriginDisplay(plugin.origin, plugin.displayName)}
            />
            {packTitles.length > 0 && (
              <Badge
                variant="secondary"
                className="min-w-0 max-w-full shrink justify-start font-normal text-muted-foreground"
              >
                <OverflowText
                  text={t("settings.plugins.providedByPack", {
                    name: packTitles.join(", "),
                  })}
                />
              </Badge>
            )}
          </span>
          <OverflowText
            text={plugin.id}
            className="text-xs text-muted-foreground"
          />
          <OverflowText
            text={[
              plugin.version,
              plugin.kind,
              plugin.runtime === "failed"
                ? plugin.failureReason
                : plugin.runtime,
              ...(plugin.kind === "hook"
                ? [
                    plugin.executable,
                    ...(plugin.supportedAgents.length > 0
                      ? [plugin.supportedAgents.join(", ")]
                      : []),
                    ...(plugin.target ? [plugin.target] : []),
                  ]
                : []),
            ].join(" · ")}
            className="mt-0.5 text-[11px] text-muted-foreground/80"
          />
          {available?.updateStatus === "local_newer" && (
            <span className="block text-xs wrap-anywhere text-muted-foreground">
              {t("settings.plugins.localNewer", {
                installed: plugin.version,
                market: available.version,
              })}
            </span>
          )}
          {plugin.configuration.state === "available" &&
            plugin.configuration.completeness === "incomplete" && (
              <Badge variant="secondary" className="mt-1">
                {t("settings.plugins.configuration.needsConfiguration")}
              </Badge>
            )}
          {plugin.configuration.state === "unavailable" && (
            <Badge variant="destructive" className="mt-1">
              {t("settings.plugins.configuration.unavailableBadge")}
            </Badge>
          )}
          {plugin.installationValidity.validity === "invalid_declaration" && (
            <Badge variant="destructive" className="mt-1">
              {t("settings.plugins.invalidDeclaration")}
            </Badge>
          )}
          {isHook && (
            <>
              <span className="mt-1 flex flex-wrap items-center gap-2">
                <Badge
                  variant={
                    report?.outcome.state === "failed"
                      ? "destructive"
                      : "secondary"
                  }
                >
                  {report === undefined
                    ? // No result is the absence of knowledge, not a failure: the session has not
                      // run anything for this package, which is also the state a pack member and a
                      // never-authorized install start in (D8).
                      t("settings.plugins.hook.notInitialized")
                    : report.outcome.state === "succeeded"
                      ? t("settings.plugins.hook.initialized")
                      : t("settings.plugins.hook.initializeFailed")}
                </Badge>
                <Button
                  variant="ghost"
                  size="sm"
                  disabled={busy}
                  onClick={() =>
                    initialize.mutate(undefined, { onError: failInitialize })
                  }
                >
                  {initialize.isPending ? (
                    <IconLoader2 className="animate-spin" />
                  ) : (
                    <IconSettingsBolt />
                  )}
                  {t("settings.plugins.hook.initialize")}
                </Button>
              </span>
              {report?.outcome.state === "succeeded" && (
                <span className="mt-0.5 block text-[11px] text-muted-foreground">
                  {t("settings.plugins.hook.restartHint")}
                </span>
              )}
              {report?.outcome.state === "failed" && (
                // The command's own explanation is the actionable part of a failure, so it is
                // shown rather than reduced to a status the user cannot act on (D8).
                <span className="mt-0.5 block max-w-2xl whitespace-pre-wrap text-[11px] text-destructive/90">
                  {report.outcome.reason}
                  {report.output.length > 0 ? ` ${report.output}` : ""}
                  {report.outputTruncated
                    ? ` ${t("settings.plugins.hook.outputTruncated")}`
                    : ""}
                </span>
              )}
            </>
          )}
          {plugin.kind === "mcp" &&
            // Host health is a third, independent fact shown for every eligible MCP. That covers
            // a member which declares no Settings (`not_declared`) as well as one whose required
            // Settings are present (`available`/`complete`). A member that still needs
            // configuration or whose configuration is unavailable is not probed at all, so it
            // keeps exactly its existing display.
            (plugin.configuration.state === "not_declared" ||
              (plugin.configuration.state === "available" &&
                plugin.configuration.completeness === "complete")) && (
              <McpHealthRow pluginId={plugin.id} />
            )}
          {plugin.kind === "workflow" && (
            // A Workflow package retries unrecorded and conflict-skipped documents without
            // reinstalling: surviving copies stay untouched and copies deleted inside the current
            // cycle stay deleted.
            <span className="mt-1 flex flex-wrap items-center gap-2">
              <Button
                variant="ghost"
                size="sm"
                disabled={busy}
                onClick={() =>
                  retryImport.mutate(undefined, {
                    onError: failRetryImport,
                    onSuccess: succeedRetryImport,
                  })
                }
              >
                {retryImport.isPending ? (
                  <IconLoader2 className="animate-spin" />
                ) : (
                  <IconRefresh />
                )}
                {t("settings.plugins.retryWorkflowImport")}
              </Button>
            </span>
          )}
        </span>

        {hasUpdate && (
          <Button
            variant="ghost"
            size="sm"
            disabled={busy}
            className={update.isPending ? "disabled:opacity-100" : undefined}
            onClick={startUpdate}
          >
            {update.isPending ? (
              <PluginDownloadProgress
                progress={update.progress}
                label={t("settings.plugins.downloadProgress")}
              >
                <IconArrowBigUpLines className="size-3.5" />
              </PluginDownloadProgress>
            ) : (
              <IconArrowBigUpLines />
            )}
            {t(
              update.isPending
                ? "settings.plugins.updating"
                : "settings.plugins.update",
            )}
          </Button>
        )}

        {plugin.installationValidity.validity === "valid" &&
          plugin.configuration.state !== "not_declared" && (
            <Button
              variant="outline"
              size="sm"
              disabled={busy}
              onClick={() => onConfigure(plugin)}
            >
              <IconSettingsBolt />
              {t("settings.plugins.configuration.configure")}
            </Button>
          )}

        <DropdownMenu>
          <DropdownMenuTrigger
            render={
              <Button
                variant="ghost"
                size="icon-sm"
                aria-label={t("settings.plugins.openMenu", {
                  name: plugin.displayName,
                })}
                className="shrink-0 text-muted-foreground"
                disabled={busy}
              />
            }
          >
            <IconDots />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-56">
            {developerTools &&
              plugin.installationValidity.validity === "valid" && (
                <PluginLogMenuItems
                  pluginId={plugin.id}
                  displayName={plugin.displayName}
                />
              )}
            <DropdownMenuItem
              variant="destructive"
              disabled={busy}
              onClick={() => setUninstallOpen(true)}
            >
              {uninstalling ? (
                <IconLoader2 className="animate-spin" />
              ) : (
                <IconTrash />
              )}
              {t(
                uninstalling
                  ? "settings.plugins.uninstalling"
                  : "settings.plugins.uninstall",
              )}
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
      <AlertDialog
        open={uninstallOpen}
        onOpenChange={(open) => {
          setUninstallOpen(open);
          if (open) setDeleteData(true);
        }}
      >
        <RemovalDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {t("settings.plugins.uninstallTitle", {
                name: plugin.displayName,
              })}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {t("settings.plugins.uninstallDescription")}
            </AlertDialogDescription>
          </AlertDialogHeader>
          {/* A Skill or MCP a workflow binds must name that workflow before it leaves, so the
              user sees the break instead of discovering it when the run fails. */}
          <RemovalDialogBody>
            <WorkflowUninstallImpact state={uninstallImpact} />
            {isHook && <HookRemovalDisclosure />}
          </RemovalDialogBody>
          <label className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              checked={deleteData}
              onChange={(event) => setDeleteData(event.target.checked)}
            />
            {t("settings.plugins.deleteConfigurationData")}
          </label>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={uninstalling}>
              {t("common.cancel")}
            </AlertDialogCancel>
            <Button
              variant="destructive"
              disabled={busy || uninstallImpact.checking}
              onClick={() =>
                mutations.uninstall.mutate(
                  {
                    dataDisposition: deleteData ? "delete" : "retain",
                    hookExecutionAcknowledged: isHook,
                  },
                  {
                    onError: failUninstall,
                    onSuccess: () => setUninstallOpen(false),
                  },
                )
              }
            >
              {t("settings.plugins.uninstall")}
            </Button>
          </AlertDialogFooter>
        </RemovalDialogContent>
      </AlertDialog>
      {isHook && (
        <HookExecutionConfirm
          name={plugin.displayName}
          action="update"
          open={confirmOpen}
          onOpenChange={setConfirmOpen}
          onConfirm={confirmUpdate}
          busy={busy}
        />
      )}
      {importReport !== null && (
        // The manager borrows the same report the local import uses, so a user reads one set of
        // per-document outcomes whichever entry point delivered them.
        <WorkflowImportReportDialog
          input={importReport}
          onClose={() => setImportReport(null)}
          onResolve={
            onResolveDependency === undefined
              ? undefined
              : (dependency, fix) => {
                  setImportReport(null);
                  onResolveDependency(dependency, fix);
                }
          }
        />
      )}
    </>
  );
}
