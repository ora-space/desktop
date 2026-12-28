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
import {
  useDeleteProject,
  useDeleteSession,
} from "../../state/hooks/use-workspace-mutations";
import { DependentList } from "./connection-text";
import { CommandList, RunningOnServer } from "./running-on-server";

/**
 * Confirms a deletion. Projects and sessions that use the connection are listed first, because
 * they stay and nothing can be done in them afterwards. One choice deletes everything that goes
 * with the connection: those projects and sessions, and what Ora keeps on the server. The host
 * deletes a connection in use only when told that this list was shown.
 */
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
  const [problem, setProblem] = useState<RemoteCleaningProblem | null>(null);
  const [chosen, setChosen] = useState<boolean | null>(null);
  const running = useRunningOnServer({ kind: "connection", id: connection.id });
  const dependents = refused.length > 0 ? refused : (known.data ?? []);
  const isInUse = dependents.length > 0;
  // Projects and sessions are deleted only when the person says so. With none, the choice is
  // about the server alone, which nobody can clean once the connection is gone.
  const deletesAll = chosen ?? !isInUse;
  // Only a server that can be reached can be cleaned.
  const cleanServer = isConnected && deletesAll;
  const idsOf = (kind: RemoteConnectionDependent["kind"]) =>
    dependents
      .filter((dependent) => dependent.kind === kind)
      .map((dependent) => dependent.id);
  const remove = useRemoteConnectionAction((client) =>
    client.delete({ id: connection.id, cleanServer, evenIfInUse: isInUse }),
  );
  const deleteSession = useDeleteSession();
  const deleteProject = useDeleteProject();
  const [isDeletingDependents, setIsDeletingDependents] = useState(false);
  /**
   * After the connection, so that a deletion that was refused costs nothing. Sessions go first,
   * as when a project is deleted in the sidebar: a project is not deleted under a running one.
   */
  const deleteDependents = async () => {
    setIsDeletingDependents(true);
    try {
      for (const sessionId of idsOf("session"))
        await deleteSession.mutateAsync({ sessionId, listSync: "defer" });
      for (const projectId of idsOf("project")) {
        const { keptAgentDirectory } = await deleteProject.mutateAsync({
          projectId,
        });
        if (keptAgentDirectory !== undefined)
          toast.warning(t("delete.keptAgentDirectory"), {
            description: keptAgentDirectory,
            duration: Infinity,
            closeButton: true,
          });
      }
    } catch (error) {
      toast.error(t("remote.delete.dependentsKept"), {
        description: localizeContractError(error as Error, t),
      });
    } finally {
      setIsDeletingDependents(false);
    }
  };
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
            {t("remote.delete.description")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        {isInUse && (
          <div className="space-y-1.5 text-sm">
            <p className="break-words">
              {t("remote.delete.inUse", {
                projects: idsOf("project").length,
                sessions: idsOf("session").length,
              })}
            </p>
            <DependentList dependents={dependents} />
          </div>
        )}
        <RunningOnServer running={running} isConnectionDeleted />
        {(isInUse || isConnected) && (
          <label className="flex items-start gap-2 text-sm">
            <Checkbox
              checked={deletesAll}
              onCheckedChange={(checked) => {
                setChosen(checked === true);
                setProblem(null);
              }}
            />
            <span className="min-w-0 break-words">
              {t(isInUse ? "remote.delete.withAll" : "remote.delete.clean")}
            </span>
          </label>
        )}
        <p className="break-words text-sm text-muted-foreground">
          {t(
            cleanServer
              ? "remote.delete.cleaned"
              : isConnected
                ? "remote.delete.notCleaned"
                : "remote.delete.cannotClean",
            { directory },
          )}
        </p>
        {problem !== null && <CleaningProblem problem={problem} />}
        {error !== null && (
          <p role="alert" className="break-words text-sm text-destructive">
            {localizeContractError(error, t)}
          </p>
        )}
        <AlertDialogFooter>
          <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
          <Button
            variant="destructive"
            disabled={
              known.data === undefined ||
              running.isPending ||
              remove.isPending ||
              isDeletingDependents
            }
            onClick={() =>
              remove.mutate(undefined, {
                onSuccess: async (result) => {
                  // Something began to use it since the list was shown: show the list again.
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
                  if (isInUse && deletesAll) await deleteDependents();
                  onClose();
                },
              })
            }
          >
            {t("remote.delete.confirm")}
          </Button>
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
