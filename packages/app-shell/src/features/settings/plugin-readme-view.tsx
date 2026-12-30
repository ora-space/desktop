import {
  PluginInstallStatus,
  type InstallStatus,
} from "./plugin-install-status";
import {
  packOperationIds,
  usePluginOperationConflict,
} from "../../state/stores/plugin-operation-store";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { OverflowText } from "../../components/overflow-text";
import type {
  AvailablePlugin,
  InstalledPlugin,
  InstallPluginResponse,
  MarketplaceWorkflowOutcome,
  PluginOrigin,
  UpdatePluginResponse,
} from "@ora/contracts";
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Breadcrumb,
  BreadcrumbItem,
  BreadcrumbLink,
  BreadcrumbList,
  BreadcrumbPage,
  BreadcrumbSeparator,
  Button,
  toast,
} from "@ora/ui";
import {
  IconArrowBigUpLines,
  IconChevronLeft,
  IconCopy,
  IconDownload,
  IconLoader2,
  IconTrash,
} from "@tabler/icons-react";
import { localizeContractError } from "../../i18n/contract-error";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import { useInstallPlugin } from "../../state/hooks/use-install-plugin";
import { usePluginMutations } from "../../state/hooks/use-plugin-mutations";
import { usePluginReadme } from "../../state/hooks/use-plugin-readme";
import { useUpdatePlugin } from "../../state/hooks/use-update-plugin";
import { MarkdownDocument } from "../chat/markdown-message";
import { PluginDownloadProgress } from "./plugin-download-progress";
import { PluginLogo } from "./plugin-logo";
import {
  documentsUndelivered,
  packSkippedMemberIds,
  showPluginInstallOutcome,
  type MarketplaceImportTrigger,
  workflowDocumentSummary,
} from "./plugin-install-feedback";
import {
  HookExecutionConfirm,
  HookRemovalDisclosure,
  type HookExecutionAction,
} from "./hook-execution-confirm";
import type { WorkflowImportReportInput } from "./workflow-import-report-dialog";
import { marketplaceWorkflowReportInput } from "./workflow-import-report";
import { useWorkflowUninstallImpact } from "./use-workflow-uninstall-impact";
import { WorkflowUninstallImpact } from "./workflow-uninstall-impact";
import { RemovalDialogBody, RemovalDialogContent } from "./removal-dialog-body";

/** The marketplace detail page: breadcrumb back navigation plus the listing's rendered README. */
export function PluginReadmeView({
  plugin,
  installed,
  installStatus,
  onRetryStatus,
  onBack,
  onWorkflowReport,
}: {
  plugin: AvailablePlugin;
  installed: InstalledPlugin | undefined;
  installStatus: InstallStatus | null;
  onRetryStatus: () => void;
  onBack: () => void;
  onWorkflowReport: (input: WorkflowImportReportInput) => void;
}) {
  const { t } = useTranslation();
  const readme = usePluginReadme(plugin.id);

  return (
    // Keep the right-aligned actions clear of the dialog close button as the page scrolls.
    <div className="space-y-5 sm:pr-3">
      <div className="flex items-center justify-between gap-3">
        <Breadcrumb className="min-w-0">
          <BreadcrumbList className="flex-nowrap">
            <BreadcrumbItem className="shrink-0">
              <BreadcrumbLink
                render={<button type="button" onClick={onBack} />}
              >
                {t("settings.plugins.marketplace")}
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem className="min-w-0">
              <BreadcrumbPage className="truncate">
                {plugin.title || plugin.name}
              </BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
        <Button
          autoFocus
          type="button"
          variant="outline"
          size="icon"
          aria-label={t("settings.plugins.back")}
          onClick={onBack}
          onKeyDown={(event) => {
            // A key held on the card can repeat on the newly focused button.
            if (event.repeat && (event.key === "Enter" || event.key === " ")) {
              event.preventDefault();
            }
          }}
        >
          <IconChevronLeft
            className="size-4.5"
            stroke={2.1}
            aria-hidden="true"
          />
        </Button>
      </div>

      <header className="flex flex-col gap-3 sm:flex-row sm:items-start">
        <span className="flex min-w-0 flex-1 items-start gap-3">
          <PluginLogo logo={plugin.logo} />
          <span className="min-w-0 flex-1">
            <span className="block text-lg font-semibold">
              {plugin.title || plugin.name}
            </span>
            <OverflowText
              text={`${plugin.id} · ${plugin.version} · ${plugin.kind}`}
              className="mt-0.5 text-xs text-muted-foreground"
            />
            {installed && plugin.updateStatus === "local_newer" && (
              <span className="block text-xs wrap-anywhere text-muted-foreground">
                {t("settings.plugins.localNewer", {
                  installed: installed.version,
                  market: plugin.version,
                })}
              </span>
            )}
          </span>
        </span>
        <PluginDetailAction
          plugin={plugin}
          installed={installed}
          installStatus={installStatus}
          onRetryStatus={onRetryStatus}
          onWorkflowReport={onWorkflowReport}
        />
      </header>

      <SourceMarketplaceRow origin={plugin.origin} />

      {readme.isLoading ? (
        <p className="py-10 text-center text-sm text-muted-foreground">
          {t("settings.plugins.readmeLoading")}
        </p>
      ) : readme.error !== null ? (
        <p className="py-10 text-center text-sm text-destructive">
          {t("settings.plugins.readmeFailed")}
          <span className="mt-1 block text-muted-foreground">
            {localizeContractError(readme.error, t)}
          </span>
        </p>
      ) : readme.data === undefined || readme.data.readme === null ? (
        <p className="py-10 text-center text-sm text-muted-foreground">
          {t("settings.plugins.readmeEmpty")}
        </p>
      ) : (
        <article>
          <MarkdownDocument content={readme.data.readme} />
        </article>
      )}
    </div>
  );
}

/**
 * The detail info row naming the marketplace a plugin was first brought in from (origin ADR D4.4).
 *
 * The full canonical URL with its scheme lives only here, where there is room to read and copy
 * it; the origin tag elsewhere stays short. A listing whose binding was lost carries no URL, and
 * a local archive comes from no marketplace at all, so both hide the row rather than show a hole.
 */
function SourceMarketplaceRow({ origin }: { origin: PluginOrigin }) {
  const { t } = useTranslation();

  if (origin.kind === "local_archive") return null;

  const label = (
    <dt className="text-muted-foreground">
      {t("settings.plugins.sourceMarketplace")}
    </dt>
  );

  if (origin.kind === "official") {
    return (
      <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1.5 text-xs">
        {label}
        <dd>{t("settings.plugins.sourceMarketplaceOfficial")}</dd>
      </dl>
    );
  }

  const sourceUrl = origin.sourceUrl;
  if (sourceUrl === null) return null;

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(sourceUrl);
      toast.success(t("settings.plugins.sourceMarketplaceCopied"));
    } catch {
      toast.error(t("settings.plugins.sourceMarketplaceCopyFailed"));
    }
  };

  return (
    <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1.5 text-xs">
      {label}
      <dd className="flex min-w-0 items-center gap-1.5">
        <span data-selectable className="break-all">
          {sourceUrl}
        </span>
        <Button
          variant="ghost"
          size="icon"
          className="size-6 shrink-0"
          aria-label={t("settings.plugins.copySourceMarketplaceUrl")}
          onClick={() => void copy()}
        >
          <IconCopy className="size-3.5" />
        </Button>
      </dd>
    </dl>
  );
}

/** Offers the one package action relevant to the listing's current installation state. */
function PluginDetailAction({
  plugin,
  installed,
  installStatus,
  onRetryStatus,
  onWorkflowReport,
}: {
  plugin: AvailablePlugin;
  installed: InstalledPlugin | undefined;
  installStatus: InstallStatus | null;
  onRetryStatus: () => void;
  onWorkflowReport: (input: WorkflowImportReportInput) => void;
}) {
  const { t } = useTranslation();
  const showContractError = useContractErrorToast();
  const members = packOperationIds(plugin.id, plugin.packMembers ?? []);
  const conflictingOperation = usePluginOperationConflict(plugin.id, members);
  const install = useInstallPlugin(plugin.id, members);
  const update = useUpdatePlugin(plugin.id);
  const mutations = usePluginMutations(
    plugin.id,
    installed?.kind === "agent" ? installed.id : undefined,
  );
  const [uninstallOpen, setUninstallOpen] = useState(false);
  const [deleteData, setDeleteData] = useState(true);
  const [confirmAction, setConfirmAction] =
    useState<HookExecutionAction | null>(null);

  const uninstallImpact = useWorkflowUninstallImpact(
    [plugin.id],
    uninstallOpen &&
      (plugin.kind === "mcp" ||
        plugin.kind === "skill" ||
        plugin.kind === "workflow"),
  );
  const uninstalling = mutations.uninstall.isPending;
  const incompatible = plugin.compatibility === "incompatible";
  const isHook = plugin.kind === "hook";
  const hasUpdate =
    installed !== undefined && plugin.updateStatus === "update_available";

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
   * Opens the dependency report a market install or upgrade delivered documents for.
   *
   * The detail page shows the same per-workflow readiness as the local import, so installing from
   * the README does not leave the user to discover a missing Skill when the run fails.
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
  /** Reports an upgrade that delivered document outcomes; other upgrades stay silent. */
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
  const failUninstall = (cause: unknown) => {
    showContractError(cause, t("settings.plugins.uninstallFailed"));
  };
  // The detail can close before the request settles. Per-call mutation callbacks
  // would disappear with its observer, losing errors and workflow reports.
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
  const start = (action: HookExecutionAction) => {
    if (isHook) setConfirmAction(action);
    else execute(action, false);
  };
  const confirm = (action: HookExecutionAction) => {
    setConfirmAction(null);
    execute(action, true);
  };

  const actionControl = (() => {
    if (install.isPending) {
      return (
        <Button disabled className="shrink-0 disabled:opacity-100">
          <PluginDownloadProgress
            progress={install.progress}
            label={t("settings.plugins.downloadProgress")}
          />
          {t(
            installStatus === "additions"
              ? "settings.plugins.updating"
              : "settings.plugins.installing",
          )}
        </Button>
      );
    }
    if (update.isPending) {
      return (
        <Button disabled className="shrink-0 disabled:opacity-100">
          <PluginDownloadProgress
            progress={update.progress}
            label={t("settings.plugins.downloadProgress")}
          >
            <IconArrowBigUpLines className="size-3.5" />
          </PluginDownloadProgress>
          {t("settings.plugins.updating")}
        </Button>
      );
    }
    if (installStatus) {
      return (
        <PluginInstallStatus
          status={installStatus}
          onRetryStatus={onRetryStatus}
          disabled={incompatible || conflictingOperation}
          onReinstall={() => start("install")}
        />
      );
    }
    if (installed === undefined) {
      return (
        <>
          <Button
            variant="outline"
            className="shrink-0"
            disabled={incompatible || conflictingOperation}
            onClick={() => start("install")}
          >
            <IconDownload />
            {t("settings.plugins.install")}
          </Button>
          {isHook && (
            <HookExecutionConfirm
              name={plugin.title || plugin.name}
              action="install"
              open={confirmAction !== null}
              onOpenChange={(open) => setConfirmAction(open ? "install" : null)}
              onConfirm={() => confirm("install")}
              busy={conflictingOperation}
            />
          )}
        </>
      );
    }
    if (hasUpdate) {
      return (
        <>
          <Button
            className="shrink-0"
            disabled={conflictingOperation}
            onClick={() => start("update")}
          >
            <IconArrowBigUpLines />
            {t("settings.plugins.update")}
          </Button>
          {isHook && (
            <HookExecutionConfirm
              name={plugin.title || plugin.name}
              action="update"
              open={confirmAction !== null}
              onOpenChange={(open) => setConfirmAction(open ? "update" : null)}
              onConfirm={() => confirm("update")}
              busy={conflictingOperation}
            />
          )}
        </>
      );
    }

    return (
      <>
        <Button
          variant="outline"
          className="shrink-0 text-destructive hover:bg-destructive/10 hover:text-destructive"
          disabled={conflictingOperation}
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
        </Button>
        <AlertDialog
          open={uninstallOpen}
          onOpenChange={(open) => {
            if (!uninstalling) setUninstallOpen(open);
          }}
        >
          <RemovalDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>
                {t("settings.plugins.uninstallTitle", {
                  name: plugin.title || plugin.name,
                })}
              </AlertDialogTitle>
              <AlertDialogDescription>
                {t("settings.plugins.uninstallDescription")}
              </AlertDialogDescription>
            </AlertDialogHeader>
            <RemovalDialogBody>
              <WorkflowUninstallImpact state={uninstallImpact} />
              {isHook && <HookRemovalDisclosure />}
            </RemovalDialogBody>
            <label className="flex items-center gap-2 text-sm">
              <input
                type="checkbox"
                checked={deleteData}
                disabled={uninstalling}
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
                disabled={conflictingOperation || uninstallImpact.checking}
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
      </>
    );
  })();

  return actionControl;
}
