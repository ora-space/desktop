import { useState } from "react";
import type { UninstallPackRequest } from "@ora/contracts";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Button,
} from "@ora/ui";
import { pluginKeys } from "../../state/data/plugins";
import { usePluginDisplayName } from "../../state/hooks/use-installed-plugins";
import { packMemberLabel } from "./pack-members";
import { useContractsClient } from "../../contracts-client-context";
import { localizeContractError } from "../../i18n/contract-error";
import { useWorkflowUninstallImpact } from "./use-workflow-uninstall-impact";
import { WorkflowUninstallImpact } from "./workflow-uninstall-impact";
import { RemovalDialogBody, RemovalDialogContent } from "./removal-dialog-body";

/**
 * Ownership-aware pack uninstall confirmation: the plan's remove/preserve/already-missing
 * buckets are presented exactly as the backend computed them, so the frontend never re-derives
 * which members belong to whom.
 */
export function PackUninstallConfirm({
  packId,
  open,
  onOpenChange,
  onConfirm,
  busy,
  submitting = false,
}: {
  packId: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onConfirm: (request: UninstallPackRequest) => void;
  busy: boolean;
  submitting?: boolean;
}) {
  const { t } = useTranslation();
  const client = useContractsClient();
  const displayName = usePluginDisplayName(open);
  const plan = useQuery({
    queryKey: pluginKeys.packUninstallPlan(packId),
    queryFn: () => client.plugin.packUninstallPlan({ pluginId: packId }),
    enabled: open,
    staleTime: 0,
    refetchOnMount: "always",
  });

  const computed = plan.data?.plan;
  const [savedSelection, setSelection] = useState({
    planUpdatedAt: 0,
    selected: [] as string[],
    retainUpgradeData: false,
  });
  // Choices belong to one confirmed plan. A refreshed plan needs explicit confirmation again.
  const selection =
    savedSelection.planUpdatedAt === plan.dataUpdatedAt
      ? savedSelection
      : {
          planUpdatedAt: plan.dataUpdatedAt,
          selected: [],
          retainUpgradeData: false,
        };
  const { selected, retainUpgradeData } = selection;
  const candidates = (computed?.preserve ?? []).filter(
    (entry) => entry.reason === "version_changed",
  );
  const forceRemove = candidates
    .filter((entry) => selected.includes(entry.memberId))
    .map((entry) => entry.memberId);
  const removable = [...(computed?.remove ?? []), ...forceRemove];
  const preserved = (computed?.preserve ?? []).filter(
    (entry) => !forceRemove.includes(entry.memberId),
  );
  const hooks = (computed?.hooks ?? []).filter((hook) =>
    removable.includes(hook.memberId),
  );
  const planUnavailable =
    plan.fetchStatus !== "idle" ||
    plan.isError ||
    computed === null ||
    computed === undefined;
  const uninstallImpact = useWorkflowUninstallImpact(
    removable,
    open && removable.length > 0,
  );

  return (
    <AlertDialog
      open={open}
      onOpenChange={(next) => {
        if (!submitting) onOpenChange(next);
      }}
    >
      <RemovalDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t("settings.plugins.packUninstallTitle")}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {t("settings.plugins.packUninstallDescription")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        {/* The plan already says which members leave; naming the workflows that bind them turns
            a package operation into its consequence for the runs the user already built. */}
        <RemovalDialogBody>
          <WorkflowUninstallImpact state={uninstallImpact} />
          <div className="space-y-3 text-sm">
            {plan.fetchStatus === "paused" && (
              <p role="status" className="text-muted-foreground">
                {t("settings.plugins.packUninstallPlanPaused")}
              </p>
            )}
            {plan.isLoading && (
              <p className="text-muted-foreground">
                {t("settings.plugins.packUninstallPlanLoading")}
              </p>
            )}
            {plan.isError && (
              <p className="text-destructive">
                {t("settings.plugins.packUninstallPlanFailed")}
                <span className="mt-1 block text-muted-foreground">
                  {localizeContractError(plan.error, t)}
                </span>
              </p>
            )}
            {removable.length > 0 && (
              <section>
                <h4 className="mb-1 font-medium">
                  {t("settings.plugins.packUninstallRemoved")}
                </h4>
                <ul className="list-disc break-words pl-4 text-muted-foreground">
                  {removable.map((memberId) => (
                    <li key={memberId}>
                      {packMemberLabel(memberId, displayName)}
                    </li>
                  ))}
                </ul>
              </section>
            )}
            {preserved.length > 0 && (
              <section>
                <h4 className="mb-1 font-medium">
                  {t("settings.plugins.packUninstallPreserved")}
                </h4>
                <ul className="list-disc break-words pl-4 text-muted-foreground">
                  {preserved.map((entry) => (
                    <li key={entry.memberId}>
                      {t(
                        entry.state.state === "missing"
                          ? "settings.plugins.packUninstallPreservedMissing"
                          : entry.state.state === "unreadable"
                            ? "settings.plugins.packUninstallPreservedUnreadable"
                            : entry.state.state === "resolver_unsupported"
                              ? "settings.plugins.packUninstallPreservedUnsupported"
                              : entry.reason === "shared_by_other_pack"
                                ? "settings.plugins.packUninstallPreservedShared"
                                : entry.reason === "pre_existing"
                                  ? "settings.plugins.packUninstallPreservedPreExisting"
                                  : "settings.plugins.packUninstallPreservedVersionChanged",
                        {
                          member: packMemberLabel(entry.memberId, displayName),
                        },
                      )}
                    </li>
                  ))}
                </ul>
              </section>
            )}
            {(computed?.alreadyMissing ?? []).length > 0 && (
              <section>
                <h4 className="mb-1 font-medium">
                  {t("settings.plugins.packUninstallAlreadyMissing")}
                </h4>
                <ul className="list-disc break-words pl-4 text-muted-foreground">
                  {(computed?.alreadyMissing ?? []).map((memberId) => (
                    <li key={memberId}>
                      {packMemberLabel(memberId, displayName)}
                    </li>
                  ))}
                </ul>
              </section>
            )}
          </div>
          {hooks.length > 0 && (
            <section className="space-y-1 text-sm">
              <h4 className="font-medium">
                {t("settings.plugins.packUninstallHooks")}
              </h4>
              <ul className="list-disc pl-4 text-muted-foreground">
                {hooks.map((hook) => (
                  <li key={hook.memberId}>
                    {t(
                      hook.hasDeinit
                        ? "settings.plugins.packUninstallHookDeinit"
                        : "settings.plugins.packUninstallHookNoDeinit",
                      {
                        member: packMemberLabel(hook.memberId, displayName),
                        executable: hook.executable,
                      },
                    )}
                    {hook.hasDeinit && (
                      <span className="block break-all font-mono">
                        {hook.version} · {JSON.stringify(hook.deinitArgs)}
                      </span>
                    )}
                  </li>
                ))}
              </ul>
            </section>
          )}
        </RemovalDialogBody>
        {plan.isError && (
          <Button
            variant="outline"
            disabled={plan.isFetching}
            onClick={() => void plan.refetch()}
          >
            {t("settings.plugins.packUninstallPlanRetry")}
          </Button>
        )}
        {candidates.length > 0 && (
          <fieldset
            className="space-y-2 text-sm"
            disabled={busy || planUnavailable}
          >
            <legend className="font-medium">
              {t("settings.plugins.packUninstallForceRemove")}
            </legend>
            <div className="max-h-24 space-y-2 overflow-y-auto wrap-anywhere">
              {candidates.map((entry) => (
                <label key={entry.memberId} className="flex gap-2">
                  <input
                    type="checkbox"
                    checked={forceRemove.includes(entry.memberId)}
                    onChange={(event) =>
                      setSelection({
                        ...selection,
                        selected: event.target.checked
                          ? [...selected, entry.memberId]
                          : selected.filter((id) => id !== entry.memberId),
                      })
                    }
                  />
                  {packMemberLabel(entry.memberId, displayName)}
                </label>
              ))}
            </div>
            <label className="flex gap-2">
              <input
                type="checkbox"
                checked={retainUpgradeData}
                disabled={forceRemove.length === 0}
                onChange={(event) =>
                  setSelection({
                    ...selection,
                    retainUpgradeData: event.target.checked,
                  })
                }
              />
              {t("settings.plugins.packUninstallRetainUpgradeData")}
            </label>
          </fieldset>
        )}
        <AlertDialogFooter>
          <AlertDialogCancel disabled={submitting}>
            {t("common.cancel")}
          </AlertDialogCancel>
          <AlertDialogAction
            disabled={busy || planUnavailable || uninstallImpact.checking}
            onClick={(event) => {
              event.preventDefault();
              if (!computed) return;
              onConfirm({
                packId,
                dataDisposition: "delete",
                expectedRemoveMemberIds: computed.remove,
                forceRemoveMemberIds: forceRemove,
                forceRemoveDataDisposition: retainUpgradeData
                  ? "retain"
                  : "delete",
                acknowledgedHooks: hooks.filter((hook) => hook.hasDeinit),
              });
            }}
          >
            {t("settings.plugins.packUninstallConfirm")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </RemovalDialogContent>
    </AlertDialog>
  );
}
