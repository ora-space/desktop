import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useStore } from "zustand";
import { useChatStore } from "../../chat-store-context";

/** Editing pauses delivery so the item under the caret cannot leave mid-edit. */
export function FollowUpList({
  sessionId,
  blocked,
}: {
  sessionId: string;
  blocked: boolean;
}) {
  const store = useChatStore();
  const queue = useStore(store, (state) => state.queues[sessionId]);
  const [edit, setEdit] = useState<{ id: string; text: string } | null>(null);
  const [invalid, setInvalid] = useState(false);
  const { t } = useTranslation();
  if (!queue) return null;
  const { pauseQueue, resumeQueue, removeQueued, editQueued } =
    store.getState();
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
          disabled={queue.paused && (!!edit || blocked || !queue.canDeliver())}
          onClick={() =>
            queue.paused ? resumeQueue(sessionId) : pauseQueue(sessionId)
          }
        >
          {queue.paused ? t("chat.queueResume") : t("chat.queuePause")}
        </button>
      </div>
      <ol className="divide-y">
        {queue.items.map((item, index) => (
          <li key={item.id} className="flex items-center gap-1 py-1">
            <span className="mr-1 text-muted-foreground tabular-nums">
              {index + 1}
            </span>
            {edit?.id === item.id ? (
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
                    if (editQueued(sessionId, item.id, edit.text))
                      setEdit(null);
                    else setInvalid(true);
                  }}
                >
                  {t("chat.queueSave")}
                </button>
                <button
                  type="button"
                  className={action}
                  onClick={() => setEdit(null)}
                >
                  {t("chat.queueCancel")}
                </button>
              </div>
            ) : (
              <>
                <span title={item.text} className="min-w-0 flex-1 truncate">
                  {item.text}
                </span>
                <button
                  type="button"
                  className={action}
                  disabled={!!edit}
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
