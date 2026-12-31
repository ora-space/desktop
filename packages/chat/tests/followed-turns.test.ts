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
  type ChatTurn,
} from "../src/index.ts";
import { turnsAfter, withRecorded } from "../src/followed-turns.ts";

const NEWS = { "ora/remote-news": { server: "build" } };

/** One recorded chunk; `at` is a number of seconds. */
function chunk(
  sessionUpdate: "user_message_chunk" | "agent_message_chunk",
  text: string,
  at: number,
  _meta?: Record<string, unknown>,
  messageId?: string,
): LoadSessionEvent & PromptSessionEvent {
  const content: acp.ContentBlock = {
    type: "text",
    text,
    ...(_meta && { _meta }),
  };
  return {
    type: "session_update",
    update: { sessionUpdate, content, ...(messageId && { messageId }) },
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
  answer: (messageId: string) => AsyncIterable<PromptSessionEvent> = () =>
    events([]);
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
      prompt: ({ messageId }) => {
        assert.ok(messageId);
        return this.answer(messageId);
      },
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

/** One turn as the screen or the record has it. */
function turn(
  number: string | undefined,
  content: string,
  notes: string[],
  createdAt: number,
): ChatTurn {
  return {
    id: `${number}-${createdAt}`,
    userMessage: {
      kind: "message",
      id: "message",
      role: "user",
      content,
      createdAt,
      ...(number && { protocolMessageId: number }),
      ...(notes.length > 0 && {
        hostNotes: notes.map((text) => ({ text, metadata: NEWS })),
      }),
    },
    items: [],
    status: "completed",
    stopReason: null,
    error: null,
    createdAt,
  };
}

test("a turn that only got notes meanwhile is the same turn", () => {
  for (const number of ["one", undefined]) {
    const shown = turn(number, "build it", [], 1);
    const recorded = turn(number, "build it", ["it ended"], 2);
    assert.deepEqual(turnsAfter([shown], [recorded]), []);
    // The screen shows what was added, in the same place.
    assert.deepEqual(withRecorded([shown], [recorded]), [
      {
        ...recorded,
        id: shown.id,
      },
    ]);
  }
});

test("a turn that was cut off is shown as its record ends it", () => {
  const item = (content: string) =>
    ({
      kind: "message",
      id: "answer",
      role: "assistant",
      content,
      createdAt: 1,
    }) as ChatTurn["items"][number];
  const cut: ChatTurn = {
    ...turn("one", "build it", [], 1),
    items: [item("I st")],
    status: "streaming",
  };
  const whole: ChatTurn = {
    ...turn("one", "build it", [], 1),
    items: [item("I started the build.")],
  };
  // As many items, and still more of the last one.
  assert.deepEqual(withRecorded([cut], [whole]), [{ ...whole, id: cut.id }]);
  // What is still running in the record too has nothing to add.
  const running: ChatTurn = { ...whole, status: "streaming" };
  assert.equal(withRecorded([cut], [running])[0], cut);
});

test("turns that say the same are told apart by their numbers", () => {
  const first = turn("one", "go on", [], 1);
  const second = turn("two", "go on", [], 1);
  assert.deepEqual(turnsAfter([first], [first, second]), [second]);
  assert.deepEqual(withRecorded([first], [first, second]), [first, second]);
  // Without numbers, what the user said is all there is to go by.
  const host = turn(undefined, "", ["one ended"], 1);
  const later = turn(undefined, "", ["one ended", "two ended"], 1);
  assert.deepEqual(turnsAfter([host], [later]), [later]);
});

test("going on after Ora ended in the middle of a turn shows every turn once", async () => {
  for (const number of ["one", undefined]) {
    const session = new Session();
    const state = session.store.getState();
    const crashed = [
      chunk("user_message_chunk", "build it", 1, undefined, number),
    ];
    session.recorded = crashed;
    await state.loadSession("s");
    const before = session.shown.turns[0];
    session.recorded = [
      ...crashed,
      chunk("user_message_chunk", "it ended", 9, NEWS, "two"),
      chunk("agent_message_chunk", "I see", 10),
      ended(11),
    ];
    await state.followTurns("s");
    const said = [
      ["build it", "", ""],
      ["", "it ended", "I see"],
    ];
    assert.deepEqual(session.said, said);
    assert.equal(session.shown.turns[0], before);
    await state.loadSession("s");
    assert.deepEqual(session.said, said);
    assert.equal(session.shown.turns[0]?.status, "completed");
  }
});

test("a sent message is recognized in the record by its number", async () => {
  const session = new Session();
  const state = session.store.getState();
  state.initializeSession("s");
  session.now = 5;
  let sent = "";
  session.answer = (messageId) => {
    sent = messageId;
    return events<PromptSessionEvent>([
      { type: "completed", stopReason: "end_turn" },
    ]);
  };
  await state.sendMessage({ oraSessionId: "s", text: "build it" });
  session.recorded = [
    // The host's clock may be behind.
    chunk("user_message_chunk", "build it", 4, undefined, sent),
    chunk("user_message_chunk", "it runs", 4, NEWS, sent),
    ended(6),
  ];
  await state.followTurns("s");
  assert.deepEqual(session.said, [["build it", "it runs", ""]]);
});

/** A session with a turn of the user's under way, as its pane has it while it follows Ora's turns. */
function underWay(follows: boolean) {
  const session = new Session();
  const state = session.store.getState();
  state.initializeSession("s");
  session.now = 10;
  const sent: string[] = [];
  let end = () => {};
  const ending = new Promise<void>((resolve) => (end = resolve));
  let text = "build it";
  session.answer = async function* (messageId) {
    const [number, first] = [messageId, sent.length === 0];
    sent.push(text);
    yield {
      type: "prompt_accepted",
      turnId: number,
      handoffSettled: false,
      queueSafe: true,
    };
    if (first) await ending;
    yield { type: "completed", stopReason: "end_turn" };
  };
  const done = state.sendMessage({ oraSessionId: "s", text });
  // The pane asks as soon as the conversation has its session, which is while the turn runs.
  if (follows) void state.followTurns("s");
  text = "then test it";
  const queued = () =>
    state.enqueue("s", "then test it", {
      identity: "original",
      ready: () => true,
    });
  const queue = () => session.store.getState().queues["s"];
  return { session, state, sent, end, done, queued, queue };
}

for (const follows of [true, false])
  test(`the next message goes out when a turn ends${follows ? " in a session that follows Ora's turns" : ""}`, async () => {
    const { session, sent, end, done, queued, queue } = underWay(follows);
    await settled(() => session.shown.isResponding);
    assert.equal(queued(), true);
    end();
    await done;
    await settled(() => sent.length === 2 && queue() === undefined);
    assert.deepEqual(sent, ["build it", "then test it"]);
    await settled(() => !session.shown.isResponding);
    assert.equal(session.reads, follows ? 1 : 0);
    assert.deepEqual(
      session.said.map(([words]) => words),
      ["build it", "then test it"],
    );
  });

test("a turn that Ora began is shown to its end before the next message goes out", async () => {
  const { session, state, sent, end, done, queued, queue } = underWay(true);
  await settled(() => session.shown.isResponding);
  assert.equal(queued(), true);
  let finish = () => {};
  const finished = new Promise<void>((resolve) => (finish = resolve));
  session.live = (async function* () {
    yield chunk("user_message_chunk", "it ended", 20, NEWS);
    yield chunk("agent_message_chunk", "I see", 21);
    await finished;
    yield ended(23);
    yield COMPLETED;
  })();
  // Ora announces its own turn while the user's is still running.
  await state.followTurns("s");
  end();
  await done;
  await settled(() => session.said[1]?.[2] === "I see");
  // Ora's turn has the session: the message waits for it and is neither sent nor set aside.
  assert.deepEqual(sent, ["build it"]);
  assert.equal(queue()?.paused, false);
  assert.equal(queue()?.items.length, 1);
  finish();
  await settled(() => sent.length === 2 && queue() === undefined);
  await settled(() => !session.shown.isResponding);
  assert.deepEqual(
    session.said.map(([words, notes]) => words || notes),
    ["build it", "it ended", "then test it"],
  );
});

for (const [how, turnEnd] of [
  ["was cancelled", { type: "turn_ended", stopReason: "cancelled" }],
  ["could not be read to its end", undefined],
] as const)
  test(`the next message is set aside when the turn that Ora began ${how}`, async () => {
    const { session, state, sent, end, done, queued, queue } = underWay(true);
    await settled(() => session.shown.isResponding);
    assert.equal(queued(), true);
    session.live = (async function* () {
      yield chunk("user_message_chunk", "it ended", 20, NEWS);
      if (turnEnd === undefined) throw new Error("connection lost");
      yield turnEnd;
      yield COMPLETED;
    })();
    await state.followTurns("s");
    end();
    await done;
    await settled(() => queue()?.paused === true);
    assert.deepEqual(sent, ["build it"]);
    assert.equal(queue()?.items.length, 1);
    // Sending it is then the user's to ask for, as after any turn that did not end normally.
    state.resumeQueue("s", { identity: "original", ready: () => true });
    await settled(() => sent.length === 2 && queue() === undefined);
  });
