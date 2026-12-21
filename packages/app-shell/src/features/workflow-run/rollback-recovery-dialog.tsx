import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import {
  type PreviewRollbackRecoveryResponse,
  RemoteContractError,
  type WorktreeHolder,
} from "@ora/contracts";
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Button,
} from "@ora/ui";
import { useContractsClient } from "../../contracts-client-context";
import { localizeContractError } from "../../i18n/contract-error";
import { openWorktreeHolder } from "../../state/notifications/attention-reminders";

interface Props {
  runId: string;
  checkpoint: string;
  resumeError: string;
  onClose: (completed: boolean) => void;
}

export function RollbackRecoveryDialog({
  runId,
  checkpoint,
  resumeError,
  onClose,
}: Props) {
  const { t } = useTranslation();
  const client = useContractsClient();
  const queryClient = useQueryClient();
  const [preview, setPreview] = useState<
    PreviewRollbackRecoveryResponse | null
  >(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [holders, setHolders] = useState<WorktreeHolder[]>([]);
  const [saved, setSaved] = useState<string | null>(null);
  const [failedSnapshot, setFailedSnapshot] = useState<string | null>(null);

  async function loadPreview() {
    setBusy(true);
    setError(null);
    setHolders([]);
    try {
      setPreview(
        await client.workflowRun.previewRollbackRecovery({ runId, checkpoint }),
      );
    } catch (cause) {
      if (
        cause instanceof RemoteContractError &&
        cause.payload.code === "workspace_busy"
      ) setHolders(cause.payload.params.holders);
      setError(localizeContractError(cause, t));
    } finally {
      setBusy(false);
    }
  }

  async function restore() {
    if (!preview) return;
    setBusy(true);
    setError(null);
    setHolders([]);
    try {
      const result = await client.workflowRun.restoreRollbackRecovery({
        runId,
        checkpoint,
        confirmation: preview.confirmation,
      });
      setSaved(result.preRestoreCheckpoint);
    } catch (cause) {
      if (
        cause instanceof RemoteContractError &&
        cause.payload.code === "workspace_busy"
      ) setHolders(cause.payload.params.holders);
      let message = `${localizeContractError(cause, t)}\n${
        t(
          "workflowRun.recovery.reviewAgain",
        )
      }`;
      if (
        cause instanceof RemoteContractError &&
        "preRestoreCheckpoint" in cause.payload.params &&
        typeof cause.payload.params.preRestoreCheckpoint === "string"
      ) {
        setFailedSnapshot(cause.payload.params.preRestoreCheckpoint);
      }
      if (
        cause instanceof RemoteContractError &&
        "unbackedPath" in cause.payload.params &&
        typeof cause.payload.params.unbackedPath === "string"
      ) {
        message = t("workflowRun.recovery.unbackedPath", {
          path: cause.payload.params.unbackedPath,
        });
      }
      setError(message);
      setPreview(null);
    } finally {
      setBusy(false);
    }
  }

  return (
    <AlertDialog
      open
      onOpenChange={(open) => {
        if (!open && !busy) onClose(saved !== null);
      }}
    >
      <AlertDialogContent className="sm:max-w-lg">
        <AlertDialogHeader>
          <AlertDialogTitle>{t("workflowRun.recovery.title")}</AlertDialogTitle>
          <AlertDialogDescription>
            {t("workflowRun.recovery.description")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <p
          role="alert"
          className="whitespace-pre-line break-words text-sm text-destructive"
        >
          {resumeError}
        </p>
        {preview &&
          saved === null &&
          (preview.changes.length > 0
            ? (
              <ul className="max-h-64 overflow-y-auto space-y-1 text-sm">
                {preview.changes.map(({ path, operation }) => (
                  <li key={path} className="break-all">
                    {t(
                      operation === "delete"
                        ? "workflowRun.recovery.deletePath"
                        : "workflowRun.recovery.restorePath",
                      { path },
                    )}
                  </li>
                ))}
              </ul>
            )
            : <p>{t("workflowRun.recovery.noChanges")}</p>)}
        {saved && (
          <p role="status" className="break-all text-sm">
            {t("workflowRun.recovery.done", { checkpoint: saved })}
          </p>
        )}
        {failedSnapshot && saved === null && (
          <p role="status" className="break-all text-sm text-muted-foreground">
            {t("workflowRun.recovery.failedSnapshot", {
              checkpoint: failedSnapshot,
            })}
          </p>
        )}
        {error && (
          <p
            role="alert"
            className="whitespace-pre-line break-words text-sm text-destructive"
          >
            {error}
          </p>
        )}
        {holders.filter((holder) =>
          holder.kind === "run" || holder.kind === "session"
        ).map((holder) => (
          <Button
            key={`${holder.kind}:${holder.id}`}
            variant="outline"
            size="sm"
            onClick={() => {
              void openWorktreeHolder(
                { client, queryClient },
                holder.kind as "run" | "session",
                holder.id,
                () => true,
              ).then((opened) => {
                if (opened) onClose(false);
              });
            }}
          >
            {t("workspace.busy.openHolder", { name: holder.name })}
          </Button>
        ))}
        <AlertDialogFooter>
          <AlertDialogCancel disabled={busy}>
            {t(saved === null ? "common.cancel" : "workflowRun.recovery.close")}
          </AlertDialogCancel>
          {saved === null &&
            (preview
              ? (
                <Button
                  variant="destructive"
                  disabled={busy || preview.changes.length === 0}
                  onClick={() => void restore()}
                >
                  {t("workflowRun.recovery.restore")}
                </Button>
              )
              : (
                <Button disabled={busy} onClick={() => void loadPreview()}>
                  {t("workflowRun.recovery.preview")}
                </Button>
              ))}
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
