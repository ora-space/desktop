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
  toast,
} from "@ora/ui";
import type {
  RemoteConnection,
  RemoteConnectionDependent,
} from "@ora/contracts";
import { localizeContractError } from "../../i18n/contract-error";
import {
  useRemoteConnectionAction,
  useRemoteConnectionDependents,
} from "../../state/hooks/use-remote-connections";
import { DependentList } from "./connection-text";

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
  const remove = useRemoteConnectionAction((client) =>
    client.delete({ id: connection.id }),
  );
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
              : t("remote.delete.description", { directory })}
          </AlertDialogDescription>
        </AlertDialogHeader>
        {isInUse && <DependentList dependents={dependents} />}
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
              disabled={known.data === undefined || remove.isPending}
              onClick={() =>
                remove.mutate(undefined, {
                  onSuccess: (result) => {
                    if (result.kind === "inUse") {
                      setRefused(result.dependents);
                      return;
                    }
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
