import assert from "node:assert/strict";
import test from "node:test";
import { captureSession, validateEvidencePlan, verifySessionCapture } from "./product-release-evidence.mjs";
import { fixtureNotifications } from "./product-release-fixture.mjs";
import { openReleaseStream } from "./product-release-stream.mjs";

const sessionId = "isolated-session";
const phases = [
  { prefix: "history", count: 10_240, source: "history" },
  { prefix: "live", count: 544, source: "live" },
];

test("captures more than 10,000 historical IDs followed by ordered live IDs, with no message bodies", async () => {
  const plan = { sessionId, phases };
  validateEvidencePlan({ sessions: [plan] });
  let closed = false;
  const capture = await captureSession(plan, async (operation, request, onData) => {
    assert.equal(operation, "loadSession");
    assert.deepEqual(request, { sessionId });
    for (const { prefix, source } of phases) {
      const recorded = source === "history";
      let seq = 0;
      for (const { params: { update } } of fixtureNotifications(source, prefix, sessionId)) {
        // The history reader can merge adjacent chunks with the same message ID.
        if (recorded && update.content.text.endsWith(":second ")) continue;
        onData({ type: "session_update", update, seq: recorded ? ++seq : undefined,
          recordedAt: recorded ? "2026-12-28T12:00:00Z" : undefined });
      }
      onData({ type: "turn_ended", stopReason: "end_turn" });
    }
    onData({ type: "completed" });
    return { ended: true, close: async () => { closed = true; } };
  });
  assert.ok(closed);
  assert.ok(!JSON.stringify(capture).includes("first"));
  assert.deepEqual(verifySessionCapture(plan, capture), [
    { source: "history", ids: 10_240, chunks: 10_240 },
    { source: "live", ids: 544, chunks: 1088 },
  ]);
  const reversed = { ...capture, records: [...capture.records] };
  [reversed.records[0], reversed.records[2]] = [reversed.records[2], reversed.records[0]];
  assert.throws(() => verifySessionCapture(plan, reversed), /sequence|out of order/);
  const noLive = { ...capture, records: capture.records.map((record) => ({ ...record, recorded: true })) };
  assert.throws(() => verifySessionCapture(plan, noLive), /event source/);
  const firstLive = capture.records.findIndex(({ id }) => id === "live-1");
  const pendingReplay = { ...capture, records: [...capture.records] };
  pendingReplay.records[firstLive] = { ...pendingReplay.records[firstLive], seq: 10_241 };
  assert.throws(() => verifySessionCapture(plan, pendingReplay), /event source/);
  const unevenChunks = { ...capture, records: [...capture.records] };
  // Keep the overall chunk count while losing one chunk from the first message.
  unevenChunks.records.splice(firstLive + 1, 1, unevenChunks.records[firstLive + 2]);
  assert.throws(() => verifySessionCapture(plan, unevenChunks), /live chunk count for live-1/);
  assert.throws(() => verifySessionCapture(plan, { ...capture, records: capture.records.slice(0, -1) }));
});

test("reorders Tauri callback packets and refills at 128 events before releasing the callback", async (t) => {
  let callback;
  const calls = [];
  const data = [];
  globalThis.window = { __TAURI_INTERNALS__: {
    transformCallback(fn) { callback = fn; return 9; },
    unregisterCallback(id) { calls.push(["unregister", id]); },
    async invoke(command, args) { calls.push([command, args]); },
  } };
  t.after(() => { delete globalThis.window; });
  const stream = await openReleaseStream("watchAppEvents", {}, (event) => data.push(event));
  callback({ index: 1, message: { type: "batch", items: Array(127).fill("later") } });
  assert.equal(data.length, 0);
  callback({ index: 0, message: { type: "data", data: "first" } });
  assert.equal(data[0], "first");
  assert.equal(data.length, 128);
  assert.equal(calls[1][0], "ack_contract_stream");
  assert.equal(calls[1][1].credits, 128);
  callback({ index: 2, end: true });
  assert.ok(stream.ended);
  await stream.close();
  assert.equal(calls[2][0], "cancel_contract_stream");
  assert.deepEqual(calls[3], ["unregister", 9]);
});
