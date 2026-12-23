import { useId, type ComponentProps } from "react";
import { useTranslation } from "react-i18next";
import { Input, RadioGroup, RadioGroupItem } from "@ora/ui";
import { parsePort, type LoginDraft } from "./connection-model";

/** One labeled text field with a hint or an error below it. */
export function TextField({
  label,
  hint,
  error,
  ...input
}: ComponentProps<typeof Input> & {
  label: string;
  hint?: string;
  error?: string;
}) {
  const id = useId();
  const note = error ?? hint;
  return (
    <div className="space-y-1.5">
      <label htmlFor={id} className="text-sm font-medium">
        {label}
      </label>
      <Input
        id={id}
        autoComplete="off"
        autoCapitalize="off"
        spellCheck={false}
        aria-invalid={error !== undefined}
        aria-describedby={note === undefined ? undefined : `${id}-note`}
        {...input}
      />
      {note !== undefined && (
        <p
          id={`${id}-note`}
          className={
            error === undefined
              ? "text-xs leading-5 text-muted-foreground"
              : "text-xs leading-5 text-destructive"
          }
        >
          {note}
        </p>
      )}
    </div>
  );
}

const METHODS = ["automaticKey", "keyFile", "password"] as const;

/** Chooses the one way to log in. The password itself is asked for by the login. */
export function LoginFields({
  draft,
  onChange,
  disabled,
}: {
  draft: LoginDraft;
  onChange: (draft: LoginDraft) => void;
  disabled: boolean;
}) {
  const { t } = useTranslation();
  const label = useId();
  return (
    <div className="space-y-3">
      <div className="space-y-2">
        <span id={label} className="text-sm font-medium">
          {t("remote.field.login")}
        </span>
        <RadioGroup
          aria-labelledby={label}
          value={draft.kind}
          onValueChange={(kind) =>
            onChange({ ...draft, kind: kind as LoginDraft["kind"] })
          }
          disabled={disabled}
        >
          {METHODS.map((method) => (
            <label key={method} className="flex items-center gap-2 text-sm">
              <RadioGroupItem
                value={method}
                aria-label={t(`remote.login.${method}`)}
              />
              {t(`remote.login.${method}`)}
            </label>
          ))}
        </RadioGroup>
        {draft.kind === "automaticKey" && (
          <p className="text-xs leading-5 text-muted-foreground">
            {t("remote.login.automaticKeyHint")}
          </p>
        )}
      </div>
      {draft.kind === "keyFile" && (
        <TextField
          label={t("remote.field.keyPath")}
          placeholder="~/.ssh/id_ed25519"
          value={draft.keyPath}
          disabled={disabled}
          onChange={(event) =>
            onChange({ ...draft, keyPath: event.target.value })
          }
        />
      )}
      <details>
        <summary className="cursor-pointer text-xs text-muted-foreground">
          {t("remote.advanced")}
        </summary>
        <div className="pt-2">
          <TextField
            label={t("remote.field.sshProgram")}
            hint={t("remote.field.sshProgramHint")}
            value={draft.sshProgram}
            disabled={disabled}
            onChange={(event) =>
              onChange({ ...draft, sshProgram: event.target.value })
            }
          />
        </div>
      </details>
    </div>
  );
}

/** Host and port, side by side. */
export function AddressFields({
  host,
  port,
  onHostChange,
  onPortChange,
  disabled,
}: {
  host: string;
  port: string;
  onHostChange: (host: string) => void;
  onPortChange: (port: string) => void;
  disabled: boolean;
}) {
  const { t } = useTranslation();
  return (
    <div className="grid grid-cols-[minmax(0,1fr)_7rem] items-start gap-3">
      <TextField
        label={t("remote.field.host")}
        hint={t("remote.field.hostHint")}
        value={host}
        disabled={disabled}
        onChange={(event) => onHostChange(event.target.value)}
      />
      <TextField
        label={t("remote.field.port")}
        placeholder={t("remote.field.portPlaceholder")}
        inputMode="numeric"
        value={port}
        disabled={disabled}
        error={
          parsePort(port) === undefined
            ? t("remote.field.portInvalid")
            : undefined
        }
        onChange={(event) => onPortChange(event.target.value)}
      />
    </div>
  );
}
