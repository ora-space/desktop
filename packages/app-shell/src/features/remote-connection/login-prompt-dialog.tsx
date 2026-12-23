import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  Button,
  Checkbox,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Input,
} from "@ora/ui";
import { IconEye, IconEyeOff } from "@tabler/icons-react";
import type {
  RemoteConnection,
  RemotePrompt,
  RemotePromptAnswer,
} from "@ora/contracts";
import { localizeContractError } from "../../i18n/contract-error";
import {
  useRemoteConnectionAction,
  useRemoteConnections,
} from "../../state/hooks/use-remote-connections";
import { connectionAddress } from "./connection-model";

/**
 * Asks what a login the person started needs, on whatever page they are. Only such logins ask;
 * automatic ones end in "login required" instead. Several wait their turn.
 */
export function LoginPromptDialog() {
  const connections = useRemoteConnections();
  const asking = connections.data?.find(
    (connection) => connection.prompt !== null,
  );
  if (asking === undefined || asking.prompt === null) return null;
  // Keyed by question, so nothing typed for one is ever offered to the next.
  return (
    <PromptDialog
      key={asking.prompt.id}
      connection={asking}
      prompt={asking.prompt}
    />
  );
}

function PromptDialog({
  connection,
  prompt,
}: {
  connection: RemoteConnection;
  prompt: RemotePrompt;
}) {
  const { t } = useTranslation();
  const field = useId();
  const [value, setValue] = useState("");
  const [isShown, setIsShown] = useState(false);
  const [remember, setRemember] = useState(false);
  const answer = useRemoteConnectionAction(
    (client, given: RemotePromptAnswer) =>
      client.answerPrompt({
        connectionId: connection.id,
        promptId: prompt.id,
        answer: given,
      }),
  );
  const isAnswered = answer.isPending || answer.isSuccess;
  const address = connectionAddress(connection);
  const { kind } = prompt;

  return (
    <Dialog
      open
      onOpenChange={(open, details) => {
        // A click beside the dialog must not end the login by accident.
        if (details.reason === "outside-press") details.cancel();
        else if (!open && !isAnswered) answer.mutate({ kind: "cancel" });
      }}
    >
      <DialogContent className="gap-0 overflow-hidden p-0 sm:max-w-md">
        <form
          noValidate
          onSubmit={(event) => {
            event.preventDefault();
            if (isAnswered) return;
            answer.mutate(
              kind.kind === "hostKey"
                ? { kind: "confirm" }
                : { kind: "text", value, remember },
            );
          }}
        >
          <div className="space-y-4 p-4">
            <DialogHeader className="pr-8">
              <DialogTitle>
                {t(
                  kind.kind === "hostKey"
                    ? "remote.prompt.hostKeyTitle"
                    : "remote.prompt.title",
                  { name: connection.name },
                )}
              </DialogTitle>
              <DialogDescription>
                {kind.kind === "hostKey"
                  ? t("remote.prompt.hostKeyDescription", { address })
                  : t("remote.prompt.source", { address })}
              </DialogDescription>
            </DialogHeader>
            {kind.kind === "hostKey" ? (
              <div className="space-y-1">
                <p className="text-xs text-muted-foreground">
                  {t("remote.prompt.fingerprint", { kind: kind.keyKind })}
                </p>
                <code className="block select-text break-all rounded-md bg-muted p-2 text-sm">
                  {kind.fingerprint}
                </code>
              </div>
            ) : (
              <div className="space-y-3">
                {/* Shown as it came, because the server may have worded it. */}
                <p className="whitespace-pre-wrap break-words rounded-md bg-muted p-2 font-mono text-xs">
                  {prompt.text}
                </p>
                <div className="space-y-1.5">
                  <label htmlFor={field} className="text-sm font-medium">
                    {t(`remote.prompt.${kind.kind}`)}
                  </label>
                  <div className="flex gap-2">
                    <Input
                      id={field}
                      autoFocus
                      type={isShown ? "text" : "password"}
                      autoComplete="off"
                      spellCheck={false}
                      value={value}
                      disabled={isAnswered}
                      onChange={(event) => setValue(event.target.value)}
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
                {prompt.canRemember && (
                  <label className="flex items-center gap-2 text-sm">
                    <Checkbox
                      checked={remember}
                      disabled={isAnswered}
                      onCheckedChange={(checked) =>
                        setRemember(checked === true)
                      }
                      aria-label={t("remote.prompt.remember")}
                    />
                    {t("remote.prompt.remember")}
                  </label>
                )}
              </div>
            )}
            {answer.error !== null && (
              <p role="alert" className="break-words text-sm text-destructive">
                {localizeContractError(answer.error, t)}
              </p>
            )}
          </div>
          <DialogFooter className="mx-0 mb-0">
            <Button
              type="button"
              variant="outline"
              disabled={isAnswered}
              onClick={() => answer.mutate({ kind: "cancel" })}
            >
              {t("remote.prompt.cancel")}
            </Button>
            <Button type="submit" disabled={isAnswered}>
              {t(
                kind.kind === "hostKey"
                  ? "remote.prompt.confirm"
                  : "remote.prompt.submit",
              )}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
