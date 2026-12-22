import { useTranslation } from "react-i18next";
import type { DesktopUpdateImpact } from "../../platform";
import { useOptionalContractsClient } from "../../contracts-client-context";
import { useUiStore } from "../../state/stores/ui-store";
import { WorktreeHolderLinks } from "../workflow-run/worktree-holder-links";
import { Button } from "@ora/ui";

/** Lists the host's actual work ownership without reconstructing work state from the current page. */
export function UpdateImpactList({
  impact,
  onOpened,
}: {
  impact: DesktopUpdateImpact;
  onOpened?: () => void;
}) {
  const { t } = useTranslation();
  const client = useOptionalContractsClient();
  if (impact.kind === "unknown") {
    return (
      <p role="status" className="text-sm text-muted-foreground">
        {t("update.impactUnknown")}
      </p>
    );
  }
  if (impact.work.length === 0) return null;
  return (
    <div
      className="min-h-0 space-y-2 overflow-y-auto rounded-md border p-3 text-sm max-h-52"
      aria-label={t("update.impactList")}
    >
      <p className="font-medium">
        {t("update.impactCount", { count: impact.work.length })}
      </p>
      <ul className="space-y-2">
        {impact.work.map((work, index) => (
          <li
            key={`${work.kind}:${work.id}:${index}`}
            className="min-w-0 border-t pt-2"
          >
            <p className="wrap-anywhere font-medium">{work.name}</p>
            {work.workspace && (
              <p className="text-xs wrap-anywhere text-muted-foreground">
                {work.workspace}
              </p>
            )}
            <p className="text-muted-foreground">
              {t(`update.workKind.${work.kind}`, {
                defaultValue: t("update.workKind.other"),
              })}{" "}
              ·{" "}
              {t(`update.workStatus.${work.status}`, {
                defaultValue: t("update.workStatus.unknown"),
              })}
            </p>
            {onOpened !== undefined && client !== null && (
              <WorktreeHolderLinks
                holders={[work]}
                onOpened={() => {
                  onOpened();
                  useUiStore.getState().setSettingsOpen(false);
                }}
              />
            )}
            {onOpened !== undefined && work.scheduledTaskId && (
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() => {
                  onOpened();
                  useUiStore.getState().setSettingsOpen(false);
                  if (work.scheduledTaskId)
                    useUiStore.getState().openScheduledTaskHistory({
                      taskId: work.scheduledTaskId,
                    });
                }}
              >
                {t("workspace.busy.openHolder", { name: work.name })}
              </Button>
            )}
          </li>
        ))}
      </ul>
    </div>
  );
}
