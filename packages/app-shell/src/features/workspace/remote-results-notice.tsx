import { useTranslation } from "react-i18next";
import { Button } from "@ora/ui";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import { useContinueRemoteSession } from "../../state/hooks/use-remote-operations";

/** Says why nothing can be changed on a server that is connected. */
export function RemoteCheckNotice({
  server,
  problem,
}: {
  server: string;
  problem: string;
}) {
  const { t } = useTranslation();
  return (
    <p
      role="status"
      data-remote-check
      className="rounded-md border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-800 dark:text-amber-300"
    >
      {t("chat.remoteCheck.failing", { server, problem })}
    </p>
  );
}

/** Says that the agent has results to get but waits for the user, who can let it go on. */
export function RemoteResultsNotice({ sessionId }: { sessionId: string }) {
  const { t } = useTranslation();
  const showError = useContractErrorToast();
  const goOn = useContinueRemoteSession(sessionId);
  return (
    <div
      role="status"
      data-remote-results
      className="flex items-center gap-3 rounded-md border border-border bg-muted/40 px-3 py-2 text-xs"
    >
      <p className="min-w-0 flex-1 text-muted-foreground">
        {t("chat.remoteResults.waiting")}
      </p>
      <Button
        type="button"
        size="sm"
        variant="outline"
        disabled={goOn.isPending}
        onClick={() =>
          goOn.mutate(undefined, { onError: (error) => showError(error) })
        }
      >
        {t("chat.remoteResults.continue")}
      </Button>
    </div>
  );
}
