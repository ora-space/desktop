import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import {
  RemoteContractError,
  type WorkflowRunScriptConfirmationIntent,
  type ResumeRollbackMode,
  type WorkflowScriptConfirmationItem,
} from "@ora/contracts";
import {
  Badge,
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Spinner,
} from "@ora/ui";
import { localizeContractError } from "../../i18n/contract-error";
import {
  useConfirmWorkflowRunScripts,
  usePreviewWorkflowRunScriptConfirmation,
} from "../../state/data/workflow-runs";

interface ScriptConfirmationDialogProps {
  open: boolean;
  runId: string;
  intent?: WorkflowRunScriptConfirmationIntent;
  snapshotId?: string;
  previewId?: string;
  rollback?: ResumeRollbackMode;
  onOpenChange: (open: boolean) => void;
  /** Invoked after backend confirmation succeeds so the caller can retry its blocked action. */
  onConfirmed: (resumePlanFingerprint?: string) => Promise<void> | void;
}

const ORIGIN_KEYS: Record<string, string> = {
  file_import: "workflowRun.scriptConfirm.origin.file_import",
  package_import: "workflowRun.scriptConfirm.origin.package_import",
  marketplace: "workflowRun.scriptConfirm.origin.marketplace",
  unknown: "workflowRun.scriptConfirm.origin.unknown",
};

function formatOriginLabel(origin: string, t: TFunction): string {
  const key = ORIGIN_KEYS[origin];
  return key ? t(key) : origin;
}

/**
 * Interactive security review dialog for script nodes in external or unknown-provenance workflows.
 *
 * Displays every script node's full content (inline code or workspace file path + content) and
 * execution configuration, then submits the exact reviewed fingerprints before continuing.
 */
export function ScriptConfirmationDialog(props: ScriptConfirmationDialogProps) {
  if (!props.open) return null;
  const scope = JSON.stringify([
    props.runId,
    props.intent,
    props.snapshotId,
    props.previewId,
    props.rollback,
  ]);
  return <ScriptConfirmationDialogContent key={scope} {...props} />;
}

function ScriptConfirmationDialogContent({
  open,
  runId,
  intent,
  snapshotId,
  previewId,
  rollback,
  onOpenChange,
  onConfirmed,
}: ScriptConfirmationDialogProps) {
  const { t } = useTranslation();
  const preview = usePreviewWorkflowRunScriptConfirmation();
  const confirmScripts = useConfirmWorkflowRunScripts();
  const [error, setError] = useState<string | null>(null);
  const [continuing, setContinuing] = useState(false);
  const active = useRef(true);
  useLayoutEffect(() => {
    active.current = true;
    return () => {
      active.current = false;
    };
  }, []);

  const previewMutate = preview.mutate;
  const previewReset = preview.reset;

  useEffect(() => {
    if (!open) {
      return;
    }
    previewReset();
    previewMutate({
      runId,
      ...(intent ? { intent } : {}),
      ...(snapshotId ? { snapshotId } : {}),
      ...(previewId ? { previewId } : {}),
      ...(rollback ? { rollback } : {}),
    });
  }, [open, runId, intent, snapshotId, previewId, rollback, previewMutate, previewReset]);

  const data = preview.data;
  const scripts = data?.scripts ?? [];
  const hasUnconfirmableScript = scripts.some(
    (item) => item.fingerprint === null,
  );
  const busy = preview.isPending || confirmScripts.isPending || continuing;

  async function handleConfirm(): Promise<void> {
    if (data === undefined || hasUnconfirmableScript) {
      return;
    }
    setError(null);
    try {
      await confirmScripts.mutateAsync({
        runId,
        ...(intent ? { intent } : {}),
        ...(snapshotId ? { snapshotId } : {}),
        ...(previewId ? { previewId } : {}),
        ...(rollback ? { rollback } : {}),
        ...(data.resumePlanFingerprint
          ? { resumePlanFingerprint: data.resumePlanFingerprint }
          : {}),
        confirmations: scripts.map((item) => ({
          nodeId: item.nodeId,
          fingerprint: item.fingerprint!,
        })),
      });
      if (!active.current) return;
      setContinuing(true);
      try {
        onOpenChange(false);
        await onConfirmed(data.resumePlanFingerprint);
      } finally {
        if (active.current) setContinuing(false);
      }
    } catch (cause) {
      if (!active.current) return;
      setError(localizeContractError(cause, t));
      if (
        cause instanceof RemoteContractError &&
        cause.code === "workflow_script_origin_blocked"
      ) {
        previewReset();
        previewMutate({
          runId,
          ...(intent ? { intent } : {}),
          ...(snapshotId ? { snapshotId } : {}),
          ...(previewId ? { previewId } : {}),
          ...(rollback ? { rollback } : {}),
        });
      }
    }
  }

  if (!open) {
    return null;
  }

  return (
    <Dialog open={open} onOpenChange={(next) => !busy && onOpenChange(next)}>
      <DialogContent className="gap-0 overflow-hidden p-0 sm:max-w-2xl">
        <DialogHeader className="border-b border-border px-5 py-4">
          <DialogTitle>{t("workflowRun.scriptConfirm.title")}</DialogTitle>
          <DialogDescription>
            {t("workflowRun.scriptConfirm.description", {
              origin: data
                ? formatOriginLabel(data.workflowOrigin, t)
                : t("workflowRun.scriptConfirm.origin.unknown"),
            })}
          </DialogDescription>
        </DialogHeader>

        <div className="max-h-[min(65vh,560px)] space-y-4 overflow-y-auto px-5 py-4">
          <p className="rounded-md border border-border bg-muted/40 px-3 py-2 text-xs leading-5 text-muted-foreground">
            {t("workflowRun.scriptConfirm.bindingNotice")}
          </p>

          {preview.isPending && (
            <div
              className="flex items-center gap-2 py-6 text-xs text-muted-foreground"
              role="status"
            >
              <Spinner className="size-3.5" />
              {t("workflowRun.scriptConfirm.loading")}
            </div>
          )}

          {preview.isError && (
            <p className="text-xs text-destructive" role="alert">
              {preview.error instanceof RemoteContractError &&
              preview.error.code === "script_invalid_config"
                ? localizeContractError(preview.error, t)
                : t("workflowRun.scriptConfirm.loadFailed")}
            </p>
          )}

          {scripts.map((item) => (
            <ScriptConfirmationCard
              key={JSON.stringify([
                item.nodeId,
                item.fingerprint,
                item.applicableScope,
              ])}
              item={item}
            />
          ))}

          {error && (
            <p className="text-xs text-destructive" role="alert">
              {error}
            </p>
          )}
        </div>

        <DialogFooter className="border-t border-border px-5 py-3">
          <Button
            type="button"
            variant="outline"
            disabled={busy}
            onClick={() => onOpenChange(false)}
          >
            {t("common.cancel")}
          </Button>
          <Button
            type="button"
            disabled={
              busy ||
              data === undefined ||
              scripts.length === 0 ||
              hasUnconfirmableScript
            }
            onClick={() => void handleConfirm()}
          >
            {(confirmScripts.isPending || continuing) && (
              <Spinner className="mr-1.5 size-3.5" />
            )}
            {confirmScripts.isPending || continuing
              ? t("workflowRun.scriptConfirm.confirming")
              : t("workflowRun.scriptConfirm.confirmAction")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function ScriptConfirmationCard({
  item,
}: {
  item: WorkflowScriptConfirmationItem;
}) {
  const { t } = useTranslation();
  const isWorkspaceFile = item.sourceKind === "workspace_file";

  return (
    <div className="space-y-2.5 rounded-lg border border-border bg-card p-3.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <span className="truncate text-sm font-medium">{item.nodeTitle}</span>
          {item.nodeTitle !== item.nodeId && (
            <span className="font-mono text-[11px] text-muted-foreground">
              {item.nodeId}
            </span>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          <Badge variant="outline" className="font-mono text-[11px]">
            {item.runtime}
          </Badge>
          <Badge variant="secondary" className="text-[11px]">
            {isWorkspaceFile
              ? t("workflowRun.scriptConfirm.sourceWorkspaceFile")
              : t("workflowRun.scriptConfirm.sourceInline")}
          </Badge>
          <Badge
            variant={item.confirmed ? "secondary" : "destructive"}
            className="text-[11px]"
          >
            {item.confirmed
              ? t("workflowRun.scriptConfirm.confirmedBadge")
              : t("workflowRun.scriptConfirm.unconfirmedBadge")}
          </Badge>
          {item.applicableScope && (
            <Badge variant="outline" className="text-[11px]">
              {t("workflowRun.scriptConfirm.applicableScope", {
                scope: item.applicableScope,
              })}
            </Badge>
          )}
        </div>
      </div>

      <dl className="grid grid-cols-1 gap-1 text-xs text-muted-foreground sm:grid-cols-2">
        {isWorkspaceFile && item.filePath && (
          <div className="sm:col-span-2">
            <dt className="inline font-medium text-foreground">
              {t("workflowRun.scriptConfirm.filePath")}:{" "}
            </dt>
            <dd className="inline font-mono">{item.filePath}</dd>
          </div>
        )}
        {item.workingDir && (
          <div>
            <dt className="inline font-medium text-foreground">
              {t("workflowRun.scriptConfirm.workingDir")}:{" "}
            </dt>
            <dd className="inline font-mono">{item.workingDir}</dd>
          </div>
        )}
        <div>
          <dt className="inline font-medium text-foreground">
            {t("workflowRun.scriptConfirm.timeout")}:{" "}
          </dt>
          <dd className="inline font-mono">{item.timeoutMs} ms</dd>
        </div>
        {item.args.length > 0 && (
          <div className="sm:col-span-2">
            <dt className="inline font-medium text-foreground">
              {t("workflowRun.scriptConfirm.args")}:{" "}
            </dt>
            <dd>
              <ol className="list-decimal space-y-1 pl-5 font-mono whitespace-pre-wrap break-all">
                {item.args.map((arg, index) => (
                  <li key={index}>{JSON.stringify(arg)}</li>
                ))}
              </ol>
            </dd>
          </div>
        )}
        {item.inputs.length > 0 && (
          <div className="sm:col-span-2">
            <dt className="font-medium text-foreground">
              {t("workflowRun.scriptConfirm.inputs")}
            </dt>
            <dd>
              <ul className="space-y-1 font-mono whitespace-pre-wrap break-all">
                {item.inputs.map(({ name, selector }) => (
                  <li key={name}>
                    {name}: {JSON.stringify(selector)}
                  </li>
                ))}
              </ul>
            </dd>
          </div>
        )}
        <div className="sm:col-span-2">
          <dt className="inline font-medium text-foreground">
            {t("workflowRun.scriptConfirm.retry")}
            {": "}
          </dt>
          <dd className="inline">
            {item.retry.enabled
              ? t("workflowRun.scriptConfirm.retryDetails", item.retry)
              : t("workflowRun.scriptConfirm.retryDisabled")}
          </dd>
        </div>
        {item.executionProfile !== null && (
          <div className="min-w-0 sm:col-span-2">
            <dt className="font-medium text-foreground">
              {t("workflowRun.scriptConfirm.executionProfile")}
            </dt>
            <dd>
              <pre className="overflow-auto font-mono">
                {JSON.stringify(item.executionProfile, null, 2)}
              </pre>
            </dd>
          </div>
        )}
      </dl>

      {item.fileStatus === "too_large" ? (
        <p className="rounded-md bg-destructive/10 px-3 py-2 text-xs text-destructive">
          {t("workflowRun.scriptConfirm.fileTruncated")}
        </p>
      ) : item.fileStatus === "invalid_encoding" ? (
        <p className="rounded-md bg-destructive/10 px-3 py-2 text-xs text-destructive">
          {t("workflowRun.scriptConfirm.invalidEncoding")}
        </p>
      ) : item.fileStatus === "missing" ? (
        <p className="rounded-md bg-destructive/10 px-3 py-2 text-xs text-destructive">
          {t("workflowRun.scriptConfirm.fileMissing")}
        </p>
      ) : item.fileStatus === "invalid_path" ? (
        <p className="rounded-md bg-destructive/10 px-3 py-2 text-xs text-destructive">
          {t("workflowRun.scriptConfirm.fileInvalidPath")}
        </p>
      ) : item.fileStatus === "restore_unreviewable" ? (
        <p className="rounded-md bg-destructive/10 px-3 py-2 text-xs text-destructive">
          {t("workflowRun.scriptConfirm.restoreUnreviewable")}
        </p>
      ) : (
        <div className="space-y-1">
          <pre className="max-h-56 overflow-auto rounded-md bg-muted/60 p-3 font-mono text-xs leading-5 whitespace-pre-wrap break-all text-foreground">
            {isWorkspaceFile
              ? (item.fileContent ?? "")
              : (item.inlineCode ?? "")}
          </pre>
        </div>
      )}
    </div>
  );
}
