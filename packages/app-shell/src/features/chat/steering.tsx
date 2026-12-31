import { useTranslation } from "react-i18next";
import { useStore } from "zustand";
import { useChatStore } from "../../chat-store-context";

export function GuidanceNotice({
  sessionId,
  onQueue,
}: {
  sessionId: string;
  onQueue?: (text: string) => boolean;
}) {
  const { t } = useTranslation();
  const store = useChatStore();
  const item = useStore(store, (s) => s.guidance[sessionId]);
  if (!item) return null;
  const dismiss = () => store.getState().dismissGuidance(sessionId);
  return (
    <div role="status" className="mb-2 rounded-lg border px-3 py-2 text-xs">
      <div className="font-medium">{t(`chat.steer.${item.status}`)}</div>
      <p className="my-1 max-h-24 select-text overflow-auto whitespace-pre-wrap break-words">
        {item.text}
      </p>
      {item.status === "not_sent" && onQueue && (
        <button
          type="button"
          className="mr-4 underline"
          onClick={() => {
            if (onQueue(item.text)) dismiss();
          }}
        >
          {t("chat.queue")}
        </button>
      )}
      {item.status !== "pending" && (
        <button type="button" className="underline" onClick={dismiss}>
          {t("chat.steer.dismiss")}
        </button>
      )}
    </div>
  );
}
