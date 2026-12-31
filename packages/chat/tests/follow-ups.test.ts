import assert from "node:assert/strict";
import test from "node:test";
import { createChatStore, type ChatSessionClient } from "../src/index.ts";
import { RemoteContractError, type PromptSessionEvent } from "@ora/contracts";

function fixture(
  outcome:
    "end_turn" | "cancelled" | "max_tokens" | "broken" | "missing" = "end_turn",
  storage?: { read(): string | null; write(value: string): void },
  queueSafe = true,
  permission?: { requested: () => void },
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
        if (text === "busy" || text === "accepted") {
          if (text === "accepted")
            yield {
              type: "prompt_accepted",
              turnId: "t",
              handoffSettled: false,
            };
          throw new RemoteContractError(
            { code: "session_busy", params: {}, requestId: "r" },
            null,
          );
        }
        yield {
          type: "prompt_accepted",
          turnId: text,
          handoffSettled: false,
          queueSafe,
        };
        if (text === "A") {
          if (permission) {
            yield {
              type: "permission_request",
              permissionRequestId: "p",
              toolCall: { toolCallId: "tool", title: "Run" },
              options: [
                { optionId: "allow", name: "Allow", kind: "allow_once" },
              ],
            };
            permission.requested();
          }
          await gate;
          if (outcome === "missing") return;
          if (outcome === "broken") throw new Error("broken stream");
          yield { type: "completed", stopReason: outcome, turnEndedSeq: 7 };
          return;
        }
        if (text === "disconnect") throw new Error("connection lost");
        yield { type: "completed", stopReason: "end_turn" };
      },
    }),
    respondToPermission: async () => ({}),
    getOptions: async () => ({ configOptions: null }),
    setConfig: async () => ({ configOptions: [] }),
  };
  const store = createChatStore(client, { followUpStorage: storage });
  const state = store.getState;
  const done = state().sendMessage({ oraSessionId: "s", text: "A" });
  const enqueue = (text: string, ready = () => true) =>
    state().enqueue("s", text, { identity: "original", ready });
  return { sent, release, state, done, enqueue, client, store };
}

for (const answered of [false, true]) {
  test(
    "a terminal respects permission state before cleanup, answered=" + answered,
    async () => {
      let requested!: () => void;
      const ready = new Promise<void>((resolve) => {
        requested = resolve;
      });
      const { state, sent, enqueue, release, done } = fixture(
        "end_turn",
        undefined,
        true,
        { requested },
      );
      await ready;
      assert.ok(enqueue("B"));
      if (answered) await state().respondToPermission("s", "p", "allow");
      release();
      await done;
      assert.deepEqual(sent, answered ? ["s:A", "s:B"] : ["s:A"]);
      if (!answered) assert.equal(state().queues.s?.paused, true);
    },
  );
}

test("a queued stream failure after acceptance never advances the next item", async () => {
  const { state, sent, enqueue, release, done, store } = fixture();
  const settled = new Promise<void>((resolve) => {
    const unsubscribe = store.subscribe(({ queues }) => {
      if (queues.s?.items[0]?.delivery === "unknown") {
        unsubscribe();
        resolve();
      }
    });
  });
  assert.ok(enqueue("disconnect"));
  assert.ok(enqueue("C"));
  release();
  await done;
  await settled;
  assert.deepEqual(sent, ["s:A", "s:disconnect"]);
  assert.equal(state().queues.s?.items[0]?.delivery, "unknown");
  assert.equal(state().queues.s?.paused, true);
});

test("a live session drains one follow-up at a time with edits and removal", async () => {
  const { sent, release, state, done, enqueue } = fixture();
  assert.equal(enqueue("B"), true);
  assert.equal(enqueue("C"), true);
  assert.equal(enqueue("D"), true);
  assert.equal(
    state().enqueue("other", "wrong", {
      identity: "original",
      ready: () => true,
    }),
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
    const target = { identity: "original", ready: () => true };
    state().resumeQueue("s", target);
    state().resumeQueue("s", target);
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

test("restores paused edits and quarantines a crash during dispatch", async () => {
  let data = "";
  const writes: string[] = [];
  const storage = {
    read: () => data || null,
    write: (value: string) => {
      data = value;
      writes.push(value);
    },
  };
  const { state, client, enqueue, done, release } = fixture(
    "end_turn",
    storage,
  );
  enqueue("B");
  const id = state().queues.s!.items[0]!.id;
  state().draftQueued("s", { id, text: "unfinished" });
  const restored = createChatStore(client, { followUpStorage: storage });
  assert.equal(restored.getState().queues.s?.edit?.text, "unfinished");
  restored
    .getState()
    .resumeQueue("s", { identity: "original", ready: () => true });
  assert.equal(restored.getState().queues.s?.paused, true);
  state().draftQueued("s");
  state().resumeQueue("s", { identity: "original", ready: () => true });
  release();
  await done;
  await new Promise((resolve) => setTimeout(resolve, 0));
  const attempted = writes.find((value) => value.includes('"sending"'));
  assert.ok(attempted);
  data = attempted;
  const recovered = createChatStore(client, { followUpStorage: storage });
  recovered
    .getState()
    .resumeQueue("s", { identity: "original", ready: () => true });
  assert.equal(recovered.getState().queues.s?.items[0]?.delivery, "unknown");
  assert.equal(recovered.getState().queues.s?.paused, true);
});
test("a failed journal write refuses enqueue", async () => {
  const { enqueue, release, done } = fixture("end_turn", {
    read: () => null,
    write: () => {
      throw new Error("quota");
    },
  });
  assert.equal(enqueue("B"), false);
  release();
  await done;
});
for (const text of ["busy", "accepted"]) {
  test(
    "uses acceptance to distinguish refusal from uncertain delivery: " + text,
    async () => {
      const { state, enqueue, release, done, sent } = fixture();
      enqueue(text);
      enqueue("later");
      release();
      await done;
      await new Promise((resolve) => setTimeout(resolve, 0));
      assert.equal(state().queues.s?.paused, true);
      assert.equal(
        state().queues.s?.items[0]?.delivery,
        text === "busy" ? undefined : "unknown",
      );
      assert.deepEqual(sent, ["s:A", "s:" + text]);
    },
  );
}

test("a failed claim write keeps the queued head off the wire", async () => {
  let claimed = false;
  const { state, enqueue, release, done, sent } = fixture("end_turn", {
    read: () => null,
    write: (value) => {
      if (value.includes('"sending"')) {
        claimed = true;
        throw new Error("quota");
      }
    },
  });
  assert.equal(enqueue("B"), true);
  release();
  await done;
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(claimed, true);
  assert.deepEqual(sent, ["s:A"]);
  assert.equal(state().queues.s?.items[0]?.text, "B");
  assert.equal(state().queues.s?.paused, true);
});

test("a paused queue keeps idle Enter behind the head and requires explicit retargeting", async () => {
  const { state, enqueue, release, done, sent } = fixture();
  enqueue("B");
  state().pauseQueue("s");
  release();
  await done;
  assert.equal(enqueue("C"), true);
  const replacement = { identity: "replacement", ready: () => true };
  state().resumeQueue("s", replacement);
  assert.deepEqual(sent, ["s:A"]);
  state().resumeQueue("s", replacement, true);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(sent, ["s:A", "s:B", "s:C"]);
});

for (const next of ["B", "busy", "unsupported"]) {
  test("completion waits for acceptance: " + next, async () => {
    const { state, done, release, enqueue, sent } = fixture(
      "end_turn",
      undefined,
      next !== "unsupported",
    );
    assert.ok(enqueue(next));
    let shown = 0;
    state().completionReminder("s", "session:s:7", () => {
      shown++;
    });
    assert.equal(shown, 0);
    release();
    await done;
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(shown, next === "B" ? 0 : 1);
    if (next === "B") {
      state().completionReminder("s", "session:s:7", () => {
        shown++;
      });
      assert.equal(shown, 0);
      state().completionReminder("s", "session:s:9", () => {
        shown++;
      });
      assert.equal(shown, 1);
    }
    if (next === "unsupported") {
      assert.deepEqual(sent, ["s:A"]);
      assert.ok(state().queues.s?.paused);
    }
  });
}
test("a confirmed switch must succeed before dispatch", async () => {
  const { state, done, release, enqueue, sent } = fixture();
  enqueue("B");
  state().pauseQueue("s");
  release();
  await done;
  let attempts = 0;
  const target = {
    identity: "other",
    ready: () => true,
    intent: {
      model: "new",
      applied: () => assert.fail(),
      prepare: () => async () => {
        attempts++;
        throw new Error("refused");
      },
    },
  };
  state().resumeQueue("s", target);
  assert.equal(attempts, 0);
  state().resumeQueue("s", target, true);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(attempts, 1);
  assert.deepEqual(sent, ["s:A"]);
  assert.ok(state().queues.s?.paused);
  assert.equal(state().queues.s?.items[0]?.delivery, undefined);
});

test("restoring multiple queued messages keeps the saved model before attachment", async () => {
  const { client, release, done } = fixture();
  release();
  await done;
  const requests: string[] = [];
  const store = createChatStore(
    {
      ...client,
      load: async function* () {
        yield { type: "completed" as const };
      },
      prompt: (request, options) => {
        requests.push(request.model ?? "missing");
        return client.prompt(request, options);
      },
    },
    {
      followUpStorage: {
        read: () =>
          JSON.stringify({
            s: {
              model: "opus",
              identity: "original",
              items: [
                { id: "b", text: "B" },
                { id: "c", text: "C" },
              ],
            },
          }),
        write: () => {},
      },
    },
  );
  await store.getState().loadSession("s");
  store
    .getState()
    .resumeQueue("s", { identity: "original", ready: () => true }, true);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(requests, ["opus", "opus"]);
  assert.equal(store.getState().queues.s, undefined);
});
