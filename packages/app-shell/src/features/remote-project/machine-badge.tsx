import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@ora/ui";
import {
  IconDeviceLaptop,
  IconServer,
  IconServerOff,
} from "@tabler/icons-react";
import type {
  RemoteConnection,
  TestRemoteConnectionResponse,
} from "@ora/contracts";
import { OverflowText } from "../../components/overflow-text";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import {
  useRemoteConnectionAction,
  useRemoteConnections,
} from "../../state/hooks/use-remote-connections";
import {
  useRemoteWorkspace,
  type RemoteWorkspace,
} from "../../state/hooks/use-remote-workspace";
import { SSH_CONNECTIONS_AVAILABLE } from "../remote-connection/availability";
import { RenameDialog } from "../remote-connection/connection-edit-dialogs";
import {
  connectionAddress,
  nextConnectionAction,
} from "../remote-connection/connection-model";
import { ConnectionStateLabel } from "../remote-connection/connection-text";
import { TestReport } from "../remote-connection/test-report";

const BADGE_CLASS =
  "flex h-8 max-w-64 shrink-0 items-center gap-1.5 rounded-md border border-border/60 px-2 text-xs text-muted-foreground";

/**
 * Says which machine the project on screen is on, whatever the state of its connection.
 *
 * A project on this computer is only labelled once a server was added; before that there is
 * nothing to tell apart and the title bar stays as it was.
 */
export function MachineBadge({
  workspaceId,
}: {
  workspaceId: string | undefined;
}) {
  const { t } = useTranslation();
  const remote = useRemoteWorkspace(workspaceId);
  const { data: connections } = useRemoteConnections(SSH_CONNECTIONS_AVAILABLE);
  if (workspaceId === undefined) return null;
  if (remote !== null) return <ServerBadge remote={remote} />;
  if (connections === undefined || connections.length === 0) return null;
  return (
    <span
      className={BADGE_CLASS}
      title={t("remoteProject.machine.localHint")}
      data-machine="local"
    >
      <IconDeviceLaptop className="size-3.5 shrink-0" aria-hidden="true" />
      {t("remoteProject.machine.local")}
    </span>
  );
}

/** The server's name and state, its real address on hover, and what can be done about it. */
function ServerBadge({ remote }: { remote: RemoteWorkspace }) {
  const { t } = useTranslation();
  const { connection, isConnectionDeleted, path } = remote;
  const [open, setOpen] = useState<"rename" | "test" | null>(null);
  const showError = useContractErrorToast();
  const connect = useRemoteConnectionAction((client, id: string) =>
    client.connect({ id }),
  );
  const disconnect = useRemoteConnectionAction((client, id: string) =>
    client.disconnect({ id }),
  );
  const reconnect = useRemoteConnectionAction(async (client, id: string) => {
    await client.disconnect({ id });
    return client.connect({ id });
  });

  // Nothing can be done about a server whose connection is gone, so there is no menu.
  if (isConnectionDeleted) {
    return (
      <Tooltip>
        <TooltipTrigger
          render={<span className={BADGE_CLASS} data-machine="deleted" />}
        >
          <IconServerOff className="size-3.5 shrink-0" aria-hidden="true" />
          {t("remoteProject.machine.deleted")}
        </TooltipTrigger>
        <TooltipContent side="bottom" className="max-w-80 leading-5">
          {t("remoteProject.deleted.hint")}
        </TooltipContent>
      </Tooltip>
    );
  }

  // Still loading the connections: the project is known to be on a server already.
  if (connection === undefined) {
    return (
      <span className={BADGE_CLASS} data-machine="server">
        <IconServer className="size-3.5 shrink-0" aria-hidden="true" />
        {t("remoteProject.machine.server")}
      </span>
    );
  }

  const { id, name, state } = connection;
  const onError = (error: Error) => showError(error, name);
  const next = nextConnectionAction(state);
  const isUp = next === "disconnect";
  return (
    <>
      <DropdownMenu>
        {/* The tooltip has its own element: on the menu's button it keeps a mouse press from
            opening the menu. */}
        <Tooltip>
          <TooltipTrigger render={<span className="flex shrink-0" />}>
            <DropdownMenuTrigger
              render={
                <button
                  type="button"
                  data-machine="server"
                  aria-label={t("remoteProject.machine.menu", { name })}
                  className={`${BADGE_CLASS} outline-none transition-colors hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring`}
                />
              }
            >
              <IconServer className="size-3.5 shrink-0" aria-hidden="true" />
              <span className="truncate text-foreground">{name}</span>
              <ConnectionStateLabel state={state} />
            </DropdownMenuTrigger>
          </TooltipTrigger>
          <TooltipContent
            side="bottom"
            className="block max-w-96 space-y-1 leading-5"
          >
            <ServerFacts connection={connection} path={path} />
          </TooltipContent>
        </Tooltip>
        <DropdownMenuContent align="end" className="w-44">
          {!isUp && (
            <DropdownMenuItem
              onClick={() =>
                (next === "cancel" ? disconnect : connect).mutate(id, {
                  onError,
                })
              }
            >
              {t(`remote.action.${next}`)}
            </DropdownMenuItem>
          )}
          <DropdownMenuItem onClick={() => setOpen("test")}>
            {t("remote.action.test")}
          </DropdownMenuItem>
          {isUp && (
            <>
              <DropdownMenuItem
                onClick={() => reconnect.mutate(id, { onError })}
              >
                {t("remoteProject.machine.reconnect")}
              </DropdownMenuItem>
              <DropdownMenuItem
                onClick={() => disconnect.mutate(id, { onError })}
              >
                {t("remote.action.disconnect")}
              </DropdownMenuItem>
            </>
          )}
          <DropdownMenuItem onClick={() => setOpen("rename")}>
            {t("remote.action.rename")}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      {open === "rename" && (
        <RenameDialog connection={connection} onClose={() => setOpen(null)} />
      )}
      {open === "test" && (
        <TestDialog connection={connection} onClose={() => setOpen(null)} />
      )}
    </>
  );
}

/** What identifies the server beyond the name people gave it. */
function ServerFacts({
  connection,
  path,
}: {
  connection: RemoteConnection;
  path: string;
}) {
  const { t } = useTranslation();
  return (
    <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 text-left">
      <dt className="text-muted-foreground">
        {t("remoteProject.machine.address")}
      </dt>
      <dd className="break-all">{connectionAddress(connection)}</dd>
      <dt className="text-muted-foreground">
        {t("remoteProject.machine.directory")}
      </dt>
      <dd className="break-all">{path}</dd>
      <dd className="col-span-2 mt-1 break-words text-muted-foreground">
        {t("remoteProject.mode.hint", { name: connection.name })}
      </dd>
    </dl>
  );
}

/** Tests the connection as it opens, since that is what the user just asked for. */
function TestDialog({
  connection,
  onClose,
}: {
  connection: RemoteConnection;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [report, setReport] = useState<TestRemoteConnectionResponse | null>(
    null,
  );
  const showError = useContractErrorToast();
  const test = useRemoteConnectionAction((client) =>
    client.test({ id: connection.id }),
  );
  const { mutateAsync } = test;
  const started = useRef(false);
  const mounted = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  useEffect(() => {
    if (started.current) return;
    started.current = true;
    // Not callbacks of `mutate`: Strict Mode mounts twice, and the second mount never hears of them.
    mutateAsync(undefined).then(setReport, (error: Error) => {
      // A dialog that was closed meanwhile must not close the one that is open now.
      if (!mounted.current) return;
      showError(error, connection.name);
      onClose();
    });
  }, [connection.name, mutateAsync, onClose, showError]);
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="grid-cols-1 sm:max-w-md">
        <DialogHeader className="pr-8">
          <DialogTitle>{t("remote.action.test")}</DialogTitle>
          <DialogDescription render={<div />}>
            <OverflowText
              text={`${connection.name} · ${connectionAddress(connection)}`}
            />
          </DialogDescription>
        </DialogHeader>
        <TestReport connection={connection} report={report} />
      </DialogContent>
    </Dialog>
  );
}
