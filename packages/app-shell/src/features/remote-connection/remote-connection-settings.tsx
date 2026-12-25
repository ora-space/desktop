import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@ora/ui";
import { IconPlus } from "@tabler/icons-react";
import { useRemoteConnections } from "../../state/hooks/use-remote-connections";
import { ConnectionAddDialog } from "./connection-add-dialog";
import { ConnectionRow } from "./connection-row";

/** The one list of servers, where they are added, changed and deleted. */
export function RemoteConnectionSettings() {
  const { t } = useTranslation();
  const connections = useRemoteConnections();
  const [isAdding, setIsAdding] = useState(false);

  return (
    <div className="space-y-6">
      <div className="flex items-start justify-between gap-4">
        <div className="space-y-1">
          <h2 className="text-lg font-semibold">{t("remote.title")}</h2>
          <p className="text-sm leading-6 text-muted-foreground">
            {t("remote.description")}
          </p>
        </div>
        <Button size="sm" onClick={() => setIsAdding(true)}>
          <IconPlus />
          {t("remote.add")}
        </Button>
      </div>
      {connections.data === undefined ? (
        connections.isError ? (
          <div className="flex items-center gap-2">
            <p role="alert" className="text-xs text-destructive">
              {t("remote.loadError")}
            </p>
            <Button
              size="sm"
              variant="outline"
              onClick={() => void connections.refetch()}
            >
              {t("common.retry")}
            </Button>
          </div>
        ) : (
          <span role="status" className="text-xs text-muted-foreground">
            {t("remote.loading")}
          </span>
        )
      ) : connections.data.length === 0 ? (
        <p className="text-sm text-muted-foreground">{t("remote.empty")}</p>
      ) : (
        <ul className="divide-y divide-border border-y border-border">
          {connections.data.map((connection) => (
            <ConnectionRow key={connection.id} connection={connection} />
          ))}
        </ul>
      )}
      {isAdding && <ConnectionAddDialog onClose={() => setIsAdding(false)} />}
    </div>
  );
}
