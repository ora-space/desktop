import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { IconDeviceLaptop, IconServer } from "@tabler/icons-react";
import type { ChatToolCall } from "@ora/chat";
import type { RemoteCall, RemoteCommandEnd } from "@ora/contracts";
import { isLocalCall, remoteCall } from "./remote-call";

const NOTE_CLASS =
  "inline-flex min-w-0 shrink-0 items-center gap-1 text-[11px] text-muted-foreground";

/** Which machine a call acted on, where the two can be confused. */
export function CallMachine({ tool }: { tool: ChatToolCall }) {
  const { t } = useTranslation();
  const call = remoteCall(tool);
  if (call !== undefined) {
    return (
      <span className={NOTE_CLASS} data-call-machine="server">
        <IconServer className="size-3 shrink-0" aria-hidden="true" />
        <span className="max-w-32 truncate" title={call.server}>
          {call.server}
        </span>
      </span>
    );
  }
  if (!isLocalCall(tool)) return null;
  return (
    <span
      className={NOTE_CLASS}
      data-call-machine="local"
      title={t("chat.remoteCall.localHint")}
    >
      <IconDeviceLaptop className="size-3 shrink-0" aria-hidden="true" />
      {t("chat.remoteCall.local")}
    </span>
  );
}

/** What Ora knows about the result beyond the status every card has. */
export function CallOutcome({ tool }: { tool: ChatToolCall }) {
  const notes = useOutcomeNotes(remoteCall(tool));
  if (notes.length === 0) return null;
  return (
    <span className={NOTE_CLASS} data-call-outcome>
      {notes.join(" · ")}
    </span>
  );
}

/** The status slot of a card. A call that never ran neither failed nor finished. */
export function CallStatus({
  tool,
  children,
}: {
  tool: ChatToolCall;
  children: ReactNode;
}) {
  const call = remoteCall(tool);
  const isExecuted =
    call === undefined ||
    ((call.refusal === null ||
      call.tool === "read" ||
      call.tool === "search") &&
      call.operation?.state.kind !== "notExecuted");
  return isExecuted ? children : null;
}

function useOutcomeNotes(call: RemoteCall | undefined): string[] {
  const { t } = useTranslation();
  if (call === undefined) return [];
  if (call.refusal !== null)
    return [t(`chat.remoteCall.refusal.${call.refusal}`)];
  const { operation } = call;
  if (operation === null) return [];
  const notes: string[] = [];
  const { state, subject } = operation;
  const end = (value: RemoteCommandEnd) =>
    value.kind === "code"
      ? t("chat.remoteCall.exitCode", { code: value.value })
      : t("chat.remoteCall.signal", { signal: value.value });
  if (subject.kind === "command" && subject.background)
    notes.push(t("chat.remoteCall.background"));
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
  if (operation.processes.length > 0 && operation.finishedAt !== null)
    notes.push(
      t("chat.remoteCall.leftProcesses", { count: operation.processes.length }),
    );
  return notes;
}
