import { useTranslation } from "react-i18next";
import { IconAlertTriangle, IconCheck } from "@tabler/icons-react";
import { Badge, Button, Spinner, cn } from "@ora/ui";
import type {
  WorkflowNodeDeliverableChecklist,
  WorkflowNodeDeliverableChecklistItem,
} from "@ora/workflow-runtime";

/** Props of the read-only runtime checklist block and its inline confirm action. */
interface RunNodeDeliverableChecklistProps {
  /** Projected `payload.deliverableChecklist`; absent means the node has never declared one. */
  checklist?: WorkflowNodeDeliverableChecklist;
  /** Confirms the current revision and digest; only rendered when `showConfirm` is true. */
  onConfirm?: () => void;
  confirmBusy?: boolean;
  confirmDisabled?: boolean;
  /**
   * Whether the block renders the confirm action. Abnormal and verdict branches keep the
   * checklist confirmation available inside the block because their primary action stays continue.
   */
  showConfirm?: boolean;
}

/** Formats one epoch-millis declaration or confirmation time for the active locale. */
function formatChecklistTime(millis: number, locale: string): string {
  const date = new Date(millis);
  return Number.isNaN(date.getTime())
    ? String(millis)
    : new Intl.DateTimeFormat(locale, {
        dateStyle: "short",
        timeStyle: "medium",
      }).format(date);
}

/** Renders one checklist item's path, description and declared constraint. */
function ChecklistItemContent({
  item,
  undecidable,
}: {
  item: WorkflowNodeDeliverableChecklistItem;
  undecidable: boolean;
}) {
  const { t } = useTranslation();
  return (
    <>
      <code className="min-w-0 break-all font-mono text-[11px] text-foreground/90">
        {item.path}
      </code>
      {(item.mustChange ?? false) && (
        <Badge variant="secondary" className="shrink-0 text-[10px]">
          {t("workflowRun.checklist.mustChange")}
        </Badge>
      )}
      {undecidable && (
        <span
          data-testid="checklist-undecidable-badge"
          className="inline-flex shrink-0 items-center gap-1 text-[10px] text-amber-700 dark:text-amber-300"
        >
          <IconAlertTriangle className="size-3" aria-hidden="true" />
          {t("workflowRun.checklist.undecidable")}
        </span>
      )}
      {item.description !== undefined && item.description !== "" && (
        <span className="min-w-0 text-[11px] text-muted-foreground">
          {item.description}
        </span>
      )}
    </>
  );
}

/**
 * Runtime deliverable checklist block shown inside the parked step card.
 *
 * The block always renders the current declaration, confirmation state and time, the
 * confirmation-to-current add/remove/change diff, and the park observation's undecidable items
 * only when that observation belongs to the current revision. Missing or corrupt declarations
 * fail closed with an explanatory message instead of inferring a confirmation.
 */
export function RunNodeDeliverableChecklist({
  checklist,
  onConfirm,
  confirmBusy = false,
  confirmDisabled = false,
  showConfirm = false,
}: RunNodeDeliverableChecklistProps) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage === "en-US" ? "en-US" : "zh-CN";
  const status = checklist?.status ?? "missing";
  const current = checklist?.current;
  const confirmation = checklist?.confirmation;
  const observation = checklist?.observation;
  const diff = checklist?.diff;
  // A park observation only describes the revision it was taken for; a newer declaration makes
  // every path in the older observation meaningless for the current items.
  const undecidablePaths =
    observation !== undefined &&
    current !== undefined &&
    observation.revision === current.revision
      ? observation.undecidablePaths
      : [];
  const undecidable = new Set(undecidablePaths);
  const currentPaths = new Set((current?.items ?? []).map((item) => item.path));
  const unmatchedUndecidable = undecidablePaths.filter(
    (path) => !currentPaths.has(path),
  );
  const confirmationStale =
    confirmation !== undefined &&
    current !== undefined &&
    (confirmation.revision !== current.revision ||
      confirmation.digest !== current.digest);
  const confirmationInvalid =
    confirmation !== undefined &&
    !confirmationStale &&
    status === "unconfirmed";

  return (
    <section
      data-testid="deliverable-checklist"
      data-status={status}
      aria-label={t("workflowRun.checklist.title")}
      className={cn(
        "space-y-1.5 rounded-md border px-2.5 py-2 text-[11px]",
        status === "invalid"
          ? "border-destructive/30 bg-destructive/[0.04]"
          : status === "confirmed"
            ? "border-emerald-500/25 bg-emerald-500/[0.04]"
            : "border-amber-500/25 bg-amber-500/[0.04]",
      )}
    >
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
        <p className="text-[11px] font-medium text-foreground/85">
          {t("workflowRun.checklist.title")}
        </p>
        <Badge
          variant={status === "invalid" ? "destructive" : "secondary"}
          className="text-[10px]"
        >
          {t(`workflowRun.checklist.status.${status}`)}
        </Badge>
        {current !== undefined && (
          <span className="text-muted-foreground">
            {t("workflowRun.checklist.revision", {
              revision: current.revision,
            })}
          </span>
        )}
        {confirmation !== undefined && (
          <span data-testid="checklist-confirmation-at">
            {t("workflowRun.checklist.confirmedAt", {
              time: formatChecklistTime(confirmation.at, locale),
            })}
          </span>
        )}
      </div>

      {status === "missing" && (
        <p role="status" className="leading-relaxed text-muted-foreground">
          {t("workflowRun.checklist.missingHint")}
        </p>
      )}
      {status === "invalid" && (
        <p role="alert" className="leading-relaxed text-destructive">
          {t("workflowRun.checklist.invalidHint")}
        </p>
      )}
      {status === "unconfirmed" && (
        <p
          role="status"
          className="leading-relaxed text-amber-800 dark:text-amber-200"
        >
          {confirmationStale
            ? t("workflowRun.checklist.staleConfirmation")
            : confirmationInvalid
              ? t("workflowRun.checklist.corruptConfirmation")
              : t("workflowRun.checklist.unconfirmedHint")}
        </p>
      )}

      {current !== undefined && (
        <ul
          data-testid="deliverable-checklist-items"
          className="space-y-0.5 pl-3.5"
        >
          {current.items.map((item) => (
            <li
              key={item.path}
              data-testid={`deliverable-checklist-item-${item.path}`}
              data-undecidable={undecidable.has(item.path) ? "true" : "false"}
              className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5"
            >
              <ChecklistItemContent
                item={item}
                undecidable={undecidable.has(item.path)}
              />
            </li>
          ))}
        </ul>
      )}
      {unmatchedUndecidable.length > 0 && (
        <ul
          data-testid="deliverable-checklist-undecidable"
          className="list-disc space-y-0.5 pl-7 text-amber-700 dark:text-amber-300"
        >
          {unmatchedUndecidable.map((path) => (
            <li key={path}>
              <code className="break-all font-mono">{path}</code>{" "}
              {t("workflowRun.checklist.undecidable")}
            </li>
          ))}
        </ul>
      )}

      {diff !== undefined && !diff.unchanged && (
        <div
          data-testid="deliverable-checklist-diff"
          className="space-y-0.5 text-muted-foreground"
        >
          <p className="font-medium text-foreground/80">
            {t("workflowRun.checklist.diffTitle")}
          </p>
          <ul className="space-y-0.5">
            {diff.added.map((item) => (
              <li key={`added:${item.path}`}>
                {t("workflowRun.checklist.diff.added", { path: item.path })}
              </li>
            ))}
            {diff.removed.map((item) => (
              <li key={`removed:${item.path}`}>
                {t("workflowRun.checklist.diff.removed", { path: item.path })}
              </li>
            ))}
            {diff.changed.map((change) => (
              <li key={`changed:${change.path}`}>
                {t("workflowRun.checklist.diff.changed", {
                  path: change.path,
                  fields: change.fields
                    .map((field) => t(`workflowRun.checklist.field.${field}`))
                    .join(t("workflowRun.checklist.fieldSeparator")),
                })}
              </li>
            ))}
          </ul>
        </div>
      )}

      {current !== undefined && (
        <details data-testid="deliverable-checklist-source">
          <summary className="cursor-pointer text-muted-foreground">
            {t("workflowRun.checklist.source")}
          </summary>
          <dl className="mt-1 space-y-0.5 pl-3.5 text-muted-foreground">
            <div className="flex flex-wrap gap-x-2">
              <dt>{t("workflowRun.checklist.sourceDeclarationId")}</dt>
              <dd className="font-mono">{current.declarationId}</dd>
            </div>
            <div className="flex flex-wrap gap-x-2">
              <dt>{t("workflowRun.checklist.sourceAttempt")}</dt>
              <dd className="font-mono">{current.attemptId}</dd>
            </div>
            <div className="flex flex-wrap gap-x-2">
              <dt>{t("workflowRun.checklist.sourceTurn")}</dt>
              <dd className="tabular-nums">
                {t("workflowRun.checklist.sourceTurnValue", {
                  userSeq: current.turnKey.userSeq,
                  endedSeq: current.turnKey.endedSeq,
                })}
              </dd>
            </div>
            <div className="flex flex-wrap gap-x-2">
              <dt>{t("workflowRun.checklist.sourceDeclaredAt")}</dt>
              <dd className="tabular-nums">
                {formatChecklistTime(current.declaredAt, locale)}
              </dd>
            </div>
            <div className="flex flex-wrap gap-x-2">
              <dt>{t("workflowRun.checklist.sourceDigest")}</dt>
              <dd className="break-all font-mono">{current.digest}</dd>
            </div>
          </dl>
        </details>
      )}

      {showConfirm &&
        status === "unconfirmed" &&
        current !== undefined &&
        onConfirm !== undefined && (
          <Button
            type="button"
            size="sm"
            data-testid="confirm-deliverable-checklist"
            className="h-7 gap-1 px-2.5 text-xs"
            disabled={confirmDisabled}
            aria-busy={confirmBusy}
            onClick={onConfirm}
          >
            {confirmBusy ? (
              <Spinner className="size-3.5" aria-hidden="true" />
            ) : (
              <IconCheck className="size-3.5" aria-hidden="true" />
            )}
            {t("workflowRun.stepCard.confirmChecklistAction")}
          </Button>
        )}
    </section>
  );
}
