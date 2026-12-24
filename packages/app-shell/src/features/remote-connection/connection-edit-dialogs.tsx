import { useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import {
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  toast,
} from "@ora/ui";
import type {
  ChangeRemoteAddressResponse,
  RemoteConnection,
} from "@ora/contracts";
import { useRemoteConnectionAction } from "../../state/hooks/use-remote-connections";
import {
  draftOf,
  isLoginComplete,
  loginOf,
  parsePort,
  passwordOf,
} from "./connection-model";
import { FailureText } from "./connection-text";
import { AddressFields, LoginFields, TextField } from "./form-fields";
import { localizeFormError } from "./invalid-request";
import { offerPassword } from "./typed-passwords";

/** Longer than a login takes to ask, which it does on its own after the change is saved. */
const PASSWORD_OFFER_MS = 60_000;

interface EditDialogProps {
  connection: RemoteConnection;
  onClose: () => void;
}

/** The frame every edit shares: fields, the reason it did not work, and one submit button. */
function EditDialog({
  title,
  description,
  submitLabel,
  canSubmit,
  error,
  onSubmit,
  onClose,
  children,
}: {
  title: string;
  description: string;
  submitLabel: string;
  canSubmit: boolean;
  error: Error | null;
  onSubmit: () => void;
  onClose: () => void;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="grid-cols-1 gap-0 overflow-hidden p-0 sm:max-w-md">
        <form
          noValidate
          onSubmit={(event) => {
            event.preventDefault();
            if (canSubmit) onSubmit();
          }}
        >
          <div className="max-h-[calc(min(40rem,100dvh-2rem)-4.5rem)] space-y-4 overflow-y-auto p-4">
            <DialogHeader className="pr-8">
              <DialogTitle>{title}</DialogTitle>
              <DialogDescription>{description}</DialogDescription>
            </DialogHeader>
            {children}
            {error !== null && (
              <p role="alert" className="break-words text-sm text-destructive">
                {localizeFormError(error, t)}
              </p>
            )}
          </div>
          <DialogFooter className="mx-0 mb-0">
            <Button type="button" variant="outline" onClick={onClose}>
              {t("common.cancel")}
            </Button>
            <Button type="submit" disabled={!canSubmit}>
              {submitLabel}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function RenameDialog({ connection, onClose }: EditDialogProps) {
  const { t } = useTranslation();
  const [name, setName] = useState(connection.name);
  const rename = useRemoteConnectionAction((client) =>
    client.rename({ id: connection.id, name: name.trim() }),
  );
  return (
    <EditDialog
      title={t("remote.rename.title")}
      description={t("remote.rename.description")}
      submitLabel={t("common.save")}
      canSubmit={name.trim() !== "" && !rename.isPending}
      error={rename.error}
      onSubmit={() => rename.mutate(undefined, { onSuccess: onClose })}
      onClose={onClose}
    >
      <TextField
        label={t("remote.field.name")}
        value={name}
        onChange={(event) => setName(event.target.value)}
      />
    </EditDialog>
  );
}

export function LoginDialog({ connection, onClose }: EditDialogProps) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState(() =>
    draftOf(connection.login, connection.sshProgram),
  );
  const save = useRemoteConnectionAction(async (client) => {
    const withdraw = offerPassword(connection.id, passwordOf(draft));
    try {
      const saved = await client.setLogin({
        id: connection.id,
        ...loginOf(draft),
      });
      setTimeout(withdraw, PASSWORD_OFFER_MS);
      return saved;
    } catch (error) {
      withdraw();
      throw error;
    }
  });
  return (
    <EditDialog
      title={t("remote.loginMethod.title")}
      description={t("remote.loginMethod.description")}
      submitLabel={t("remote.loginMethod.submit")}
      canSubmit={isLoginComplete(draft) && !save.isPending}
      error={save.error}
      onSubmit={() =>
        save.mutate(undefined, {
          onSuccess: ({ credentialRemoved }) => {
            if (!credentialRemoved)
              toast.warning(t("remote.loginMethod.credentialKept"));
            onClose();
          },
        })
      }
      onClose={onClose}
    >
      <LoginFields
        draft={draft}
        onChange={setDraft}
        disabled={save.isPending}
        hasSavedPassword={
          connection.credentialSaved && connection.login.kind === "password"
        }
      />
    </EditDialog>
  );
}

/** Stays open when the address was not changed, so that it can be corrected. */
export function AddressDialog({ connection, onClose }: EditDialogProps) {
  const { t } = useTranslation();
  const [host, setHost] = useState(connection.host);
  const [port, setPort] = useState(connection.port?.toString() ?? "");
  const [result, setResult] = useState<ChangeRemoteAddressResponse | null>(
    null,
  );
  const change = useRemoteConnectionAction((client) =>
    client.changeAddress({
      id: connection.id,
      host: host.trim(),
      port: parsePort(port) ?? null,
    }),
  );
  const isUnchanged =
    host.trim() === connection.host && parsePort(port) === connection.port;
  return (
    <EditDialog
      title={t("remote.address.title")}
      description={t("remote.address.description")}
      submitLabel={
        change.isPending
          ? t("remote.address.checking")
          : t("remote.address.submit")
      }
      canSubmit={
        host.trim() !== "" &&
        parsePort(port) !== undefined &&
        !isUnchanged &&
        !change.isPending
      }
      error={change.error}
      onSubmit={() => {
        setResult(null);
        change.mutate(undefined, {
          onSuccess: (outcome) => {
            if (outcome.failure === null) onClose();
            else setResult(outcome);
          },
        });
      }}
      onClose={onClose}
    >
      <AddressFields
        host={host}
        port={port}
        onHostChange={setHost}
        onPortChange={setPort}
        disabled={change.isPending}
      />
      <p className="text-xs leading-5 text-muted-foreground">
        {t("remote.address.userHint")}
      </p>
      {result !== null && result.failure !== null && (
        <div role="alert" className="space-y-1">
          <p className="text-sm">
            {result.kind === "kept"
              ? t("remote.address.kept")
              : t("remote.address.changedWithFailure")}
          </p>
          <FailureText failure={result.failure} state={null} />
        </div>
      )}
    </EditDialog>
  );
}
