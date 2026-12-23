import type { ChatHostNote, ChatTurn } from "./types.ts";
import type * as acp from "@agentclientprotocol/sdk";

/** Written by the backend on text that Ora adds to a user turn, see `REMOTE_NEWS_META_KEY` there. */
const HOST_NOTE_KEY = "ora/remote-news";

/** Reads a chunk of a user turn that Ora wrote, or nothing for the user's own words. */
export function hostNote(chunk: acp.ContentChunk): ChatHostNote | undefined {
  const { content } = chunk;
  const metadata = content._meta;
  if (content.type !== "text" || metadata == null) return undefined;
  return HOST_NOTE_KEY in metadata
    ? { text: content.text, metadata }
    : undefined;
}

/**
 * Picks the recorded turns that came after everything on screen.
 *
 * A turn sent from here has no number in common with its record: it carries the time of the send,
 * which is a little earlier. So the first recorded turn since then is the same one, if it says the
 * same. One that never reached the agent was not recorded, and then nothing is dropped.
 */
export function turnsAfter(
  shown: ChatTurn[],
  recorded: ChatTurn[],
): ChatTurn[] {
  const last = shown.at(-1);
  if (last === undefined) return recorded;
  const since = recorded.filter((turn) => turn.createdAt >= last.createdAt);
  const [first] = since;
  return first !== undefined && saysTheSame(first, last)
    ? since.slice(1)
    : since;
}

function saysTheSame(one: ChatTurn, other: ChatTurn): boolean {
  const words = ({ userMessage }: ChatTurn) =>
    JSON.stringify([
      userMessage.content.trim(),
      userMessage.hostNotes?.map((note) => note.text) ?? [],
    ]);
  return words(one) === words(other);
}
