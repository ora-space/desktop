import assert from "node:assert/strict";
import test from "node:test";
import { createChatStore, type ChatSessionClient } from "../src/index.ts";
import type { PromptSessionEvent } from "@ora/contracts";
import { readGuidance } from "../src/steering.ts";

const target = { turnId: "original", attemptId: "active" };
const wait = () => new Promise((resolve) => setTimeout(resolve, 0));
for (const outcome of [
  "injected",
  "not_sent",
  "record_failed",
  "unknown",
] as const) {
  test(
    "steering holds queue across terminal and retains " + outcome,
    async () => {
      let end!: () => void,
        ack!: () => void,
        requests = 0,
        calls = 0,
        data: string | null = null;
      const stream = new Promise<void>((resolve) => {
        end = resolve;
      });
      const reply = new Promise<void>((resolve) => {
        ack = resolve;
      });
      const client: ChatSessionClient = {
        load: () => ({
          async *[Symbol.asyncIterator]() {
            yield* [];
          },
        }),
        getOptions: async () => ({ configOptions: null }),
        respondToPermission: async () => ({}),
        setConfig: async () => ({ configOptions: [] }),
        prompt: () => ({
          async *[Symbol.asyncIterator](): AsyncGenerator<PromptSessionEvent> {
            calls++;
            yield { type: "turn_started", turnId: target.turnId };
            yield {
              type: "prompt_accepted",
              turnId: target.turnId,
              queueSafe: true,
              handoffSettled: false,
            };
            await stream;
            yield {
              type: "completed",
              stopReason: "end_turn",
              turnEndedSeq: 4,
            };
          },
        }),
        steer: async ({ input }) => {
          if (!input) return { target, outcome: null };
          assert.ok(data?.includes(input.messageId));
          requests++;
          await reply;
          return { target: null, outcome };
        },
      };
      const options = {
        steeringStorage: {
          read: () => data,
          write: (v: string) => {
            data = v;
          },
        },
      };
      const state = createChatStore(client, options).getState;
      const run = state().sendMessage({ oraSessionId: "s", text: "initial" });
      await wait();
      assert.deepEqual(await state().probeSteering("s"), target);
      assert.equal(
        state().enqueue("s", "next", { identity: "agent", ready: () => true }),
        true,
      );
      assert.equal(
        state().steer("s", { ...target, turnId: "stale" }, "text"),
        false,
      );
      assert.equal(state().steer("s", target, "guide"), true);
      assert.equal(state().steer("s", target, "duplicate"), false);
      assert.equal(
        createChatStore(client, options).getState().guidance.s?.status,
        "unknown",
      );
      end();
      await run;
      assert.equal(calls, 1);
      ack();
      await wait();
      assert.equal(requests, 1);
      assert.equal(
        state().guidance.s?.status,
        outcome === "injected" ? undefined : outcome,
      );
      assert.equal(
        state().conversations.s?.turns[0]?.guidance?.length ?? 0,
        outcome === "injected" ? 1 : 0,
      );
      const paused = outcome === "unknown" || outcome === "record_failed";
      assert.equal(calls, paused ? 1 : 2);
      if (paused) assert.ok(state().queues.s?.paused);
      if (outcome === "not_sent") {
        const target = { identity: "agent", ready: () => true };
        const item = state().guidance.s!;
        assert.equal(state().enqueue("s", item.text, target), false);
        assert.equal(state().enqueue("s", item.text, target, "stale"), false);
        assert.equal(
          state().enqueue(
            "s",
            item.text,
            { ...target, ready: () => false },
            item.messageId,
          ),
          false,
        );
        assert.equal(state().guidance.s?.status, "not_sent");
        const write = options.steeringStorage.write;
        options.steeringStorage.write = (v) => {
          if (v === "{}") throw Error("cleanup failed");
          write(v);
        };
        assert.equal(
          state().enqueue("s", item.text, target, item.messageId),
          true,
        );
        assert.ok(state().queues.s?.paused);
        assert.equal(state().queues.s?.items[0]?.text, "guide");
        assert.equal(calls, 2);
        assert.equal(state().guidance.s?.status, "transfer_unverified");
        assert.equal(
          state().enqueue("s", item.text, target, item.messageId),
          false,
        );
        assert.equal(state().queues.s?.items.length, 1);
        // Even when the original queue is gone, restart must not allow another transfer.
        const restored = createChatStore(client, options).getState();
        assert.equal(
          restored.enqueue("s", item.text, target, item.messageId),
          false,
        );
        assert.equal(restored.queues.s, undefined);
      }
    },
  );
}
test("only identified guidance is projected as guidance", () => {
  assert.equal(readGuidance("ordinary", "text"), undefined);
  assert.equal(readGuidance("ora.steer.v1/invalid", "text"), undefined);
  assert.deepEqual(
    readGuidance('ora.steer.v1/["original","active","message"]', "text"),
    { target, messageId: "message", text: "text" },
  );
});
