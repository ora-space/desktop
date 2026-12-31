import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  Button,
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from "@ora/ui";
import { IconPlus, IconServer } from "@tabler/icons-react";
import type { RemoteConnection } from "@ora/contracts";
import { OverflowText } from "../../components/overflow-text";
import {
  useRemoteConnectionAction,
  useRemoteConnections,
} from "../../state/hooks/use-remote-connections";
import type { DialogState } from "../../state/stores/ui-store";
import { ConnectionAddDialog } from "../remote-connection/connection-add-dialog";
import { connectionAddress } from "../remote-connection/connection-model";
import { ConnectionStateLabel } from "../remote-connection/connection-text";
import { DirectoryDialog } from "./directory-dialog";
import { LocationSwitch } from "./location-switch";
import { AgentPlaceNote } from "./title-notes";

type Step =
  | { kind: "chooseServer" }
  | { kind: "addServer" }
  | { kind: "directory"; connectionId: string; isNewServer: boolean };

/**
 * Creates a project on a server: which server, then which directory. Every entry point opens this
 * one flow at the step it already has an answer for.
 *
 * A server added on the way can be taken back with the cancel button of the directory step, which
 * says so. Closing the dialog in any other way keeps it: that is easily done by accident, and the
 * address and password would have to be entered again.
 */
export function RemoteProjectDialog({
  dialog,
  onClose,
}: {
  dialog: Extract<DialogState, { kind: "remoteProject" }>;
  onClose: () => void;
}) {
  const { data: connections } = useRemoteConnections();
  const [step, setStep] = useState<Step>(() =>
    dialog.from === "directory"
      ? {
          kind: "directory",
          connectionId: dialog.connectionId,
          isNewServer: false,
        }
      : { kind: dialog.from },
  );
  // The server was only just added, so nothing of it should stay, there as well as here.
  const remove = useRemoteConnectionAction(async (client, id: string) => {
    const { kind } = await client.delete({
      id,
      cleanServer: true,
      evenIfInUse: false,
    });
    if (kind === "notCleaned")
      await client.delete({ id, cleanServer: false, evenIfInUse: false });
  });

  // With no server to choose from, the first step is adding one.
  if (step.kind === "chooseServer" && connections?.length === 0)
    setStep({ kind: "addServer" });

  switch (step.kind) {
    case "chooseServer":
      if (connections === undefined) return null;
      return (
        <ServerDialog
          connections={connections}
          onClose={onClose}
          onAdd={() => setStep({ kind: "addServer" })}
          onChoose={(connectionId) =>
            setStep({ kind: "directory", connectionId, isNewServer: false })
          }
        />
      );
    case "addServer":
      return (
        <ConnectionAddDialog
          titleNote={<AgentPlaceNote />}
          onClose={onClose}
          onAdded={(connectionId) =>
            setStep({ kind: "directory", connectionId, isNewServer: true })
          }
        />
      );
    case "directory": {
      const connection = connections?.find(
        (candidate) => candidate.id === step.connectionId,
      );
      if (connection === undefined) return null;
      return (
        <ConnectedDirectoryDialog
          connection={connection}
          isNewServer={step.isNewServer}
          onCreated={onClose}
          onClose={onClose}
          onCancel={() => {
            if (step.isNewServer) remove.mutate(step.connectionId);
            onClose();
          }}
        />
      );
    }
  }
}

/** Connects the chosen server once, which may ask for a password: choosing it was the request. */
function ConnectedDirectoryDialog(props: {
  connection: RemoteConnection;
  isNewServer: boolean;
  onClose: () => void;
  onCancel: () => void;
  onCreated: () => void;
}) {
  const { id, state } = props.connection;
  const { mutate: connect } = useRemoteConnectionAction((client) =>
    client.connect({ id }),
  );
  const asked = useRef(false);
  useEffect(() => {
    if (asked.current) return;
    asked.current = true;
    if (
      state.kind === "disconnected" ||
      state.kind === "loginRequired" ||
      state.kind === "failed"
    )
      connect(undefined);
  }, [connect, state.kind]);
  return <DirectoryDialog {...props} />;
}

/** The servers already added, and the way to add another. */
function ServerDialog({
  connections,
  onChoose,
  onAdd,
  onClose,
}: {
  connections: RemoteConnection[];
  onChoose: (connectionId: string) => void;
  onAdd: () => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="grid-cols-1 sm:max-w-lg">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-1.5">
            {t("remoteProject.chooseServer.title")}
            <AgentPlaceNote />
          </DialogTitle>
        </DialogHeader>
        <LocationSwitch location="server" />
        <ul className="max-h-72 space-y-1 overflow-y-auto">
          {connections.map((connection, index) => (
            <li key={connection.id}>
              <button
                type="button"
                autoFocus={index === 0}
                className="flex w-full items-center gap-2.5 rounded-md border border-border px-3 py-2 text-left text-sm outline-none hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring"
                onClick={() => onChoose(connection.id)}
              >
                <IconServer
                  className="size-4 shrink-0 text-muted-foreground"
                  aria-hidden="true"
                />
                <span className="min-w-0 flex-1">
                  <OverflowText text={connection.name} />
                  <OverflowText
                    className="text-xs text-muted-foreground"
                    text={connectionAddress(connection)}
                  />
                </span>
                <ConnectionStateLabel state={connection.state} />
              </button>
            </li>
          ))}
        </ul>
        <Button type="button" variant="outline" onClick={onAdd}>
          <IconPlus />
          {t("remoteProject.chooseServer.add")}
        </Button>
      </DialogContent>
    </Dialog>
  );
}
