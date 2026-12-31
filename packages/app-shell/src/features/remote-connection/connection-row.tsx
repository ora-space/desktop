import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  Button,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  toast,
} from "@ora/ui";
import { IconDots, IconLoader2 } from "@tabler/icons-react";
import type {
  RemoteConnection,
  RemoteConnectionState,
  TestRemoteConnectionResponse,
} from "@ora/contracts";
import { OverflowText } from "../../components/overflow-text";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import { useRemoteConnectionAction } from "../../state/hooks/use-remote-connections";
import { connectionAddress, stateFailure } from "./connection-model";
import { ConnectionDeleteDialog } from "./connection-delete-dialog";
import { ConnectionDetails } from "./connection-details";
import {
  AddressDialog,
  LoginDialog,
  RenameDialog,
} from "./connection-edit-dialogs";
import { ConnectionStateLabel, FailureText } from "./connection-text";
import { TestReport } from "./test-report";

type OpenDialog = "rename" | "address" | "login" | "delete";

/** One saved server: its state, what to do about it, and everything that can be changed. */
export function ConnectionRow({
  connection,
}: {
  connection: RemoteConnection;
}) {
  const { t } = useTranslation();
  const showError = useContractErrorToast();
  const [dialog, setDialog] = useState<OpenDialog | null>(null);
  const [showsDetails, setShowsDetails] = useState(false);
  const [report, setReport] = useState<TestRemoteConnectionResponse | null>(
    null,
  );
  const { id, name, state } = connection;
  const onError = (error: Error) => showError(error, name);

  const connect = useRemoteConnectionAction((client) => client.connect({ id }));
  const disconnect = useRemoteConnectionAction((client) =>
    client.disconnect({ id }),
  );
  const test = useRemoteConnectionAction((client) => client.test({ id }));
  const forget = useRemoteConnectionAction((client) =>
    client.forgetCredential({ id }),
  );

  const failure = stateFailure(state);
  const next = nextAction(state);
  const act = () => {
    setReport(null);
    if (next === "disconnect" || next === "cancel")
      disconnect.mutate(undefined, { onError });
    else connect.mutate(undefined, { onError });
  };
  const closeDialog = () => setDialog(null);

  return (
    <li className="space-y-3 py-4">
      <div className="flex items-start gap-3">
        <div className="min-w-0 flex-1 space-y-1">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
            <h3 className="min-w-0 text-sm font-medium">
              <OverflowText text={name} />
            </h3>
            <ConnectionStateLabel state={state} />
          </div>
          <OverflowText
            className="text-xs text-muted-foreground"
            text={[
              connectionAddress(connection),
              ...(connection.credentialSaved
                ? [t("remote.credentialSaved")]
                : []),
            ].join(" · ")}
          />
        </div>
        <Button
          size="sm"
          variant="outline"
          disabled={test.isPending}
          title={t("remote.testHint")}
          onClick={() => {
            setReport(null);
            test.mutate(undefined, { onSuccess: setReport, onError });
          }}
        >
          {test.isPending && <IconLoader2 className="animate-spin" />}
          {test.isPending
            ? t("remote.action.testing")
            : t("remote.action.test")}
        </Button>
        <Button
          size="sm"
          variant={
            next === "disconnect" || next === "cancel" ? "outline" : "default"
          }
          onClick={act}
        >
          {t(`remote.action.${next}`)}
        </Button>
        <DropdownMenu>
          <DropdownMenuTrigger
            render={
              <Button
                size="icon-sm"
                variant="ghost"
                aria-label={t("remote.action.more", { name })}
              />
            }
          >
            <IconDots />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-52">
            <DropdownMenuItem onClick={() => setDialog("rename")}>
              {t("remote.action.rename")}
            </DropdownMenuItem>
            <DropdownMenuItem onClick={() => setDialog("address")}>
              {t("remote.action.changeAddress")}
            </DropdownMenuItem>
            <DropdownMenuItem onClick={() => setDialog("login")}>
              {t("remote.action.changeLogin")}
            </DropdownMenuItem>
            <DropdownMenuItem
              disabled={!connection.credentialSaved}
              onClick={() =>
                forget.mutate(undefined, {
                  onError,
                  onSuccess: ({ removed }) =>
                    removed
                      ? toast.success(t("remote.forget.done"))
                      : toast.warning(t("remote.forget.kept")),
                })
              }
            >
              {t("remote.action.forget")}
            </DropdownMenuItem>
            <DropdownMenuSeparator />
            <DropdownMenuItem
              variant="destructive"
              onClick={() => setDialog("delete")}
            >
              {t("remote.action.delete")}
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
      {/* The report names the same failure in its step. */}
      {failure !== null && report === null && !test.isPending && (
        <FailureText failure={failure} state={state} />
      )}
      {connection.notice !== null && (
        <p role="status" className="text-xs leading-5 text-muted-foreground">
          {t(`remote.notice.${connection.notice}`)}
        </p>
      )}
      {(test.isPending || report !== null) && (
        <TestReport
          key={test.submittedAt}
          connection={connection}
          report={report}
        />
      )}
      <button
        type="button"
        aria-expanded={showsDetails}
        className="text-xs text-muted-foreground underline-offset-2 hover:underline"
        onClick={() => setShowsDetails((shown) => !shown)}
      >
        {t("remote.details")}
      </button>
      {showsDetails && <ConnectionDetails connection={connection} />}
      {dialog === "rename" && (
        <RenameDialog connection={connection} onClose={closeDialog} />
      )}
      {dialog === "address" && (
        <AddressDialog connection={connection} onClose={closeDialog} />
      )}
      {dialog === "login" && (
        <LoginDialog connection={connection} onClose={closeDialog} />
      )}
      {dialog === "delete" && (
        <ConnectionDeleteDialog connection={connection} onClose={closeDialog} />
      )}
    </li>
  );
}

/** The one step that moves a connection on from its state. */
function nextAction(state: RemoteConnectionState) {
  switch (state.kind) {
    case "disconnected":
      return "connect";
    case "connecting":
    case "awaitingInput":
    case "preparing":
      return "cancel";
    case "connected":
    case "reconnecting":
      return "disconnect";
    case "loginRequired":
      return "login";
    case "failed":
      return "retry";
  }
}
