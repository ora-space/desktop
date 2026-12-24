import { createContext } from "react";
import { useTranslation } from "react-i18next";
import type { RemoteCommandEnd, RemoteOperation } from "@ora/contracts";

/** Shows the card of an operation. Null where the conversation cannot be moved. */
export const OperationNavigation = createContext<
  ((operationId: string) => void) | null
>(null);

/** True while nobody can tell whether the commands that ran at last still do. */
export const OperationsUnconfirmed = createContext(false);

/** What is worth saying about an operation next to how far it got. */
export function useOperationNotes(operation: RemoteOperation | null): string[] {
  const { t } = useTranslation();
  const result = useOperationResult(operation);
  return operation?.subject.kind === "command" && operation.subject.background
    ? [t("chat.remoteCall.background"), ...result]
    : result;
}

/** The same where it is already said that the command is in the background. */
export function useOperationResult(
  operation: RemoteOperation | null,
): string[] {
  const { t } = useTranslation();
  if (operation === null) return [];
  const notes: string[] = [];
  const { state } = operation;
  const end = (value: RemoteCommandEnd) =>
    value.kind === "code"
      ? t("chat.remoteCall.exitCode", { code: value.value })
      : t("chat.remoteCall.signal", { signal: value.value });
  switch (state.kind) {
    case "sent":
    case "running":
      if (operation.stop?.pending)
        notes.push(t("chat.remoteCall.stopRequested"));
      break;
    case "exited":
      if (state.end.kind !== "code" || state.end.value !== 0)
        notes.push(end(state.end));
      break;
    case "stopped":
      notes.push(t(`chat.remoteCall.stopped.${state.reason}`));
      break;
    case "written":
      if (state.outsideProject) notes.push(t("chat.remoteCall.outsideProject"));
      break;
    case "notExecuted":
      notes.push(
        state.detail === null
          ? t("chat.remoteCall.neverArrived")
          : t("chat.remoteCall.refusal.rejected"),
      );
      break;
    case "unknown":
      break;
  }
  if (operation.mayRun && operation.finishedAt !== null)
    notes.push(
      operation.processes.length > 0
        ? t("chat.remoteCall.leftProcesses", {
            count: operation.processes.length,
          })
        : t("chat.remoteCall.mayRun"),
    );
  return notes;
}
