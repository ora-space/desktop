import type * as acp from "@agentclientprotocol/sdk";
import assert from "node:assert/strict";
import test from "node:test";
import {
  type LoadSessionEvent,
  type PromptSessionEvent,
  type PromptSessionRequest,
  LocalTransportError,
  RemoteContractError,
} from "@ora/contracts";
import {
  createChatStore,
  loadSessionConversation,
  type ChatSessionClient,
  type ChatToolCall,
  type ChatTurn,
  type SessionConversation,
} from "../src/index.ts";

/** Builds one ACP text update without exposing protocol transport details to the tests. */
function textEvent(
  role: "user_message_chunk" | "agent_message_chunk",
  text: string,
  messageId: string,
  recordedAt?: string,
): LoadSessionEvent {
  return {
    type: "session_update",
    update: {
      sessionUpdate: role,
      messageId,
      content: { type: "text", text },
    },
    ...(recordedAt === undefined ? {} : { recordedAt }),
  };
}

/** Yields a deterministic finite stream in the same shape as the generated client. */
async function* events<Event>(items: Event[]): AsyncIterable<Event> {
  for (const item of items) yield item;
}

test("loads provider history and reconstructs turns from message boundaries", async () => {
  const client: ChatSessionClient = {
    load: () =>
      events([
        textEvent("user_message_chunk", "hel", "user-1"),
        textEvent("user_message_chunk", "lo", "user-1"),
        textEvent("user_message_chunk", "again", "user-2"),
        textEvent("agent_message_chunk", "hi", "agent-1"),
        { type: "completed" },
      ]),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });

  await store.getState().loadSession("ora-1");

  assert.deepEqual(store.getState().conversations["ora-1"], {
    configOptions: [],
    // The load brought no options, so the store asked and was told the session has none.
    providerLost: true,
    modelChanges: [],
    historyNotices: [],
    turns: [
      {
        id: "local-1",
        userMessage: {
          kind: "message",
          id: "local-2",
          role: "user",
          content: "hello",
          createdAt: 42,
          protocolMessageId: "user-1",
        },
        items: [],
        status: "completed",
        stopReason: null,
        error: null,
        createdAt: 42,
      },
      {
        id: "local-3",
        userMessage: {
          kind: "message",
          id: "local-4",
          role: "user",
          content: "again",
          createdAt: 42,
          protocolMessageId: "user-2",
        },
        items: [
          {
            kind: "message",
            id: "message-agent-1",
            role: "assistant",
            content: "hi",
            createdAt: 42,
            protocolMessageId: "agent-1",
          },
        ],
        status: "completed",
        stopReason: null,
        error: null,
        createdAt: 42,
      },
    ],
    availableCommands: null,
    sessionTitle: null,
    sessionUpdatedAt: null,
    isLoaded: true,
    isLoading: false,
    isResponding: false,
    pendingPermissions: [],
    usage: {
      context: { status: "needs_interaction" },
      lastTurnTokens: { status: "none" },
    },
    error: null,
  });
});

test("a follower timeout preserves replay and fails only the ended live turn", async () => {
  const timeout = new RemoteContractError(
    {
      code: "agent_timed_out",
      params: {},
      requestId: "00000000-0000-4000-8000-000000000000",
    },
    null,
  );
  const store = createChatStore(
    {
      load: async function* () {
        yield textEvent("user_message_chunk", "earlier", "user-1");
        yield { type: "turn_ended", stopReason: "end_turn" } as const;
        yield textEvent("user_message_chunk", "current", "user-2");
        yield textEvent("agent_message_chunk", "partial output", "agent-2");
        yield { type: "turn_ended", stopReason: "cancelled" } as const;
        throw timeout;
      },
      prompt: () => events<PromptSessionEvent>([]),
      respondToPermission: async () => ({}),
      getOptions: async () => ({ configOptions: null }),
      setConfig: async () => ({ configOptions: [] }),
    },
    { describeError: () => "turn timed out" },
  );
  await store.getState().loadSession("ora-1");
  const conversation = store.getState().conversations["ora-1"]!;
  assert.equal(conversation.isLoaded, true);
  assert.equal(conversation.isLoading, false);
  assert.equal(conversation.isResponding, false);
  assert.equal(conversation.error, null);
  assert.deepEqual(
    conversation.turns.map((turn) => [
      turn.userMessage.content,
      turn.status,
      turn.error,
    ]),
    [
      ["earlier", "completed", null],
      ["current", "failed", "turn timed out"],
    ],
  );
  assert.equal(conversation.turns[1]?.items[0]?.kind, "message");
});

test("a timeout during historical replay still fails the load", async () => {
  const timeout = new RemoteContractError(
    {
      code: "agent_timed_out",
      params: {},
      requestId: "00000000-0000-4000-8000-000000000000",
    },
    null,
  );
  const store = createChatStore({
    load: async function* () {
      yield textEvent("user_message_chunk", "from history", "old");
      yield {
        type: "turn_ended",
        stopReason: "cancelled",
        recordedAt: "2026-11-23T00:00:00Z",
      } as const;
      throw timeout;
    },
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  });
  await assert.rejects(
    store.getState().loadSession("ora-1"),
    (error) => error === timeout,
  );
  const conversation = store.getState().conversations["ora-1"]!;
  assert.equal(conversation.isLoaded, false);
  assert.deepEqual(conversation.turns, []);
});

test("restores bubble times from recordedAt instead of the load clock", async () => {
  const recordedAt = "2026-09-02T09:15:00+08:00";
  const expected = Date.parse(recordedAt);
  const client: ChatSessionClient = {
    load: () =>
      events([
        textEvent("user_message_chunk", "hello", "user-1", recordedAt),
        textEvent("agent_message_chunk", "hi", "agent-1", recordedAt),
        { type: "turn_ended", stopReason: "end_turn", recordedAt },
        { type: "completed" },
      ]),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });

  await store.getState().loadSession("ora-1");

  const conversation = store.getState().conversations["ora-1"];
  assert.equal(conversation?.turns[0]?.createdAt, expected);
  assert.equal(conversation?.turns[0]?.userMessage.createdAt, expected);
  assert.equal(conversation?.turns[0]?.items[0]?.createdAt, expected);
});

test("publishes an active prompt incrementally while its session loads", async () => {
  let finishStream: () => void = () => {};
  const streamFinished = new Promise<void>((resolve) => {
    finishStream = resolve;
  });
  let finishLoad: () => void = () => {};
  const loadFinished = new Promise<void>((resolve) => {
    finishLoad = resolve;
  });
  const client: ChatSessionClient = {
    load: () => ({
      async *[Symbol.asyncIterator]() {
        yield textEvent("user_message_chunk", "automated prompt", "user-1");
        yield textEvent("agent_message_chunk", "partial ", "agent-1");
        yield textEvent("agent_message_chunk", "rep", "agent-1");
        yield textEvent("agent_message_chunk", "ly", "agent-1");
        await streamFinished;
        yield textEvent("agent_message_chunk", " final", "agent-1");
        yield { type: "turn_ended", stopReason: "end_turn" } as const;
        await loadFinished;
        yield { type: "completed" } as const;
      },
    }),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "local",
    now: () => 42,
  });
  let livePublicationCount = 0;
  const unsubscribe = store.subscribe((state) => {
    if (state.conversations["ora-1"]?.isResponding) {
      livePublicationCount += 1;
    }
  });

  const loading = store.getState().loadSession("ora-1");
  await new Promise<void>((resolve) => setTimeout(resolve, 25));

  const live = store.getState().conversations["ora-1"];
  assert.equal(live?.isLoaded, false);
  assert.equal(live?.isLoading, true);
  assert.equal(live?.isResponding, true);
  assert.equal(live?.turns[0]?.userMessage.content, "automated prompt");
  assert.equal(
    live?.turns[0]?.items[0]?.kind === "message" &&
      live.turns[0].items[0].content,
    "partial reply",
  );
  assert.equal(livePublicationCount, 1);

  finishStream();
  await new Promise<void>((resolve) => setTimeout(resolve, 0));
  const atTurnBoundary = store.getState().conversations["ora-1"];
  assert.equal(
    atTurnBoundary?.turns[0]?.items[0]?.kind === "message" &&
      atTurnBoundary.turns[0].items[0].content,
    "partial reply final",
  );
  assert.equal(livePublicationCount, 2);

  finishLoad();
  await loading;
  unsubscribe();

  const completed = store.getState().conversations["ora-1"];
  assert.equal(completed?.isLoading, false);
  assert.equal(completed?.isResponding, false);
  assert.equal(completed?.turns[0]?.status, "completed");
  assert.equal(completed?.turns[0]?.stopReason, "end_turn");
});

/** Builds a promise its test resolves at one point of a scripted stream. */
function gate() {
  let resolve: () => void = () => {};
  const promise = new Promise<void>((settle) => {
    resolve = settle;
  });
  return { promise, resolve };
}

/** Waits until the conversation satisfies the predicate, however long its preview takes. */
function conversationReaches(
  store: ReturnType<typeof createChatStore>,
  reached: (conversation: SessionConversation) => boolean,
): Promise<void> {
  return new Promise((resolve) => {
    const check = () => {
      const conversation = store.getState().conversations["ora-1"];
      if (conversation === undefined || !reached(conversation)) return;
      unsubscribe();
      resolve();
    };
    const unsubscribe = store.subscribe(check);
    check();
  });
}

/** Reads what the agent has said so far in the last turn. */
function said(conversation: SessionConversation): string {
  return (conversation.turns.at(-1)?.items ?? [])
    .map((item) => (item.kind === "message" ? item.content : ""))
    .join("");
}

for (const ending of ["completed", "failed"] as const) {
  test(`keeps a model chosen while following a turn that ${ending}`, async () => {
    const on = (currentValue: string): acp.SessionConfigOption[] => [
      {
        id: "model",
        name: "Model",
        category: "model",
        type: "select",
        currentValue,
        options: [
          { value: "a", name: "A" },
          { value: "b", name: "B" },
        ],
      },
    ];
    const joined = {
      type: "session_update",
      update: {
        sessionUpdate: "config_option_update",
        configOptions: on("a"),
      },
    } as const;
    const chosen = gate();
    const checked = gate();
    const client: ChatSessionClient = {
      load: () => ({
        async *[Symbol.asyncIterator]() {
          yield joined;
          yield textEvent("user_message_chunk", "prompt", "user-1");
          yield textEvent("agent_message_chunk", "partial", "agent-1");
          await chosen.promise;
          // The answer to the choice reaches the view through the stream it follows.
          yield {
            type: "session_update",
            update: {
              sessionUpdate: "config_option_update",
              configOptions: on("b"),
            },
          } as const;
          yield textEvent("agent_message_chunk", " rest", "agent-1");
          await checked.promise;
          if (ending === "failed") throw new Error("stream lost");
          yield { type: "turn_ended", stopReason: "end_turn" } as const;
          yield { type: "completed" } as const;
        },
      }),
      prompt: () => events<PromptSessionEvent>([]),
      respondToPermission: async () => ({}),
      getOptions: async () => ({ configOptions: null }),
      setConfig: async () => ({}),
    };
    const store = createChatStore(client);
    const current = () =>
      store.getState().conversations["ora-1"]?.configOptions;

    const loading = store.getState().loadSession("ora-1");
    await conversationReaches(store, (state) => said(state) === "partial");
    assert.deepEqual(current(), on("a"));

    const choosing = store.getState().setSessionConfig("ora-1", "model", "b");
    chosen.resolve();
    // In progress until the stream brings the options the change left the session on.
    assert.equal(await choosing, "made");
    assert.deepEqual(current(), on("b"));
    await conversationReaches(store, (state) => said(state) === "partial rest");
    assert.deepEqual(current(), on("b"));

    checked.resolve();
    if (ending === "failed") await assert.rejects(loading);
    else await loading;
    assert.deepEqual(current(), on("b"));
  });
}

test("an option change the agent reports while following a turn wins over an earlier choice", async () => {
  const on = (currentValue: string): acp.SessionConfigOption[] => [
    {
      id: "model",
      name: "Model",
      type: "select",
      currentValue,
      options: [{ value: currentValue, name: currentValue }],
    },
  ];
  const following = gate();
  const chosen = gate();
  const client: ChatSessionClient = {
    load: () => ({
      async *[Symbol.asyncIterator]() {
        yield textEvent("user_message_chunk", "prompt", "user-1");
        following.resolve();
        await chosen.promise;
        yield {
          type: "session_update",
          update: {
            sessionUpdate: "config_option_update",
            configOptions: on("c"),
          },
        } as const;
        yield { type: "turn_ended", stopReason: "end_turn" } as const;
        yield { type: "completed" } as const;
      },
    }),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({}),
  };
  const store = createChatStore(client);
  const loading = store.getState().loadSession("ora-1");
  await following.promise;
  const choosing = store.getState().setSessionConfig("ora-1", "model", "b");
  chosen.resolve();
  await choosing;
  await loading;

  assert.deepEqual(
    store.getState().conversations["ora-1"]?.configOptions,
    on("c"),
  );
});

test("clears isResponding at each turn_ended during history replay", async () => {
  let finishAfterFirstTurn: () => void = () => {};
  const afterFirstTurn = new Promise<void>((resolve) => {
    finishAfterFirstTurn = resolve;
  });
  let finishAfterSecondOpen: () => void = () => {};
  const afterSecondOpen = new Promise<void>((resolve) => {
    finishAfterSecondOpen = resolve;
  });
  const client: ChatSessionClient = {
    load: () => ({
      async *[Symbol.asyncIterator]() {
        yield textEvent("user_message_chunk", "hello", "user-1");
        yield textEvent("agent_message_chunk", "hi", "agent-1");
        yield { type: "turn_ended", stopReason: "end_turn" } as const;
        await afterFirstTurn;
        yield textEvent("user_message_chunk", "again", "user-2");
        yield textEvent("agent_message_chunk", "there", "agent-2");
        await afterSecondOpen;
        yield { type: "turn_ended", stopReason: "end_turn" } as const;
        yield { type: "completed" } as const;
      },
    }),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "local",
    now: () => 42,
  });

  const loading = store.getState().loadSession("ora-1");
  await new Promise<void>((resolve) => setTimeout(resolve, 25));
  // Completed historical turns must not leave the working flag stuck.
  assert.equal(store.getState().conversations["ora-1"]?.isLoading, true);
  assert.equal(store.getState().conversations["ora-1"]?.isResponding, false);

  finishAfterFirstTurn();
  await new Promise<void>((resolve) => setTimeout(resolve, 25));
  assert.equal(store.getState().conversations["ora-1"]?.isResponding, true);

  finishAfterSecondOpen();
  await loading;

  assert.equal(store.getState().conversations["ora-1"]?.isResponding, false);
  assert.equal(store.getState().conversations["ora-1"]?.isLoaded, true);
});

test("flushes batched replay text together with a following tool boundary", async () => {
  let finishStream: () => void = () => {};
  const streamFinished = new Promise<void>((resolve) => {
    finishStream = resolve;
  });
  const client: ChatSessionClient = {
    load: () => ({
      async *[Symbol.asyncIterator]() {
        yield textEvent("user_message_chunk", "inspect", "user-1");
        yield textEvent("agent_message_chunk", "checking", "agent-1");
        yield {
          type: "session_update",
          update: {
            sessionUpdate: "tool_call",
            toolCallId: "tool-1",
            title: "Read file",
            status: "in_progress",
          },
        } as const;
        await streamFinished;
        yield { type: "turn_ended", stopReason: "end_turn" } as const;
        yield { type: "completed" } as const;
      },
    }),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "local",
    now: () => 42,
  });

  const loading = store.getState().loadSession("ora-1");
  await new Promise<void>((resolve) => setTimeout(resolve, 0));

  assert.deepEqual(
    store
      .getState()
      .conversations["ora-1"]?.turns[0]?.items.map((item) =>
        item.kind === "toolCall"
          ? [item.kind, item.title]
          : item.kind === "message"
            ? [item.kind, item.content]
            : [item.kind, null],
      ),
    [
      ["message", "checking"],
      ["toolCall", "Read file"],
    ],
  );

  finishStream();
  await loading;
});

test("restores explicit turn and tool timing without receipt-time fallbacks", async () => {
  const client: ChatSessionClient = {
    load: () =>
      events<LoadSessionEvent>([
        textEvent(
          "user_message_chunk",
          "run",
          "user-1",
          "2026-09-11T10:00:00+08:00",
        ),
        {
          type: "session_update",
          recordedAt: "2026-09-11T10:00:02+08:00",
          toolTiming: {
            startedAt: "2026-09-11T10:00:01+08:00",
            durationMs: 4_000n,
          },
          update: {
            sessionUpdate: "tool_call",
            toolCallId: "tool-1",
            title: "Test",
            status: "completed",
          },
        },
        {
          type: "turn_ended",
          stopReason: "end_turn",
          recordedAt: "2026-09-11T10:00:06+08:00",
        },
        { type: "completed" },
      ]),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, { now: () => 99_999 });

  await store.getState().loadSession("timed-session");

  const turn = store.getState().conversations["timed-session"]!.turns[0]!;
  const tool = turn.items.find((item) => item.kind === "toolCall");
  assert.equal(turn.durationMs, 6_000);
  assert.equal(tool?.startedAt, Date.parse("2026-09-11T10:00:01+08:00"));
  assert.equal(tool?.durationMs, 4_000);
});

test("keeps concurrent session timing isolated even when tool ids match", async () => {
  let finishA: () => void = () => {};
  let finishB: () => void = () => {};
  const gateA = new Promise<void>((resolve) => {
    finishA = resolve;
  });
  const gateB = new Promise<void>((resolve) => {
    finishB = resolve;
  });
  const starts = {
    a: "2026-09-11T10:00:01+08:00",
    b: "2026-09-11T11:00:01+08:00",
  };
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: (request) => ({
      async *[Symbol.asyncIterator]() {
        const session = request.sessionId as "a" | "b";
        yield {
          type: "session_update" as const,
          toolTiming: { startedAt: starts[session] },
          update: {
            sessionUpdate: "tool_call" as const,
            toolCallId: "same-tool",
            title: session,
            status: "in_progress" as const,
          },
        };
        await (session === "a" ? gateA : gateB);
        yield {
          type: "session_update" as const,
          toolTiming: {
            startedAt: starts[session],
            durationMs: session === "a" ? 5_000n : 2_000n,
          },
          update: {
            sessionUpdate: "tool_call_update" as const,
            toolCallId: "same-tool",
            status: "completed" as const,
          },
        };
        yield { type: "completed" as const, stopReason: "end_turn" as const };
      },
    }),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => crypto.randomUUID(),
    now: () => 42,
  });
  const firstTool = (session: "a" | "b"): ChatToolCall => {
    const item = store.getState().conversations[session]?.turns[0]?.items[0];
    assert.equal(item?.kind, "toolCall");
    return item;
  };

  const sendingA = store
    .getState()
    .sendMessage({ oraSessionId: "a", text: "A" });
  const sendingB = store
    .getState()
    .sendMessage({ oraSessionId: "b", text: "B" });
  await new Promise<void>((resolve) => setTimeout(resolve, 0));

  assert.equal(store.getState().conversations.a?.isResponding, true);
  assert.equal(store.getState().conversations.b?.isResponding, true);
  assert.deepEqual(firstTool("a"), {
    kind: "toolCall",
    id: "same-tool",
    title: "a",
    status: "in_progress",
    content: [],
    locations: [],
    createdAt: 42,
    updatedAt: 42,
    startedAt: Date.parse(starts.a),
  });
  assert.deepEqual(firstTool("b"), {
    kind: "toolCall",
    id: "same-tool",
    title: "b",
    status: "in_progress",
    content: [],
    locations: [],
    createdAt: 42,
    updatedAt: 42,
    startedAt: Date.parse(starts.b),
  });

  finishB();
  await sendingB;
  assert.equal(store.getState().conversations.a?.isResponding, true);
  assert.equal(store.getState().conversations.b?.isResponding, false);
  assert.equal(firstTool("b").durationMs, 2_000);
  assert.equal(firstTool("a").durationMs, undefined);

  finishA();
  await sendingA;
  assert.equal(firstTool("a").durationMs, 5_000);
});

test("retains durable-history notices after a successful replay", async () => {
  const client: ChatSessionClient = {
    load: () =>
      events<LoadSessionEvent>([
        {
          type: "history_notice",
          notice: { type: "unreadable_records", count: 2 },
        },
        {
          type: "history_notice",
          notice: {
            type: "unrecorded_content",
            reason: "no space left on device",
          },
        },
        { type: "completed" },
      ]),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client);

  await store.getState().loadSession("ora-1");

  assert.deepEqual(store.getState().conversations["ora-1"]?.historyNotices, [
    { type: "unreadable_records", count: 2 },
    { type: "unrecorded_content", reason: "no space left on device" },
  ]);
});

test("restores a cancelled turn and its unfinished tools from the recorded boundary", async () => {
  const client: ChatSessionClient = {
    load: () =>
      events<LoadSessionEvent>([
        textEvent("user_message_chunk", "run the suite", "user-1"),
        {
          type: "session_update",
          update: {
            sessionUpdate: "tool_call",
            toolCallId: "t1",
            title: "Run tests",
            status: "in_progress",
          },
        },
        { type: "turn_ended", stopReason: "cancelled" },
        { type: "completed" },
      ]),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });

  await store.getState().loadSession("ora-1");

  // Provider replay could never carry this: it would restore the turn as
  // completed and leave the tool looking like it succeeded.
  const [turn] = store.getState().conversations["ora-1"]!.turns;
  assert.equal(turn?.status, "cancelled");
  assert.equal(turn?.stopReason, "cancelled");
  assert.deepEqual(turn?.items, [
    {
      kind: "toolCall",
      id: "t1",
      title: "Run tests",
      status: "cancelled",
      content: [],
      locations: [],
      createdAt: 42,
      updatedAt: 42,
    },
  ]);
});

test("keeps text that resumed after a tool call below it", async () => {
  // Replays the frame order an agent that omits messageId produces: reasoning,
  // the empty deltas it emits while switching to a tool, the call itself, more
  // reasoning, then the answer. Every text chunk here is unidentified, so the
  // run boundaries can only come from what arrived between them.
  const chunk = (
    kind: "agent_message_chunk" | "agent_thought_chunk",
    text: string,
  ) =>
    ({
      type: "session_update",
      update: { sessionUpdate: kind, content: { type: "text", text } },
    }) as PromptSessionEvent;
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([{ type: "completed" }]),
    prompt: () =>
      events<PromptSessionEvent>([
        chunk("agent_thought_chunk", " this"),
        chunk("agent_thought_chunk", ".\n"),
        chunk("agent_message_chunk", ""),
        chunk("agent_message_chunk", "\n\n\n"),
        {
          type: "session_update",
          update: {
            sessionUpdate: "tool_call",
            toolCallId: "t1",
            title: "Terminal",
            kind: "execute",
            status: "pending",
          },
        },
        {
          type: "session_update",
          update: {
            sessionUpdate: "tool_call_update",
            toolCallId: "t1",
            title: "ls -la",
            status: "completed",
          },
        },
        chunk("agent_thought_chunk", "The"),
        chunk("agent_thought_chunk", " command"),
        chunk("agent_message_chunk", "Here are the files."),
        { type: "completed", stopReason: "end_turn" },
      ]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "local",
    now: () => 42,
  });

  await store.getState().loadSession("ora-1");
  await store
    .getState()
    .sendMessage({ oraSessionId: "ora-1", text: "list files" });

  // The blank deltas open nothing, and the answer lands behind the call it
  // describes rather than merging back into an item positioned ahead of it.
  const [turn] = store.getState().conversations["ora-1"]!.turns;
  assert.deepEqual(
    turn?.items.map((item) => [
      item.kind,
      item.kind === "toolCall"
        ? item.title
        : (item as { content: string }).content,
    ]),
    [
      ["thought", " this.\n"],
      ["toolCall", "ls -la"],
      ["thought", "The command"],
      ["message", "Here are the files."],
    ],
  );
});

test("settles a live tool call the agent never reported finishing", async () => {
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([{ type: "completed" }]),
    prompt: () =>
      events<PromptSessionEvent>([
        {
          type: "session_update",
          update: {
            sessionUpdate: "tool_call",
            toolCallId: "t1",
            title: "Read file",
            status: "in_progress",
          },
        },
        // The agent moves straight on to unrelated output and ends the turn without
        // ever reporting the call finishing.
        textEvent(
          "agent_message_chunk",
          "here is what I found",
          "agent-1",
        ) as PromptSessionEvent,
        { type: "completed", stopReason: "end_turn" },
      ]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });

  await store.getState().loadSession("ora-1");
  await store
    .getState()
    .sendMessage({ oraSessionId: "ora-1", text: "read it" });

  const [turn] = store.getState().conversations["ora-1"]!.turns;
  assert.equal(turn?.status, "completed");
  assert.deepEqual(turn?.items, [
    {
      kind: "toolCall",
      id: "t1",
      title: "Read file",
      status: "completed",
      settledByTurnEnd: true,
      content: [],
      locations: [],
      createdAt: 42,
      updatedAt: 42,
    },
    {
      kind: "message",
      id: "message-agent-1",
      role: "assistant",
      content: "here is what I found",
      createdAt: 42,
      protocolMessageId: "agent-1",
    },
  ]);
});

test("marks the turn as retrying and interrupts the stalled attempt's tools", async () => {
  let observedDuringRetry: ChatTurn | undefined;
  const store = createChatStore(
    {
      load: () => events<LoadSessionEvent>([{ type: "completed" }]),
      prompt: async function* () {
        yield {
          type: "session_update",
          update: {
            sessionUpdate: "tool_call",
            toolCallId: "t1",
            title: "Read file",
            status: "in_progress",
          },
        } as const;
        yield { type: "retrying", retry: 1, maxRetries: 3 } as const;
        // The store applies each event before pulling the next, so this is the
        // turn exactly as the UI sees it while the re-sent prompt is pending.
        observedDuringRetry = store.getState().conversations["ora-1"]!.turns[0];
        yield textEvent(
          "agent_message_chunk",
          "second time lucky",
          "agent-1",
        ) as PromptSessionEvent;
        yield { type: "completed", stopReason: "end_turn" } as const;
      },
      respondToPermission: async () => ({}),
      getOptions: async () => ({ configOptions: null }),
      setConfig: async () => ({ configOptions: [] }),
    },
    {
      createId: () => "local",
      now: () => 42,
    },
  );

  await store.getState().loadSession("ora-1");
  await store
    .getState()
    .sendMessage({ oraSessionId: "ora-1", text: "read it" });

  const interruptedTool: ChatToolCall = {
    kind: "toolCall",
    id: "t1",
    title: "Read file",
    status: "cancelled",
    content: [],
    locations: [],
    createdAt: 42,
    updatedAt: 42,
  };
  assert.deepEqual(observedDuringRetry, {
    id: "local",
    sentLocally: true,
    userMessage: {
      kind: "message",
      id: "local",
      protocolMessageId: "local",
      role: "user",
      content: "read it",
      createdAt: 42,
    },
    items: [interruptedTool],
    status: "streaming",
    stopReason: null,
    error: null,
    createdAt: 42,
    retry: { retry: 1, maxRetries: 3 },
  });
  // The retry's own output lands after the interrupted tool, and the settled
  // turn keeps the marker without re-settling the tool the retry never touched.
  const [turn] = store.getState().conversations["ora-1"]!.turns;
  assert.deepEqual(turn, {
    id: "local",
    sentLocally: true,
    userMessage: {
      kind: "message",
      id: "local",
      protocolMessageId: "local",
      role: "user",
      content: "read it",
      createdAt: 42,
    },
    items: [
      interruptedTool,
      {
        kind: "message",
        id: "message-agent-1",
        role: "assistant",
        content: "second time lucky",
        createdAt: 42,
        protocolMessageId: "agent-1",
      },
    ],
    status: "completed",
    stopReason: "end_turn",
    error: null,
    createdAt: 42,
    durationMs: 0,
    retry: { retry: 1, maxRetries: 3 },
  });
});

test("marks the retry exhausted when the backend times out after re-sending", async () => {
  const store = createChatStore(
    {
      load: () => events<LoadSessionEvent>([{ type: "completed" }]),
      prompt: async function* () {
        yield { type: "retrying", retry: 3, maxRetries: 3 } as const;
        throw new RemoteContractError(
          {
            code: "agent_timed_out",
            params: {},
            requestId: "00000000-0000-4000-8000-000000000000",
          },
          null,
        );
      },
      respondToPermission: async () => ({}),
      getOptions: async () => ({ configOptions: null }),
      setConfig: async () => ({ configOptions: [] }),
    },
    { createId: () => "local", now: () => 42 },
  );

  await store.getState().loadSession("ora-1");
  await assert.rejects(
    store.getState().sendMessage({ oraSessionId: "ora-1", text: "hello" }),
  );

  const [turn] = store.getState().conversations["ora-1"]!.turns;
  assert.deepEqual(turn, {
    id: "local",
    sentLocally: true,
    userMessage: {
      kind: "message",
      id: "local",
      protocolMessageId: "local",
      role: "user",
      content: "hello",
      createdAt: 42,
    },
    items: [],
    status: "failed",
    stopReason: null,
    error: turn!.error,
    createdAt: 42,
    durationMs: 0,
    retry: { retry: 3, maxRetries: 3, exhausted: true },
  });
});

test("keeps a retried turn's failure generic when it was not the agent timing out", async () => {
  const store = createChatStore(
    {
      load: () => events<LoadSessionEvent>([{ type: "completed" }]),
      prompt: async function* () {
        yield { type: "retrying", retry: 1, maxRetries: 3 } as const;
        throw new Error("connection lost");
      },
      respondToPermission: async () => ({}),
      getOptions: async () => ({ configOptions: null }),
      setConfig: async () => ({ configOptions: [] }),
    },
    { createId: () => "local", now: () => 42 },
  );

  await store.getState().loadSession("ora-1");
  await assert.rejects(
    store.getState().sendMessage({ oraSessionId: "ora-1", text: "hello" }),
  );

  const [turn] = store.getState().conversations["ora-1"]!.turns;
  assert.deepEqual(turn?.retry, { retry: 1, maxRetries: 3 });
  assert.equal(turn?.status, "failed");
});

test("keeps the retry unexhausted when the agent did not stop after a cancel", async () => {
  // The watchdog gave up re-sending because the agent kept working, not because
  // every retry stalled: the turn fails with that error, without the exhausted ending.
  const store = createChatStore(
    {
      load: () => events<LoadSessionEvent>([{ type: "completed" }]),
      prompt: async function* () {
        yield { type: "retrying", retry: 1, maxRetries: 3 } as const;
        throw new RemoteContractError(
          {
            code: "agent_not_stopped",
            params: {},
            requestId: "00000000-0000-4000-8000-000000000000",
          },
          null,
        );
      },
      respondToPermission: async () => ({}),
      getOptions: async () => ({ configOptions: null }),
      setConfig: async () => ({ configOptions: [] }),
    },
    {
      createId: () => "local",
      now: () => 42,
      describeError: () => "agent kept working",
    },
  );

  await store.getState().loadSession("ora-1");
  await assert.rejects(
    store.getState().sendMessage({ oraSessionId: "ora-1", text: "hello" }),
  );

  const [turn] = store.getState().conversations["ora-1"]!.turns;
  assert.deepEqual(
    [turn?.status, turn?.error, turn?.retry],
    ["failed", "agent kept working", { retry: 1, maxRetries: 3 }],
  );
});

test("shows an unsettled tool call as interrupted when the turn was cut short", async () => {
  for (const stopReason of [
    "max_tokens",
    "max_turn_requests",
    "refusal",
  ] as const) {
    const client: ChatSessionClient = {
      load: () => events<LoadSessionEvent>([{ type: "completed" }]),
      prompt: () =>
        events<PromptSessionEvent>([
          {
            type: "session_update",
            update: {
              sessionUpdate: "tool_call",
              toolCallId: "t1",
              title: "Read file",
              status: "in_progress",
            },
          },
          { type: "completed", stopReason },
        ]),
      respondToPermission: async () => ({}),
      getOptions: async () => ({ configOptions: null }),
      setConfig: async () => ({ configOptions: [] }),
    };
    let nextId = 0;
    const store = createChatStore(client, {
      createId: () => `local-${++nextId}`,
      now: () => 42,
    });

    await store.getState().loadSession("ora-1");
    await store
      .getState()
      .sendMessage({ oraSessionId: "ora-1", text: "read it" });

    // The agent never said the call finished and never chose to stop, so nothing
    // observed an outcome worth reporting as success.
    const [turn] = store.getState().conversations["ora-1"]!.turns;
    assert.equal(
      turn?.items[0]?.kind === "toolCall" && turn.items[0].status,
      "cancelled",
      stopReason,
    );
  }
});

test("settles an unfinished tool call as interrupted when the stream fails", async () => {
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([{ type: "completed" }]),
    prompt: async function* () {
      yield {
        type: "session_update",
        update: {
          sessionUpdate: "tool_call",
          toolCallId: "t1",
          title: "Fetch data",
          status: "in_progress",
        },
      } as PromptSessionEvent;
      throw new Error("connection lost");
    },
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });

  await store.getState().loadSession("ora-1");
  await assert.rejects(
    store.getState().sendMessage({ oraSessionId: "ora-1", text: "fetch it" }),
  );

  // A broken stream leaves the tool's real outcome unknown, so the turn carries
  // the failure while the call reads as interrupted rather than as having failed.
  const [turn] = store.getState().conversations["ora-1"]!.turns;
  assert.equal(turn?.status, "failed");
  assert.deepEqual(turn?.items, [
    {
      kind: "toolCall",
      id: "t1",
      title: "Fetch data",
      status: "cancelled",
      content: [],
      locations: [],
      createdAt: 42,
      updatedAt: 42,
    },
  ]);
});

test("never reinterprets a tool failure the agent did report", async () => {
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([{ type: "completed" }]),
    prompt: () =>
      events<PromptSessionEvent>([
        {
          type: "session_update",
          update: {
            sessionUpdate: "tool_call",
            toolCallId: "t1",
            title: "Fetch data",
            status: "failed",
          },
        },
        { type: "completed", stopReason: "end_turn" },
      ]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });

  await store.getState().loadSession("ora-1");
  await store
    .getState()
    .sendMessage({ oraSessionId: "ora-1", text: "fetch it" });

  const [turn] = store.getState().conversations["ora-1"]!.turns;
  assert.equal(
    turn?.items[0]?.kind === "toolCall" && turn.items[0].status,
    "failed",
  );
});

test("restores an unfinished tool call as settled when the recorded turn completed", async () => {
  const client: ChatSessionClient = {
    load: () =>
      events<LoadSessionEvent>([
        textEvent("user_message_chunk", "read it", "user-1"),
        {
          type: "session_update",
          update: {
            sessionUpdate: "tool_call",
            toolCallId: "t1",
            title: "Read file",
            status: "pending",
          },
        },
        { type: "turn_ended", stopReason: "end_turn" },
        { type: "completed" },
      ]),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });

  await store.getState().loadSession("ora-1");

  // Records written before the turn boundary settled tool status still replay as
  // a finished conversation rather than one that appears to still be working.
  const [turn] = store.getState().conversations["ora-1"]!.turns;
  assert.equal(turn?.status, "completed");
  assert.deepEqual(turn?.items, [
    {
      kind: "toolCall",
      id: "t1",
      title: "Read file",
      status: "completed",
      settledByTurnEnd: true,
      content: [],
      locations: [],
      createdAt: 42,
      updatedAt: 42,
    },
  ]);
});

test("keeps consecutive prompts apart when neither produced agent output", async () => {
  const client: ChatSessionClient = {
    load: () =>
      events<LoadSessionEvent>([
        textEvent("user_message_chunk", "first", "user-1"),
        { type: "turn_ended", stopReason: "end_turn" },
        textEvent("user_message_chunk", "second", "user-2"),
        { type: "turn_ended", stopReason: "end_turn" },
        { type: "completed" },
      ]),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: (() => {
      let nextId = 0;
      return () => `local-${++nextId}`;
    })(),
    now: () => 42,
  });

  await store.getState().loadSession("ora-1");

  // Without the recorded boundary these two would merge into one user message,
  // because an empty turn looks exactly like one still receiving chunks.
  assert.deepEqual(
    store
      .getState()
      .conversations["ora-1"]?.turns.map((turn) => turn.userMessage.content),
    ["first", "second"],
  );
});

test("loads commands, session metadata, and structured content without creating metadata turns", async () => {
  const image = {
    type: "image" as const,
    data: "aGVsbG8=",
    mimeType: "image/png",
    uri: "file:///preview.png",
  };
  const client: ChatSessionClient = {
    load: () =>
      events<LoadSessionEvent>([
        {
          type: "session_update",
          update: { sessionUpdate: "usage_update", used: 1, size: 100 },
        },
        {
          type: "session_update",
          update: {
            sessionUpdate: "available_commands_update",
            availableCommands: [
              {
                name: "review",
                description: "Review current changes",
                input: { hint: "scope" },
              },
            ],
          },
        },
        {
          type: "session_update",
          update: {
            sessionUpdate: "session_info_update",
            title: "Review auth flow",
            updatedAt: "2026-07-24T12:00:00+09:00",
          },
        },
        {
          type: "session_update",
          update: {
            sessionUpdate: "user_message_chunk",
            messageId: "user-media",
            content: image,
          },
        },
        {
          type: "session_update",
          update: {
            sessionUpdate: "agent_message_chunk",
            messageId: "agent-media",
            content: image,
          },
        },
        { type: "completed" },
      ]),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });

  await store.getState().loadSession("ora-1");

  assert.deepEqual(store.getState().conversations["ora-1"], {
    configOptions: [],
    // The load brought no options, so the store asked and was told the session has none.
    providerLost: true,
    modelChanges: [],
    historyNotices: [],
    turns: [
      {
        id: "local-1",
        userMessage: {
          kind: "message",
          id: "local-2",
          role: "user",
          content: "",
          structuredContent: [image],
          createdAt: 42,
          protocolMessageId: "user-media",
        },
        items: [
          {
            kind: "content",
            id: "local-3",
            source: "message",
            content: image,
            createdAt: 42,
          },
        ],
        status: "completed",
        stopReason: null,
        error: null,
        createdAt: 42,
      },
    ],
    availableCommands: [
      {
        name: "review",
        description: "Review current changes",
        input: { hint: "scope" },
      },
    ],
    sessionTitle: "Review auth flow",
    sessionUpdatedAt: "2026-07-24T12:00:00+09:00",
    isLoaded: true,
    isLoading: false,
    isResponding: false,
    pendingPermissions: [],
    usage: {
      context: { status: "needs_interaction" },
      lastTurnTokens: { status: "none" },
    },
    error: null,
  });
});

for (const { stopReason, expected } of [
  { stopReason: "end_turn" as const, expected: [] },
  { stopReason: "cancelled" as const, expected: null },
]) {
  test(`a ${stopReason} turn without a command report leaves the catalog ${expected === null ? "unknown" : "empty"}`, async () => {
    const client: ChatSessionClient = {
      load: () => events<LoadSessionEvent>([{ type: "completed" }]),
      prompt: () =>
        events<PromptSessionEvent>([{ type: "completed", stopReason }]),
      respondToPermission: async () => ({}),
      getOptions: async () => ({ configOptions: null }),
      setConfig: async () => ({ configOptions: [] }),
    };
    const store = createChatStore(client, { createId: () => "local" });
    const catalog = () =>
      store.getState().conversations["ora-1"]?.availableCommands;

    await store.getState().loadSession("ora-1");
    assert.equal(catalog(), null);

    await store.getState().sendMessage({ oraSessionId: "ora-1", text: "hi" });
    assert.deepEqual(catalog(), expected);
  });
}

test("a new session that collected no commands during setup stays unknown until its turn ends", async () => {
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: () =>
      events<PromptSessionEvent>([
        { type: "completed", stopReason: "end_turn" },
      ]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, { createId: () => "local" });
  const seen: unknown[] = [];
  store.subscribe((state) => {
    const conversation = state.conversations["ora-1"];
    if (conversation?.isLoaded) seen.push(conversation.availableCommands);
  });

  await store.getState().sendMessage({
    oraSessionId: "ora-1",
    text: "hi",
    prepare: async () => ({ availableCommands: [] }),
  });

  assert.equal(seen[0], null);
  assert.deepEqual(seen.at(-1), []);
});

test("applies live command and partial session-info updates outside the response turn", async () => {
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: () =>
      events<PromptSessionEvent>([
        {
          type: "session_update",
          update: {
            sessionUpdate: "available_commands_update",
            availableCommands: [{ name: "plan", description: "Create a plan" }],
          },
        },
        {
          type: "session_update",
          update: {
            sessionUpdate: "session_info_update",
            title: "Plan the migration",
          },
        },
        { type: "completed", stopReason: "end_turn" },
      ]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "local",
    now: () => 42,
  });

  await store
    .getState()
    .sendMessage({ oraSessionId: "ora-1", text: "plan it" });

  const conversation = store.getState().conversations["ora-1"];
  assert.deepEqual(conversation?.availableCommands, [
    { name: "plan", description: "Create a plan" },
  ]);
  assert.equal(conversation?.sessionTitle, "Plan the migration");
  assert.equal(conversation?.sessionUpdatedAt, null);
  assert.deepEqual(conversation?.turns[0]?.items, []);
  assert.deepEqual(conversation?.usage, {
    context: { status: "unavailable" },
    lastTurnTokens: { status: "unavailable" },
  });
});

test("keeps tool timing while completing context and token usage", async () => {
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: () =>
      events<PromptSessionEvent>([
        {
          type: "session_update",
          update: { sessionUpdate: "usage_update", used: 10, size: 100 },
        },
        {
          type: "session_update",
          update: {
            sessionUpdate: "usage_update",
            used: 25,
            size: 100,
            cost: { amount: 0.42, currency: "USD" },
          },
        },
        {
          type: "session_update",
          toolTiming: { startedAt: "2026-09-12T10:00:01+08:00" },
          update: {
            sessionUpdate: "tool_call",
            toolCallId: "tool-1",
            title: "Inspect usage",
            status: "in_progress",
          },
        },
        {
          type: "session_update",
          toolTiming: {
            startedAt: "2026-09-12T10:00:01+08:00",
            durationMs: 2_000n,
          },
          update: {
            sessionUpdate: "tool_call_update",
            toolCallId: "tool-1",
            status: "completed",
          },
        },
        {
          type: "completed",
          stopReason: "end_turn",
          tokenUsage: {
            accountingScope: "unspecified",
            totalTokens: 50n,
            inputTokens: 35n,
            outputTokens: 15n,
            cachedReadTokens: 20n,
          },
        },
      ]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "local",
    now: () => 42,
  });

  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "hello" });

  assert.deepEqual(store.getState().conversations["ora-1"]?.turns[0]?.items, [
    {
      kind: "toolCall",
      id: "tool-1",
      title: "Inspect usage",
      status: "completed",
      content: [],
      locations: [],
      createdAt: 42,
      startedAt: Date.parse("2026-09-12T10:00:01+08:00"),
      durationMs: 2_000,
      updatedAt: 42,
    },
  ]);
  assert.deepEqual(store.getState().conversations["ora-1"]?.usage, {
    context: {
      status: "reported",
      snapshot: {
        usedTokens: 25,
        sizeTokens: 100,
        cost: { amount: 0.42, currency: "USD" },
        receivedAt: 42,
      },
    },
    lastTurnTokens: {
      status: "reported",
      usage: {
        accountingScope: "unspecified",
        totalTokens: 50n,
        inputTokens: 35n,
        outputTokens: 15n,
        cachedReadTokens: 20n,
      },
      receivedAt: 42,
    },
  });
});

test("clears an older token report when the next turn omits usage", async () => {
  let promptCount = 0;
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: () => {
      promptCount += 1;
      return events<PromptSessionEvent>(
        promptCount === 1
          ? [
              {
                type: "session_update",
                update: { sessionUpdate: "usage_update", used: 30, size: 100 },
              },
              {
                type: "completed",
                stopReason: "end_turn",
                tokenUsage: {
                  accountingScope: "unspecified",
                  totalTokens: 10n,
                  inputTokens: 8n,
                  outputTokens: 2n,
                },
              },
            ]
          : [{ type: "completed", stopReason: "end_turn" }],
      );
    },
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "local",
    now: () => 42,
  });

  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "first" });
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "second" });

  assert.deepEqual(store.getState().conversations["ora-1"]?.usage, {
    context: {
      status: "reported",
      snapshot: { usedTokens: 30, sizeTokens: 100, receivedAt: 42 },
    },
    lastTurnTokens: { status: "unavailable" },
  });
});

test("drops volatile usage when a historical conversation is reloaded", async () => {
  const client: ChatSessionClient = {
    load: () =>
      events<LoadSessionEvent>([
        textEvent("user_message_chunk", "historical", "user-1"),
        { type: "completed" },
      ]),
    prompt: () =>
      events<PromptSessionEvent>([
        {
          type: "session_update",
          update: { sessionUpdate: "usage_update", used: 30, size: 100 },
        },
        {
          type: "completed",
          stopReason: "end_turn",
          tokenUsage: {
            accountingScope: "unspecified",
            totalTokens: 10n,
            inputTokens: 8n,
            outputTokens: 2n,
          },
        },
      ]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "local",
    now: () => 42,
  });
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "live" });

  await store.getState().loadSession("ora-1");

  assert.deepEqual(store.getState().conversations["ora-1"]?.usage, {
    context: { status: "needs_interaction" },
    lastTurnTokens: { status: "none" },
  });
});

test("clears all reported usage when the answering agent changes", async () => {
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: () =>
      events<PromptSessionEvent>([
        {
          type: "session_update",
          update: { sessionUpdate: "usage_update", used: 30, size: 100 },
        },
        {
          type: "completed",
          stopReason: "end_turn",
          tokenUsage: {
            accountingScope: "unspecified",
            totalTokens: 10n,
            inputTokens: 8n,
            outputTokens: 2n,
          },
        },
      ]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "local",
    now: () => 42,
  });
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "hello" });

  store.getState().adoptSwitchedAgent("ora-1", []);

  assert.deepEqual(store.getState().conversations["ora-1"]?.usage, {
    context: { status: "awaiting_report" },
    lastTurnTokens: { status: "awaiting_completion" },
  });
});

test("sends structured image prompts", async () => {
  let promptRequest: PromptSessionRequest | undefined;
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([{ type: "completed" }]),
    prompt: (request) => {
      promptRequest = request;
      return events<PromptSessionEvent>([
        { type: "completed", stopReason: "end_turn" },
      ]);
    },
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "local",
    now: () => 42,
  });

  await store.getState().loadSession("ora-1");
  await store.getState().sendMessage({
    oraSessionId: "ora-1",
    text: "inspect",
    images: [{ data: "aGVsbG8=", mimeType: "image/png", uri: "diagram.png" }],
  });

  assert.deepEqual(promptRequest, {
    sessionId: "ora-1",
    messageId: "local",
    prompt: [
      { type: "text", text: "inspect" },
      {
        type: "image",
        data: "aGVsbG8=",
        mimeType: "image/png",
        uri: "diagram.png",
      },
    ],
  });
  assert.deepEqual(
    store.getState().conversations["ora-1"]?.turns[0]?.userMessage
      .structuredContent,
    [
      {
        type: "image",
        data: "aGVsbG8=",
        mimeType: "image/png",
        uri: "diagram.png",
      },
    ],
  );
});

test("records the displayed prompt separately when the agent receives injected text", async () => {
  let promptRequest: PromptSessionRequest | undefined;
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([{ type: "completed" }]),
    prompt: (request) => {
      promptRequest = request;
      return events<PromptSessionEvent>([
        { type: "completed", stopReason: "end_turn" },
      ]);
    },
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "local",
    now: () => 42,
  });

  await store.getState().loadSession("ora-1");
  await store.getState().sendMessage({
    oraSessionId: "ora-1",
    text: "$test @role 原样输出",
    agentText: "$test @role 原样输出\n\n【角色：role】完整内容",
  });

  // The agent sees the injected expansion; the backend records the user's own
  // text so history keeps the skill/role tokens (and re-renders them as chips).
  assert.deepEqual(promptRequest, {
    sessionId: "ora-1",
    messageId: "local",
    prompt: [
      { type: "text", text: "$test @role 原样输出\n\n【角色：role】完整内容" },
    ],
    recordPrompt: [{ type: "text", text: "$test @role 原样输出" }],
  });
});

test("aborting a prompt retains the partial response and marks the turn cancelled", async () => {
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: (_request, options) => ({
      async *[Symbol.asyncIterator]() {
        yield textEvent(
          "agent_message_chunk",
          "partial",
          "agent-1",
        ) as PromptSessionEvent;
        yield {
          type: "session_update",
          update: {
            sessionUpdate: "tool_call",
            toolCallId: "tool-1",
            title: "Run command",
            status: "in_progress",
          },
        } satisfies PromptSessionEvent;
        yield {
          type: "permission_request",
          permissionRequestId: "permission-1",
          toolCall: { toolCallId: "tool-1", title: "Run command" },
          options: [{ optionId: "allow", name: "Allow", kind: "allow_once" }],
        } satisfies PromptSessionEvent;
        await new Promise<void>((_resolve, reject) => {
          options?.signal?.addEventListener(
            "abort",
            () => {
              const error = new Error("cancelled");
              error.name = "AbortError";
              reject(error);
            },
            { once: true },
          );
        });
      },
    }),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "id-1",
    now: () => 42,
  });
  const sending = store
    .getState()
    .sendMessage({ oraSessionId: "ora-1", text: " hello " });
  await new Promise<void>((resolve) => setTimeout(resolve, 0));

  store.getState().stopGeneration("ora-1");
  await sending;

  const conversation = store.getState().conversations["ora-1"];
  assert.deepEqual(conversation?.turns, [
    {
      id: "id-1",
      sentLocally: true,
      userMessage: {
        kind: "message",
        id: "id-1",
        protocolMessageId: "id-1",
        role: "user",
        content: "hello",
        createdAt: 42,
      },
      items: [
        {
          kind: "message",
          id: "message-agent-1",
          role: "assistant",
          content: "partial",
          createdAt: 42,
          protocolMessageId: "agent-1",
        },
        {
          kind: "toolCall",
          id: "tool-1",
          title: "Run command",
          status: "cancelled",
          content: [],
          locations: [],
          createdAt: 42,
          updatedAt: 42,
        },
      ],
      status: "cancelled",
      stopReason: null,
      error: null,
      createdAt: 42,
      durationMs: 0,
    },
  ]);
  assert.equal(conversation?.isResponding, false);
  assert.deepEqual(conversation?.pendingPermissions, []);
});

test("a transport-level cancelled error is treated as a graceful cancel, not a failure", async () => {
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: (_request, options) => ({
      async *[Symbol.asyncIterator]() {
        yield textEvent(
          "agent_message_chunk",
          "partial",
          "agent-1",
        ) as PromptSessionEvent;
        await new Promise<void>((_resolve, reject) => {
          options?.signal?.addEventListener(
            "abort",
            () => {
              // The Desktop stream surfaces a stop as a LocalTransportError of
              // kind "cancelled", not as a DOMException AbortError.
              reject(
                new LocalTransportError(
                  "cancelled",
                  "Desktop stream was cancelled",
                ),
              );
            },
            { once: true },
          );
        });
      },
    }),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "id-1",
    now: () => 42,
  });
  const sending = store
    .getState()
    .sendMessage({ oraSessionId: "ora-1", text: " hello " });
  await new Promise<void>((resolve) => setTimeout(resolve, 0));

  store.getState().stopGeneration("ora-1");
  await sending;

  const conversation = store.getState().conversations["ora-1"];
  assert.equal(conversation?.turns[0]?.status, "cancelled");
  assert.equal(conversation?.turns[0]?.error, null);
  assert.equal(conversation?.error, null);
});

test("settles active tools when the provider completes with a cancelled stop reason", async () => {
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: () =>
      events<PromptSessionEvent>([
        {
          type: "session_update",
          update: {
            sessionUpdate: "tool_call",
            toolCallId: "tool-1",
            title: "Run command",
            status: "in_progress",
          },
        },
        { type: "completed", stopReason: "cancelled" },
      ]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "id-1",
    now: () => 42,
  });

  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "run it" });

  assert.deepEqual(store.getState().conversations["ora-1"]?.turns[0], {
    id: "id-1",
    sentLocally: true,
    userMessage: {
      kind: "message",
      id: "id-1",
      protocolMessageId: "id-1",
      role: "user",
      content: "run it",
      createdAt: 42,
    },
    items: [
      {
        kind: "toolCall",
        id: "tool-1",
        title: "Run command",
        status: "cancelled",
        content: [],
        locations: [],
        createdAt: 42,
        updatedAt: 42,
      },
    ],
    status: "cancelled",
    stopReason: "cancelled",
    error: null,
    createdAt: 42,
    durationMs: 0,
  });
});

test("shows the user turn before the session is persisted", async () => {
  let promptSessionId: string | undefined;
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: (request) => {
      promptSessionId = request.sessionId;
      return events<PromptSessionEvent>([
        textEvent(
          "agent_message_chunk",
          "done",
          "agent-1",
        ) as PromptSessionEvent,
        { type: "completed", stopReason: "end_turn" },
      ]);
    },
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });

  type Prepared = {
    availableCommands: [{ name: string; description: string }];
  };
  let finishPrepare: (result: Prepared) => void = () => {};
  const prepared = new Promise<Prepared>((resolve) => {
    finishPrepare = resolve;
  });

  const sending = store.getState().sendMessage({
    oraSessionId: "started-session",
    text: "hi",
    prepare: () => prepared,
  });

  // The started session id is final, so the turn is visible under it while the
  // session is still being persisted.
  const pending = store.getState().conversations["started-session"];
  assert.equal(pending?.turns.length, 1);
  assert.equal(pending?.turns[0]?.userMessage.content, "hi");
  assert.equal(pending?.isResponding, true);

  finishPrepare({
    availableCommands: [
      { name: "review", description: "Review current changes" },
    ],
  });
  await sending;

  assert.equal(promptSessionId, "started-session");
  const conversation = store.getState().conversations["started-session"];
  assert.equal(conversation?.isResponding, false);
  // The live turn is authoritative, so the conversation is already "loaded" and
  // the workspace never re-loads (and re-slides) it.
  assert.equal(conversation?.isLoaded, true);
  assert.deepEqual(conversation?.availableCommands, [
    { name: "review", description: "Review current changes" },
  ]);
  assert.deepEqual(conversation?.turns[0]?.items, [
    {
      kind: "message",
      id: "message-agent-1",
      role: "assistant",
      content: "done",
      createdAt: 42,
      protocolMessageId: "agent-1",
    },
  ]);
  assert.equal(conversation?.turns[0]?.status, "completed");
});

test("omits response duration when session preparation fails", async () => {
  let timestamp = 100;
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "turn",
    now: () => timestamp,
  });

  await assert.rejects(
    store.getState().sendMessage({
      oraSessionId: "ora-1",
      text: "hi",
      prepare: async () => {
        timestamp = 250;
        throw new Error("prepare failed");
      },
    }),
    /prepare failed/,
  );

  assert.deepEqual(store.getState().conversations["ora-1"]?.turns[0], {
    id: "turn",
    sentLocally: true,
    userMessage: {
      kind: "message",
      id: "turn",
      protocolMessageId: "turn",
      role: "user",
      content: "hi",
      createdAt: 100,
    },
    items: [],
    status: "failed",
    stopReason: null,
    error: "prepare failed",
    createdAt: 100,
  });
});

test("omits response duration when startup is stopped during preparation", async () => {
  let timestamp = 100;
  let finishPrepare: () => void = () => {};
  const prepared = new Promise<void>((resolve) => {
    finishPrepare = resolve;
  });
  let prompted = false;
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: () => {
      prompted = true;
      return events<PromptSessionEvent>([]);
    },
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "turn",
    now: () => timestamp,
  });

  const sending = store.getState().sendMessage({
    oraSessionId: "ora-1",
    text: "hi",
    prepare: async () => {
      await prepared;
      return { availableCommands: [] };
    },
  });
  store.getState().stopGeneration("ora-1");
  timestamp = 300;
  finishPrepare();
  await sending;

  assert.equal(prompted, false);
  assert.deepEqual(store.getState().conversations["ora-1"]?.turns[0], {
    id: "turn",
    sentLocally: true,
    userMessage: {
      kind: "message",
      id: "turn",
      protocolMessageId: "turn",
      role: "user",
      content: "hi",
      createdAt: 100,
    },
    items: [],
    status: "cancelled",
    stopReason: null,
    error: null,
    createdAt: 100,
  });
});

for (const { reported, expected } of [
  { reported: [{ name: "incoming", description: "" }], expected: ["incoming"] },
  { reported: [], expected: null },
]) {
  test(`stopping during an agent move drops the outgoing agent's commands for ${JSON.stringify(expected)}`, async () => {
    let finishPrepare = () => {};
    const prepared = new Promise<void>((resolve) => {
      finishPrepare = resolve;
    });
    const client: ChatSessionClient = {
      load: () => events<LoadSessionEvent>([]),
      prompt: () =>
        events<PromptSessionEvent>([
          {
            type: "session_update",
            update: {
              sessionUpdate: "available_commands_update",
              availableCommands: [{ name: "outgoing", description: "" }],
            },
          },
          { type: "completed", stopReason: "end_turn" },
        ]),
      respondToPermission: async () => ({}),
      getOptions: async () => ({ configOptions: null }),
      setConfig: async () => ({ configOptions: [] }),
    };
    const store = createChatStore(client);
    const names = () =>
      store
        .getState()
        .conversations["ora-1"]?.availableCommands?.map(({ name }) => name) ??
      null;
    await store.getState().sendMessage({ oraSessionId: "ora-1", text: "one" });
    assert.deepEqual(names(), ["outgoing"]);

    const sending = store.getState().sendMessage({
      oraSessionId: "ora-1",
      text: "two",
      prepare: async () => {
        await prepared;
        return { availableCommands: reported };
      },
    });
    store.getState().stopGeneration("ora-1");
    finishPrepare();
    await sending;

    assert.deepEqual(names(), expected);
  });
}

test("a live empty report replaces the commands the agent offered before", async () => {
  let turns = 0;
  const reports = [[{ name: "plan", description: "" }], []];
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: () =>
      events<PromptSessionEvent>([
        {
          type: "session_update",
          update: {
            sessionUpdate: "available_commands_update",
            availableCommands: reports[turns++] ?? [],
          },
        },
        // Cancelled, so only the report itself can settle the catalog.
        { type: "completed", stopReason: "cancelled" },
      ]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client);
  const catalog = () =>
    store.getState().conversations["ora-1"]?.availableCommands;

  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "one" });
  assert.deepEqual(catalog(), reports[0]);
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "two" });
  assert.deepEqual(catalog(), []);
});

test("starts response duration after successful session preparation", async () => {
  let timestamp = 100;
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: () => ({
      async *[Symbol.asyncIterator]() {
        timestamp = 450;
        yield { type: "completed", stopReason: "end_turn" } as const;
      },
    }),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "turn",
    now: () => timestamp,
  });

  await store.getState().sendMessage({
    oraSessionId: "ora-1",
    text: "hi",
    prepare: async () => {
      timestamp = 250;
      return { availableCommands: [] };
    },
  });

  const turn = store.getState().conversations["ora-1"]?.turns[0];
  assert.equal(turn?.responseStartedAt, 250);
  assert.equal(turn?.durationMs, 200);
});

test("rolls back staged load updates when replay fails before completion", async () => {
  const client: ChatSessionClient = {
    load: () => ({
      async *[Symbol.asyncIterator]() {
        yield {
          type: "history_notice" as const,
          notice: { type: "unreadable_records" as const, count: 1 },
        };
        yield textEvent("agent_message_chunk", "uncommitted", "agent-new");
        throw new Error("load failed");
      },
    }),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "local",
    now: () => 42,
  });
  const previousTurn = {
    id: "old-turn",
    userMessage: {
      kind: "message" as const,
      id: "old-user",
      role: "user" as const,
      content: "prompt",
      createdAt: 1,
    },
    items: [
      {
        kind: "message" as const,
        id: "old",
        role: "assistant" as const,
        content: "history",
        createdAt: 1,
      },
    ],
    status: "completed" as const,
    stopReason: null,
    error: null,
    createdAt: 1,
  };
  store.setState({
    conversations: {
      "ora-1": {
        configOptions: [],
        providerLost: false,
        modelChanges: [],
        historyNotices: [
          { type: "unrecorded_content", reason: "earlier write failure" },
        ],
        turns: [previousTurn],
        availableCommands: [],
        sessionTitle: null,
        sessionUpdatedAt: null,
        isLoaded: true,
        isLoading: false,
        isResponding: false,
        pendingPermissions: [],
        usage: {
          context: { status: "hidden" },
          lastTurnTokens: { status: "none" },
        },
        error: null,
      },
    },
  });

  await assert.rejects(store.getState().loadSession("ora-1"), /load failed/);

  assert.deepEqual(store.getState().conversations["ora-1"], {
    configOptions: [],
    // The load brought no options, so the store asked and was told the session has none.
    providerLost: true,
    modelChanges: [],
    historyNotices: [
      { type: "unrecorded_content", reason: "earlier write failure" },
    ],
    turns: [previousTurn],
    availableCommands: [],
    sessionTitle: null,
    sessionUpdatedAt: null,
    isLoaded: true,
    isLoading: false,
    isResponding: false,
    pendingPermissions: [],
    usage: {
      context: { status: "needs_interaction" },
      lastTurnTokens: { status: "none" },
    },
    error: "load failed",
    errorSource: "load",
  });
});

/** Builds a model selector reporting `current` as the value in effect. */
function modelOptions(current: string): acp.SessionConfigOption[] {
  return [
    {
      id: "model",
      name: "Model",
      category: "model",
      type: "select",
      currentValue: current,
      options: [
        { value: "fast", name: "Fast" },
        { value: "smart", name: "Smart" },
      ],
    },
  ];
}

test("adopts the agent's answer to a model selection over the requested value", async () => {
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    // The agent declined the switch: the session is still on "fast" when it is read after.
    getOptions: async () => ({ configOptions: modelOptions("fast") }),
    setConfig: async () => ({}),
  };
  const store = createChatStore(client, {
    createId: () => "local",
    now: () => 42,
  });

  await store.getState().setSessionConfig("ora-1", "model", "smart");

  assert.deepEqual(store.getState().conversations["ora-1"], {
    configOptions: modelOptions("fast"),
    providerLost: false,
    modelChanges: [],
    historyNotices: [],
    turns: [],
    availableCommands: null,
    sessionTitle: null,
    sessionUpdatedAt: null,
    isLoaded: false,
    isLoading: false,
    isResponding: false,
    pendingPermissions: [],
    usage: {
      context: { status: "hidden" },
      lastTurnTokens: { status: "none" },
    },
    error: null,
    errorSource: undefined,
  });
});

test("reports an unreachable model selection instead of silently keeping the old value", async () => {
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => {
      throw new Error("session is gone");
    },
  };
  const store = createChatStore(client, {
    createId: () => "local",
    now: () => 42,
  });
  store.getState().setConfigOptions("ora-1", modelOptions("fast"));

  await assert.rejects(
    store.getState().setSessionConfig("ora-1", "model", "smart"),
    /session is gone/,
  );

  assert.deepEqual(store.getState().conversations["ora-1"], {
    configOptions: modelOptions("fast"),
    providerLost: false,
    modelChanges: [],
    historyNotices: [],
    turns: [],
    availableCommands: null,
    sessionTitle: null,
    sessionUpdatedAt: null,
    isLoaded: false,
    isLoading: false,
    isResponding: false,
    pendingPermissions: [],
    usage: {
      context: { status: "hidden" },
      lastTurnTokens: { status: "none" },
    },
    error: "session is gone",
    errorSource: "action",
  });
});

test("marks the thread where the answering model changed", async () => {
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: () =>
      events<PromptSessionEvent>([
        { type: "completed", stopReason: "end_turn" },
      ]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });

  // Establishing the first model on an empty thread is not a change.
  store.getState().setConfigOptions("ora-1", modelOptions("fast"));
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "hi" });
  store.getState().setConfigOptions("ora-1", modelOptions("smart"));

  assert.deepEqual(store.getState().conversations["ora-1"]?.modelChanges, [
    { id: "local-3", afterTurnCount: 1, modelName: "Smart", createdAt: 42 },
  ]);
});

test("marks an agent move before the message that carried it", async () => {
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: () =>
      events<PromptSessionEvent>([
        { type: "completed", stopReason: "end_turn" },
      ]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });

  store.getState().setConfigOptions("ora-1", modelOptions("fast"));
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "first" });
  // The move is performed by the send that carries it, so the turn is already in
  // the thread when the incoming agent's options arrive.
  await store.getState().sendMessage({
    oraSessionId: "ora-1",
    text: "second",
    prepare: async () => {
      store.getState().adoptSwitchedAgent("ora-1", modelOptions("smart"));
      return { availableCommands: [] };
    },
  });

  assert.deepEqual(store.getState().conversations["ora-1"]?.modelChanges, [
    // Before turn 1 — the second message — rather than after the exchange it began.
    { id: "local-5", afterTurnCount: 1, modelName: "Smart", createdAt: 42 },
  ]);
});

test("leaves an agent move unmarked when nothing has been exchanged yet", async () => {
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: () =>
      events<PromptSessionEvent>([
        { type: "completed", stopReason: "end_turn" },
      ]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });

  store.getState().setConfigOptions("ora-1", modelOptions("fast"));
  await store.getState().sendMessage({
    oraSessionId: "ora-1",
    text: "first",
    prepare: async () => {
      store.getState().adoptSwitchedAgent("ora-1", modelOptions("smart"));
      return { availableCommands: [] };
    },
  });

  assert.deepEqual(store.getState().conversations["ora-1"]?.modelChanges, []);
});

test("keeps one marker per point in the thread while the model is cycled", async () => {
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([]),
    prompt: () =>
      events<PromptSessionEvent>([
        { type: "completed", stopReason: "end_turn" },
      ]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });

  store.getState().setConfigOptions("ora-1", modelOptions("fast"));
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "hi" });
  store.getState().setConfigOptions("ora-1", modelOptions("smart"));
  store.getState().setConfigOptions("ora-1", modelOptions("fast"));

  assert.deepEqual(store.getState().conversations["ora-1"]?.modelChanges, [
    { id: "local-4", afterTurnCount: 1, modelName: "Fast", createdAt: 42 },
  ]);
});

/** Builds the backend's refusal of a session that currently holds no live route. */
function sessionStoppedError(): RemoteContractError {
  return new RemoteContractError(
    {
      code: "session_stopped",
      params: {},
      requestId: "00000000-0000-4000-8000-000000000000",
    },
    null,
  );
}

test("a cancelled admission ends the pending turn without reattaching or resending", async () => {
  let loads = 0;
  let prompts = 0;
  const client: ChatSessionClient = {
    load: () => {
      loads += 1;
      return events<LoadSessionEvent>([{ type: "completed" }]);
    },
    prompt: () => {
      prompts += 1;
      throw new RemoteContractError(
        {
          code: "prompt_cancelled",
          params: {},
          requestId: "00000000-0000-4000-8000-000000000000",
        },
        null,
      );
    },
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });
  await store.getState().loadSession("ora-1");
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "hello" });
  const conversation = store.getState().conversations["ora-1"]!;
  assert.deepEqual({ loads, prompts }, { loads: 1, prompts: 1 });
  assert.equal(conversation.error, null);
  assert.equal(conversation.turns[0]?.status, "cancelled");
});

test("re-attaches and retries once when the route died before the prompt was accepted", async () => {
  let loads = 0;
  let prompts = 0;
  const client: ChatSessionClient = {
    load: () => {
      loads += 1;
      return events<LoadSessionEvent>([{ type: "completed" }]);
    },
    // The provider process restarted between turns, so the first send is refused
    // before a single event exists; the second runs against the rebuilt route.
    prompt: () => {
      prompts += 1;
      if (prompts === 1) throw sessionStoppedError();
      return events<PromptSessionEvent>([
        textEvent(
          "agent_message_chunk",
          "back online",
          "agent-1",
        ) as PromptSessionEvent,
        { type: "completed", stopReason: "end_turn" },
      ]);
    },
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });

  await store.getState().loadSession("ora-1");
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "hello" });

  // One load opened the conversation and one rebuilt the route the send needed.
  assert.equal(loads, 2);
  assert.equal(prompts, 2);
  const conversation = store.getState().conversations["ora-1"]!;
  // The reconnect never reaches the user: the optimistic turn streams straight
  // through and the conversation carries no error.
  assert.equal(conversation.error, null);
  assert.equal(conversation.turns.length, 1);
  const [turn] = conversation.turns;
  assert.equal(turn?.status, "completed");
  assert.deepEqual(
    turn?.items.map((item) => item.kind === "message" && item.content),
    ["back online"],
  );
});

test("sends the picked Skills with the prompt and again after a re-attach", async () => {
  const requests: PromptSessionRequest[] = [];
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([{ type: "completed" }]),
    prompt: (request) => {
      requests.push(request);
      if (requests.length === 1) throw sessionStoppedError();
      return events<PromptSessionEvent>([
        { type: "completed", stopReason: "end_turn" },
      ]);
    },
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, { createId: () => "local" });
  const selectedSkills = [
    { skillId: "plugin:official/pack:review", name: "review" },
    { skillId: "local-review", name: "review" },
  ];

  await store.getState().sendMessage({
    oraSessionId: "ora-1",
    text: "$review $review",
    agentText: "[skill 1: review] [skill 2: review]",
    selectedSkills,
  });

  const expected: PromptSessionRequest = {
    sessionId: "ora-1",
    messageId: "local",
    prompt: [{ type: "text", text: "[skill 1: review] [skill 2: review]" }],
    recordPrompt: [{ type: "text", text: "$review $review" }],
    selectedSkills,
  };
  assert.deepEqual(requests, [expected, expected]);
});

test("does not retry a stopped session once the prompt has streamed anything", async () => {
  let loads = 0;
  let prompts = 0;
  const client: ChatSessionClient = {
    load: () => {
      loads += 1;
      return events<LoadSessionEvent>([{ type: "completed" }]);
    },
    prompt: async function* () {
      prompts += 1;
      yield textEvent(
        "agent_message_chunk",
        "partial",
        "agent-1",
      ) as PromptSessionEvent;
      throw sessionStoppedError();
    },
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });

  await store.getState().loadSession("ora-1");
  await assert.rejects(
    store.getState().sendMessage({ oraSessionId: "ora-1", text: "hello" }),
  );

  // Half a turn is already on screen, so resending would duplicate it.
  assert.equal(loads, 1);
  assert.equal(prompts, 1);
  assert.equal(
    store.getState().conversations["ora-1"]?.turns[0]?.status,
    "failed",
  );
});

test("does not re-attach for a failure that is not a stopped session", async () => {
  let loads = 0;
  let prompts = 0;
  const client: ChatSessionClient = {
    load: () => {
      loads += 1;
      return events<LoadSessionEvent>([{ type: "completed" }]);
    },
    prompt: () => {
      prompts += 1;
      throw new Error("agent runtime is unavailable");
    },
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `local-${++nextId}`,
    now: () => 42,
  });

  await store.getState().loadSession("ora-1");
  await assert.rejects(
    store.getState().sendMessage({ oraSessionId: "ora-1", text: "hello" }),
  );

  assert.equal(loads, 1);
  assert.equal(prompts, 1);
});

test("describes a failed prompt through the host's error describer", async () => {
  const refusal = new RemoteContractError(
    {
      code: "workspace_unavailable",
      params: {},
      requestId: "00000000-0000-4000-8000-000000000004",
    },
    null,
  );
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([{ type: "completed" }]),
    prompt: () => {
      throw refusal;
    },
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const described: unknown[] = [];
  const store = createChatStore(client, {
    createId: () => "local-1",
    now: () => 42,
    // The host translates contract codes; the store must show its sentence, not the
    // transport's "Remote Ora request failed with <code>" diagnostic.
    describeError: (error) => {
      described.push(error);
      return "The project folder can't be accessed.";
    },
  });

  await store.getState().loadSession("ora-1");
  // The rejection still reaches the caller so the composer can restore unsent text.
  await assert.rejects(
    store.getState().sendMessage({ oraSessionId: "ora-1", text: "hello" }),
    refusal,
  );

  assert.deepEqual(described, [refusal]);
  const conversation = store.getState().conversations["ora-1"]!;
  assert.equal(conversation.error, "The project folder can't be accessed.");
});

test("tracks activeTurnId across live prompt and load follow streams and clears it on settlement", async () => {
  let releasePrompt!: () => void;
  let releaseLoad!: () => void;
  let notifyLoadReady!: () => void;
  let notifyPromptReady!: () => void;
  const promptDone = new Promise<void>((resolve) => {
    releasePrompt = resolve;
  });
  const loadDone = new Promise<void>((resolve) => {
    releaseLoad = resolve;
  });
  const loadReady = new Promise<void>((resolve) => {
    notifyLoadReady = resolve;
  });
  const promptReady = new Promise<void>((resolve) => {
    notifyPromptReady = resolve;
  });
  const client: ChatSessionClient = {
    load: async function* () {
      yield {
        type: "session_update",
        update: {
          sessionUpdate: "user_message_chunk",
          content: { type: "text", text: "auto" },
        },
      };
      yield { type: "turn_started", turnId: "turn-load-1" };
      notifyLoadReady();
      await loadDone;
      yield { type: "turn_ended", stopReason: "end_turn" };
      yield { type: "completed" };
    },
    prompt: async function* () {
      yield { type: "turn_started", turnId: "turn-prompt-2" };
      notifyPromptReady();
      await promptDone;
      yield { type: "completed", stopReason: "end_turn" };
    },
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, {
    createId: () => "local-1",
    now: () => 42,
  });

  const loading = store.getState().loadSession("ora-1");
  await loadReady;
  assert.equal(
    store.getState().conversations["ora-1"]?.activeTurnId,
    "turn-load-1",
  );
  releaseLoad();
  await loading;
  assert.equal(
    store.getState().conversations["ora-1"]?.activeTurnId,
    undefined,
  );

  const sending = store
    .getState()
    .sendMessage({ oraSessionId: "ora-1", text: "follow up" });
  await promptReady;
  assert.equal(
    store.getState().conversations["ora-1"]?.activeTurnId,
    "turn-prompt-2",
  );
  releasePrompt();
  await sending;
  assert.equal(
    store.getState().conversations["ora-1"]?.activeTurnId,
    undefined,
  );
});

test("loadSessionConversation treats turn_started as a live boundary, not completion", async () => {
  const truncatedClient: ChatSessionClient = {
    load: async function* () {
      yield { type: "turn_started", turnId: "turn-load-1" };
    },
    prompt: async function* () {
      yield { type: "completed", stopReason: "end_turn" };
    },
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  await assert.rejects(
    () => loadSessionConversation(truncatedClient, "ora-1"),
    /agent session load ended before completion/,
  );
});

test("only a successful or expired permission reply retires its request before the turn ends", async () => {
  const ready = gate();
  const finish = gate();
  const store = createChatStore({
    load: () => events<LoadSessionEvent>([{ type: "completed" }]),
    prompt: () => ({
      async *[Symbol.asyncIterator]() {
        for (const id of ["answered", "expired", "retry"]) {
          yield {
            type: "permission_request",
            permissionRequestId: id,
            toolCall: { toolCallId: id, title: "Run" },
            options: [{ optionId: "allow", name: "Allow", kind: "allow_once" }],
          } satisfies PromptSessionEvent;
        }
        ready.resolve();
        await finish.promise;
        yield {
          type: "completed",
          stopReason: "end_turn",
        } satisfies PromptSessionEvent;
      },
    }),
    respondToPermission: async ({ permissionRequestId }) => {
      if (permissionRequestId === "retry") throw new Error("offline");
      if (permissionRequestId === "expired")
        throw new RemoteContractError(
          {
            code: "permission_request_not_pending",
            params: {},
            requestId: "00000000-0000-4000-8000-000000000000",
          },
          null,
        );
      return {};
    },
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  });
  const sending = store
    .getState()
    .sendMessage({ oraSessionId: "session", text: "hello" });
  await ready.promise;
  const respond = (id: string) =>
    store.getState().respondToPermission("session", id, "allow");
  const ids = () =>
    store
      .getState()
      .conversations.session?.pendingPermissions.map(
        (item) => item.permissionRequestId,
      );
  await respond("answered");
  assert.deepEqual(ids(), ["expired", "retry"]);
  await assert.rejects(respond("expired"), RemoteContractError);
  await assert.rejects(respond("retry"), /offline/);
  assert.deepEqual(ids(), ["retry"]);
  finish.resolve();
  await sending;
  assert.deepEqual(ids(), []);
});

test("loading a live turn never restores answered requests or retains them past turn_ended", async () => {
  const next = gate();
  const end = gate();
  const finish = gate();
  const permission = (permissionRequestId: string) =>
    ({
      type: "permission_request",
      permissionRequestId,
      toolCall: { toolCallId: permissionRequestId },
      options: [],
    }) satisfies LoadSessionEvent;
  const store = createChatStore({
    load: async function* () {
      yield textEvent("user_message_chunk", "hello", "user");
      yield permission("first");
      await next.promise;
      yield textEvent("agent_message_chunk", "working", "agent");
      yield permission("second");
      await end.promise;
      yield { type: "turn_ended", stopReason: "end_turn" } as const;
      await finish.promise;
      yield { type: "completed" } as const;
    },
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  });
  const loading = store.getState().loadSession("ora-1");
  await conversationReaches(
    store,
    (c) => c.pendingPermissions.length === 1 && c.isResponding,
  );
  await store.getState().respondToPermission("ora-1", "first", "allow");
  next.resolve();
  await conversationReaches(store, (c) =>
    c.pendingPermissions.some((item) => item.permissionRequestId === "second"),
  );
  const pending = () =>
    store.getState().conversations["ora-1"]!.pendingPermissions;
  assert.deepEqual(pending(), [permission("second")]);
  end.resolve();
  await conversationReaches(store, (c) => !c.isResponding);
  assert.deepEqual(pending(), []);
  finish.resolve();
  await loading;
  assert.deepEqual(pending(), []);
});

test("keeps the first managed intent on one wire attempt when the route disappears", async () => {
  const attempts: Array<string | undefined> = [];
  const client: ChatSessionClient = {
    load: () => events<LoadSessionEvent>([{ type: "completed" }]),
    prompt: (request) => {
      attempts.push(request.managedIntentId);
      throw sessionStoppedError();
    },
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  let id = 0;
  const store = createChatStore(client, {
    createId: () => "id-" + ++id,
    now: () => 42,
  });
  await store.getState().loadSession("chat");
  await assert.rejects(
    store.getState().sendMessage({
      oraSessionId: "chat",
      text: "hello",
      managedIntentId: "draft-id",
    }),
  );
  assert.deepEqual(attempts, ["draft-id"]);
});

test("does not publish every recorded tool as a live intermediate turn", async () => {
  const recordedAt = "2026-09-02T09:15:00+08:00";
  const replay: LoadSessionEvent[] = [
    textEvent("user_message_chunk", "inspect", "user", recordedAt),
    ...Array.from({ length: 250 }, (_, i): LoadSessionEvent => ({
      type: "session_update",
      recordedAt,
      update: {
        sessionUpdate: "tool_call",
        toolCallId: String(i),
        title: "Read file",
        status: "completed",
      },
    })),
    textEvent("agent_message_chunk", "done", "answer", recordedAt),
    { type: "turn_ended", stopReason: "end_turn", recordedAt },
    { type: "completed" },
  ];
  const store = createChatStore({
    load: () => events(replay),
    prompt: () => events<PromptSessionEvent>([]),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  });
  let previews = 0;
  const unsubscribe = store.subscribe((state) => {
    if (state.conversations["ora-1"]?.isResponding) previews++;
  });
  await store.getState().loadSession("ora-1");
  unsubscribe();
  assert.equal(previews, 0);
  const turn = store.getState().conversations["ora-1"]?.turns[0];
  assert.equal(turn?.items.length, 251);
  assert.equal(turn?.status, "completed");
  assert.equal(turn?.items.at(-1)?.kind, "message");
});
