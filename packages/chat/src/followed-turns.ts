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
 * Brings what is on screen level with the record: turns that came later are added below, and one
 * that the record knows more of is shown as recorded. Every other turn stays the very same.
 */
export function withRecorded(
  shown: ChatTurn[],
  recorded: ChatTurn[],
): ChatTurn[] {
  const added = turnsAfter(shown, recorded);
  const known = recorded.slice(0, recorded.length - added.length);
  const [last, lastKnown] = [shown.at(-1), known.at(-1)];
  return [
    ...shown.map((turn) => {
      const record =
        numberOf(turn) === undefined
          ? // Only the end of the conversation can be told apart by its words.
            turn === last && lastKnown && isSameTurn(turn, lastKnown)
            ? lastKnown
            : undefined
          : known.find((other) => numberOf(other) === numberOf(turn));
      return record === undefined ? turn : completed(turn, record);
    }),
    ...added,
  ];
}

/**
 * Picks the recorded turns that came after everything on screen.
 *
 * A turn has the same number on screen and in its record, so whatever was added to it meanwhile, it
 * is not taken for another one. Older records have no numbers. There the first turn since the
 * last one was sent is the same, if it says the same; a turn that never reached the agent was not
 * recorded, and then nothing is dropped.
 */
export function turnsAfter(
  shown: ChatTurn[],
  recorded: ChatTurn[],
): ChatTurn[] {
  const last = shown.at(-1);
  if (last === undefined) return recorded;
  const numbers = new Set(shown.map(numberOf));
  const known = recorded
    .map((turn) => {
      const number = numberOf(turn);
      return number !== undefined && numbers.has(number);
    })
    .lastIndexOf(true);
  if (known !== -1) return recorded.slice(known + 1);
  const start = recorded.findIndex((turn) => turn.createdAt >= last.createdAt);
  const first = recorded[start];
  if (first === undefined) return [];
  return recorded.slice(isSameTurn(last, first) ? start + 1 : start);
}

/** The number a turn was sent with, which its record has too. */
function numberOf(turn: ChatTurn): string | undefined {
  return turn.userMessage.protocolMessageId;
}

function isSameTurn(shown: ChatTurn, recorded: ChatTurn): boolean {
  const [one, other] = [numberOf(shown), numberOf(recorded)];
  if (one !== undefined && other !== undefined) return one === other;
  const words = shown.userMessage.content.trim();
  if (words !== recorded.userMessage.content.trim()) return false;
  const [notes, recordedNotes] = [notesOf(shown), notesOf(recorded)];
  // Ora can only have added to the user's words. A turn without any is known by the notes alone.
  return (
    (words !== "" || notes.length === recordedNotes.length) &&
    notes.every((note, index) => note.text === recordedNotes[index]?.text)
  );
}

function notesOf(turn: ChatTurn): ChatHostNote[] {
  return turn.userMessage.hostNotes ?? [];
}

/** The turn as recorded, if the screen has missed something of it. */
function completed(shown: ChatTurn, recorded: ChatTurn): ChatTurn {
  const hasMore =
    notesOf(recorded).length > notesOf(shown).length ||
    // One that ended here was seen to its end. One that was cut off may have got as many items
    // as the record has and still less of the last, so the record of its end is taken whole.
    (shown.status !== "completed" &&
      (recorded.status !== "streaming" ||
        recorded.items.length > shown.items.length));
  if (!hasMore) return shown;
  return {
    ...recorded,
    id: shown.id,
    userMessage: { ...recorded.userMessage, id: shown.userMessage.id },
    // Why it failed is only known here.
    ...(shown.error === null
      ? {}
      : { status: shown.status, error: shown.error }),
  };
}
