import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Button,
  Checkbox,
  toast,
} from "@ora/ui";
import type {
  RemoteCleaningProblem,
  RemoteConnection,
  RemoteConnectionDependent,
} from "@ora/contracts";
import { localizeContractError } from "../../i18n/contract-error";
import {
  useRemoteConnectionAction,
  useRemoteConnectionDependents,
} from "../../state/hooks/use-remote-connections";
import { useRunningOnServer } from "../../state/hooks/use-remote-operations";
import { DependentList } from "./connection-text";
import { CommandList, RunningOnServer } from "./running-on-server";

/** Confirms a deletion, or lists what has to be deleted first. The host decides again itself. */
export function ConnectionDeleteDialog({
  connection,
  onClose,
}: {
  connection: RemoteConnection;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const known = useRemoteConnectionDependents(connection.id, true);
  const [refused, setRefused] = useState<RemoteConnectionDependent[]>([]);
  const isConnected = connection.state.kind === "connected";
  // Only a server that can be reached can be cleaned, and nobody can do it later.
  const [wantsCleaning, setWantsCleaning] = useState(true);
  const cleanServer = isConnected && wantsCleaning;
  const [problem, setProblem] = useState<RemoteCleaningProblem | null>(null);
  const remove = useRemoteConnectionAction((client) =>
    client.delete({ id: connection.id, cleanServer }),
  );
  const running = useRunningOnServer({ kind: "connection", id: connection.id });
  const dependents = refused.length > 0 ? refused : (known.data ?? []);
  const isInUse = dependents.length > 0;
  const directory =
    connection.state.kind === "connected"
      ? connection.state.server.privateDirectory
      : "~/.ora-remote";
  const error = known.error ?? remove.error;

  return (
    <AlertDialog open onOpenChange={(open) => !open && onClose()}>
      {/* A long name or path must not add a sideways scroll bar. */}
      <AlertDialogContent className="grid-cols-1 overflow-x-hidden">
        <AlertDialogHeader>
          <AlertDialogTitle className="max-w-full break-words">
            {t("remote.delete.title", { name: connection.name })}
          </AlertDialogTitle>
          <AlertDialogDescription className="max-w-full break-words">
            {isInUse
              ? t("remote.delete.inUse")
              : t("remote.delete.description")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        {isInUse && <DependentList dependents={dependents} />}
        {!isInUse && (
          <>
            <RunningOnServer running={running} isConnectionDeleted />
            {isConnected && (
              <label className="flex items-start gap-2 text-sm">
                <Checkbox
                  checked={wantsCleaning}
                  onCheckedChange={(checked) => {
                    setWantsCleaning(checked === true);
                    setProblem(null);
                  }}
                />
                <span className="min-w-0 break-words">
                  {t("remote.delete.clean", { directory })}
                </span>
              </label>
            )}
            {!cleanServer && (
              <p className="break-words text-sm text-muted-foreground">
                {t(
                  isConnected
                    ? "remote.delete.notCleaned"
                    : "remote.delete.cannotClean",
                  { directory },
                )}
              </p>
            )}
            {problem !== null && <CleaningProblem problem={problem} />}
          </>
        )}
        {error !== null && (
          <p role="alert" className="break-words text-sm text-destructive">
            {localizeContractError(error, t)}
          </p>
        )}
        <AlertDialogFooter>
          <AlertDialogCancel>
            {t(isInUse ? "remote.delete.close" : "common.cancel")}
          </AlertDialogCancel>
          {!isInUse && (
            <Button
              variant="destructive"
              disabled={
                known.data === undefined ||
                running.isPending ||
                remove.isPending
              }
              onClick={() =>
                remove.mutate(undefined, {
                  onSuccess: (result) => {
                    if (result.kind === "inUse") {
                      setRefused(result.dependents);
                      return;
                    }
                    if (result.kind === "notCleaned") {
                      setProblem(result.problem);
                      return;
                    }
                    if (result.mayRun.length > 0)
                      toast.warning(t("remote.delete.mayRun"), {
                        description: result.mayRun.join("\n"),
                        duration: Infinity,
                        closeButton: true,
                      });
                    if (!result.credentialRemoved)
                      toast.warning(t("remote.delete.credentialKept"));
                    onClose();
                  },
                })
              }
            >
              {t("remote.delete.confirm")}
            </Button>
          )}
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

/** Nothing was deleted, and why. */
function CleaningProblem({ problem }: { problem: RemoteCleaningProblem }) {
  const { t } = useTranslation();
  return (
    <div role="alert" className="space-y-1.5 text-sm text-destructive">
      <p className="break-words">
        {t(`remote.delete.problem.${problem.kind}`, {
          detail: problem.kind === "refused" ? problem.detail : "",
        })}
      </p>
      {problem.kind === "stillRunning" && (
        <>
          {problem.commands.length > 0 && (
            <CommandList commands={problem.commands} />
          )}
          {problem.unreadable > 0 && (
            <p>
              {t("remote.delete.problem.unreadable", {
                count: problem.unreadable,
              })}
            </p>
          )}
        </>
      )}
    </div>
  );
}
