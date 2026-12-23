import type * as acp from "@agentclientprotocol/sdk";
import assert from "node:assert/strict";
import test from "node:test";
import {
  type LoadSessionEvent,
  type PromptSessionEvent,
  RemoteContractError,
} from "@ora/contracts";
import {
  createChatStore,
  type ChatSessionClient,
  type SessionConversation,
} from "../src/index.ts";

const NEWS = { "ora/remote-news": { server: "build" } };

/** One recorded chunk; `at` is a number of seconds. */
function chunk(
  sessionUpdate: "user_message_chunk" | "agent_message_chunk",
  text: string,
  at: number,
  _meta?: Record<string, unknown>,
): LoadSessionEvent & PromptSessionEvent {
  const content: acp.ContentBlock = {
    type: "text",
    text,
    ...(_meta && { _meta }),
  };
  return {
    type: "session_update",
    update: { sessionUpdate, content },
    recordedAt: new Date(at * 1000).toISOString(),
  };
}

function ended(at: number): LoadSessionEvent {
  return {
    type: "turn_ended",
    stopReason: "end_turn",
    recordedAt: new Date(at * 1000).toISOString(),
  };
}

const COMPLETED: LoadSessionEvent = { type: "completed" };

async function* events<Event>(items: Event[]): AsyncIterable<Event> {
  for (const item of items) yield item;
}

/** A session whose record can grow while it is on screen. */
class Session {
  recorded: LoadSessionEvent[] = [];
  /** Replaces the recorded events for one read, to hold it open. */
  live: AsyncIterable<LoadSessionEvent> | undefined;
  answer: () => AsyncIterable<PromptSessionEvent> = () => events([]);
  reads = 0;
  now = 0;
  readonly store = createChatStore(
    {
      load: () => {
        this.reads += 1;
        const { live } = this;
        this.live = undefined;
        return live ?? events([...this.recorded, COMPLETED]);
      },
      prompt: () => this.answer(),
      respondToPermission: async () => ({}),
      getOptions: async () => ({ configOptions: null }),
      setConfig: async () => ({ configOptions: [] }),
    } satisfies ChatSessionClient,
    { now: () => this.now * 1000 },
  );

  get shown(): SessionConversation {
    const conversation = this.store.getState().conversations["s"];
    assert.ok(conversation);
    return conversation;
  }

  /** Every turn as what the user said, what Ora said, and what the agent said. */
  get said(): string[][] {
    return this.shown.turns.map((turn) => [
      turn.userMessage.content,
      (turn.userMessage.hostNotes ?? []).map((note) => note.text).join("+"),
      turn.items
        .map((item) => (item.kind === "message" ? item.content : item.kind))
        .join(""),
    ]);
  }
}

async function settled(until: () => boolean): Promise<void> {
  for (let tries = 0; tries < 200 && !until(); tries += 1)
    await new Promise((resolve) => setTimeout(resolve, 5));
  assert.ok(until());
}

test("keeps what Ora told the agent apart from the user's words", async () => {
  const session = new Session();
  session.recorded = [
    chunk("user_message_chunk", "go on", 1),
    chunk("user_message_chunk", "one ended", 1, NEWS),
    chunk("agent_message_chunk", "fine", 2),
    ended(3),
    chunk("user_message_chunk", "two ended", 4, NEWS),
    chunk("agent_message_chunk", "good", 5),
    ended(6),
  ];
  await session.store.getState().loadSession("s");
  assert.deepEqual(session.said, [
    ["go on", "one ended", "fine"],
    ["", "two ended", "good"],
  ]);
  assert.deepEqual(session.shown.turns[1]?.userMessage.hostNotes, [
    { text: "two ended", metadata: NEWS },
  ]);
});

test("adds a turn that Ora began and leaves the rest of the conversation alone", async () => {
  const session = new Session();
  const state = session.store.getState();
  state.initializeSession("s");
  session.now = 10;
  session.answer = () =>
    events<PromptSessionEvent>([
      chunk("user_message_chunk", "old one runs", 11, NEWS),
      chunk("agent_message_chunk", "started", 12),
      { type: "completed", stopReason: "end_turn" },
    ]);
  await state.sendMessage({ oraSessionId: "s", text: "build it" });
  const before = session.shown.turns[0];
  assert.deepEqual(session.said, [["build it", "old one runs", "started"]]);

  let finish = () => {};
  const finished = new Promise<void>((resolve) => (finish = resolve));
  const past = [
    chunk("user_message_chunk", "build it", 11),
    chunk("user_message_chunk", "old one runs", 11, NEWS),
    chunk("agent_message_chunk", "started", 12),
    ended(13),
  ];
  session.live = (async function* () {
    yield* past;
    yield chunk("user_message_chunk", "it ended", 20, NEWS);
    yield chunk("agent_message_chunk", "I see", 21);
    await finished;
    yield chunk("agent_message_chunk", ", done", 22);
    yield ended(23);
    yield COMPLETED;
  })();
  const following = state.followTurns("s");
  await settled(() => session.said[1]?.[2] === "I see");
  assert.equal(session.shown.isResponding, true);
  assert.equal(session.shown.isLoading, false);
  // Another announcement of the same turn is made up for afterwards, and brings nothing new.
  await state.followTurns("s");
  session.recorded = [
    ...past,
    chunk("user_message_chunk", "it ended", 20, NEWS),
    chunk("agent_message_chunk", "I see, done", 21),
    ended(23),
  ];
  finish();
  await following;
  await settled(() => session.reads === 2 && !session.shown.isResponding);
  assert.deepEqual(session.said, [
    ["build it", "old one runs", "started"],
    ["", "it ended", "I see, done"],
  ]);
  assert.equal(session.shown.turns[0], before);
});

test("a turn of Ora that was faster than a message puts the message back", async () => {
  const session = new Session();
  const state = session.store.getState();
  state.initializeSession("s");
  session.now = 5;
  let announced = false;
  // eslint-disable-next-line require-yield -- the send is refused before anything arrives
  session.answer = async function* () {
    // The announcement comes while the send is still being refused.
    await state.followTurns("s");
    announced = true;
    const busy = { code: "session_busy", params: {}, requestId: "r" } as const;
    throw new RemoteContractError(busy, busy);
  };
  session.recorded = [
    chunk("user_message_chunk", "it ended", 5, NEWS),
    chunk("agent_message_chunk", "seen", 6),
    ended(7),
  ];
  await assert.rejects(state.sendMessage({ oraSessionId: "s", text: "hello" }));
  assert.ok(announced);
  await settled(() => session.shown.turns[0]?.status === "completed");
  assert.deepEqual(session.said, [["", "it ended", "seen"]]);
});

test("a message that was never recorded stays when a later turn is added", async () => {
  const session = new Session();
  const state = session.store.getState();
  state.initializeSession("s");
  session.now = 5;
  // eslint-disable-next-line require-yield -- nothing arrives
  session.answer = async function* () {
    throw new Error("no agent");
  };
  await assert.rejects(state.sendMessage({ oraSessionId: "s", text: "hello" }));
  session.recorded = [
    chunk("user_message_chunk", "it ended", 8, NEWS),
    ended(9),
  ];
  await state.followTurns("s");
  assert.deepEqual(session.said, [
    ["hello", "", ""],
    ["", "it ended", ""],
  ]);
});

test("a conversation nobody has opened is not read", async () => {
  const session = new Session();
  await session.store.getState().followTurns("s");
  assert.equal(session.reads, 0);
});

test("times a turn that Ora began and that ended while it was followed", async () => {
  const session = new Session();
  const state = session.store.getState();
  session.recorded = [chunk("user_message_chunk", "build it", 1), ended(3)];
  await state.loadSession("s");
  for (const isRecorded of [true, false]) {
    session.now = 20;
    session.live = (async function* () {
      yield* session.recorded;
      const news = chunk("user_message_chunk", "it ended", 20, NEWS);
      yield isRecorded ? news : { ...news, recordedAt: undefined };
      session.now = 27;
      yield { type: "turn_ended", stopReason: "end_turn" };
      yield COMPLETED;
    })();
    await state.followTurns("s");
    assert.equal(session.shown.turns.at(-1)?.durationMs, 7000);
    await state.loadSession("s");
  }
});
