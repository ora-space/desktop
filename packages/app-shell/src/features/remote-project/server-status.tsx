import { useTranslation } from "react-i18next";
import { Button, cn } from "@ora/ui";
import { IconPlugConnectedX } from "@tabler/icons-react";
import type { RemoteConnection } from "@ora/contracts";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import { useRemoteConnectionAction } from "../../state/hooks/use-remote-connections";
import {
  nextConnectionAction,
  stateFailure,
} from "../remote-connection/connection-model";
import { FailureText } from "../remote-connection/connection-text";

/**
 * Says what keeps a server from being used and offers the one step that helps. Renders nothing
 * while it is connected.
 */
export function ServerStatus({
  connection,
  detail,
  className,
}: {
  connection: RemoteConnection;
  /** What the missing connection means where this is shown. */
  detail?: string;
  className?: string;
}) {
  const { t } = useTranslation();
  const showError = useContractErrorToast();
  const connect = useRemoteConnectionAction((client) =>
    client.connect({ id: connection.id }),
  );
  const { name, state } = connection;
  if (state.kind === "connected") return null;

  const failure = stateFailure(state);
  // A changed fingerprint may be someone else's server, so trying again is no way out.
  const isDangerous =
    failure !== null &&
    (failure.reason === "hostKeyChanged" || failure.reason === "hostKeyLost");
  const next = nextConnectionAction(state);
  const canConnect =
    !isDangerous &&
    (next === "connect" || next === "login" || next === "retry");

  return (
    <div
      role="status"
      data-server-state={state.kind}
      className={cn(
        "flex items-start gap-2 rounded-md border px-3 py-2 text-xs",
        isDangerous
          ? "border-destructive/40 bg-destructive/5"
          : "border-amber-500/30 bg-amber-500/5",
        className,
      )}
    >
      <IconPlugConnectedX
        className={cn(
          "mt-0.5 size-4 shrink-0",
          isDangerous
            ? "text-destructive"
            : "text-amber-600 dark:text-amber-400",
        )}
        aria-hidden="true"
      />
      <div className="min-w-0 flex-1 space-y-0.5">
        <p
          className={cn(
            "break-words font-medium",
            isDangerous
              ? "text-destructive"
              : "text-amber-700 dark:text-amber-300",
          )}
        >
          {t(`remoteProject.banner.${state.kind}`, { name })}
        </p>
        {failure !== null && <FailureText failure={failure} state={state} />}
        {detail !== undefined && (
          <p className="text-muted-foreground">{detail}</p>
        )}
      </div>
      {canConnect && (
        <Button
          type="button"
          size="xs"
          variant="outline"
          disabled={connect.isPending}
          onClick={() =>
            connect.mutate(undefined, {
              onError: (error) => showError(error, name),
            })
          }
        >
          {t(`remote.action.${next}`)}
        </Button>
      )}
    </div>
  );
}
