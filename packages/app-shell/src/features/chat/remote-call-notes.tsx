import { useContext, type ReactNode } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import { IconDeviceLaptop, IconServer } from "@tabler/icons-react";
import type { ChatToolCall } from "@ora/chat";
import type {
  RemoteCall,
  RemoteSkill,
  RemoteUploadProgress,
} from "@ora/contracts";
import { OperationsUnconfirmed, useOperationNotes } from "./operation-notes";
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
  const notes = useOperationNotes(call?.operation ?? null);
  const isUnconfirmed = useContext(OperationsUnconfirmed);
  if (call?.skill !== undefined && call.refusal !== "rejected")
    return skillNotes(call.skill, call.refusal, t);
  if (call !== undefined && call.refusal !== null)
    return [t(`chat.remoteCall.refusal.${call.refusal}`)];
  return isUnconfirmed && call?.operation?.mayRun
    ? [...notes, t("chat.remoteCall.unconfirmed")]
    : notes;
}

/** 100 % is left to the end of the upload, since the server still checks the files. */
function uploadProgress({ sentBytes, totalBytes }: RemoteUploadProgress) {
  // A small skill would read "0.0 of 0.0".
  const megabytes = (bytes: number) =>
    Math.max(bytes === 0 ? 0 : 0.1, bytes / 1024 / 1024).toFixed(1);
  return {
    percent: Math.min(
      99,
      Math.floor((100 * sentBytes) / Math.max(1, totalBytes)),
    ),
    sent: megabytes(sentBytes),
    total: megabytes(totalBytes),
  };
}

/** What became of a skill that was to be used on the server. */
function skillNotes(
  { state }: RemoteSkill,
  refusal: RemoteCall["refusal"],
  t: TFunction,
): string[] {
  switch (state.kind) {
    case "ready":
      return [];
    case "loading":
      return [
        state.progress === undefined
          ? t("chat.remoteCall.skill.loading")
          : t("chat.remoteCall.skill.loadingProgress", {
              ...uploadProgress(state.progress),
            }),
      ];
    case "notOffered":
      return [
        t("chat.remoteCall.skill.notOffered", {
          reason: t(`chat.serverSkillExclusion.${state.reason}`),
        }),
      ];
    case "notLoaded":
      if (refusal === null) return [t("chat.remoteCall.skill.interrupted")];
      return refusal === "disconnected"
        ? [t("chat.remoteCall.skill.notLoaded")]
        : [t(`chat.remoteCall.refusal.${refusal}`)];
    default:
      return [t(`chat.remoteCall.skill.${state.kind}`)];
  }
}
