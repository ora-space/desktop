import { useEffect, useRef, useState } from "react";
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
import type {
  RemoteConnection,
  RemotePrompt,
  RemotePromptAnswer,
} from "@ora/contracts";
import { localizeContractError } from "../../i18n/contract-error";
import {
  useRemoteConnectionAction,
  useRemoteConnectionDrafts,
  useRemoteConnections,
} from "../../state/hooks/use-remote-connections";
import { connectionAddress } from "./connection-model";
import { SecretFields } from "./form-fields";
import { hasTypedPassword, takePassword } from "./typed-passwords";

/**
 * Asks what a login the person started needs, on whatever page they are. Only such logins ask;
 * automatic ones end in "login required" instead. Several wait their turn. A password already
 * typed into the form that started the login is not asked for again.
 */
export function LoginPromptDialog() {
  const connections = useRemoteConnections();
  const drafts = useRemoteConnectionDrafts();
  const asking = [...(drafts.data ?? []), ...(connections.data ?? [])].find(
    (connection) => connection.prompt !== null,
  );
  if (asking === undefined || asking.prompt === null) return null;
  // Keyed by question, so nothing typed for one is ever offered to the next.
  return (
    <Question
      key={asking.prompt.id}
      connection={asking}
      prompt={asking.prompt}
    />
  );
}

interface QuestionProps {
  connection: RemoteConnection;
  prompt: RemotePrompt;
}

function Question({ connection, prompt }: QuestionProps) {
  const [isTyped, setIsTyped] = useState(
    () => prompt.kind.kind === "password" && hasTypedPassword(connection.id),
  );
  return isTyped ? (
    <TypedAnswer
      connection={connection}
      prompt={prompt}
      onFailed={() => setIsTyped(false)}
    />
  ) : (
    <PromptDialog connection={connection} prompt={prompt} />
  );
}

/** Answers with the password from the form and shows nothing meanwhile. */
function TypedAnswer({
  connection,
  prompt,
  onFailed,
}: QuestionProps & { onFailed: () => void }) {
  const { mutateAsync } = useAnswer(connection, prompt);
  const answered = useRef(false);
  useEffect(() => {
    if (answered.current) return;
    answered.current = true;
    const password = takePassword(connection.id);
    if (password === undefined) onFailed();
    // Not a callback of `mutate`: Strict Mode mounts twice, and the second mount never hears of it.
    else
      mutateAsync({
        kind: "text",
        value: password.value,
        remember: password.remember && prompt.canRemember,
      }).catch(onFailed);
  }, [connection.id, mutateAsync, onFailed, prompt.canRemember]);
  return null;
}

function useAnswer(connection: RemoteConnection, prompt: RemotePrompt) {
  return useRemoteConnectionAction((client, answer: RemotePromptAnswer) =>
    client.answerPrompt({
      connectionId: connection.id,
      promptId: prompt.id,
      answer,
    }),
  );
}

function PromptDialog({ connection, prompt }: QuestionProps) {
  const { t } = useTranslation();
  const [value, setValue] = useState("");
  const [remember, setRemember] = useState(false);
  const answer = useAnswer(connection, prompt);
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
      <DialogContent className="grid-cols-1 gap-0 overflow-hidden p-0 sm:max-w-md">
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
              <DialogTitle className="break-words leading-normal">
                {t(
                  kind.kind === "hostKey"
                    ? "remote.prompt.hostKeyTitle"
                    : "remote.prompt.title",
                  { name: connection.name },
                )}
              </DialogTitle>
              <DialogDescription className="break-words">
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
                <SecretFields
                  label={t(`remote.prompt.${kind.kind}`)}
                  autoFocus
                  value={value}
                  onChange={setValue}
                  remember={remember}
                  onRememberChange={
                    prompt.canRemember ? setRemember : undefined
                  }
                  disabled={isAnswered}
                />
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
