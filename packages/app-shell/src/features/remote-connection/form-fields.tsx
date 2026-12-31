import {
  useId,
  useState,
  type ComponentProps,
  type KeyboardEvent,
} from "react";
import { useTranslation } from "react-i18next";
import { Button, Checkbox, Input, RadioGroup, RadioGroupItem } from "@ora/ui";
import { IconEye, IconEyeOff } from "@tabler/icons-react";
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

/** A password or passphrase, hidden unless asked for, and whether to keep it. */
export function SecretFields({
  label,
  value,
  onChange,
  remember,
  onRememberChange,
  disabled,
  autoFocus,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  remember: boolean;
  /** Absent where it cannot be kept. */
  onRememberChange?: (remember: boolean) => void;
  disabled: boolean;
  autoFocus?: boolean;
}) {
  const { t } = useTranslation();
  const id = useId();
  const [isShown, setIsShown] = useState(false);
  return (
    <div className="space-y-3">
      <div className="space-y-1.5">
        <label htmlFor={id} className="text-sm font-medium">
          {label}
        </label>
        <div className="flex gap-2">
          <Input
            id={id}
            autoFocus={autoFocus}
            type={isShown ? "text" : "password"}
            autoComplete="off"
            spellCheck={false}
            value={value}
            disabled={disabled}
            onChange={(event) => onChange(event.target.value)}
          />
          <Button
            type="button"
            size="icon"
            variant="ghost"
            aria-label={t(
              isShown ? "remote.prompt.hide" : "remote.prompt.show",
            )}
            onClick={() => setIsShown((shown) => !shown)}
          >
            {isShown ? <IconEyeOff /> : <IconEye />}
          </Button>
        </div>
      </div>
      {onRememberChange !== undefined && (
        <label className="flex items-center gap-2 text-sm">
          <Checkbox
            checked={remember}
            disabled={disabled}
            onCheckedChange={(checked) => onRememberChange(checked === true)}
            aria-label={t("remote.prompt.remember")}
          />
          {t("remote.prompt.remember")}
        </label>
      )}
    </div>
  );
}

const METHODS = ["automaticKey", "keyFile", "password"] as const;

/** Chooses the one way to log in, with what it needs right below it. */
export function LoginFields({
  draft,
  onChange,
  disabled,
  hasSavedPassword = false,
}: {
  draft: LoginDraft;
  onChange: (draft: LoginDraft) => void;
  disabled: boolean;
  /** The login uses the remembered password and does not ask for one. */
  hasSavedPassword?: boolean;
}) {
  const { t } = useTranslation();
  const label = useId();
  const needs = {
    automaticKey: (
      <p className="text-xs leading-5 text-muted-foreground">
        {t("remote.login.automaticKeyHint")}
      </p>
    ),
    keyFile: (
      <TextField
        label={t("remote.field.keyPath")}
        placeholder="~/.ssh/id_ed25519"
        value={draft.keyPath}
        disabled={disabled}
        onChange={(event) =>
          onChange({ ...draft, keyPath: event.target.value })
        }
      />
    ),
    password: hasSavedPassword ? (
      <p className="text-xs leading-5 text-muted-foreground">
        {t("remote.credentialSaved")}
      </p>
    ) : (
      <SecretFields
        label={t("remote.prompt.password")}
        value={draft.password}
        disabled={disabled}
        onChange={(password) => onChange({ ...draft, password })}
        remember={draft.remember}
        onRememberChange={(remember) => onChange({ ...draft, remember })}
      />
    ),
  };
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
            <div key={method} className="space-y-2">
              <label className="flex items-center gap-2 text-sm">
                <RadioGroupItem
                  value={method}
                  aria-label={t(`remote.login.${method}`)}
                />
                {t(`remote.login.${method}`)}
              </label>
              {draft.kind === method && (
                // In a text field these keys move the cursor, not the choice around it.
                <div className="pb-1 pl-6" onKeyDown={keepCursorKeys}>
                  {needs[method]}
                </div>
              )}
            </div>
          ))}
        </RadioGroup>
      </div>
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

function keepCursorKeys(event: KeyboardEvent) {
  if (/^(Arrow|Home$|End$)/.test(event.key)) event.stopPropagation();
}

/** Host and port, side by side. */
export function AddressFields({
  host,
  port,
  onHostChange,
  onPortChange,
  disabled,
  autoFocus,
}: {
  host: string;
  port: string;
  onHostChange: (host: string) => void;
  onPortChange: (port: string) => void;
  disabled: boolean;
  /** Starts in the host field, where the form comes after other things that take focus. */
  autoFocus?: boolean;
}) {
  const { t } = useTranslation();
  return (
    <div className="grid grid-cols-[minmax(0,1fr)_7rem] items-start gap-3">
      <TextField
        label={t("remote.field.host")}
        hint={t("remote.field.hostHint")}
        value={host}
        disabled={disabled}
        autoFocus={autoFocus}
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
