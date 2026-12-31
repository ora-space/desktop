import { currentModel, type QueueTarget } from "@ora/chat";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useStore } from "zustand";
import { useChatStore } from "../../chat-store-context";

/** The session target key contains the workspace and agent identifiers. */
function describeTarget(key: string): string {
  try {
    const parts: unknown = JSON.parse(key);
    if (Array.isArray(parts) && parts.every((item) => typeof item === "string"))
      return parts.join(" · ");
  } catch {
    return key;
  }
  return key;
}

/** Editing pauses delivery so the item under the caret cannot leave mid-edit. */
export function FollowUpList({
  target,
  sessionId,
  blocked,
}: {
  target: QueueTarget;
  sessionId: string;
  blocked: boolean;
}) {
  const store = useChatStore();
  const queue = useStore(store, (state) => state.queues[sessionId]);
  const issue = useStore(store, (state) => state.queueRecoveryIssue(sessionId));
  const current = useStore(
    store,
    (state) =>
      currentModel(state.conversations[sessionId]?.configOptions ?? [])?.value,
  );
  const model = target.intent
    ? target.intent.model
    : (current ??
      (target.identity === queue?.identity ? queue.model : undefined));
  const edit = queue?.edit;
  const setEdit = (draft?: { id: string; text: string }) =>
    store.getState().draftQueued(sessionId, draft);
  const [invalid, setInvalid] = useState(false);
  const { t } = useTranslation();
  if (issue === "unreadable")
    return <p role="alert">{t("chat.queueUnreadable")}</p>;
  if (!queue)
    return issue === "limit" ? (
      <p role="alert">{t("chat.queueOverLimit")}</p>
    ) : null;
  const { pauseQueue, resumeQueue, removeQueued, editQueued } =
    store.getState();
  const unknown = queue.items.some((item) => item.delivery === "unknown");
  const changed =
    !!target.intent ||
    (current === undefined && queue.model !== undefined) ||
    queue.identity !== target.identity ||
    queue.model !== model;
  const unavailable = !target.ready();
  const action =
    "shrink-0 rounded px-1.5 py-1 text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-50";
  return (
    <section
      aria-label={t("chat.queued")}
      className="mb-2 max-h-44 overflow-auto rounded-xl border bg-background px-3 py-1.5 text-xs"
    >
      <div className="flex items-center justify-between gap-2">
        <span role="status" className="font-medium">
          {queue.paused ? t("chat.queuePaused") : t("chat.queued")} ·{" "}
          {queue.items.length}
        </span>
        <button
          type="button"
          className={action}
          disabled={
            queue.paused &&
            (!!issue || !!edit || blocked || unavailable || unknown)
          }
          onClick={() =>
            queue.paused
              ? resumeQueue(sessionId, target, changed)
              : pauseQueue(sessionId)
          }
        >
          {queue.paused
            ? changed
              ? t("chat.queueConfirm")
              : t("chat.queueResume")
            : t("chat.queuePause")}
        </button>
      </div>
      {queue.manualOnly && <p>{t("chat.queueManual")}</p>}
      {issue === "limit" && <p role="alert">{t("chat.queueOverLimit")}</p>}
      {issue === "damaged" && <p role="alert">{t("chat.queueDamaged")}</p>}
      {queue.writeFailed && <p role="alert">{t("chat.queueStorage")}</p>}
      {unavailable && <p role="alert">{t("chat.queueChanged")}</p>}
      {changed && !queue.unreadable && (
        <p className="break-all" role="alert">
          {t("chat.queueTarget")} {describeTarget(queue.identity)} ·{" "}
          {queue.model ?? "—"} → {describeTarget(target.identity)} ·{" "}
          {model ?? "—"}
        </p>
      )}
      {unknown && <p role="alert">{t("chat.queueUnknown")}</p>}
      <ol className="divide-y">
        {queue.items.map((item, index) => (
          <li key={item.id} className="flex items-center gap-1 py-1">
            <span className="mr-1 text-muted-foreground tabular-nums">
              {index + 1}
            </span>
            {item.delivery === "sending" ? (
              <>
                <span className="min-w-0 flex-1 truncate">{item.text}</span>
                <span>{t("chat.queueSending")}</span>
              </>
            ) : edit?.id === item.id ? (
              <div className="min-w-0 flex-1">
                <textarea
                  autoFocus
                  aria-label={t("chat.queueEdit")}
                  className="w-full resize-y rounded border p-2 text-sm"
                  value={edit.text}
                  onChange={(event) => {
                    setEdit({ ...edit, text: event.target.value });
                    setInvalid(false);
                  }}
                />
                {invalid && <p role="alert">{t("chat.queueInvalid")}</p>}
                <button
                  type="button"
                  className={action}
                  onClick={() => {
                    setInvalid(!editQueued(sessionId, item.id, edit.text));
                  }}
                >
                  {t("chat.queueSave")}
                </button>
                <button
                  type="button"
                  className={action}
                  onClick={() => setEdit()}
                >
                  {t("chat.queueCancel")}
                </button>
              </div>
            ) : (
              <>
                <span title={item.text} className="min-w-0 flex-1 truncate">
                  {item.quarantined ? t("chat.queueDamagedItem") : item.text}
                </span>
                <button
                  type="button"
                  className={action}
                  disabled={!!edit || !!item.quarantined}
                  onClick={() => {
                    pauseQueue(sessionId);
                    setInvalid(false);
                    setEdit(item);
                  }}
                >
                  {t("chat.queueEdit")}
                </button>
                <button
                  type="button"
                  className={action}
                  onClick={() => removeQueued(sessionId, item.id)}
                >
                  {t("chat.queueRemove")}
                </button>
              </>
            )}
          </li>
        ))}
      </ol>
    </section>
  );
}
