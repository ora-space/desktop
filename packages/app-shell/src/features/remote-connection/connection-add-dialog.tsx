import { useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import {
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@ora/ui";
import { IconLoader2 } from "@tabler/icons-react";
import type { TestRemoteConnectionResponse } from "@ora/contracts";
import {
  useRemoteConnectionAction,
  useRemoteConnectionDrafts,
  useRemoteConnections,
} from "../../state/hooks/use-remote-connections";
import {
  connectionAddress,
  NEW_LOGIN,
  isLoginComplete,
  loginOf,
  parsePort,
  passwordOf,
} from "./connection-model";
import { AddressFields, LoginFields, TextField } from "./form-fields";
import { localizeFormError } from "./invalid-request";
import { TestReport } from "./test-report";
import { offerPassword } from "./typed-passwords";

/**
 * Adds a server. The test runs against a draft the host keeps, so a server that passed stays logged
 * in once it is saved. Leaving without saving discards the draft; what that takes is up to the host.
 */
export function ConnectionAddDialog({
  onClose,
  onAdded,
  titleNote,
}: {
  onClose: () => void;
  /** Takes over from here with the added server, for a flow that goes on after this dialog. */
  onAdded?: (connectionId: string) => void;
  /** What the flow has to say about servers, beside the title. */
  titleNote?: ReactNode;
}) {
  const { t } = useTranslation();
  const connections = useRemoteConnections();
  const drafts = useRemoteConnectionDrafts();
  const [name, setName] = useState("");
  const [host, setHost] = useState("");
  const [port, setPort] = useState("");
  const [user, setUser] = useState("");
  const [login, setLogin] = useState(NEW_LOGIN);
  const [report, setReport] = useState<TestRemoteConnectionResponse | null>(
    null,
  );
  const [error, setError] = useState<string | null>(null);
  const [draftId, setDraftId] = useState<string | null>(null);
  // Set when the dialog is left, also while the host still works on the test.
  const left = useRef(false);

  const discard = useRemoteConnectionAction((client, id: string) =>
    client.discardDraft({ id }),
  );
  const keep = useRemoteConnectionAction((client, id: string) =>
    client.keepDraft({ id }),
  );
  const test = useRemoteConnectionAction(async (client) => {
    const draft = await client.draft({
      replaces: draftId,
      name: name.trim() === "" ? host.trim() : name.trim(),
      host: host.trim(),
      port: parsePort(port) ?? null,
      user: user.trim(),
      ...loginOf(login),
    });
    if (left.current) {
      await client.discardDraft({ id: draft.id });
      return null;
    }
    setDraftId(draft.id);
    const withdraw = offerPassword(draft.id, passwordOf(login));
    try {
      return await client.test({ id: draft.id });
    } finally {
      withdraw();
    }
  });

  const duplicate = connections.data?.find(
    (connection) =>
      connection.user === user.trim() &&
      connection.host === host.trim() &&
      connection.port === parsePort(port),
  );
  const isTesting = test.isPending;
  const canTest =
    host.trim() !== "" &&
    user.trim() !== "" &&
    parsePort(port) !== undefined &&
    isLoginComplete(login);
  const hasPassed = report !== null && report.failure === null;

  /** Whatever was tested no longer describes the form. */
  const edited = () => {
    setReport(null);
    setError(null);
  };
  const leave = () => {
    left.current = true;
    if (draftId !== null) discard.mutate(draftId);
    onClose();
  };
  const onError = (cause: Error) => setError(localizeFormError(cause, t));
  const runTest = () => {
    edited();
    test.mutate(undefined, { onSuccess: setReport, onError });
  };
  const save = () => {
    if (draftId === null || keep.isPending) return;
    keep.mutate(draftId, {
      onSuccess: ({ id }) => {
        if (onAdded === undefined) onClose();
        else onAdded(id);
      },
      onError,
    });
  };

  return (
    <Dialog open onOpenChange={(open) => !open && leave()}>
      <DialogContent className="grid-cols-1 gap-0 overflow-hidden p-0 sm:max-w-lg">
        <form
          noValidate
          aria-busy={isTesting}
          onSubmit={(event) => {
            event.preventDefault();
            if (isTesting) return;
            if (hasPassed) save();
            else if (canTest) runTest();
          }}
        >
          <div className="max-h-[calc(min(44rem,100dvh-2rem)-4.5rem)] space-y-4 overflow-y-auto p-4">
            <DialogHeader className="pr-8">
              <DialogTitle className="flex items-center gap-1.5">
                {t("remote.add")}
                {titleNote}
              </DialogTitle>
              <DialogDescription>
                {t("remote.add.description")}
              </DialogDescription>
            </DialogHeader>
            <AddressFields
              autoFocus
              host={host}
              port={port}
              disabled={isTesting}
              onHostChange={(value) => {
                setHost(value);
                edited();
              }}
              onPortChange={(value) => {
                setPort(value);
                edited();
              }}
            />
            <TextField
              label={t("remote.field.user")}
              value={user}
              disabled={isTesting}
              onChange={(event) => {
                setUser(event.target.value);
                edited();
              }}
            />
            <LoginFields
              draft={login}
              disabled={isTesting}
              onChange={(draft) => {
                setLogin(draft);
                edited();
              }}
            />
            <TextField
              label={t("remote.field.name")}
              hint={t("remote.field.nameHint")}
              value={name}
              disabled={isTesting}
              onChange={(event) => {
                setName(event.target.value);
                edited();
              }}
            />
            {/* Only a hint: after a server was set up anew, adding it again is the way back. */}
            {duplicate !== undefined && (
              <p
                role="status"
                className="break-words text-sm text-muted-foreground"
              >
                {t("remote.add.duplicate", {
                  name: `${duplicate.name} (${connectionAddress(duplicate)})`,
                })}
              </p>
            )}
            {error !== null && (
              <p role="alert" className="break-words text-sm text-destructive">
                {error}
              </p>
            )}
            {(isTesting || report !== null) && (
              <TestReport
                key={test.submittedAt}
                connection={drafts.data?.find(
                  (connection) => connection.id === draftId,
                )}
                report={report}
              />
            )}
          </div>
          <DialogFooter className="mx-0 mb-0">
            <Button type="button" variant="outline" onClick={leave}>
              {t("common.cancel")}
            </Button>
            {hasPassed ? (
              <Button type="submit" disabled={keep.isPending}>
                {onAdded === undefined
                  ? t("common.save")
                  : t("remote.add.next")}
              </Button>
            ) : (
              <Button type="submit" disabled={!canTest || isTesting}>
                {isTesting && <IconLoader2 className="animate-spin" />}
                {isTesting
                  ? t("remote.action.testing")
                  : t("remote.action.test")}
              </Button>
            )}
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
