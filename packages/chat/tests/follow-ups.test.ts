import assert from "node:assert/strict";
import test from "node:test";
import { createChatStore, type ChatSessionClient } from "../src/index.ts";
import type { PromptSessionEvent } from "@ora/contracts";

function fixture(
  outcome:
    "end_turn" | "cancelled" | "max_tokens" | "broken" | "missing" = "end_turn",
) {
  const sent: string[] = [];
  let release!: () => void;
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  const client: ChatSessionClient = {
    load: () => ({
      async *[Symbol.asyncIterator]() {
        yield* [];
      },
    }),
    prompt: (request) => ({
      async *[Symbol.asyncIterator](): AsyncGenerator<PromptSessionEvent> {
        const block = request.prompt[0];
        const text = block?.type === "text" ? block.text : "";
        sent.push(request.sessionId + ":" + text);
        if (text === "A") {
          await gate;
          if (outcome === "missing") return;
          if (outcome === "broken") throw new Error("broken stream");
          yield { type: "completed", stopReason: outcome };
          return;
        }
        yield { type: "completed", stopReason: "end_turn" };
      },
    }),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client);
  const state = store.getState;
  const done = state().sendMessage({ oraSessionId: "s", text: "A" });
  const enqueue = (text: string, ready = () => true) =>
    state().enqueue("s", text, ready);
  return { sent, release, state, done, enqueue };
}

test("a live session drains one follow-up at a time with edits and removal", async () => {
  const { sent, release, state, done, enqueue } = fixture();
  assert.equal(enqueue("B"), true);
  assert.equal(enqueue("C"), true);
  assert.equal(enqueue("D"), true);
  assert.equal(
    state().enqueue("other", "wrong", () => true),
    false,
  );
  const items = state().queues.s!.items;
  assert.equal(state().editQueued("s", items[0]!.id, "B2"), true);
  state().removeQueued("s", items[1]!.id);
  await state().sendMessage({ oraSessionId: "other", text: "X" });
  assert.deepEqual(sent, ["s:A", "other:X"]);
  release();
  await done;
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(sent, ["s:A", "other:X", "s:B2", "s:D"]);
  assert.equal(state().queues.s, undefined);
});

for (const outcome of [
  "cancelled",
  "max_tokens",
  "missing",
  "broken",
] as const) {
  test("pauses after " + outcome + " until explicit resume", async () => {
    const { sent, release, state, done, enqueue } = fixture(outcome);
    enqueue("B");
    release();
    if (outcome === "broken") await assert.rejects(done, /broken stream/);
    else await done;
    assert.deepEqual(sent, ["s:A"]);
    assert.equal(state().queues.s?.paused, true);
    state().resumeQueue("s");
    state().resumeQueue("s");
    assert.deepEqual(sent, ["s:A", "s:B"]);
  });
}

test("a late normal terminal cannot override stop, pause or a changed target", async () => {
  for (const action of ["stop", "pause", "change", "remove", "dispose"]) {
    const { sent, release, state, done, enqueue } = fixture();
    let ready = true;
    assert.equal(enqueue("@designer test"), false);
    assert.equal(enqueue("x".repeat(32001)), false);
    assert.equal(
      enqueue("B", () => ready),
      true,
    );
    if (action === "stop") state().stopGeneration("s");
    if (action === "pause") state().pauseQueue("s");
    if (action === "change") ready = false;
    if (action === "remove") state().removeConversation("s");
    if (action === "dispose") state().dispose();
    release();
    await done;
    assert.deepEqual(sent, ["s:A"]);
    if (action === "dispose" || action === "remove")
      assert.equal(state().queues.s, undefined);
    else assert.equal(state().queues.s?.paused, true);
  }
});
