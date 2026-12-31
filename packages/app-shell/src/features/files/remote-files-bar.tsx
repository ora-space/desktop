import { useTranslation } from "react-i18next";
import { IconPlugConnectedX, IconServer } from "@tabler/icons-react";
import { OverflowText } from "../../components/overflow-text";
import type { RemoteWorkspace } from "../../state/hooks/use-remote-workspace";

/** Names the server and directory the files come from, and warns when they may be out of date. */
export function RemoteFilesBar({ remote }: { remote: RemoteWorkspace }) {
  const { t } = useTranslation();
  const { connection, isConnected, path } = remote;
  return (
    <div className="shrink-0 border-b border-border text-xs">
      <p className="flex items-center gap-1.5 px-3 py-1.5 text-muted-foreground">
        <IconServer className="size-3.5 shrink-0" aria-hidden="true" />
        {connection !== undefined && (
          <OverflowText
            className="max-w-1/2 shrink-0 text-foreground"
            text={connection.name}
          />
        )}
        <span className="min-w-0 font-mono" data-selectable>
          <OverflowText text={path} />
        </span>
      </p>
      {connection !== undefined && !isConnected && (
        <p
          role="status"
          className="flex items-center gap-1.5 bg-amber-500/10 px-3 py-1.5 text-amber-700 dark:text-amber-300"
        >
          <IconPlugConnectedX
            className="size-3.5 shrink-0"
            aria-hidden="true"
          />
          {t("files.serverDisconnected")}
        </p>
      )}
    </div>
  );
}
