import type { UseQueryResult } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import type { ListRunningRemoteOperationsResponse } from "@ora/contracts";
import { localizeContractError } from "../../i18n/contract-error";

/** Tells before a deletion which commands on the server it ends. Empty if there are none. */
export function RunningOnServer({
  running,
  isConnectionDeleted = false,
}: {
  running: UseQueryResult<ListRunningRemoteOperationsResponse>;
  /** Ora cannot end them later if the connection goes as well. */
  isConnectionDeleted?: boolean;
}) {
  const { t } = useTranslation();
  if (running.isError) {
    return (
      <p role="alert" className="break-words text-sm text-destructive">
        {t("remote.running.failed", {
          problem: localizeContractError(running.error, t),
        })}
      </p>
    );
  }
  const operations = running.data?.operations ?? [];
  if (running.data === undefined || operations.length === 0) return null;
  return (
    <div className="min-w-0 space-y-1.5 text-sm" data-running-on-server>
      <p>
        {t(
          running.data.isCertain
            ? "remote.running.ends"
            : "remote.running.uncertain",
        )}
      </p>
      <CommandList
        commands={operations.map(({ subject }) =>
          subject.kind === "command" ? subject.command : subject.path,
        )}
      />
      {!running.data.isCertain && !isConnectionDeleted && (
        <p>{t("remote.running.later")}</p>
      )}
    </div>
  );
}

/**
 * Commands, or files that are being changed. A command without text is one whose record nobody
 * can read any more; it still runs, so it is listed and says so.
 */
export function CommandList({ commands }: { commands: string[] }) {
  const { t } = useTranslation();
  return (
    <ul className="max-h-32 space-y-1 overflow-y-auto rounded-md border border-border p-2">
      {commands.map((command, index) =>
        command === "" ? (
          <li key={index} className="text-xs italic text-muted-foreground">
            {t("remote.running.unreadable")}
          </li>
        ) : (
          <li key={index} className="break-all font-mono text-xs">
            {command}
          </li>
        ),
      )}
    </ul>
  );
}
