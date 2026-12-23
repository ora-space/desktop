import type { ChatHostNote, ChatToolCall, ChatTurn } from "@ora/chat";
import type { RemoteNews, RemoteOperation } from "@ora/contracts";
import { REMOTE_CALL_KEY, remoteCall } from "./remote-call";

/** Written by the backend, see `REMOTE_NEWS_META_KEY` there. */
const REMOTE_NEWS_KEY = "ora/remote-news";

/** What this note is about. */
export function remoteNews(note: ChatHostNote): RemoteNews | undefined {
  const news = note.metadata[REMOTE_NEWS_KEY];
  return typeof news === "object" && news !== null && "topic" in news
    ? (news as RemoteNews)
    : undefined;
}

/** Whether the user said anything in this turn. Ora also begins turns by itself. */
export function isWrittenByUser({ userMessage }: ChatTurn): boolean {
  return (
    (userMessage.hostNotes ?? []).length === 0 ||
    userMessage.content !== "" ||
    userMessage.structuredContent !== undefined
  );
}

/**
 * Brings the card of every operation up to date, wherever in the conversation it is.
 *
 * A card records how things were when its turn ended. What came later is known from two places:
 * Ora's list has the state, and later messages and calls have what the command printed.
 */
export function withLatestOperations(
  turns: ChatTurn[],
  operations: RemoteOperation[],
): ChatTurn[] {
  if (operations.length === 0) return turns;
  const latest = new Map(operations.map((item) => [item.id, item]));
  const output = laterOutput(turns);
  return turns.map((turn) => {
    let isChanged = false;
    const items = turn.items.map((item) => {
      if (item.kind !== "toolCall") return item;
      const call = remoteCall(item);
      const operation = latest.get(call?.operation?.id ?? "");
      if (call === undefined || operation === undefined) return item;
      isChanged = true;
      const metadata = {
        ...(item.metadata as Record<string, unknown>),
        [REMOTE_CALL_KEY]: { ...call, operation },
      };
      return {
        ...item,
        metadata,
        content: output.get(operation.id) ?? item.content,
      };
    });
    return isChanged ? { ...turn, items } : turn;
  });
}

/** The last that is known of the output of commands that went on after their turn. */
function laterOutput(turns: ChatTurn[]): Map<string, ChatToolCall["content"]> {
  const output = new Map<string, ChatToolCall["content"]>();
  for (const turn of turns) {
    for (const note of turn.userMessage.hostNotes ?? []) {
      const news = remoteNews(note);
      if (news?.topic.kind !== "operation" || news.topic.output === "")
        continue;
      output.set(news.topic.operation.id, [
        { type: "content", content: { type: "text", text: news.topic.output } },
      ]);
    }
    for (const item of turn.items) {
      if (item.kind !== "toolCall" || item.content.length === 0) continue;
      const belongsTo = remoteCall(item)?.belongsTo;
      if (belongsTo != null) output.set(belongsTo, item.content);
    }
  }
  return output;
}
