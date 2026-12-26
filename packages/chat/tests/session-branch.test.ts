import assert from "node:assert/strict";
import test from "node:test";
import type { LoadSessionEvent, PromptSessionEvent } from "@ora/contracts";
import {
  createChatStore,
  loadSessionConversation,
  type ChatSessionClient,
} from "../src/index.ts";

async function* events<Event>(items: Event[]): AsyncIterable<Event> {
  for (const item of items) yield item;
}

const baseClient = (
  overrides: Partial<ChatSessionClient>,
): ChatSessionClient => ({
  load: () => events<LoadSessionEvent>([{ type: "completed" }]),
  prompt: () => events<PromptSessionEvent>([]),
  respondToPermission: async () => ({}),
  getOptions: async () => ({ configOptions: null }),
  setConfig: async () => ({ configOptions: [] }),
  ...overrides,
});

test("loadSession records stable user and turn-ended seq anchors", async () => {
  const client = baseClient({
    load: () =>
      events<LoadSessionEvent>([
        {
          type: "session_update",
          update: {
            sessionUpdate: "user_message_chunk",
            content: { type: "text", text: "hello" },
          },
          seq: 1,
        },
        {
          type: "session_update",
          update: {
            sessionUpdate: "agent_message_chunk",
            content: { type: "text", text: "hi" },
          },
          seq: 2,
        },
        { type: "turn_ended", stopReason: "end_turn", seq: 3 },
        { type: "completed" },
      ]),
  });
  let nextId = 0;
  const store = createChatStore(client, {
    createId: () => `id-${++nextId}`,
    now: () => 100,
  });

  await store.getState().loadSession("s1");

  const turn = store.getState().conversations["s1"]?.turns[0];
  assert.equal(turn?.userMessageSeq, 1);
  assert.equal(turn?.turnEndedSeq, 3);

  const reloaded = await loadSessionConversation(client, "s1");
  assert.equal(reloaded.turns[0]?.userMessageSeq, 1);
  assert.equal(reloaded.turns[0]?.turnEndedSeq, 3);
});

test("sendMessage reports prompt acceptance and stores seq anchors", async () => {
  const client = baseClient({
    prompt: (_request, options) => {
      void options;
      return events<PromptSessionEvent>([
        { type: "turn_started", turnId: "turn-1" },
        {
          type: "prompt_accepted",
          turnId: "turn-1",
          userMessageSeq: 4,
          handoffSettled: false,
        },
        {
          type: "completed",
          stopReason: "end_turn",
          turnEndedSeq: 7,
        },
      ]);
    },
  });
  const store = createChatStore(client, {
    createId: () => "id",
    now: () => 50,
  });
  store.getState().initializeSession("s1");
  let accepted = false;
  let acceptedSeq: number | undefined;
  await store.getState().sendMessage({
    oraSessionId: "s1",
    text: "edited message",
    onPromptAccepted: (info) => {
      accepted = true;
      acceptedSeq = info.userMessageSeq;
    },
  });

  assert.equal(accepted, true);
  assert.equal(acceptedSeq, 4);
  const turn = store.getState().conversations["s1"]?.turns[0];
  assert.equal(turn?.userMessageSeq, 4);
  assert.equal(turn?.turnEndedSeq, 7);
  assert.equal(turn?.status, "completed");
});

test("removeConversation drops only the requested session state", () => {
  const client = baseClient({});
  const store = createChatStore(client);
  store.getState().initializeSession("keep");
  store.getState().initializeSession("drop");
  store.getState().removeConversation("drop");
  assert.ok(store.getState().conversations["keep"]);
  assert.equal(store.getState().conversations["drop"], undefined);
});
